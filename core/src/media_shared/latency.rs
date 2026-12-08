//! Latency instrument shared by both macOS media candidates.
//!
//! ## Glass-to-glass no longer needs a pixel overlay
//!
//! An earlier revision of this module asserted that real glass-to-glass (g2g) latency was
//! unreadable without burning a timecode overlay into the luma plane. **That claim was wrong.**
//! Quasar's node agent stamps an always-on `abs-capture-time` RTP header extension (extmap id 6,
//! 8 bytes of NTP-64) on every video packet — see
//! `quasar/node-agent/src/session/pipeline/rtp_ext.rs`. The receiver reads it off the RTP packet
//! before depayloading, carries it on the frame to the presentation adapter, and subtracts it from
//! the wall clock at `CAMetalDrawable.presentedTime`. That is a real capture→scanout measurement on
//! any encoder, with no bench-only stream and no pixel inspection, and it is what
//! [`LatencyInstrument::record_glass_to_glass`] accumulates.
//!
//! ### The one honest caveat: clock offset
//!
//! `abs-capture-time` is a *wall clock on the sender*. The difference this instrument computes is
//! therefore `sender→receiver transit + presentation` **plus whatever offset exists between the two
//! machines' clocks**. Nothing in the receive path measures that offset, so the reported g2g is
//! only as accurate as the two hosts' time synchronisation. The report says so explicitly in
//! [`LatencyReport::g2g_clock_sync`] rather than dropping a useful measurement: an NTP-disciplined
//! pair is typically within a few milliseconds, and a grossly skewed pair shows up immediately as a
//! negative or absurd g2g. Samples that come back negative are discarded and counted, because a
//! negative capture→present interval can only mean clock skew.
//!
//! ## Cadence: submit versus scanout
//!
//! `upload()` returns after `commit()`, an asynchronous submit. Intervals measured around it are
//! *submit* cadence and are reported under `present_submit_interval_*`. The **on-screen** cadence
//! comes from `CAMetalDrawable.presentedTime` via the presented handler and is what
//! `present_interval_*` (and the HUD) carry. When no scanout timing is available — the headless
//! sink, or a run before the first drawable is presented — `present_interval_source` says which
//! series was used, so the two are never silently interchanged.
//!
//! ## Where the clock starts
//!
//! `first_frame_ms` is documented as time from **video track attach** to the first presented
//! frame. The instrument is constructed before the signaling WebSocket connect, so
//! [`LatencyInstrument::reset_origin`] is called when the video pad is added; the connect,
//! offer/answer, ICE and DTLS time before that is reported separately as `time_to_track_ms`
//! (MED-17).

/// Which clock timed a first frame.
///
/// An enum rather than a string, because both a metric's `MeasurementSource` and a human-readable
/// label are derived from it and a caller matching on a prefix could silently agree with neither.
/// The two are different claims: a scanout time is a time to *glass*, and a submit time is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstFrameClock {
    /// `CAMetalDrawable.presentedTime` — the frame was on screen.
    Scanout,
    /// The frame was handed to the GPU; nothing has been scanned out.
    Submit,
}

impl FirstFrameClock {
    /// Which measurement lane owns this number.
    pub fn source(self) -> crate::media_candidate::MeasurementSource {
        match self {
            FirstFrameClock::Scanout => {
                crate::media_candidate::MeasurementSource::PresentationAdapter
            }
            FirstFrameClock::Submit => crate::media_candidate::MeasurementSource::CandidateInternal,
        }
    }

    /// The label carried in the latency report, unchanged from when these were bare strings.
    pub fn label(self) -> &'static str {
        match self {
            FirstFrameClock::Scanout => "scanout (CAMetalDrawable.presentedTime)",
            FirstFrameClock::Submit => "submit (no scanout timing yet)",
        }
    }
}

use crate::timing::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::collections::VecDeque;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
use std::sync::OnceLock;

use serde::Serialize;

/// Seconds between the NTP epoch (1900-01-01) and the Unix epoch (1970-01-01).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 2_208_988_800;

/// Convert an NTP-64 (UQ32.32) timestamp, as carried by `abs-capture-time`, to Unix nanoseconds.
///
/// Returns `None` for timestamps before the Unix epoch, which can only be a malformed extension.
pub fn ntp64_to_unix_nanos(ntp64: u64) -> Option<u64> {
    let secs = (ntp64 >> 32).checked_sub(NTP_UNIX_EPOCH_OFFSET_SECS)?;
    let frac = ntp64 & 0xFFFF_FFFF;
    // frac/2^32 seconds, in nanoseconds, without losing the fraction to integer division.
    let nanos = (frac * 1_000_000_000) >> 32;
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

/// The local wall clock in Unix nanoseconds.
pub fn unix_nanos_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// The Core Video host clock in seconds — the domain `CAMetalDrawable.presentedTime` is expressed
/// in. Monotonic, and unaffected by wall-clock adjustments.
///
/// Apple-only: it exists to convert `presentedTime`, and no other platform's present path produces
/// one. A platform that scans out through a GStreamer video sink reads the pipeline clock instead.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub fn host_time_now_s() -> f64 {
    #[cfg(any(target_os = "ios", target_os = "tvos"))]
    {
        objc2_quartz_core::CACurrentMediaTime()
    }
    #[cfg(target_os = "macos")]
    let frequency = objc2_core_video::CVGetHostClockFrequency();
    #[cfg(target_os = "macos")]
    {
        if frequency <= 0.0 {
            return 0.0;
        }
        objc2_core_video::CVGetCurrentHostTime() as f64 / frequency
    }
}

/// The single sampled offset between the host clock and the wall clock: `(host_s, unix_ns)` read as
/// close together as two calls allow.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
static HOST_WALL_ANCHOR: OnceLock<(f64, u64)> = OnceLock::new();

