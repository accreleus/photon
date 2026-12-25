//! Windowed aggregation of the engine's metric stream into one shell-renderable summary.
//!
//! ## Why this exists
//!
//! The media engine measures a great deal — decode and present cadence, frame age, stale drops,
//! jitter-buffer target and held depth, packet loss, NACKs, audio queue depth, glass-to-glass — and
//! publishes it as a flat stream of [`MetricSample`]s on every drain. Policy used to throw that
//! stream away, so the HUD could only render the session's shape and not its behaviour (#101).
//!
//! Percentiles are computed **here**, in Rust, over a bounded window. Raw per-frame samples never
//! cross the FFI boundary: at 120 fps a session produces thousands of samples a second, and the
//! shell needs six numbers, not six thousand.
//!
//! ## Every series is optional, and absence is reported as absence
//!
//! A metric can be missing for reasons that matter and differ:
//!
//! * the sender never negotiated `abs-capture-time`, so there is no glass-to-glass at all;
//! * nothing has been scanned out yet, so the present cadence is submit-side and says so;
//! * the jitter buffer has not emitted a packet, so it has no held depth.
//!
//! None of those is "zero". Every field is an `Option` and the present series carries a
//! [`PresentSeries`] label, so a shell can render "—" with a reason instead of a confident 0.
//!
//! ## Each series is reduced the way its shape demands
//!
//! Treating every sample stream as a distribution would be wrong, and quietly so. The engine emits
//! three different shapes and this module distinguishes them:
//!
//! * **Distributions** (decode, present interval, frame age, audio depth, g2g) — percentiles.
//! * **Deltas** (stale drops) — summed across the window; each sample is an increment.
//! * **Gauges** (freeze count, packets lost, NACKs, jitter target/held, audio underruns) — the
//!   newest sample wins. Summing a cumulative counter would multiply it by the tick count.

use std::collections::VecDeque;
use std::time::Duration;

use crate::health::{classify, ClientHealth, HealthInputs, HealthResult};
use crate::media_candidate::{MeasurementSource, MetricName, MetricSample};

/// Convert one `media.js` / `wt.js` stats report JSON object into `(metric, value, age)` tuples
/// for [`StreamHealthAggregator`]. Shared with `shells/photon-web` so the stats-wire tests cover
/// the exact browser mapping.
pub fn browser_stats_metrics(stats: &serde_json::Value) -> Vec<(MetricName, f64, Duration)> {
    let number = |key: &str| stats.get(key).and_then(serde_json::Value::as_f64);
    let span = number("seconds")
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or(Duration::ZERO, |s| Duration::from_secs_f64(s.min(10.0)));
    let mut out = Vec::new();
    // One sample per decoded frame, spread evenly over the interval: core reads the stream's rate
    // from how many fall in its newest second.
    let frames = number("decoded")
        .or_else(|| number("frames"))
        .unwrap_or(0.0)
        .clamp(0.0, 1000.0) as u32;
    for index in 0..frames {
        out.push((
            MetricName::FramesDecoded,
            1.0,
            span.mul_f64(f64::from(frames - index) / f64::from(frames)),
        ));
    }
    // One sample per presented frame (rVFC / canvas draw), spread evenly over the interval so
    // core computes presented fps and the presented/decoded ratio alongside decoded fps.
    let presented = number("presented").unwrap_or(0.0).clamp(0.0, 1000.0) as u32;
    for index in 0..presented {
        out.push((
            MetricName::FramesPresented,
            1.0,
            span.mul_f64(f64::from(presented - index) / f64::from(presented)),
        ));
    }
    // The presented frames' interval (`requestVideoFrameCallback`), what the HUD's cadence shows.
    if let Some(interval) = number("intervalMs").filter(|ms| ms.is_finite() && *ms > 0.0) {
        out.push((MetricName::PresentIntervalMs, interval, Duration::ZERO));
    }
    // `playbackDroppedFrames` and inbound-rtp `framesDropped` (pre-decode drops) stay local to
    // `media.js` and never feed `StaleFrameDrops` / `frames_dropped_total`, so WebRTC `/play`
    // keeps its stats wire and HUD stale-drops figure unchanged.
    if let Some(kbps) = number("kbps").filter(|kbps| kbps.is_finite() && *kbps >= 0.0) {
        out.push((MetricName::ReceivedBitrateKbps, kbps, Duration::ZERO));
    }
    if let Some(decode) = number("decodeMs").filter(|ms| ms.is_finite() && *ms >= 0.0) {
        out.push((MetricName::DecodeMs, decode, Duration::ZERO));
    }
    if let Some(lost) = number("lost").filter(|lost| *lost > 0.0) {
        out.push((MetricName::PacketsLost, lost, Duration::ZERO));
    }
    if let Some(target) = number("playoutTargetMs").filter(|ms| ms.is_finite() && *ms >= 0.0) {
        out.push((MetricName::JitterTargetMs, target, Duration::ZERO));
    }
    out
}

/// How much history the summary reflects. Long enough that a 1 Hz gauge lands in it several times
/// over, short enough that the HUD tracks what is happening now rather than the whole session.
pub const WINDOW_MS: u64 = 10_000;

/// Per-series sample cap, sized so the **window** is what bounds a per-frame series rather than
/// the cap.
///
/// A 10 s window at 120 fps holds 1200 samples, so the previous 1024 silently truncated every
/// per-frame series above ~102 fps — the percentiles stayed correct but described a shorter window
/// than the one documented, and nothing said so. 2048 covers 120 fps with room to spare (it binds
/// only above ~204 fps) and still stops a runaway producer from growing the ring without limit.
///
/// Five series are per-frame (present scanout/submit, frame age, CPU copies, decode); the rest are
/// 1 Hz gauges that never approach the cap.
const SERIES_CAPACITY: usize = 2_048;

const WINDOW_NS: u64 = WINDOW_MS * 1_000_000;

/// Which cadence series a present-interval figure was measured from.
///
/// `upload()` returns after an asynchronous `commit()`, so submit intervals stay smooth exactly
/// when presentation is in trouble. Reporting one as the other would make a displayless run look
/// perfect, which is why the label travels with the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentSeries {
    /// Read at `CAMetalDrawable.presentedTime`: when the frame reached the panel.
    Scanout,
    /// Read around the GPU submit, because nothing has been scanned out. Weaker evidence.
    SubmitFallback,
}

impl PresentSeries {
    /// A short label for a HUD row.
    pub fn label(self) -> &'static str {
        match self {
            PresentSeries::Scanout => "scanout",
            PresentSeries::SubmitFallback => "submit-fallback",
        }
    }
}

/// Who measured the input round trip.
///
/// The two are not interchangeable: an engine measurement is the transport's own number, taken at
/// the DataChannel between sending a ping and matching its pong. A shell measurement additionally
/// contains however long the shell took to notice the reply and dispatch an action, so it reads
/// high by an amount that has nothing to do with the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RttSource {
    /// The media engine's own `input.md` ping/pong over the input DataChannel.
    Engine,
    /// A shell's `PlayerAction::ObserveRoundTrip`, for engines that cannot self-measure.
    Shell,
}

impl RttSource {
    /// A short label for a HUD row.
    pub fn label(self) -> &'static str {
        match self {
            RttSource::Engine => "engine",
            RttSource::Shell => "shell",
        }
    }
}

/// A distribution reduced to what a HUD can show.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Percentiles {
    pub p50: f64,
    pub p95: f64,
    /// How many samples the figures were computed from, so a reader can weigh them.
    pub samples: u32,
}