/// Map a Core Video host timestamp onto the wall clock, through one sampled offset.
///
/// Glass-to-glass subtracts a *sender* wall clock from a *receiver* scanout time. Those are two
/// different clocks, and mixing them per-sample — reading `CVGetCurrentHostTime` and
/// `SystemTime::now` afresh for every frame — folds the jitter between the two reads into every
/// measurement. Anchoring once and doing all subsequent arithmetic in the monotonic host domain
/// keeps the per-frame path free of that noise.
///
/// Two error sources remain, and neither is measurable from here:
///
/// 1. **The anchor itself.** The two clock reads are not simultaneous, so the offset carries the
///    scheduling delay between them (microseconds). More importantly the anchor is sampled once:
///    an NTP step or slew afterwards shifts every later conversion by that amount, because the host
///    clock does not move with it.
/// 2. **Sender/receiver clock offset.** `abs-capture-time` is the *sender's* wall clock; any
///    disagreement between the two machines lands directly in the result.
///
/// Both are stated in [`LatencyReport::g2g_clock_sync`] rather than papered over.
///
/// Returns `i128` rather than `f64` deliberately: nanoseconds since the Unix epoch is ~1.8e18,
/// well past `f64`'s 2^53 exact-integer range, so an `f64` result would quantise to ~256 ns and
/// two conversions could not be subtracted exactly. Only the *delta from the anchor* — seconds,
/// not epochs — goes through floating point, where it is exact to well under a nanosecond.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub fn host_time_to_unix_nanos(host_s: f64) -> i128 {
    let (anchor_host, anchor_unix) =
        *HOST_WALL_ANCHOR.get_or_init(|| (host_time_now_s(), unix_nanos_now()));
    let delta_ns = ((host_s - anchor_host) * 1e9).round() as i128;
    i128::from(anchor_unix) + delta_ns
}

/// Accumulates per-frame timing as decoded frames arrive, then summarizes to a [`LatencyReport`].
///
/// One instrument per session. The decode adapter calls
/// [`LatencyInstrument::on_decoded_frame`] and the presentation adapter separately calls
/// [`LatencyInstrument::on_presented_frame`]. Keeping these boundaries distinct prevents a
/// display stall from masquerading as a decoder stall (or vice versa).
const SAMPLE_WINDOW_CAPACITY: usize = 4_096;

#[derive(Debug, Clone)]
pub struct LatencyInstrument {
    /// When the instrument was started (≈ when the video track attached).
    start: Instant,
    /// Arrival time of the previous decoded frame, for inter-frame Δ.
    prev_decoded_at: Option<Instant>,
    /// Time of the previous successfully presented frame, for presentation inter-frame Δ.
    prev_presented_at: Option<Instant>,
    /// Time from the video track attaching to the first frame **on the panel**, taken from the
    /// first `presentedTime` Core Animation reports.
    first_frame_ms: Option<u64>,
    /// Time from track attach to the first frame **submitted** to the GPU. Kept as the fallback
    /// for runs that never see a scanout (the headless sink), and reported alongside so the two
    /// are never confused.
    first_submit_ms: Option<u64>,
    /// Inter-frame decoded arrival deltas in milliseconds (decode cadence samples).
    decode_inter_frame_ms: VecDeque<f64>,
    /// Inter-frame **submit** deltas in milliseconds, measured around `upload()`. Asynchronous:
    /// this is when work was handed to the GPU, not when it reached the panel.
    present_submit_interval_ms: VecDeque<f64>,
    /// Inter-frame **scanout** deltas in milliseconds, from `CAMetalDrawable.presentedTime`. This
    /// is the on-screen cadence.
    present_scanout_interval_ms: VecDeque<f64>,
    /// Previous drawable's `presentedTime` (CoreAnimation media-time seconds), for the Δ above.
    prev_scanout_s: Option<f64>,
    /// Drawables Core Animation reported as skipped (`presentedTime == 0`) — submitted work that
    /// never reached the panel.
    present_skipped: u64,
    /// Time from instrument start to [`LatencyInstrument::reset_origin`]: connect, offer/answer,
    /// ICE and DTLS, i.e. everything before the video track attached (MED-17).
    time_to_track_ms: Option<u64>,
    /// Glass-to-glass samples discarded for being negative — only possible under sender/receiver
    /// clock skew, so a non-zero count invalidates the g2g figure rather than biasing it.
    g2g_negative_samples: u64,
    /// Total decoded frames observed.
    frames_decoded: u64,
    /// Total frames successfully submitted to Metal.
    frames_presented: u64,
    /// Per-frame CPU-side present cost (ms): the YUV→RGB convert + Metal encode/submit measured on
    /// the present worker (B2). With the GPU convert (matrix on the GPU) this collapses versus the
    /// old CPU convert (~4.3 ms/frame release), so a falling p50/p95 here *is* the B2 improvement.
    present_cpu_ms: VecDeque<f64>,
    /// Glass-to-glass samples in milliseconds, derived from the sender's `abs-capture-time` RTP
    /// header extension and the drawable's `presentedTime`. Empty when the sender did not stamp
    /// the extension (or no frame has been presented yet).
    g2g_ms: VecDeque<f64>,
    /// Coded dims of the first frame, "WxH".
    dims: Option<String>,
    /// Latest receiver jitter-buffer + freeze snapshot, fed from the libwebrtc `InboundRtp` stats
    /// poll (see [`LatencyInstrument::set_jitter`]). Not derivable from arrival timing, so it is
    /// injected rather than measured here.
    jitter: JitterSnapshot,
    /// Total display-synced present ticks observed while pacing was active (B1). Zero until the
    /// shell's `CADisplayLink` starts driving the paced present worker, so a `0` here distinguishes
    /// "free-running present" from "paced present" in the report.
    pacing_ticks: u64,
    /// Ticks that fired with an empty present queue — no frame to show that vsync interval. A high
    /// share means the display link out-runs the stream (e.g. the panel is not locked to the stream
    /// fps).
    pacing_ticks_idle: u64,
    /// Frames drained by a tick (one-per-tick). `pacing_frames_presented / pacing_ticks` is the
    /// frames-presented-per-tick efficacy ratio the harness/HUD reads.
    pacing_frames_presented: u64,
}

/// A receiver-side jitter-buffer + freeze snapshot read from libwebrtc `InboundRtp` stats.
///
/// libwebrtc reports `jitter_buffer_delay` / `_target_delay` / `_minimum_delay` as **cumulative
/// seconds** alongside a cumulative `jitter_buffer_emitted_count`; the per-interval *average* held
/// depth is `Δdelay / Δemitted`. The stats poll does that division and feeds the result here so the
/// HUD can show the buffer depth collapsing at a stutter. `freeze_*` are libwebrtc's own cumulative
/// freeze accounting (a stutter shows the count tick up).
#[derive(Debug, Clone, Copy, Default)]
pub struct JitterSnapshot {
    /// Average held jitter-buffer depth over the last interval, milliseconds.
    pub buffer_ms: Option<f64>,
    /// Average target jitter-buffer depth over the last interval, milliseconds.
    pub target_ms: Option<f64>,
    /// Average minimum (floor) jitter-buffer depth over the last interval, milliseconds.
    pub minimum_ms: Option<f64>,
    /// Cumulative libwebrtc freeze count for the session.
    pub freeze_count: Option<u32>,
    /// Cumulative libwebrtc freeze duration for the session, milliseconds.
    pub total_freeze_ms: Option<f64>,
}

impl Default for LatencyInstrument {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyInstrument {
    /// Start a fresh instrument; the monotonic clock starts now.
    pub fn new() -> Self {
        Self::starting_at(Instant::now())
    }

    /// Start an instrument whose origin is `start`.
    ///
    /// Every method that records an observation has an `_at` twin taking the instant it happened,
    /// so a test can lay out an exact timeline instead of sleeping and asserting a tolerance. The
    /// clock-reading methods are thin wrappers over these; nothing about the production path
    /// changes, and the tests stop depending on how promptly a loaded CI VM wakes a thread.
    pub fn starting_at(start: Instant) -> Self {
        LatencyInstrument {
            start,
            prev_decoded_at: None,
            prev_presented_at: None,
            first_frame_ms: None,
            first_submit_ms: None,
            decode_inter_frame_ms: VecDeque::new(),
            present_submit_interval_ms: VecDeque::new(),
            present_scanout_interval_ms: VecDeque::new(),
            prev_scanout_s: None,
            present_skipped: 0,
            time_to_track_ms: None,
            g2g_negative_samples: 0,
            frames_decoded: 0,
            frames_presented: 0,
            present_cpu_ms: VecDeque::new(),
            g2g_ms: VecDeque::new(),
            dims: None,
            jitter: JitterSnapshot::default(),
            pacing_ticks: 0,
            pacing_ticks_idle: 0,
            pacing_frames_presented: 0,
        }
    }

    /// Record one display-synced present tick (B1). `presented` is `true` when the tick drained a
    /// frame from the present queue, `false` when the queue was empty (an idle vsync). Only called
    /// by the present worker while pacing is active, so `pacing_ticks == 0` means the session
    /// free-ran (no display link) — the report leaves the pacing fields `None` in that case.
    #[allow(dead_code)]
    pub fn on_pacing_tick(&mut self, presented: bool) {
        self.pacing_ticks += 1;
        if presented {
            self.pacing_frames_presented += 1;
        } else {
            self.pacing_ticks_idle += 1;
        }
    }

    /// Record one frame's CPU-side present cost in milliseconds (B2): the convert + Metal
    /// encode/submit time measured around [`super::present::MetalSink::upload`] on the present
    /// worker. Cheap; only called after a successful present so the metric tracks on-screen
    /// frames.
    pub fn on_present_cost(&mut self, ms: f64) {
        push_sample(&mut self.present_cpu_ms, ms);
    }

    /// Feed the latest receiver jitter-buffer + freeze snapshot (from the `InboundRtp` stats poll).
    /// Cheap; overwrites the previous snapshot. The next [`LatencyInstrument::summarize`] carries it.
    #[allow(dead_code)]
    pub fn set_jitter(&mut self, jitter: JitterSnapshot) {
        self.jitter = jitter;
    }

    /// Record one decoded frame arriving now, with its coded dimensions.
    ///
    /// Captures decoded dimensions on the first call and an inter-frame Δ on every subsequent
    /// call. Time-to-first-visible-frame is recorded only by [`Self::on_presented_frame`].
    pub fn on_decoded_frame(&mut self, width: u32, height: u32) {
        self.on_decoded_frame_at(width, height, Instant::now());
    }

    /// [`Self::on_decoded_frame`] with the arrival instant supplied by the caller.
    pub fn on_decoded_frame_at(&mut self, width: u32, height: u32, now: Instant) {
        self.frames_decoded += 1;
        if self.dims.is_none() {
            self.dims = Some(format!("{width}x{height}"));
        }
        if let Some(prev) = self.prev_decoded_at {
            push_sample(
                &mut self.decode_inter_frame_ms,
                now.duration_since(prev).as_secs_f64() * 1000.0,
            );
        }
        self.prev_decoded_at = Some(now);
    }

    /// Record one frame after the presentation adapter successfully submitted it to Metal.
    pub fn on_presented_frame(&mut self) {
        self.on_presented_frame_at(Instant::now());
    }

    /// [`Self::on_presented_frame`] with the submit instant supplied by the caller.
    pub fn on_presented_frame_at(&mut self, now: Instant) {
        self.frames_presented += 1;
        if self.first_submit_ms.is_none() {
            // Submit, not scanout: `upload()` returns after an asynchronous `commit()`, so this is
            // when the GPU was handed the work. `on_scanout` supplies the real first-frame time.
            self.first_submit_ms = Some(now.duration_since(self.start).as_millis() as u64);
        }
        if let Some(prev) = self.prev_presented_at {
            push_sample(
                &mut self.present_submit_interval_ms,
                now.duration_since(prev).as_secs_f64() * 1000.0,
            );
        }
        self.prev_presented_at = Some(now);
    }

    /// Restart the first-frame clock at the point the video track attached (MED-17).
    ///
    /// Everything measured before this — signaling connect, offer/answer, ICE, DTLS — is preserved
    /// as `time_to_track_ms` so the two are reported separately instead of one silently containing
    /// the other. Idempotent: only the first call moves the origin.
    pub fn reset_origin(&mut self) {
        self.reset_origin_at(Instant::now());
    }

    /// [`Self::reset_origin`] with the pad-added instant supplied by the caller.
    pub fn reset_origin_at(&mut self, now: Instant) {
        if self.time_to_track_ms.is_some() {
            return;
        }
        self.time_to_track_ms = Some(now.duration_since(self.start).as_millis() as u64);
        self.start = now;
    }