/// One window's view of how the stream is actually behaving.
///
/// Grouped by the contributor each number indicts, which is what makes it diagnostic rather than
/// merely informative: a p95 present interval with a healthy decode time and a collapsing jitter
/// buffer is a network problem, and the same p95 with a saturated decode time is not.
// `Serialize` so the diagnostic bundle can carry a whole window verbatim (NCR-15) rather than
// restating every field by hand and drifting from this one the first time a field is added.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct StreamHealth {
    // --- server ---------------------------------------------------------------------------
    /// Capture-to-scanout, when the sender negotiated the `abs-capture-time` RTP extension.
    /// `None` means it was never offered, not that latency is zero.
    pub glass_to_glass_ms: Option<Percentiles>,

    // --- network --------------------------------------------------------------------------
    /// Receive-buffer depth the playout controller is aiming for.
    pub jitter_target_ms: Option<f64>,
    /// Receive-buffer depth actually held. Absent until the buffer has emitted a packet.
    pub jitter_held_ms: Option<f64>,
    /// Cumulative RTP packets recorded lost (a running total: it outlives the window).
    pub packets_lost: Option<i64>,
    /// Cumulative NACKs sent.
    pub nack_count: Option<u64>,

    // --- decode ---------------------------------------------------------------------------
    /// Decoder-only time, from the parser's src pad to the decoder's.
    pub decode_ms: Option<Percentiles>,
    /// Time from video track attach to the first frame.
    pub first_frame_ms: Option<f64>,
    /// Which clock produced `first_frame_ms`.
    pub first_frame_source: Option<PresentSeries>,

    // --- presentation ---------------------------------------------------------------------
    /// Inter-frame presentation interval.
    pub present_interval_ms: Option<Percentiles>,
    /// Standard deviation of the same series — the judder signal the health classifier reads.
    pub present_sigma_ms: Option<f64>,
    /// Which series `present_interval_ms` and `present_sigma_ms` came from.
    pub present_source: Option<PresentSeries>,
    /// How old a frame was when it reached the GPU, p95.
    pub frame_age_p95_ms: Option<f64>,
    /// Presentation cadence expressed as frames per second, derived as `1000 / present_interval_ms
    /// .p50` — the median, matching the web HUD's simple-view "fps" card (`TelemetrySnapshot.fps`
    /// / `presentCadence`). Distinct from the launch-configured `FfiStreamDescription::fps`, which
    /// is a static target, not a measurement. `None` whenever `present_interval_ms` is `None`, or
    /// its p50 is non-positive (nothing meaningful to divide by).
    pub present_fps: Option<f64>,
    /// Frames decoded over the newest second: the stream's own frame rate as it arrives, the web
    /// client's `framesPerSecond` (its HUD's "fps" card and pill). Counted from the engine's
    /// per-frame [`MetricName::FramesDecoded`], so it reads the stream's rate whatever the display
    /// presents at: a 120 fps stream on a 60 Hz panel reads 120 here and about 60 in
    /// [`Self::present_fps`]. `None` until a full second of decoding has been seen (a partial
    /// first second would read low), and `None` again once the counter has said nothing for the
    /// whole window (an engine that stopped reporting is not a stream at 0 fps); `Some(0)` when
    /// frames were decoded in the window but none in the newest second (a real stall).
    pub decoded_fps: Option<f64>,
    /// Ratio of presented frames per second to decoded frames per second, using the counted
    /// presentation rate when [`MetricName::FramesPresented`] is emitted (browser rVFC / canvas)
    /// and [`Self::present_fps`] otherwise (native interval cadence). `None` when either rate is
    /// absent, when no presented frames were counted in the newest second (e.g. a hidden tab), or
    /// when `decoded_fps` is non-positive.
    pub presented_decoded_ratio: Option<f64>,
    /// Frames presented over the newest second when [`MetricName::FramesPresented`] is emitted
    /// (browser rVFC / canvas). Used only for [`Self::presented_decoded_ratio`] and the end
    /// summary's presented p50/p95 — never for [`Self::present_fps`] or device certifications.
    /// `None` before a full second of presentation, on native engines that emit intervals only, or
    /// when no presented frames were counted in the newest second (hidden/occluded presentation).
    pub presented_fps_counted: Option<f64>,
    /// Whether this summary came from an engine emitting [`MetricName::FramesPresented`], so a
    /// `None` in [`Self::presented_fps_counted`] skips the sample instead of falling back to stale
    /// interval cadence.
    #[serde(skip)]
    pub presented_counted_mode: bool,
    /// Frames dropped in the window across every latest-wins stage.
    pub stale_drops: u64,
    /// Frames dropped since the session began, across every latest-wins stage: the **running
    /// total** `frames_dropped` carries on the stats wire. `None` until a drop has been reported.
    pub frames_dropped_total: Option<u64>,
    /// Cumulative freeze events (a running total: it outlives the window).
    pub freeze_count: Option<u32>,
    /// Freezes within the window: the running total minus the total as the window opened. This,
    /// not [`Self::freeze_count`], feeds the health classifier -- a total never expires, so two
    /// freezes early in a session would otherwise pin `presentation_degrading` for the rest of it.
    pub freeze_count_window: u32,
    /// The `present_*` cadence block over the newest second of presentation intervals (the
    /// manifest's window for those keys). `None` below [`MIN_CADENCE_INTERVALS`]: every
    /// `present_*` key on the wire is then omitted together.
    pub cadence: Option<PresentCadence>,
    /// Mean full-frame CPU copies per presented frame. `0` is the native zero-copy path; anything
    /// above it means frames took the software fallback.
    pub cpu_copies_per_frame: Option<f64>,

    // --- audio ----------------------------------------------------------------------------
    /// Decoded-audio queue depth, p50.
    pub audio_queue_depth_p50_ms: Option<f64>,
    /// Cumulative audio dropouts (continuous across a pipeline restart): times the sink's rendered position fell behind the pipeline
    /// clock, counted once per break.
    ///
    /// **The meaning of this field changed in #168.** It used to be wired to the decoded audio
    /// queue's `underrun` signal, which fires whenever that queue momentarily empties -- the
    /// normal steady state of a live stream feeding a clocked sink, and no evidence that any
    /// audio was lost. A healthy 45 s session reported ~34 under the old wiring and reports 0
    /// under this one. Values recorded before #168 are queue-empty counts and are not comparable.
    /// The queue-empty count is still collected, as `MetricName::AudioQueueUnderruns`.
    ///
    /// Read together with [`Self::audio_stalled_ms`]: a count alone cannot tell one long stall
    /// from many brief glitches.
    pub audio_underruns: Option<u64>,
    /// Total audio the sink failed to render this session, in milliseconds.
    ///
    /// The severity behind the count. One permanent stall and forty brief glitches are both
    /// "audio broke"; only the duration says which, and they are different defects with different
    /// causes.
    pub audio_stalled_ms: Option<f64>,
    /// Sample frames played that the stream did not supply, cumulative (48000 is one second):
    /// `audio_concealed_samples` on the stats wire. Derived from the sink's own stall time at the
    /// 48 kHz Opus output rate (the pipeline reports time, not samples). Counts silence only: the
    /// fade that replaces a lost packet, which a browser's `concealedSamples` includes, is not
    /// observable here. Present only together with [`Self::audio_concealment_events`], when both
    /// the stall time and the break count have been measured.
    pub audio_concealed_samples: Option<i64>,
    /// Separate audio dropouts, cumulative: `audio_concealment_events` on the stats wire. The
    /// sink's break count (silence runs only; see [`Self::audio_concealed_samples`]).
    pub audio_concealment_events: Option<i64>,
    /// Host clock minus client clock, in ms, from the input channel's ping/pong min-RTT estimate
    /// (`trace-format.md` section 4: add it to a client timestamp to get host time). Posted to
    /// `trace/clock`, not as a stats key. `None` until an estimate exists.
    pub clock_offset_ms: Option<f64>,
    /// Half the round trip behind [`Self::clock_offset_ms`].
    pub clock_offset_uncertainty_ms: Option<f64>,

    /// Live receive bitrate over the window, derived from `bytes-received` deltas on webrtcbin's
    /// `get-stats` inbound-RTP counter (NEEDS CORE #3). Distinct from the encoder-configured
    /// `FfiStreamDescription::bitrate_kbps`, which is the launch target, not a measurement.
    /// `None` on a build/session where the byte counter never reported (e.g. no report has landed
    /// yet, or the peer connection has none).
    pub bitrate_kbps: Option<Percentiles>,
    /// The newest receive bitrate reading (kbit/s): the rate over the last stats poll, as the web
    /// client's HUD shows it (`bitrateKbps`, a one-second delta). `None` until a reading landed.
    pub bitrate_now_kbps: Option<f64>,

    // --- input ----------------------------------------------------------------------------
    /// Input-channel round trip, p50 over the window.
    pub input_rtt_p50_ms: Option<f64>,
    /// Who measured it. An engine figure is preferred when both are present.
    pub input_rtt_source: Option<RttSource>,

    // --- classification -------------------------------------------------------------------
    /// The `health.rs` class for this window, when there was enough to classify.
    ///
    /// Derived from what policy can see. Two inputs the classifier accepts are deliberately not
    /// set here because only a shell knows them — whether the render surface is backgrounded, and
    /// whether the decoder hard-failed — so this never reports `backgrounded_or_hidden` or
    /// `client_unsupported`. A shell that knows better still reports its own through
    /// `PlayerAction::ReportHealth`.
    pub health: Option<HealthResult>,
}

impl StreamHealth {
    /// Whether anything at all was measured. A summary with no series is worth rendering as
    /// "waiting" rather than as a wall of dashes.
    pub fn is_empty(&self) -> bool {
        *self == StreamHealth::default()
    }

    /// The class, when one was derived.
    pub fn health_class(&self) -> Option<ClientHealth> {
        self.health.as_ref().map(|result| result.class)
    }

    /// Presented frame rate for the end summary's `Presented p50 / p95` figures. Uses the counted
    /// rate when the engine reports [`MetricName::FramesPresented`] (returning `None` while
    /// hidden/occluded so zero-present windows are skipped), and [`Self::present_fps`] otherwise.
    pub fn summary_presented_fps(&self) -> Option<f64> {
        if self.presented_counted_mode {
            self.presented_fps_counted
        } else {
            self.presented_fps_counted.or(self.present_fps)
        }
    }

    /// Presented/decoded ratio for the HUD: returns [`Self::presented_decoded_ratio`] when already
    /// summarized, and derives `present_fps / decoded_fps` for hand-built summaries that are not in
    /// counted-presentation mode (where `None` intentionally means hidden/unpresented).
    pub fn effective_presented_decoded_ratio(&self) -> Option<f64> {
        self.presented_decoded_ratio.or_else(|| {
            if self.presented_counted_mode {
                return None;
            }
            match (self.present_fps, self.decoded_fps) {
                (Some(presented), Some(decoded)) if decoded > 0.0 => Some(presented / decoded),
                _ => None,
            }
        })
    }
}

/// A bounded ring of `(observed_at, value)` for one metric.
#[derive(Debug, Default, Clone)]
struct Series {
    samples: VecDeque<(u64, f64)>,
}

impl Series {
    /// Record one sample, ignoring anything that is not a finite number.
    ///
    /// A NaN or an infinity is not a measurement, and it does not stay contained: `partial_cmp`
    /// has no ordering for NaN, so it would land at an arbitrary position in the percentile sort
    /// and silently corrupt p50/p95, while a single infinity poisons every mean and sigma the
    /// window produces for the next ten seconds. Dropping it costs one sample; keeping it costs
    /// the whole window, and the HUD would show a plausible-looking wrong number rather than an
    /// obviously broken one.
    fn push(&mut self, at: u64, value: f64) {
        if !value.is_finite() {
            return;
        }
        if self.samples.len() == SERIES_CAPACITY {
            self.samples.pop_front();
        }
        self.samples.push_back((at, value));
    }