    /// Record one drawable's on-screen presentation, from `CAMetalDrawable.presentedTime`
    /// (CoreAnimation media-time seconds). `0.0` means Core Animation skipped the drawable.
    ///
    /// `age_at_report` is how long ago that scanout happened, measured in the same host clock, so
    /// the first-frame time can be placed on this instrument's monotonic origin without a second
    /// clock domain.
    ///
    /// This is the only honest source of presentation cadence *and* of time-to-first-frame; the
    /// submit-side numbers recorded by [`Self::on_presented_frame`] are kept separately (MED-14).
    pub fn on_scanout(&mut self, presented_time_s: f64, age_at_report: Duration) {
        self.on_scanout_at(presented_time_s, age_at_report, Instant::now());
    }

    /// [`Self::on_scanout`] with the instant the handler ran supplied by the caller.
    pub fn on_scanout_at(&mut self, presented_time_s: f64, age_at_report: Duration, now: Instant) {
        if presented_time_s <= 0.0 {
            self.present_skipped += 1;
            self.prev_scanout_s = None;
            return;
        }
        if self.first_frame_ms.is_none() {
            let since_origin = now.duration_since(self.start).saturating_sub(age_at_report);
            self.first_frame_ms = Some(since_origin.as_millis() as u64);
        }
        if let Some(prev) = self.prev_scanout_s {
            let delta_ms = (presented_time_s - prev) * 1000.0;
            if delta_ms > 0.0 {
                push_sample(&mut self.present_scanout_interval_ms, delta_ms);
            }
        }
        self.prev_scanout_s = Some(presented_time_s);
    }

    /// The time-to-first-frame this instrument can report right now, and which series it came
    /// from.
    ///
    /// Shared with [`Self::summarize`] rather than duplicated, so the value an engine emits the
    /// moment the frame arrives and the value the next latency report carries cannot disagree —
    /// which would be worse than the missing sample this exists to prevent.
    ///
    /// Which clock produced the number is part of the number: a frame timed at
    /// `CAMetalDrawable.presentedTime` is the presentation adapter's measurement, while the
    /// submit-side fallback, used when nothing has been scanned out, is the candidate's own.
    pub fn first_frame_measurement(&self) -> Option<(u64, FirstFrameClock)> {
        if let Some(value) = self.first_frame_ms {
            return Some((value, FirstFrameClock::Scanout));
        }
        self.first_submit_ms
            .map(|value| (value, FirstFrameClock::Submit))
    }

    /// Record one glass-to-glass sample: the sender's `abs-capture-time` wall clock subtracted
    /// from the local wall clock at scanout.
    ///
    /// Negative samples are counted rather than accumulated — a capture that appears to happen
    /// after its own presentation can only mean the two hosts' clocks disagree, and averaging that
    /// in would quietly corrupt the distribution.
    pub fn record_glass_to_glass(&mut self, g2g_ms: f64) {
        if g2g_ms < 0.0 {
            self.g2g_negative_samples += 1;
            return;
        }
        push_sample(&mut self.g2g_ms, g2g_ms);
    }

    /// Total decoded frames observed so far.
    pub fn frames(&self) -> u64 {
        self.frames_decoded
    }

    /// Take a bounded copy suitable for aggregation after releasing the media-path mutex.
    ///
    /// The rolling sample buffers are deliberately capped: a long-running 120 fps session must
    /// not grow memory forever, and the once-per-second percentile calculation must never sort an
    /// unbounded history while decode/present threads wait on the same lock.
    pub fn snapshot(&self) -> Self {
        self.clone()
    }

    /// Summarize the accumulated samples into a serializable report.
    ///
    /// `window` is the wall-clock measurement window used for the sustained-fps figure (the
    /// caller passes the run window it actually observed frames over).
    pub fn summarize(&self, window: Duration) -> LatencyReport {
        let secs = window.as_secs_f64().max(f64::EPSILON);
        let sustained_fps = if self.frames_decoded > 1 {
            self.frames_decoded as f64 / secs
        } else {
            0.0
        };
        let presented_fps = if self.frames_presented > 1 {
            self.frames_presented as f64 / secs
        } else {
            0.0
        };

        let cadence_p50 = percentile(&self.decode_inter_frame_ms, 50.0);
        let cadence_p95 = percentile(&self.decode_inter_frame_ms, 95.0);
        let cadence_jitter_sigma = std_dev(&self.decode_inter_frame_ms);
        // On-screen cadence when we have scanout timing; otherwise fall back to the submit series
        // and say so, rather than presenting a submit number under a presentation label (MED-14).
        let (present_interval_series, present_interval_source) =
            if self.present_scanout_interval_ms.is_empty() {
                (
                    &self.present_submit_interval_ms,
                    "submit (no scanout timing yet)",
                )
            } else {
                (
                    &self.present_scanout_interval_ms,
                    "scanout (CAMetalDrawable.presentedTime)",
                )
            };
        let present_interval_p50 = percentile(present_interval_series, 50.0);
        let present_interval_p95 = percentile(present_interval_series, 95.0);
        let present_interval_jitter_sigma = std_dev(present_interval_series);

        let present_cpu_p50 = percentile(&self.present_cpu_ms, 50.0);
        let present_cpu_p95 = percentile(&self.present_cpu_ms, 95.0);

        let (g2g_p50, g2g_p95, g2g_status) = if self.g2g_ms.is_empty() {
            (
                None,
                None,
                "unavailable (sender did not stamp the abs-capture-time RTP header extension, or \
                 no frame has been presented yet); the cadence figures below are \
                 liveness+smoothness, not glass-to-glass"
                    .to_string(),
            )
        } else {
            (
                percentile(&self.g2g_ms, 50.0),
                percentile(&self.g2g_ms, 95.0),
                format!(
                    "abs-capture-time RTP header extension → CAMetalDrawable.presentedTime \
                     ({} samples, {} discarded as negative)",
                    self.g2g_ms.len(),
                    self.g2g_negative_samples
                ),
            )
        };

        // Pacing efficacy (B1). Left `None` when the session never paced (no display link / free-run)
        // so a reader can tell "unpaced" apart from "paced with zero idle ticks".
        let (pacing_ticks, pacing_ticks_idle, pacing_frames_presented) = if self.pacing_ticks > 0 {
            (
                Some(self.pacing_ticks),
                Some(self.pacing_ticks_idle),
                Some(self.pacing_frames_presented),
            )
        } else {
            (None, None, None)
        };

        LatencyReport {
            metric_kind:
                "bounded recent-window decode + presentation cadence; g2g from the sender's \
                 abs-capture-time RTP header extension when present",
            frames_decoded: self.frames_decoded,
            frames_presented: self.frames_presented,
            first_frame_ms: self.first_frame_measurement().map(|(value, _)| value),
            first_frame_clock: self
                .first_frame_measurement()
                .map(|(_, clock)| clock)
                .unwrap_or(FirstFrameClock::Submit),
            first_frame_source: self
                .first_frame_measurement()
                .map(|(_, clock)| clock.label())
                .unwrap_or(FirstFrameClock::Submit.label()),
            first_submit_ms: self.first_submit_ms,
            time_to_track_ms: self.time_to_track_ms,
            present_interval_source,
            present_submit_interval_p50_ms: percentile(&self.present_submit_interval_ms, 50.0),
            present_submit_interval_p95_ms: percentile(&self.present_submit_interval_ms, 95.0),
            present_skipped: self.present_skipped,
            g2g_clock_sync: if self.g2g_ms.is_empty() {
                "n/a"
            } else {
                "sender wall clock (abs-capture-time) minus receiver scanout, mapped through one \
                 sampled host-clock/wall-clock offset. Two unmeasured error sources: (1) that \
                 anchor is taken once, so a later NTP step or slew on this host shifts every \
                 sample by it; (2) any offset between the sender's and this host's clocks lands \
                 directly in the result — trust it only as far as their time sync"
            },
            g2g_negative_samples: self.g2g_negative_samples,
            sustained_fps,
            presented_fps,
            frame_dims: self.dims.clone(),
            decode_cadence_p50_ms: cadence_p50,
            decode_cadence_p95_ms: cadence_p95,
            decode_cadence_jitter_sigma_ms: cadence_jitter_sigma,
            present_interval_p50_ms: present_interval_p50,
            present_interval_p95_ms: present_interval_p95,
            present_interval_jitter_sigma_ms: present_interval_jitter_sigma,
            present_cpu_p50_ms: present_cpu_p50,
            present_cpu_p95_ms: present_cpu_p95,
            g2g_p50_ms: g2g_p50,
            g2g_p95_ms: g2g_p95,
            g2g_status,
            jitter_buffer_ms: self.jitter.buffer_ms,
            jitter_buffer_target_ms: self.jitter.target_ms,
            jitter_buffer_minimum_ms: self.jitter.minimum_ms,
            freeze_count: self.jitter.freeze_count,
            total_freeze_ms: self.jitter.total_freeze_ms,
            pacing_ticks,
            pacing_ticks_idle,
            pacing_frames_presented,
        }
    }
}

/// The serializable latency summary emitted by the playback binary (and consumable by P9-09).
///
/// Every field is explicitly labelled by tier so a cadence number is never read as a g2g
/// number. `g2g_*` are populated once the sender's `abs-capture-time` RTP header extension has
/// been seen and at least one frame has been scanned out; `g2g_clock_sync` states the caveat.
#[derive(Debug, Clone, Serialize)]
pub struct LatencyReport {
    /// Human-readable note on what these numbers are (and are not).
    pub metric_kind: &'static str,
    /// Total decoded frames over the run.
    pub frames_decoded: u64,
    /// Total frames successfully submitted to the native presentation surface.
    pub frames_presented: u64,
    /// Time from **video track attach** to the first frame **on the panel**, in milliseconds,
    /// taken from the first `CAMetalDrawable.presentedTime` (falling back to submit time when no
    /// scanout has been reported — see `first_frame_source`).
    ///
    /// The origin is moved to the video pad-added callback ([`LatencyInstrument::reset_origin`]),
    /// so this no longer silently contains signaling connect, offer/answer, ICE and DTLS — those
    /// are `time_to_track_ms` (MED-17).
    pub first_frame_ms: Option<u64>,
    /// Which clock timed `first_frame_ms`, for a consumer that would rather match than parse.
    pub first_frame_clock: FirstFrameClock,
    /// Which series `first_frame_ms` came from. A run with no display never sees a scanout, so
    /// it falls back to the submit time and says so rather than passing one off as the other.
    pub first_frame_source: &'static str,
    /// Time from track attach to the first frame **submitted** to the GPU, in milliseconds.
    pub first_submit_ms: Option<u64>,
    /// Time from session start to the video track attaching: connect, offer/answer, ICE, DTLS.
    /// `None` until the video pad is added.
    pub time_to_track_ms: Option<u64>,
    /// Which series `present_interval_*` was computed from — `"scanout (…presentedTime)"` when
    /// Core Animation reported real on-screen times, `"submit …"` when it has not yet (MED-14).
    pub present_interval_source: &'static str,
    /// Inter-frame **submit** Δ p50 (ms), measured around the asynchronous `commit()`. Kept
    /// separate from the presentation interval so the two can be compared rather than confused.
    pub present_submit_interval_p50_ms: Option<f64>,
    /// Inter-frame **submit** Δ p95 (ms).
    pub present_submit_interval_p95_ms: Option<f64>,
    /// Drawables Core Animation reported as skipped (`presentedTime == 0`): submitted, never shown.
    pub present_skipped: u64,
    /// How far to trust `g2g_*`: the measurement spans two machines' wall clocks.
    pub g2g_clock_sync: &'static str,
    /// Glass-to-glass samples discarded for being negative (only possible under clock skew).
    pub g2g_negative_samples: u64,
    /// Decoded frames ÷ measurement window — a sustained-decode liveness figure.
    pub sustained_fps: f64,
    /// Presented frames ÷ measurement window — a display-output liveness figure.
    pub presented_fps: f64,
    /// Decoded resolution of the first frame, "WxH".
    pub frame_dims: Option<String>,
    /// Inter-frame arrival Δ p50 (decode cadence), milliseconds.
    pub decode_cadence_p50_ms: Option<f64>,
    /// Inter-frame arrival Δ p95 (decode cadence tail), milliseconds.
    pub decode_cadence_p95_ms: Option<f64>,
    /// Standard deviation of inter-frame Δ (cadence jitter σ), milliseconds.
    pub decode_cadence_jitter_sigma_ms: Option<f64>,
    /// Inter-frame **presentation** Δ p50 (ms). Read at scanout when available — see
    /// `present_interval_source`.
    pub present_interval_p50_ms: Option<f64>,
    /// Inter-frame **presentation** Δ p95 (ms). Read at scanout when available.
    pub present_interval_p95_ms: Option<f64>,
    /// Standard deviation of the presentation inter-frame Δ, milliseconds.
    pub present_interval_jitter_sigma_ms: Option<f64>,
    /// Per-frame CPU-side present cost p50 (ms): YUV→RGB convert + Metal encode/submit on the
    /// present worker (B2). Drops sharply with the GPU convert versus the old CPU path — the number
    /// the HUD/report use to show the B2 win. `None` before any frame is presented.
    pub present_cpu_p50_ms: Option<f64>,
    /// Per-frame CPU-side present cost p95 (ms) — the tail of the convert+encode cost (B2).
    pub present_cpu_p95_ms: Option<f64>,
    /// Glass-to-glass p50 (ms): sender capture wall clock → on-screen scanout.
    pub g2g_p50_ms: Option<f64>,
    /// Glass-to-glass p95 (ms): sender capture wall clock → on-screen scanout.
    pub g2g_p95_ms: Option<f64>,
    /// Status string explaining how (or whether) g2g was measured.
    pub g2g_status: String,
    /// Average held receiver jitter-buffer depth (ms) over the last interval — the client's live
    /// absorption. Watch this collapse at a stutter. `None` before stats arrive / when no frames
    /// were emitted in the interval.
    pub jitter_buffer_ms: Option<f64>,
    /// Average target jitter-buffer depth (ms) libwebrtc was aiming for over the last interval.
    pub jitter_buffer_target_ms: Option<f64>,
    /// Average minimum (floor) jitter-buffer depth (ms) over the last interval.
    pub jitter_buffer_minimum_ms: Option<f64>,
    /// Cumulative libwebrtc freeze count for the session (ticks up at each stutter).
    pub freeze_count: Option<u32>,
    /// Cumulative libwebrtc freeze duration for the session, milliseconds.
    pub total_freeze_ms: Option<f64>,
    /// Display-synced present ticks (B1) observed while pacing was active. `None` when the session
    /// free-ran (no `CADisplayLink`); a value marks a paced run and anchors the two ratios below.
    pub pacing_ticks: Option<u64>,
    /// Paced ticks that found an empty present queue (no frame that vsync). `pacing_ticks_idle /
    /// pacing_ticks` high ⇒ the display link out-runs the stream (panel not locked to stream fps).
    pub pacing_ticks_idle: Option<u64>,
    /// Frames drained one-per-tick by the paced worker. `pacing_frames_presented / pacing_ticks` is
    /// the frames-presented-per-tick efficacy figure (≈1.0 when the panel is locked to the stream).
    pub pacing_frames_presented: Option<u64>,
}

/// Linear-interpolated percentile of a sample set, or `None` when empty.
fn percentile<'a>(samples: impl IntoIterator<Item = &'a f64>, pct: f64) -> Option<f64> {
    let mut sorted: Vec<_> = samples.into_iter().copied().collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let rank = (pct / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * frac)
}