    /// Drop everything older than the window ending at `newest`.
    fn prune(&mut self, newest: u64) {
        let cutoff = newest.saturating_sub(WINDOW_NS);
        while self.samples.front().is_some_and(|(at, _)| *at < cutoff) {
            self.samples.pop_front();
        }
    }

    /// As [`Self::prune`], returning the newest value it dropped (a cumulative counter's total as
    /// the window opened).
    fn prune_tracking(&mut self, newest: u64) -> Option<f64> {
        let cutoff = newest.saturating_sub(WINDOW_NS);
        let mut last = None;
        while self.samples.front().is_some_and(|(at, _)| *at < cutoff) {
            last = self.samples.pop_front().map(|(_, value)| value);
        }
        last
    }

    /// How many samples landed in the `span_ns` ending at `now_ns`, the start excluded (a sample
    /// exactly one span old belongs to the span before).
    fn count_in_newest(&self, now_ns: u64, span_ns: u64) -> usize {
        let cutoff = now_ns.saturating_sub(span_ns);
        self.samples
            .iter()
            .rev()
            .take_while(|(at, _)| *at > cutoff || now_ns < span_ns)
            .count()
    }

    /// Values from the `span_ns` ending at `now_ns` (the newest candidate-clock reading of any
    /// series). Anchored to now, not to this series' own newest sample: a presenter that has
    /// stopped must stop contributing, not keep reporting its last second.
    fn values_in_newest(&self, now_ns: u64, span_ns: u64) -> Vec<f64> {
        let cutoff = now_ns.saturating_sub(span_ns);
        self.samples
            .iter()
            .filter(|(at, _)| *at >= cutoff)
            .map(|(_, value)| *value)
            .collect()
    }

    fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    fn values(&self) -> Vec<f64> {
        self.samples.iter().map(|(_, value)| *value).collect()
    }

    /// p50/p95 over the window, or `None` when nothing landed in it.
    fn percentiles(&self) -> Option<Percentiles> {
        let mut values = self.values();
        if values.is_empty() {
            return None;
        }
        values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(Percentiles {
            p50: percentile(&values, 50.0),
            p95: percentile(&values, 95.0),
            samples: values.len().min(u32::MAX as usize) as u32,
        })
    }

    /// Sample standard deviation over the window — see [`sample_std_dev`].
    fn sigma(&self) -> Option<f64> {
        sample_std_dev(&self.values())
    }

    fn mean(&self) -> Option<f64> {
        let values = self.values();
        if values.is_empty() {
            return None;
        }
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }

    /// The newest sample. The right reduction for a cumulative counter or a gauge.
    fn latest(&self) -> Option<f64> {
        self.samples.back().map(|(_, value)| *value)
    }

    /// The sum of every sample in the window. The right reduction for a delta counter.
    fn sum(&self) -> f64 {
        self.samples.iter().map(|(_, value)| *value).sum()
    }
}

/// The `present_*` cadence block (`control-api.md` "Present cadence"), over one window of
/// presentation intervals.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PresentCadence {
    /// Intervals the block was computed from; always at least [`MIN_CADENCE_INTERVALS`].
    pub n: u32,
    /// `present_interval_median_ms`.
    pub median_ms: f64,
    /// `present_fps_median`, `1000 / median_ms`.
    pub fps_median: f64,
    /// `present_interval_p95_ms`.
    pub p95_ms: f64,
    /// `present_interval_sd_ms` (sample standard deviation).
    pub sigma_ms: Option<f64>,
    /// `present_interval_max_ms`: the window's real longest interval.
    pub max_ms: f64,
    /// `present_beat_fraction`: share within +/-20% of exactly 2x the median.
    pub beat_fraction: f64,
    /// `present_long_frames`: intervals above 2.5x the median.
    pub long_frames: u32,
}

/// `None` below [`MIN_CADENCE_INTERVALS`] or when the median is not a usable positive number.
fn cadence_keys(intervals: &[f64]) -> Option<PresentCadence> {
    if intervals.len() < MIN_CADENCE_INTERVALS {
        return None;
    }
    let mut sorted = intervals.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = percentile(&sorted, 50.0);
    if !(median > 0.0 && median.is_finite()) {
        return None;
    }
    let beat = intervals
        .iter()
        .filter(|&&v| (v - 2.0 * median).abs() <= 0.2 * 2.0 * median)
        .count();
    let long = intervals.iter().filter(|&&v| v > 2.5 * median).count();
    Some(PresentCadence {
        n: u32::try_from(intervals.len()).unwrap_or(u32::MAX),
        median_ms: median,
        fps_median: 1000.0 / median,
        p95_ms: percentile(&sorted, 95.0),
        sigma_ms: sample_std_dev(intervals),
        max_ms: sorted[sorted.len() - 1],
        beat_fraction: beat as f64 / intervals.len() as f64,
        long_frames: u32::try_from(long).unwrap_or(u32::MAX),
    })
}

/// Sample standard deviation (Bessel-corrected, `n - 1`), or `None` below two samples.
///
/// **The one definition of sigma in the client.** Three places compute it — this aggregator, the
/// engine's present-cadence window that drives the adaptive playout controller, and the latency
/// report — and they are compared against shared thresholds: `health.rs`'s
/// `PRESENT_SD_DEGRADED_MS` and `playout.rs`'s `DEGRADED_SD_MS`/`HEALTHY_SD_MS`. Two of them used
/// the population form and one the sample form, so the same stream could sit either side of a
/// threshold depending on which code path measured it, and the divergence would have been visible
/// only as an inconsistent verdict.
///
/// `n - 1` is the right choice here on its own merits: every one of these windows is a *sample* of
/// an ongoing stream, not a complete population, and the thresholds were tuned against the engine's
/// window, which already used it.
pub fn sample_std_dev(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
    Some(variance.sqrt())
}

/// Linear-interpolated percentile over a pre-sorted, non-empty slice.
fn percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (pct / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (rank - lo as f64)
}

/// Accumulates the engine's metric stream and summarizes it on demand.
///
/// Cheap by construction: pushing a sample is a `VecDeque` append, pruning is a front-pop loop, and
/// the only sort happens in [`Self::summarize`], which policy calls once per heartbeat rather than
/// once per frame.
///
/// **Two clock domains, kept apart.** Candidate samples are stamped with the candidate's own
/// monotonic clock, which starts when the engine is configured; the input round trip is observed by
/// policy against its heartbeat clock. They are not comparable, so each side is windowed against
/// the newest observation in its *own* domain and neither is ever subtracted from the other.
#[derive(Debug, Default, Clone)]
pub struct StreamHealthAggregator {
    decode_ms: Series,
    present_scanout_ms: Series,
    present_submit_ms: Series,
    frame_age_ms: Series,
    stale_drops: Series,
    freeze_count: Series,
    cpu_copies: Series,
    audio_depth_ms: Series,
    audio_underruns: Series,
    audio_stalled_ms: Series,
    jitter_target_ms: Series,
    jitter_held_ms: Series,
    packets_lost: Series,
    nack_count: Series,
    glass_to_glass_ms: Series,
    /// Live receive bitrate readings (kbit/s), one per stats poll (NEEDS CORE #3).
    received_bitrate_kbps: Series,
    /// One sample per decoded frame ([`MetricName::FramesDecoded`]).
    frames_decoded: Series,
    /// When the first decoded frame was seen (candidate clock): a rate needs a full second.
    first_decoded_ns: Option<u64>,
    /// One sample per presented frame ([`MetricName::FramesPresented`]).
    frames_presented: Series,
    /// When the first presented frame counter was seen (candidate clock).
    first_presented_ns: Option<u64>,
    /// Candidate-clock series: round trips the engine measured itself over the input channel.
    engine_rtt_ms: Series,
    /// Policy-clock series: round trips observed through `PlayerAction::ObserveRoundTrip`, for
    /// engines that cannot self-measure. Kept in its own ring because it is stamped on a
    /// different clock — see the type docs.
    shell_rtt_ms: Series,
    /// Running totals. A cumulative counter must not vanish when the 10 s window slides past its
    /// last sample -- the stats wire carries totals "since the session began", and a total that
    /// reads absent (or `0`) after a quiet stretch is a wrong total. Kept outside the rings.
    totals: Totals,
    /// First frame is a one-shot fact about the session, not a windowed distribution, so it is
    /// held outside the rings and survives the window sliding past it.
    first_frame: Option<(f64, PresentSeries)>,
    /// Newest candidate-clock timestamp seen, for pruning the candidate series.
    newest_candidate_ns: u64,
    /// Newest policy-clock timestamp seen, for pruning the round-trip series.
    newest_policy_ns: u64,
}

/// Session-long counters and gauges, held outside the windowed rings.
#[derive(Debug, Default, Clone)]
struct Totals {
    packets_lost: Counter,
    freeze_count: Counter,
    /// Total at the moment the 10 s window last moved past it: the floor the windowed freeze
    /// count is measured from.
    freeze_floor: f64,
    frames_dropped: Option<u64>,
    audio_underruns: Counter,
    audio_stalled_ms: Counter,
    clock_offset_ms: Option<f64>,
    clock_offset_uncertainty_ms: Option<f64>,
}

/// A cumulative counter that survives its source restarting.
///
/// The engine's own counters start again at zero when its pipeline restarts (a recovery), while
/// the stats wire carries a total "since the session began". A reading below the previous one is
/// therefore a restart, not noise: the old reading is folded into `base` and the reported total is
/// `base + raw`, so it only ever grows.
#[derive(Debug, Default, Clone, Copy)]
struct Counter {
    base: f64,
    last_raw: Option<f64>,
}

impl Counter {
    /// Fold in one raw reading, returning the running total it implies.
    ///
    /// Assumes readings arrive in order from one source: a lower reading is read as a restart.
    /// A reordered pair (9 then 8 after 10) would be miscounted as a restart and inflate the
    /// total; the engine delivers these gauges in order, which is the limit this relies on.
    fn observe(&mut self, raw: f64) -> f64 {
        if let Some(last) = self.last_raw {
            if raw < last {
                self.base += last;
            }
        }
        self.last_raw = Some(raw);
        self.base + raw
    }

    fn value(&self) -> Option<f64> {
        self.last_raw.map(|raw| self.base + raw)
    }
}

/// Intervals required before any `present_*` cadence key is computed (`control-api.md`: below
/// five every one is omitted rather than computed from a fragment).
pub const MIN_CADENCE_INTERVALS: usize = 5;
/// The manifest's window for the `present_*` keys: one second.
const CADENCE_WINDOW_NS: u64 = 1_000_000_000;
/// Output sample rate the concealed-samples figure is expressed at: the Opus decode rate, which
/// is also the unit the contract defines (`48000` is one second).
const AUDIO_SAMPLE_RATE_HZ: f64 = 48_000.0;

impl StreamHealthAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one drain's worth of candidate metrics in.
    pub fn ingest(&mut self, samples: &[MetricSample]) {
        for sample in samples {
            let at = sample.observed_at_ns;
            self.newest_candidate_ns = self.newest_candidate_ns.max(at);
            let mut value = sample.value;
            if value.is_finite() {
                match sample.name {
                    MetricName::PacketsLost => {
                        self.totals.packets_lost.observe(value);
                    }
                    // The series keeps the restart-adjusted total, so the windowed freeze count
                    // is a difference of like with like.
                    MetricName::FreezeCount => value = self.totals.freeze_count.observe(value),
                    MetricName::AudioUnderruns => {
                        self.totals.audio_underruns.observe(value);
                    }
                    MetricName::AudioStalledMs => {
                        self.totals.audio_stalled_ms.observe(value);
                    }
                    MetricName::StaleFrameDrops => {
                        let add = value.max(0.0) as u64;
                        self.totals.frames_dropped =
                            Some(self.totals.frames_dropped.unwrap_or(0).saturating_add(add));
                    }
                    // A gauge, not a total: the newest estimate replaces the last.
                    MetricName::ClockOffsetMs => self.totals.clock_offset_ms = Some(value),
                    MetricName::ClockOffsetUncertaintyMs => {
                        self.totals.clock_offset_uncertainty_ms = Some(value)
                    }
                    _ => {}
                }
            }
            let series = match sample.name {
                MetricName::DecodeMs => &mut self.decode_ms,
                MetricName::PresentIntervalMs => &mut self.present_scanout_ms,
                MetricName::PresentSubmitIntervalMs => &mut self.present_submit_ms,
                MetricName::FrameAgeMs => &mut self.frame_age_ms,
                MetricName::StaleFrameDrops => &mut self.stale_drops,
                MetricName::FreezeCount => &mut self.freeze_count,
                MetricName::FullFrameCpuCopies => &mut self.cpu_copies,
                MetricName::AudioQueueDepthMs => &mut self.audio_depth_ms,
                MetricName::AudioUnderruns => &mut self.audio_underruns,
                MetricName::AudioStalledMs => &mut self.audio_stalled_ms,
                MetricName::JitterTargetMs => &mut self.jitter_target_ms,
                MetricName::JitterHeldMs => &mut self.jitter_held_ms,
                MetricName::PacketsLost => &mut self.packets_lost,
                MetricName::NackCount => &mut self.nack_count,
                MetricName::GlassToGlassMs => &mut self.glass_to_glass_ms,
                MetricName::ReceivedBitrateKbps => &mut self.received_bitrate_kbps,
                MetricName::FramesDecoded => {
                    self.first_decoded_ns.get_or_insert(at);
                    &mut self.frames_decoded
                }
                MetricName::FramesPresented => {
                    self.first_presented_ns.get_or_insert(at);
                    &mut self.frames_presented
                }
                MetricName::InputRttMs => &mut self.engine_rtt_ms,
                MetricName::FirstFrameMs => {
                    // The source says which clock timed it — see the emitter in the engine's
                    // `on_latency`. Kept, not windowed: it happens once per session.
                    let from = if sample.source == MeasurementSource::PresentationAdapter {
                        PresentSeries::Scanout
                    } else {
                        PresentSeries::SubmitFallback
                    };
                    self.first_frame.get_or_insert((sample.value, from));
                    continue;
                }
                // Measured by lanes this summary does not render: queue residency is already
                // implied by frame age, host CPU/GPU belong to a telemetry adapter, recovery
                // timing is a session event rather than a stream property, and input-to-photon
                // comes from an external probe.
                // Queue-empty counts are a diagnostic for the audio buffer's tightness, not a
                // statement about what the user heard, so they do not feed the health summary.
                // The clock estimate is held whole in `totals`; a window of it means nothing.
                // `VideoPeerHeard` is policy's liveness signal, not a stream property.
                MetricName::ClockOffsetMs
                | MetricName::ClockOffsetUncertaintyMs
                | MetricName::VideoPeerHeard
                | MetricName::AudioQueueUnderruns
                | MetricName::QueueToPresentMs
                | MetricName::RecoveryMs
                | MetricName::CpuPercent
                | MetricName::GpuPercent
                // FEC recovery is evidence about the loss-recovery contract, carried in the run
                // evidence rather than in this summary: the HUD reasons about the *effect* of
                // loss on the picture, and a recovered packet is one that had no effect (#160).
                | MetricName::FecRecovered
                | MetricName::FecUnrecovered
                | MetricName::InputToPhotonMs => continue,
            };
            series.push(at, value);
        }
        self.prune_candidate();
    }

    /// Record one input-channel round trip, stamped on the policy heartbeat clock.
    pub fn record_round_trip(&mut self, round_trip_ms: f64, now_monotonic_ms: u64) {
        let at = now_monotonic_ms.saturating_mul(1_000_000);
        self.newest_policy_ns = self.newest_policy_ns.max(at);
        self.shell_rtt_ms.push(at, round_trip_ms);
        self.shell_rtt_ms.prune(self.newest_policy_ns);
    }

    /// Running totals are per session: a media re-attach within one session keeps them (it does
    /// not call this); a new launch resets them. `control-api.md` says "cumulative for the page
    /// view", for which the session is the native unit.
    /// Drop everything the session no longer describes — a new session must never inherit the
    /// previous one's cadence.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn prune_candidate(&mut self) {
        let newest = self.newest_candidate_ns;
        for series in [
            &mut self.decode_ms,
            &mut self.present_scanout_ms,
            &mut self.present_submit_ms,
            &mut self.frame_age_ms,
            &mut self.stale_drops,
            &mut self.cpu_copies,
            &mut self.audio_depth_ms,
            &mut self.audio_underruns,
            &mut self.audio_stalled_ms,
            &mut self.jitter_target_ms,
            &mut self.jitter_held_ms,
            &mut self.packets_lost,
            &mut self.nack_count,
            &mut self.glass_to_glass_ms,
            &mut self.received_bitrate_kbps,
            &mut self.frames_decoded,
            &mut self.frames_presented,
            &mut self.engine_rtt_ms,
        ] {
            series.prune(newest);
        }
        if let Some(floor) = self.freeze_count.prune_tracking(newest) {
            self.totals.freeze_floor = floor;
        }
    }

    /// Frames decoded over the newest second; see [`StreamHealth::decoded_fps`].
    fn decoded_fps(&self) -> Option<f64> {
        let first = self.first_decoded_ns?;
        let now = self.newest_candidate_ns;
        if self.frames_decoded.is_empty() || now.saturating_sub(first) < CADENCE_WINDOW_NS {
            return None;
        }
        Some(self.frames_decoded.count_in_newest(now, CADENCE_WINDOW_NS) as f64)
    }

    /// Frames presented over the newest second when [`MetricName::FramesPresented`] is emitted.
    /// Returns `None` until a full second has elapsed or when no presented frames were counted in
    /// the newest second (e.g. hidden/occluded presentation while decoding continues), so those
    /// samples are skipped instead of reporting zero.
    fn presented_fps_counted(&self) -> Option<f64> {
        let first = self.first_presented_ns?;
        let now = self.newest_candidate_ns;
        if now.saturating_sub(first) < CADENCE_WINDOW_NS {
            return None;
        }
        let count = self
            .frames_presented
            .count_in_newest(now, CADENCE_WINDOW_NS);
        if count == 0 {
            return None;
        }
        Some(count as f64)
    }

    /// Reduce the window to a summary.
    ///
    /// `frame_budget_ms` is the per-frame budget the health classifier compares decode time
    /// against (1000/fps for the negotiated stream); `None` makes it fall back to an absolute
    /// ceiling.
    pub fn summarize(&self, frame_budget_ms: Option<f64>) -> StreamHealth {
        // Scanout is the honest series; the submit fallback is used only when nothing has reached
        // a panel, and is labelled so nobody reads it as a time-to-glass.
        let (present, present_source) = if !self.present_scanout_ms.is_empty() {
            (&self.present_scanout_ms, Some(PresentSeries::Scanout))
        } else if !self.present_submit_ms.is_empty() {
            (&self.present_submit_ms, Some(PresentSeries::SubmitFallback))
        } else {
            (&self.present_scanout_ms, None)
        };

        // The engine's own measurement wins: it is the transport's round trip, without the
        // shell's dispatch latency folded in. The shell's is the fallback for engines that cannot
        // self-measure, and the label says which was used.
        let rtt = self
            .engine_rtt_ms
            .percentiles()
            .map(|p| (p.p50, RttSource::Engine))
            .or_else(|| {
                self.shell_rtt_ms
                    .percentiles()
                    .map(|p| (p.p50, RttSource::Shell))
            });

        let present_interval_ms = present.percentiles();
        let present_sigma_ms = present.sigma();
        // Keep `present_fps` (and therefore device certifications) strictly on the interval-based
        // median (`1000 / present_interval_ms.p50`). Use the counted presented rate only for the
        // presented/decoded ratio and the end summary's presented p50/p95.
        let present_fps = present_interval_ms
            .and_then(|p| (p.p50 > 0.0 && p.p50.is_finite()).then(|| 1000.0 / p.p50));
        let decoded_fps = self.decoded_fps();
        let presented_counted_mode = self.first_presented_ns.is_some();
        let presented_fps_counted = self.presented_fps_counted();
        let ratio_presented_fps = if presented_counted_mode {
            presented_fps_counted
        } else {
            present_fps
        };
        let presented_decoded_ratio = match (ratio_presented_fps, decoded_fps) {
            (Some(presented), Some(decoded)) if decoded > 0.0 => Some(presented / decoded),
            _ => None,
        };
        let decode_ms = self.decode_ms.percentiles();
        let freeze_count = self.totals.freeze_count.value().map(|value| value as u32);
        // Freezes that happened inside the window: what the classifier may act on.
        let freeze_count_window = self.freeze_count.latest().map_or(0, |latest| {
            (latest - self.totals.freeze_floor).max(0.0) as u32
        });
        let cadence =
            cadence_keys(&present.values_in_newest(self.newest_candidate_ns, CADENCE_WINDOW_NS));
        let audio_pair = self
            .totals
            .audio_underruns
            .value()
            .zip(self.totals.audio_stalled_ms.value());

        let health = if decode_ms.is_some() || present_interval_ms.is_some() {
            Some(classify(&HealthInputs {
                decode_ms: decode_ms.map(|p| p.p50),
                present_sd_ms: present_sigma_ms,
                present_p95_ms: present_interval_ms.map(|p| p.p95),
                freeze_count: freeze_count_window,
                // Only a shell knows these two; see the field docs on `StreamHealth::health`.
                is_hidden: false,
                profile_frame_budget_ms: frame_budget_ms,
                decode_failed: false,
            }))
        } else {
            None
        };

        StreamHealth {
            glass_to_glass_ms: self.glass_to_glass_ms.percentiles(),
            jitter_target_ms: self.jitter_target_ms.latest(),
            jitter_held_ms: self.jitter_held_ms.latest(),
            packets_lost: self.totals.packets_lost.value().map(|value| value as i64),
            nack_count: self.nack_count.latest().map(|value| value as u64),
            decode_ms,
            first_frame_ms: self.first_frame.map(|(value, _)| value),
            first_frame_source: self.first_frame.map(|(_, source)| source),
            present_interval_ms,
            present_sigma_ms,
            present_source,
            frame_age_p95_ms: self.frame_age_ms.percentiles().map(|p| p.p95),
            present_fps,
            decoded_fps,
            presented_decoded_ratio,
            presented_fps_counted,
            presented_counted_mode,
            bitrate_kbps: self.received_bitrate_kbps.percentiles(),
            bitrate_now_kbps: self.received_bitrate_kbps.latest(),
            // A delta counter: each sample is an increment, so the window's total is their sum.
            stale_drops: self.stale_drops.sum().max(0.0) as u64,
            frames_dropped_total: self.totals.frames_dropped,
            freeze_count,
            freeze_count_window,
            cadence,
            cpu_copies_per_frame: self.cpu_copies.mean(),
            audio_queue_depth_p50_ms: self.audio_depth_ms.percentiles().map(|p| p.p50),
            audio_underruns: self
                .totals
                .audio_underruns
                .value()
                .map(|value| value as u64),
            audio_stalled_ms: self.totals.audio_stalled_ms.value(),
            // A pair or nothing: one without the other would mislead a reader of either.
            audio_concealed_samples: audio_pair
                .map(|(_, ms)| (ms * AUDIO_SAMPLE_RATE_HZ / 1000.0).round() as i64),
            audio_concealment_events: audio_pair.map(|(events, _)| events as i64),
            clock_offset_ms: self.totals.clock_offset_ms,
            clock_offset_uncertainty_ms: self.totals.clock_offset_uncertainty_ms,
            input_rtt_p50_ms: rtt.map(|(p50, _)| p50),
            input_rtt_source: rtt.map(|(_, source)| source),
            health,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn sample(name: MetricName, at_ms: u64, value: f64) -> MetricSample {
        MetricSample {
            name,
            source: MeasurementSource::PresentationAdapter,
            observed_at_ns: at_ms * MS,
            value,
        }
    }

    fn sourced(
        name: MetricName,
        source: MeasurementSource,
        at_ms: u64,
        value: f64,
    ) -> MetricSample {
        MetricSample {
            name,
            source,
            observed_at_ns: at_ms * MS,
            value,
        }
    }

    #[test]
    fn non_finite_samples_are_refused() {
        // A NaN has no ordering, so it would land at an arbitrary position in the percentile sort
        // and quietly corrupt p50/p95; a single infinity poisons every mean and sigma the window
        // produces until it ages out. Either way the HUD would show a plausible wrong number
        // rather than an obviously broken one.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::DecodeMs, 1, 4.0),
            sample(MetricName::DecodeMs, 2, f64::NAN),
            sample(MetricName::DecodeMs, 3, f64::INFINITY),
            sample(MetricName::DecodeMs, 4, f64::NEG_INFINITY),
            sample(MetricName::DecodeMs, 5, 6.0),
        ]);

        let decode = agg.summarize(None).decode_ms.expect("decode measured");
        assert_eq!(decode.samples, 2, "only the finite samples are kept");
        assert!((decode.p50 - 5.0).abs() < 1e-9, "p50 was {}", decode.p50);
        assert!(decode.p95.is_finite());
    }

    #[test]
    fn a_series_of_only_non_finite_samples_reports_nothing_measured() {
        // Never "0 ms": the stream was not measured, it was mis-measured.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::PresentIntervalMs, 1, f64::NAN),
            sample(MetricName::PresentIntervalMs, 2, f64::INFINITY),
        ]);
        let health = agg.summarize(None);
        assert!(health.present_interval_ms.is_none());
        assert!(health.present_source.is_none());
        assert!(health.is_empty());
    }

    #[test]
    fn sigma_is_the_sample_standard_deviation_everywhere() {
        // {2,4,4,4,5,5,7,9}: population sd is 2.0, sample sd is sqrt(32/7) ~= 2.138. The client
        // compares sigma against shared thresholds (`health.rs` PRESENT_SD_DEGRADED_MS,
        // `playout.rs` DEGRADED_SD_MS), so one definition has to win — and the engine's window,
        // which the thresholds were tuned against, already used the sample form.
        let values = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        let sigma = sample_std_dev(&values).expect("eight samples");
        assert!(
            (sigma - (32.0_f64 / 7.0).sqrt()).abs() < 1e-9,
            "sigma was {sigma}"
        );

        assert_eq!(sample_std_dev(&[]), None);
        assert_eq!(sample_std_dev(&[5.0]), None, "one sample has no spread");

        // And the aggregator reports exactly that number, not its own variant.
        let mut agg = StreamHealthAggregator::new();
        for (i, value) in values.iter().enumerate() {
            agg.ingest(&[sample(MetricName::PresentIntervalMs, i as u64, *value)]);
        }
        let reported = agg.summarize(None).present_sigma_ms.expect("sigma");
        assert!((reported - sigma).abs() < 1e-9, "reported {reported}");
    }

    #[test]
    fn the_cap_holds_a_full_window_of_the_fastest_stream() {
        // The window, not the cap, must be what bounds a per-frame series: a 10 s window at
        // 120 fps is 1200 samples, and the old 1024 truncated it without saying so.
        assert!(
            SERIES_CAPACITY >= (WINDOW_MS as usize / 1000) * 120,
            "capacity {SERIES_CAPACITY} cannot hold a {WINDOW_MS} ms window at 120 fps"
        );
    }

    #[test]
    fn an_empty_stream_summarizes_to_nothing_measured() {
        // Every field absent, and `is_empty` true — a shell renders "waiting", not a wall of
        // zeros that would read as a perfectly smooth stream.
        let health = StreamHealthAggregator::new().summarize(None);
        assert!(health.is_empty());
        assert!(health.present_interval_ms.is_none());
        assert!(health.present_source.is_none());
        assert!(health.decode_ms.is_none());
        assert!(health.glass_to_glass_ms.is_none());
        assert!(health.jitter_held_ms.is_none());
        assert!(health.health.is_none());
        assert_eq!(health.stale_drops, 0);
    }

    #[test]
    fn distributions_report_percentiles_and_sample_counts() {
        let mut agg = StreamHealthAggregator::new();
        let samples: Vec<_> = (0..=100)
            .map(|i| sample(MetricName::DecodeMs, i, i as f64))
            .collect();
        agg.ingest(&samples);

        let decode = agg.summarize(None).decode_ms.expect("decode measured");
        assert_eq!(decode.samples, 101);
        assert!((decode.p50 - 50.0).abs() < 1e-9, "p50 was {}", decode.p50);
        assert!((decode.p95 - 95.0).abs() < 1e-9, "p95 was {}", decode.p95);
    }

    #[test]
    fn scanout_wins_over_the_submit_fallback_and_says_so() {
        // Both series present: the on-screen one is the honest cadence, and the label has to say
        // which was used — a submit interval read as a presentation interval would make a
        // displayless run look perfect.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::PresentSubmitIntervalMs, 1, 8.0),
            sample(MetricName::PresentSubmitIntervalMs, 2, 8.0),
            sample(MetricName::PresentIntervalMs, 3, 16.0),
            sample(MetricName::PresentIntervalMs, 4, 17.0),
        ]);

        let health = agg.summarize(None);
        assert_eq!(health.present_source, Some(PresentSeries::Scanout));
        let present = health.present_interval_ms.expect("present measured");
        assert!(present.p50 >= 16.0, "scanout series must be the one used");
    }

    #[test]
    fn a_displayless_run_falls_back_to_submit_and_is_labelled() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::PresentSubmitIntervalMs, 1, 8.0),
            sample(MetricName::PresentSubmitIntervalMs, 2, 9.0),
        ]);

        let health = agg.summarize(None);
        assert_eq!(
            health.present_source,
            Some(PresentSeries::SubmitFallback),
            "a submit-only run must be reported as submit-fallback, never as scanout"
        );
        assert_eq!(
            health.present_source.map(PresentSeries::label),
            Some("submit-fallback")
        );
        assert!(health.present_interval_ms.is_some());
    }

    #[test]
    fn the_window_forgets_old_samples() {
        let mut agg = StreamHealthAggregator::new();
        // A stretch of terrible cadence, then a full window of good cadence after it.
        for i in 0..20 {
            agg.ingest(&[sample(MetricName::PresentIntervalMs, i, 200.0)]);
        }
        for i in 0..20 {
            let at = WINDOW_MS + 1 + i;
            agg.ingest(&[sample(MetricName::PresentIntervalMs, at, 16.0)]);
        }

        let present = agg
            .summarize(None)
            .present_interval_ms
            .expect("present measured");
        assert_eq!(
            present.samples, 20,
            "samples older than the window must be gone, not merely outvoted"
        );
        assert!(
            (present.p95 - 16.0).abs() < 1e-9,
            "the stale spike must not survive in the tail: p95 was {}",
            present.p95
        );
    }

    #[test]
    fn gauges_take_the_newest_value_and_deltas_are_summed() {
        // Reducing every series the same way would be wrong in both directions: summing a
        // cumulative counter multiplies it by the tick count, and taking the newest of a delta
        // counter throws away everything but the last increment.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sourced(
                MetricName::PacketsLost,
                MeasurementSource::CandidateInternal,
                1,
                4.0,
            ),
            sourced(
                MetricName::PacketsLost,
                MeasurementSource::CandidateInternal,
                2,
                9.0,
            ),
            sourced(
                MetricName::NackCount,
                MeasurementSource::CandidateInternal,
                2,
                3.0,
            ),
            sourced(
                MetricName::AudioUnderruns,
                MeasurementSource::AudioAdapter,
                2,
                2.0,
            ),
            sample(MetricName::StaleFrameDrops, 1, 2.0),
            sample(MetricName::StaleFrameDrops, 2, 1.0),
            sample(MetricName::StaleFrameDrops, 3, 3.0),
        ]);

        let health = agg.summarize(None);
        assert_eq!(
            health.packets_lost,
            Some(9),
            "a cumulative gauge takes the newest"
        );
        assert_eq!(health.nack_count, Some(3));
        assert_eq!(health.audio_underruns, Some(2));
        assert_eq!(
            health.stale_drops, 6,
            "delta counters sum across the window"
        );
    }

    #[test]
    fn a_jitter_buffer_with_no_held_depth_reports_absent_not_zero() {
        // The buffer has a target but has not emitted a packet. Zero would read as a collapsed
        // buffer; absent reads as unknown, which is what it is.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sourced(
            MetricName::JitterTargetMs,
            MeasurementSource::CandidateInternal,
            1,
            100.0,
        )]);

        let health = agg.summarize(None);
        assert_eq!(health.jitter_target_ms, Some(100.0));
        assert_eq!(health.jitter_held_ms, None);
    }

    #[test]
    fn present_fps_is_derived_from_the_median_present_interval() {
        let mut agg = StreamHealthAggregator::new();
        // A steady 16.667 ms cadence is 60 fps.
        for i in 0..10 {
            agg.ingest(&[sample(
                MetricName::PresentIntervalMs,
                i,
                16.666_666_666_666_668,
            )]);
        }
        let fps = agg.summarize(None).present_fps.expect("fps derived");
        assert!((fps - 60.0).abs() < 1e-6, "fps was {fps}");
    }

    #[test]
    fn decoded_fps_counts_the_frames_decoded_in_the_newest_second() {
        // A 120 fps stream decoded for two seconds, presented at 60 Hz: the decoded rate is the
        // stream's, the presented rate the panel's.
        let mut agg = StreamHealthAggregator::new();
        for i in 0..240u64 {
            agg.ingest(&[sample(
                MetricName::FramesDecoded,
                1_000 + i * 1_000 / 120,
                1.0,
            )]);
        }
        for i in 0..120u64 {
            agg.ingest(&[sample(
                MetricName::PresentIntervalMs,
                1_000 + i * 1_000 / 60,
                16.7,
            )]);
        }
        let health = agg.summarize(None);
        assert_eq!(health.decoded_fps, Some(120.0));
        assert!((health.present_fps.expect("presented") - 59.9).abs() < 0.1);
    }

    #[test]
    fn decoded_fps_falls_to_zero_when_the_decoder_stops() {
        let mut agg = StreamHealthAggregator::new();
        for i in 0..90u64 {
            agg.ingest(&[sample(
                MetricName::FramesDecoded,
                1_000 + i * 1_000 / 60,
                1.0,
            )]);
        }
        // Another series moves the clock two seconds on; the decoder said nothing since.
        agg.ingest(&[sample(MetricName::FrameAgeMs, 4_500, 9.0)]);
        assert_eq!(agg.summarize(None).decoded_fps, Some(0.0));
        // Past the whole window with nothing: the counter stopped, which is not 0 fps.
        agg.ingest(&[sample(MetricName::FrameAgeMs, 20_000, 9.0)]);
        assert_eq!(agg.summarize(None).decoded_fps, None);
        assert_eq!(
            StreamHealthAggregator::new().summarize(None).decoded_fps,
            None
        );
    }

    #[test]
    fn decoded_fps_waits_for_a_full_second() {
        let mut agg = StreamHealthAggregator::new();
        for i in 0..30u64 {
            agg.ingest(&[sample(
                MetricName::FramesDecoded,
                1_000 + i * 1_000 / 60,
                1.0,
            )]);
        }
        assert_eq!(
            agg.summarize(None).decoded_fps,
            None,
            "half a second is not a rate"
        );
        // DecodeMs alone (a path that times decodes but counts nothing) gives no rate.
        let mut timed = StreamHealthAggregator::new();
        for i in 0..120u64 {
            timed.ingest(&[sample(MetricName::DecodeMs, 1_000 + i * 1_000 / 60, 2.0)]);
        }
        assert_eq!(timed.summarize(None).decoded_fps, None);
    }

    #[test]
    fn bitrate_now_is_the_newest_reading() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::ReceivedBitrateKbps, 1, 8_000.0),
            sample(MetricName::ReceivedBitrateKbps, 2, 12_000.0),
        ]);
        assert_eq!(agg.summarize(None).bitrate_now_kbps, Some(12_000.0));
    }

    #[test]
    fn present_fps_is_absent_when_nothing_was_presented() {
        let health = StreamHealthAggregator::new().summarize(None);
        assert!(health.present_interval_ms.is_none());
        assert!(health.present_fps.is_none());
    }

    #[test]
    fn received_bitrate_reports_percentiles_like_other_distributions() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            sample(MetricName::ReceivedBitrateKbps, 1, 8_000.0),
            sample(MetricName::ReceivedBitrateKbps, 2, 12_000.0),
        ]);
        let bitrate = agg.summarize(None).bitrate_kbps.expect("bitrate measured");
        assert!(
            (bitrate.p50 - 10_000.0).abs() < 1e-9,
            "p50 was {}",
            bitrate.p50
        );
    }

    #[test]
    fn received_bitrate_is_absent_until_a_byte_delta_has_been_reported() {
        let health = StreamHealthAggregator::new().summarize(None);
        assert!(health.bitrate_kbps.is_none());
    }

    #[test]
    fn glass_to_glass_is_absent_when_the_extension_was_never_negotiated() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sample(MetricName::DecodeMs, 1, 5.0)]);
        assert!(
            agg.summarize(None).glass_to_glass_ms.is_none(),
            "a sender that never stamped abs-capture-time yields no g2g, not a zero"
        );

        agg.ingest(&[
            sample(MetricName::GlassToGlassMs, 2, 40.0),
            sample(MetricName::GlassToGlassMs, 3, 60.0),
        ]);
        let g2g = agg.summarize(None).glass_to_glass_ms.expect("g2g measured");
        assert!((g2g.p50 - 50.0).abs() < 1e-9, "p50 was {}", g2g.p50);
    }

    #[test]
    fn first_frame_carries_the_clock_that_timed_it() {
        // A submit-timed first frame is not a time-to-glass, and the summary has to keep them
        // distinguishable.
        let mut scanout = StreamHealthAggregator::new();
        scanout.ingest(&[sourced(
            MetricName::FirstFrameMs,
            MeasurementSource::PresentationAdapter,
            5,
            820.0,
        )]);
        let health = scanout.summarize(None);
        assert_eq!(health.first_frame_ms, Some(820.0));
        assert_eq!(health.first_frame_source, Some(PresentSeries::Scanout));

        let mut submit = StreamHealthAggregator::new();
        submit.ingest(&[sourced(
            MetricName::FirstFrameMs,
            MeasurementSource::CandidateInternal,
            5,
            790.0,
        )]);
        assert_eq!(
            submit.summarize(None).first_frame_source,
            Some(PresentSeries::SubmitFallback)
        );
    }

    #[test]
    fn first_frame_survives_the_window_sliding_past_it() {
        // It is a fact about the session, not a property of the last ten seconds.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sourced(
            MetricName::FirstFrameMs,
            MeasurementSource::PresentationAdapter,
            1,
            900.0,
        )]);
        agg.ingest(&[sample(MetricName::PresentIntervalMs, WINDOW_MS * 5, 16.0)]);
        assert_eq!(agg.summarize(None).first_frame_ms, Some(900.0));
    }

    #[test]
    fn the_native_path_reports_zero_copies_per_frame() {
        let mut agg = StreamHealthAggregator::new();
        for i in 0..10 {
            agg.ingest(&[sample(MetricName::FullFrameCpuCopies, i, 0.0)]);
        }
        assert_eq!(agg.summarize(None).cpu_copies_per_frame, Some(0.0));

        // The software fallback costs two passes per plane, and the mean must show it rather than
        // rounding a mixed run down to "zero-copy".
        let mut mixed = StreamHealthAggregator::new();
        mixed.ingest(&[
            sample(MetricName::FullFrameCpuCopies, 1, 0.0),
            sample(MetricName::FullFrameCpuCopies, 2, 4.0),
        ]);
        assert_eq!(mixed.summarize(None).cpu_copies_per_frame, Some(2.0));
    }

    #[test]
    fn round_trips_are_windowed_on_the_policy_clock() {
        // The candidate clock and the heartbeat clock are different origins; mixing them would
        // put every round trip outside the candidate window (or inside it forever).
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sample(MetricName::DecodeMs, 900_000, 5.0)]);
        agg.record_round_trip(12.0, 1);
        agg.record_round_trip(14.0, 2);

        let health = agg.summarize(None);
        assert_eq!(health.input_rtt_p50_ms, Some(13.0));
        assert_eq!(health.input_rtt_source, Some(RttSource::Shell));
        assert!(
            health.decode_ms.is_some(),
            "the candidate series is untouched"
        );

        // A round trip older than the window drops out on its own clock.
        agg.record_round_trip(40.0, WINDOW_MS + 10);
        assert_eq!(agg.summarize(None).input_rtt_p50_ms, Some(40.0));
    }

    #[test]
    fn an_engine_measured_round_trip_wins_over_a_shell_measured_one() {
        // They are not the same quantity: the shell's figure also contains however long the shell
        // took to notice the reply and dispatch, so it reads high for reasons that have nothing to
        // do with the network. When the engine can measure its own, that is the number to show —
        // and the label says which one it is.
        let mut agg = StreamHealthAggregator::new();
        agg.record_round_trip(40.0, 1);
        agg.ingest(&[
            sourced(
                MetricName::InputRttMs,
                MeasurementSource::CandidateInternal,
                1,
                12.0,
            ),
            sourced(
                MetricName::InputRttMs,
                MeasurementSource::CandidateInternal,
                2,
                14.0,
            ),
        ]);

        let health = agg.summarize(None);
        assert_eq!(health.input_rtt_p50_ms, Some(13.0));
        assert_eq!(health.input_rtt_source, Some(RttSource::Engine));
        assert_eq!(
            health.input_rtt_source.map(RttSource::label),
            Some("engine")
        );
    }

    #[test]
    fn a_shell_round_trip_is_the_fallback_not_the_default() {
        // An engine that cannot self-measure still gets an Input row, labelled honestly.
        let mut agg = StreamHealthAggregator::new();
        agg.record_round_trip(22.0, 1);
        let health = agg.summarize(None);
        assert_eq!(health.input_rtt_p50_ms, Some(22.0));
        assert_eq!(health.input_rtt_source, Some(RttSource::Shell));

        // And with neither, the row is absent rather than zero.
        let empty = StreamHealthAggregator::new().summarize(None);
        assert!(empty.input_rtt_p50_ms.is_none());
        assert!(empty.input_rtt_source.is_none());
    }

    #[test]
    fn health_is_classified_from_the_windowed_figures() {
        // Smooth: a 60 fps budget, decode well inside it, steady presentation.
        let mut smooth = StreamHealthAggregator::new();
        for i in 0..30 {
            smooth.ingest(&[
                sample(MetricName::DecodeMs, i, 3.0),
                sample(MetricName::PresentIntervalMs, i, 16.6),
            ]);
        }
        assert_eq!(
            smooth.summarize(Some(16.6)).health_class(),
            Some(ClientHealth::Smooth)
        );

        // Decode saturating the frame budget is a decode problem, not a presentation one.
        let mut slow_decode = StreamHealthAggregator::new();
        for i in 0..30 {
            slow_decode.ingest(&[
                sample(MetricName::DecodeMs, i, 15.0),
                sample(MetricName::PresentIntervalMs, i, 16.6),
            ]);
        }
        assert_eq!(
            slow_decode.summarize(Some(16.6)).health_class(),
            Some(ClientHealth::DecodeDegrading)
        );

        // Wild present intervals with a healthy decode time indict presentation.
        let mut judder = StreamHealthAggregator::new();
        for i in 0..30 {
            let interval = if i % 2 == 0 { 4.0 } else { 90.0 };
            judder.ingest(&[
                sample(MetricName::DecodeMs, i, 3.0),
                sample(MetricName::PresentIntervalMs, i, interval),
            ]);
        }
        assert_eq!(
            judder.summarize(Some(16.6)).health_class(),
            Some(ClientHealth::PresentationDegrading)
        );
    }

    #[test]
    fn classification_waits_for_something_to_classify() {
        // Audio-only samples say nothing about decode or presentation; reporting `smooth` off the
        // back of them would be an unearned all-clear.
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sourced(
            MetricName::AudioQueueDepthMs,
            MeasurementSource::AudioAdapter,
            1,
            40.0,
        )]);
        assert!(agg.summarize(Some(16.6)).health.is_none());
        assert_eq!(agg.summarize(None).audio_queue_depth_p50_ms, Some(40.0));
    }

    #[test]
    fn a_reset_does_not_leak_the_previous_session() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sample(MetricName::DecodeMs, 1, 99.0)]);
        agg.record_round_trip(50.0, 1);
        agg.reset();

        let health = agg.summarize(None);
        assert!(health.is_empty(), "a new session must start from nothing");
        assert!(health.input_rtt_p50_ms.is_none());
    }

    #[test]
    fn series_stay_bounded_under_a_runaway_producer() {
        let mut agg = StreamHealthAggregator::new();
        // Every sample carries the same timestamp, so the window can never evict any of them; the
        // ring cap is the only thing standing between this and unbounded growth.
        for _ in 0..(SERIES_CAPACITY * 3) {
            agg.ingest(&[sample(MetricName::PresentIntervalMs, 1, 16.0)]);
        }
        let present = agg
            .summarize(None)
            .present_interval_ms
            .expect("present measured");
        assert_eq!(present.samples as usize, SERIES_CAPACITY);
    }

    // --- ACC-45: running totals, cadence keys, concealment, clock offset ---------------------

    fn cumulative(name: MetricName, at_ms: u64, value: f64) -> MetricSample {
        sourced(name, MeasurementSource::CandidateInternal, at_ms, value)
    }

    #[test]
    fn running_totals_survive_the_window_sliding_past_their_last_sample() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            cumulative(MetricName::PacketsLost, 10, 7.0),
            cumulative(MetricName::FreezeCount, 10, 2.0),
            sample(MetricName::StaleFrameDrops, 10, 1.0),
            sample(MetricName::StaleFrameDrops, 11, 1.0),
            sample(MetricName::StaleFrameDrops, 12, 1.0),
        ]);
        // A long quiet stretch: only an unrelated series moves the clock on.
        agg.ingest(&[sample(MetricName::DecodeMs, WINDOW_MS * 3, 4.0)]);

        let health = agg.summarize(None);
        assert_eq!(
            health.packets_lost,
            Some(7),
            "a total never goes back to absent"
        );
        assert_eq!(health.freeze_count, Some(2));
        assert_eq!(health.frames_dropped_total, Some(3));
        assert_eq!(health.stale_drops, 0, "the windowed figure still forgets");
    }

    #[test]
    fn a_pipeline_restart_continues_the_total_instead_of_hiding_behind_the_old_peak() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            cumulative(MetricName::PacketsLost, 10, 9.0),
            cumulative(MetricName::AudioUnderruns, 10, 3.0),
            cumulative(MetricName::AudioStalledMs, 10, 100.0),
        ]);
        // The engine restarted: its counters begin again at zero and climb to 2, 1, 50.
        agg.ingest(&[
            cumulative(MetricName::PacketsLost, 20, 2.0),
            cumulative(MetricName::AudioUnderruns, 20, 1.0),
            cumulative(MetricName::AudioStalledMs, 20, 50.0),
        ]);
        let health = agg.summarize(None);
        assert_eq!(health.packets_lost, Some(11));
        assert_eq!(health.audio_underruns, Some(4));
        assert_eq!(health.audio_stalled_ms, Some(150.0));
        // And it keeps growing from there.
        agg.ingest(&[cumulative(MetricName::PacketsLost, 30, 5.0)]);
        assert_eq!(agg.summarize(None).packets_lost, Some(14));
    }

    #[test]
    fn a_lower_reading_is_a_restart_so_the_counter_assumes_in_order_delivery() {
        let mut counter = Counter::default();
        assert_eq!(counter.observe(9.0), 9.0);
        // Documented limit: out-of-order delivery is indistinguishable from a restart.
        assert_eq!(counter.observe(8.0), 17.0);
        assert_eq!(counter.value(), Some(17.0));
    }

    #[test]
    fn a_stopped_presenter_does_not_keep_posting_a_stale_cadence() {
        let mut agg = StreamHealthAggregator::new();
        feed_intervals(&mut agg, &[16.0, 16.0, 16.0, 16.0, 16.0, 16.0]);
        assert!(agg.summarize(None).cadence.is_some());
        // Presentation stops; decode carries on for three more seconds.
        agg.ingest(&[sample(MetricName::DecodeMs, 3_000, 2.0)]);
        assert_eq!(agg.summarize(None).cadence, None);
    }

    #[test]
    fn no_drops_seen_means_no_total_not_zero() {
        let health = StreamHealthAggregator::new().summarize(None);
        assert_eq!(health.frames_dropped_total, None);
        assert_eq!(health.audio_concealment_events, None);
        assert_eq!(health.audio_concealed_samples, None);
    }

    fn feed_intervals(agg: &mut StreamHealthAggregator, intervals: &[f64]) {
        for (i, interval) in intervals.iter().enumerate() {
            agg.ingest(&[sample(
                MetricName::PresentIntervalMs,
                i as u64 + 1,
                *interval,
            )]);
        }
    }

    #[test]
    fn cadence_keys_describe_the_distribution() {
        let mut agg = StreamHealthAggregator::new();
        // Median 10 ms. 20 ms is exactly 2x (inside +/-20% of 2x: the vsync beat), 26 ms is
        // above 2.5x the median (a long frame), 14 ms is neither.
        feed_intervals(
            &mut agg,
            &[10.0, 10.0, 10.0, 10.0, 10.0, 20.0, 26.0, 14.0, 10.0],
        );
        let cadence = agg.summarize(None).cadence.expect("nine intervals");
        assert_eq!(cadence.n, 9);
        assert_eq!(cadence.median_ms, 10.0);
        assert_eq!(cadence.fps_median, 100.0);
        assert_eq!(cadence.max_ms, 26.0);
        assert_eq!(cadence.long_frames, 1);
        assert!((cadence.beat_fraction - 1.0 / 9.0).abs() < 1e-9);
        assert!(cadence.sigma_ms.is_some());
    }

    #[test]
    fn below_five_intervals_no_cadence_key_is_computed_from_a_fragment() {
        let mut agg = StreamHealthAggregator::new();
        feed_intervals(&mut agg, &[16.0, 16.0, 16.0, 16.0]);
        assert_eq!(agg.summarize(None).cadence, None);
    }

    #[test]
    fn cadence_is_the_newest_second_not_the_whole_ten_second_window() {
        let mut agg = StreamHealthAggregator::new();
        // Four seconds of 100 ms intervals, then a second of 10 ms ones.
        for i in 0..40 {
            agg.ingest(&[sample(MetricName::PresentIntervalMs, i * 100, 100.0)]);
        }
        for i in 0..11 {
            agg.ingest(&[sample(MetricName::PresentIntervalMs, 4_000 + i * 90, 10.0)]);
        }
        let cadence = agg.summarize(None).cadence.expect("a full second");
        assert_eq!(cadence.median_ms, 10.0, "the slow past must not leak in");
        assert!(
            cadence.n <= 12,
            "n counts the last second only, got {}",
            cadence.n
        );
    }

    #[test]
    fn audio_concealment_is_a_pair_derived_from_the_sinks_dropouts() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[sourced(
            MetricName::AudioUnderruns,
            MeasurementSource::AudioAdapter,
            5,
            3.0,
        )]);
        let health = agg.summarize(None);
        assert_eq!(
            health.audio_concealment_events, None,
            "one half alone is not posted"
        );
        assert_eq!(health.audio_concealed_samples, None);

        agg.ingest(&[sourced(
            MetricName::AudioStalledMs,
            MeasurementSource::AudioAdapter,
            5,
            250.0,
        )]);
        let health = agg.summarize(None);
        assert_eq!(health.audio_concealment_events, Some(3));
        // 250 ms at 48 kHz.
        assert_eq!(health.audio_concealed_samples, Some(12_000));
    }

    #[test]
    fn clock_offset_is_the_newest_pair_and_outlives_the_window() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            cumulative(MetricName::ClockOffsetMs, 5, -3.2),
            cumulative(MetricName::ClockOffsetUncertaintyMs, 5, 1.8),
        ]);
        agg.ingest(&[sample(MetricName::DecodeMs, WINDOW_MS * 3, 4.0)]);
        let health = agg.summarize(None);
        assert_eq!(health.clock_offset_ms, Some(-3.2));
        assert_eq!(health.clock_offset_uncertainty_ms, Some(1.8));
    }

    #[test]
    fn a_reset_forgets_totals_and_the_clock() {
        let mut agg = StreamHealthAggregator::new();
        agg.ingest(&[
            cumulative(MetricName::PacketsLost, 1, 4.0),
            cumulative(MetricName::ClockOffsetMs, 1, 2.0),
        ]);
        agg.reset();
        assert!(agg.summarize(None).is_empty());
    }

    #[test]
    fn two_early_freezes_do_not_pin_the_health_class_for_the_rest_of_the_session() {
        let mut agg = StreamHealthAggregator::new();
        // Two freezes in the first second, with an otherwise good decode.
        agg.ingest(&[
            cumulative(MetricName::FreezeCount, 100, 1.0),
            cumulative(MetricName::FreezeCount, 600, 2.0),
            sample(MetricName::DecodeMs, 700, 2.0),
        ]);
        let early = agg.summarize(Some(16.6));
        assert_eq!(early.freeze_count_window, 2);
        assert_eq!(
            early.health_class(),
            Some(ClientHealth::PresentationDegrading),
            "two freezes right now are degraded"
        );

        // Healthy for longer than the window; the gauge keeps being reported at its total of 2.
        for second in 1..=(WINDOW_MS / 1_000 + 3) {
            let at = 700 + second * 1_000;
            agg.ingest(&[
                cumulative(MetricName::FreezeCount, at, 2.0),
                sample(MetricName::DecodeMs, at, 2.0),
            ]);
        }
        let later = agg.summarize(Some(16.6));
        assert_eq!(later.freeze_count, Some(2), "the wire total stays");
        assert_eq!(later.freeze_count_window, 0, "but nothing froze recently");
        assert_eq!(later.health_class(), Some(ClientHealth::Smooth));
    }

    #[test]
    fn presented_decoded_ratio_works_for_both_counted_frames_and_native_intervals() {
        // Browser path: 50 FramesPresented against 100 FramesDecoded over 2 s -> 25 / 50 = 0.5.
        let mut browser = StreamHealthAggregator::new();
        for i in 0..100u64 {
            let at_ms = 1_000 + i * 20;
            browser.ingest(&[sample(MetricName::FramesDecoded, at_ms, 1.0)]);
            if i % 2 == 0 {
                browser.ingest(&[sample(MetricName::FramesPresented, at_ms, 1.0)]);
            }
        }
        let b = browser.summarize(None);
        assert_eq!(b.decoded_fps, Some(50.0));
        assert_eq!(b.present_fps, None, "present_fps stays interval-based");
        assert_eq!(b.presented_fps_counted, Some(25.0));
        assert_eq!(b.summary_presented_fps(), Some(25.0));
        assert_eq!(b.presented_decoded_ratio, Some(0.5));

        // Native path: PresentIntervalMs (60 fps) against FramesDecoded (120 fps) -> 0.5.
        let mut native = StreamHealthAggregator::new();
        for i in 0..240u64 {
            let at_ms = 1_000 + (i * 1_000) / 120;
            native.ingest(&[sample(MetricName::FramesDecoded, at_ms, 1.0)]);
            if i % 2 == 0 {
                native.ingest(&[sample(MetricName::PresentIntervalMs, at_ms, 1000.0 / 60.0)]);
            }
        }
        let n = native.summarize(None);
        assert_eq!(n.decoded_fps, Some(120.0));
        let ratio = n
            .presented_decoded_ratio
            .expect("native presented/decoded ratio");
        assert!((ratio - 0.5).abs() < 0.02, "expected ~0.5, got {ratio}");
    }

    #[test]
    fn hidden_tab_zero_presented_keeps_interval_present_fps_and_clears_ratio() {
        let mut agg = StreamHealthAggregator::new();
        // 1 s of normal visible playback: 60 decoded, 60 presented, 16.7 ms intervals.
        for i in 0..60u64 {
            let at_ms = 1_000 + (i * 1_000) / 60;
            agg.ingest(&[
                sample(MetricName::FramesDecoded, at_ms, 1.0),
                sample(MetricName::FramesPresented, at_ms, 1.0),
                sample(MetricName::PresentIntervalMs, at_ms, 16.7),
            ]);
        }
        // Tab hidden for 2 s: decoding keeps running at 60 fps, rVFC stops (0 presented, no new
        // intervals), while the 10 s window still holds the 16.7 ms interval median.
        for i in 0..120u64 {
            let at_ms = 2_000 + (i * 1_000) / 60;
            agg.ingest(&[sample(MetricName::FramesDecoded, at_ms, 1.0)]);
        }
        let health = agg.summarize(None);
        let present_fps = health
            .present_fps
            .expect("interval-based present_fps stays populated");
        assert!(
            (present_fps - (1000.0 / 16.7)).abs() < 0.5,
            "expected ~59.9 fps from interval median, got {present_fps}"
        );
        assert_eq!(health.decoded_fps, Some(60.0));
        assert_eq!(health.presented_fps_counted, None);
        assert_eq!(health.summary_presented_fps(), None);
        assert_eq!(
            health.presented_decoded_ratio, None,
            "hidden tab with 0 presented frames must yield ratio None, not 0"
        );
    }
}