/// Sample standard deviation, or `None` when fewer than two samples.
///
/// Delegates to [`crate::stream_health::sample_std_dev`] so the report, the aggregator behind the
/// HUD and the engine's playout-controller window all mean the same thing by "sigma". They are
/// compared against the same thresholds, and this one used the population form until #101's
/// follow-up — so the same stream could read either side of a threshold depending on which path
/// measured it.
fn std_dev<'a>(samples: impl IntoIterator<Item = &'a f64>) -> Option<f64> {
    let samples: Vec<_> = samples.into_iter().copied().collect();
    crate::stream_health::sample_std_dev(&samples)
}

fn push_sample(samples: &mut VecDeque<f64>, value: f64) {
    if samples.len() == SAMPLE_WINDOW_CAPACITY {
        samples.pop_front();
    }
    samples.push_back(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_basic() {
        let s = [10.0, 20.0, 30.0, 40.0, 50.0];
        assert_eq!(percentile(&s, 0.0), Some(10.0));
        assert_eq!(percentile(&s, 100.0), Some(50.0));
        assert_eq!(percentile(&s, 50.0), Some(30.0));
        assert_eq!(percentile(&[], 50.0), None);
    }

    #[test]
    fn std_dev_is_the_sample_form_shared_across_the_client() {
        assert_eq!(std_dev(&[5.0]), None, "one sample has no spread");
        // {2,4,4,4,5,5,7,9}: population σ is 2.0, sample σ is sqrt(32/7) ≈ 2.138. This report's
        // sigma is compared against the same thresholds as the engine's present-cadence window
        // and the HUD aggregator's, so all three use the sample form — previously this one alone
        // used the population form, and the same stream could read either side of a threshold
        // depending on which path measured it.
        let s = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        let sigma = std_dev(&s).unwrap();
        assert!(
            (sigma - (32.0_f64 / 7.0).sqrt()).abs() < 1e-9,
            "sigma was {sigma}"
        );
        assert_eq!(
            Some(sigma),
            crate::stream_health::sample_std_dev(&s),
            "the report must not have its own definition of sigma"
        );
    }

    #[test]
    fn summarize_marks_g2g_unavailable_without_capture_times() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1920, 1080);
        inst.on_decoded_frame(1920, 1080);
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.frames_decoded, 2);
        assert_eq!(r.frames_presented, 0);
        assert!(r.first_frame_ms.is_none());
        assert_eq!(r.frame_dims.as_deref(), Some("1920x1080"));
        assert!(r.g2g_p50_ms.is_none());
        assert!(r.g2g_status.starts_with("unavailable"));
    }

    #[test]
    fn summarize_carries_injected_jitter_snapshot() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1920, 1080);
        // No stats yet → jitter fields absent.
        assert!(inst
            .summarize(Duration::from_secs(1))
            .jitter_buffer_ms
            .is_none());
        inst.set_jitter(JitterSnapshot {
            buffer_ms: Some(22.5),
            target_ms: Some(20.0),
            minimum_ms: Some(0.0),
            freeze_count: Some(3),
            total_freeze_ms: Some(180.0),
        });
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.jitter_buffer_ms, Some(22.5));
        assert_eq!(r.jitter_buffer_target_ms, Some(20.0));
        assert_eq!(r.freeze_count, Some(3));
        assert_eq!(r.total_freeze_ms, Some(180.0));
    }

    #[test]
    fn pacing_fields_none_until_first_tick() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1920, 1080);
        // No pacing ticks yet → the report marks the run as free-running (all pacing fields None).
        let r = inst.summarize(Duration::from_secs(1));
        assert!(r.pacing_ticks.is_none());
        assert!(r.pacing_ticks_idle.is_none());
        assert!(r.pacing_frames_presented.is_none());
    }

    #[test]
    fn pacing_counters_split_presented_and_idle_ticks() {
        let mut inst = LatencyInstrument::new();
        // 3 ticks presented a frame, 2 ticks were idle (empty queue that vsync).
        inst.on_pacing_tick(true);
        inst.on_pacing_tick(true);
        inst.on_pacing_tick(false);
        inst.on_pacing_tick(true);
        inst.on_pacing_tick(false);
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.pacing_ticks, Some(5));
        assert_eq!(r.pacing_frames_presented, Some(3));
        assert_eq!(r.pacing_ticks_idle, Some(2));
    }

    #[test]
    fn present_cpu_cost_percentiles_reported_when_fed() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1920, 1080);
        inst.on_presented_frame();
        // No present-cost samples yet → the report leaves the convert-cost fields absent.
        assert!(inst
            .summarize(Duration::from_secs(1))
            .present_cpu_p50_ms
            .is_none());
        for ms in [1.0, 2.0, 3.0, 4.0, 5.0] {
            inst.on_present_cost(ms);
        }
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.present_cpu_p50_ms, Some(3.0));
        assert_eq!(r.present_cpu_p95_ms, Some(4.8));
    }

    #[test]
    fn summarize_reports_g2g_from_capture_times() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1280, 720);
        inst.record_glass_to_glass(40.0);
        inst.record_glass_to_glass(60.0);
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.g2g_p50_ms, Some(50.0));
        assert!(r.g2g_status.starts_with("abs-capture-time"));
        assert!(r.g2g_clock_sync.contains("offset"));
    }

    #[test]
    fn negative_g2g_samples_are_counted_not_averaged_in() {
        // A capture that appears to happen after its own presentation can only mean the sender and
        // receiver clocks disagree. Folding it into the distribution would drag p50 down silently.
        let mut inst = LatencyInstrument::new();
        inst.record_glass_to_glass(-12.0);
        inst.record_glass_to_glass(30.0);
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.g2g_p50_ms, Some(30.0));
        assert_eq!(r.g2g_negative_samples, 1);
        assert!(r.g2g_status.contains("1 discarded as negative"));
    }

    #[test]
    fn ntp64_round_trips_a_known_instant() {
        // 1970-01-01T00:00:01Z is exactly one second after the Unix epoch.
        let ntp = ((NTP_UNIX_EPOCH_OFFSET_SECS + 1) << 32) | (1u64 << 31); // .5 s fraction
        let nanos = ntp64_to_unix_nanos(ntp).expect("post-epoch timestamp converts");
        assert_eq!(nanos, 1_500_000_000);
        // A pre-Unix-epoch NTP timestamp is malformed for our purposes and must not wrap.
        assert!(ntp64_to_unix_nanos(1u64 << 32).is_none());
    }

    #[test]
    fn presentation_interval_prefers_scanout_and_says_which() {
        let origin = Instant::now();
        let mut inst = LatencyInstrument::starting_at(origin);
        inst.on_presented_frame_at(origin + Duration::from_millis(10));
        inst.on_presented_frame_at(origin + Duration::from_millis(30));
        let submit_only = inst.summarize(Duration::from_secs(1));
        assert!(submit_only.present_interval_source.starts_with("submit"));
        assert_eq!(
            submit_only.present_submit_interval_p50_ms,
            Some(20.0),
            "the submit series is an exact difference of the supplied instants"
        );

        // Two scanouts 16.6 ms apart: the reported interval must now come from presentedTime.
        inst.on_scanout_at(100.0, Duration::ZERO, origin + Duration::from_millis(40));
        inst.on_scanout_at(
            100.016_6,
            Duration::ZERO,
            origin + Duration::from_millis(57),
        );
        let r = inst.summarize(Duration::from_secs(1));
        assert!(r.present_interval_source.starts_with("scanout"));
        let interval = r.present_interval_p50_ms.expect("scanout interval");
        assert!((interval - 16.6).abs() < 0.1, "interval was {interval}");
        assert!(r.present_submit_interval_p50_ms.is_some());
    }

    #[test]
    fn skipped_drawables_are_counted_and_do_not_produce_an_interval() {
        let origin = Instant::now();
        let mut inst = LatencyInstrument::starting_at(origin);
        inst.on_scanout_at(100.0, Duration::ZERO, origin + Duration::from_millis(10));
        // Core Animation skipped this drawable.
        inst.on_scanout_at(0.0, Duration::ZERO, origin + Duration::from_millis(26));
        inst.on_scanout_at(100.05, Duration::ZERO, origin + Duration::from_millis(60));
        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.present_skipped, 1);
        // The skip breaks the chain, so no bogus 50 ms interval is invented across it.
        assert!(r.present_interval_source.starts_with("submit"));
    }

    /// The Linux engine's shape: presented frames, never a scanout.
    ///
    /// `gtk4paintablesink` reports no presented-frame callback, so the sink pad probe is the only
    /// presentation event there. Before #153 the Linux tail fed the instrument neither, which is
    /// why its one-shot hunk could never fire — `first_frame_measurement` had nothing to return.
    #[test]
    fn a_submit_only_engine_still_has_a_first_frame_measurement() {
        let start = Instant::now();
        let mut instrument = LatencyInstrument::starting_at(start);
        assert_eq!(
            instrument.first_frame_measurement(),
            None,
            "nothing presented yet, so nothing to publish"
        );

        instrument.on_presented_frame_at(start + Duration::from_millis(48));

        assert_eq!(
            instrument.first_frame_measurement(),
            Some((48, FirstFrameClock::Submit)),
            "the submit clock, named as such"
        );
        assert_eq!(
            FirstFrameClock::Submit.source(),
            crate::media_candidate::MeasurementSource::CandidateInternal
        );
    }

    /// The Apple engine's shape: a submit, then a scanout that supersedes it.
    ///
    /// This is why the one-shot must not fire at submit time on a display run — at the moment the
    /// frame is handed to the GPU the only reading available is the submit clock, and the scanout
    /// reading that arrives a few milliseconds later is the one that means time-to-glass.
    #[test]
    fn a_scanout_supersedes_the_submit_reading_it_follows() {
        let start = Instant::now();
        let mut instrument = LatencyInstrument::starting_at(start);

        instrument.on_presented_frame_at(start + Duration::from_millis(40));
        assert_eq!(
            instrument.first_frame_measurement(),
            Some((40, FirstFrameClock::Submit))
        );

        instrument.on_scanout_at(1.0, Duration::ZERO, start + Duration::from_millis(52));

        assert_eq!(
            instrument.first_frame_measurement(),
            Some((52, FirstFrameClock::Scanout)),
            "once a frame has been on screen, that is the first-frame time"
        );
        assert_eq!(
            FirstFrameClock::Scanout.source(),
            crate::media_candidate::MeasurementSource::PresentationAdapter
        );
    }

    /// The label a report carries and the clock it names are the same fact.
    #[test]
    fn the_report_label_and_the_clock_cannot_disagree() {
        let start = Instant::now();
        let mut instrument = LatencyInstrument::starting_at(start);
        instrument.on_presented_frame_at(start + Duration::from_millis(30));

        let report = instrument.summarize(Duration::from_secs(1));
        assert_eq!(report.first_frame_clock, FirstFrameClock::Submit);
        assert_eq!(report.first_frame_source, FirstFrameClock::Submit.label());
        assert_eq!(report.first_frame_ms, Some(30));
    }

    #[test]
    fn first_frame_comes_from_scanout_not_from_submit() {
        // `upload()` returns after an asynchronous `commit()`, so timing the submit understates
        // time-to-first-frame by however long the frame then waits for the panel.
        //
        // The timeline is supplied rather than slept through: the arithmetic under test is
        // exact, and asserting it with a tolerance around a real sleep tests the CI runner's
        // scheduler instead of the instrument.
        let origin = Instant::now();
        let mut inst = LatencyInstrument::starting_at(origin);

        inst.on_presented_frame_at(origin + Duration::from_millis(30));
        let submit_only = inst.summarize(Duration::from_secs(1));
        assert!(submit_only.first_frame_source.starts_with("submit"));
        assert_eq!(submit_only.first_frame_ms, Some(30));
        assert_eq!(submit_only.first_submit_ms, Some(30));

        // A scanout observed 60 ms after the origin, reported as having happened 40 ms earlier,
        // puts the first frame on the panel at 20 ms — not at 60.
        inst.on_scanout_at(
            500.0,
            Duration::from_millis(40),
            origin + Duration::from_millis(60),
        );
        let r = inst.summarize(Duration::from_secs(1));
        assert!(r.first_frame_source.starts_with("scanout"));
        assert_eq!(r.first_frame_ms, Some(20));
        // The submit figure is kept, unchanged, so the two can be compared.
        assert_eq!(r.first_submit_ms, Some(30));
    }

    // The Core Video host clock exists only on Apple; so does this conversion.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    #[test]
    fn host_time_maps_to_the_wall_clock_through_one_anchor() {
        // Two conversions from the same anchor must differ by exactly the host-clock delta, with
        // no second wall-clock read able to inject jitter between them — and the subtraction must
        // be exact, which it would not be if epoch nanoseconds went through `f64`.
        let base = host_time_now_s();
        let a = host_time_to_unix_nanos(base);
        let b = host_time_to_unix_nanos(base + 0.25);
        assert_eq!(b - a, 250_000_000, "conversions drifted: {a} vs {b}");
    }

    #[test]
    fn reset_origin_splits_connect_time_from_first_frame_time() {
        // MED-17: the instrument is built before the signaling connect, so without a reset the
        // first-frame number silently contains connect + offer/answer + ICE + DTLS.
        let origin = Instant::now();
        let mut inst = LatencyInstrument::starting_at(origin);
        let attached_at = origin + Duration::from_millis(250);
        inst.reset_origin_at(attached_at);
        inst.on_presented_frame_at(attached_at + Duration::from_millis(40));

        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(
            r.time_to_track_ms,
            Some(250),
            "everything before the pad-added belongs to time-to-track"
        );
        assert_eq!(
            r.first_frame_ms,
            Some(40),
            "the first-frame clock restarts at the pad-added, not at session start"
        );

        // Idempotent: a second pad-added must not move the origin again.
        inst.reset_origin_at(attached_at + Duration::from_millis(500));
        assert_eq!(
            inst.summarize(Duration::from_secs(1)).time_to_track_ms,
            Some(250)
        );
    }

    #[test]
    fn decode_and_presentation_counts_are_independent() {
        let mut inst = LatencyInstrument::new();
        inst.on_decoded_frame(1920, 1080);
        inst.on_decoded_frame(1920, 1080);
        inst.on_decoded_frame(1920, 1080);
        inst.on_presented_frame();
        inst.on_presented_frame();

        let r = inst.summarize(Duration::from_secs(1));
        assert_eq!(r.frames_decoded, 3);
        assert_eq!(r.frames_presented, 2);
        assert!(r.decode_cadence_p50_ms.is_some());
        assert!(r.present_interval_p50_ms.is_some());
        assert!(r.first_frame_ms.is_some());
    }

    #[test]
    fn rolling_samples_remain_bounded() {
        let mut inst = LatencyInstrument::new();
        for value in 0..(SAMPLE_WINDOW_CAPACITY + 17) {
            inst.on_present_cost(value as f64);
        }
        assert_eq!(inst.present_cpu_ms.len(), SAMPLE_WINDOW_CAPACITY);
        assert_eq!(inst.present_cpu_ms.front(), Some(&17.0));
        assert_eq!(inst.snapshot().present_cpu_ms.len(), SAMPLE_WINDOW_CAPACITY);
    }
}
