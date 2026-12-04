//! The **delay budget**: how much delay each stage of the audio path holds, relative to the
//! video playout target.
//!
//! Shared policy, and pure — no GStreamer type appears here. A sibling of [`crate::playout`],
//! which owns the same question for video and is adaptive by construction; this one owns audio
//! and is deliberately not (yet) adaptive. Both answer in plain numbers and let the media engine
//! decide how to program them.
//!
//! ## Why one owner (#217)
//!
//! The decision used to be spread across ten sites in the GStreamer engine: a jitter-buffer
//! constant, a decoded-queue constant, three environment overrides, the branch builder, the sink
//! builder, and the two platform adapters. Nothing added them up, so nothing noticed that the
//! platform sink's own ring buffer — `GstAudioBaseSink`'s `buffer-time`, 200 ms by default and
//! never set — sat outside every calculation. That unowned 200 ms is the bulk of the ~220 ms
//! lead #209 measured. A term nobody programs is a term nobody can measure against.
//!
//! So: one module takes the measured per-stage delays and answers with the depths to program,
//! and every stage of the audio path is a field of one struct ([`AudioDepths`]). A term that is
//! not in that struct is a term this codebase has decided not to own — which is a decision you
//! can now read, rather than an omission you have to infer.
//!
//! ## Why the audio jitter depth is fixed, and why it stays 80 ms in this PR
//!
//! The video controller ([`crate::playout`]) is driven by present-interval σ and descends to a
//! 50 ms floor. Audio has no equivalent health signal and behaves nothing like video under
//! starvation: a late video frame is a stutter, a late audio packet is an audible click. So
//! audio gets one conservative depth, held for the session, and never drops on latency — late
//! audio is played late, never discarded.
//!
//! 80 ms is eight of the host's 10 ms Opus frames of headroom. It sits between the video
//! controller's 50 ms floor and its 100 ms start, so at steady state the two buffers stay within
//! roughly 20–30 ms of each other — inside ITU-R BT.1359-1's perceptibility window for audio
//! relative to video (−125 ms to +45 ms). That window, not a shared buffer, is what bounds the
//! residual A/V offset: the spec forbids pulling video into an audio sync buffer.
//!
//! #209 says to change the sink first, re-measure, and only then touch the jitter figure. So
//! 80 ms is both the default *and* the floor here, and [`DelayBudget::reevaluate`] never
//! proposes moving it. The next PR that lowers it should lower the floor deliberately, with the
//! re-measured A/B in hand.
//!
//! ## The two sides of the comparison
//!
//! `reevaluate` compares one number against another, and both have to be composed of the same
//! thing or the verdict is a bias dressed as a measurement.
//!
//! - The **lead** ([`AudioPathMeasurement::lead_ms`]) is every stage the ear waits through:
//!   receive jitter depth + decoded-queue residency + the sink's render latency. The jitter depth
//!   is in there because the ear experiences it; leaving it out (as the first draft of this module
//!   did) understated the lead by a fixed 80 ms and tilted every verdict toward `trim`.
//! - The **budget** is what video is already paying — its playout target — plus the sink's render
//!   period, which is the one term of the lead that cannot be given back at all.
//!
//! So the question this module actually answers is: *is audio waiting longer than video, by more
//! than the sink's irreducible period and a deadband?*
//!
//! ## What `reevaluate` is, and is not
//!
//! It is a pure function of the depths currently programmed plus one ~1 Hz measurement, and it
//! only ever proposes trimming the sink ring, by at most half of it per proposal. It is **not**
//! an adaptive audio controller; #217 puts that explicitly out of scope. Note also that
//! `GstAudioBaseSink` reads `buffer-time` and `latency-time` when it opens the device, so a
//! proposal only takes effect through the engine's existing output-sink *replacement* path — the
//! same one an output-device change uses. An engine that is not willing to rebuild the sink should
//! log the proposal and apply nothing.

/// `GstQueueLeaky`, owned here so the policy answer is a value and not a string the engine has
/// to remember the spelling of.
///
/// The default is [`QueueLeaky::No`] and #208 is why: a dropped *decoded* audio buffer is heard
/// as a click or a garbled frame, not as delay, and `opusdec`'s in-band FEC and PLC need to see
/// the gap that a leaky queue destroys. Late audio is played late.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueLeaky {
    /// Block rather than drop: the queue stalls and audio is delayed, never corrupted.
    #[default]
    No,
    /// Drop the oldest buffered audio to make room.
    Downstream,
    /// Drop the buffer that just arrived, keep what is already queued.
    Upstream,
}

impl QueueLeaky {
    /// The `GstQueueLeaky` nick GStreamer's `leaky` property takes.
    pub fn as_gst_nick(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Downstream => "downstream",
            Self::Upstream => "upstream",
        }
    }

    /// The env-facing spelling. `none` rather than `no`, which is what the `PHOTON_AUDIO_*`
    /// documentation has always said and what an operator types.
    fn from_env_name(raw: &str) -> Option<Self> {
        match raw.trim() {
            "none" => Some(Self::No),
            "downstream" => Some(Self::Downstream),
            "upstream" => Some(Self::Upstream),
            _ => None,
        }
    }
}

/// Diagnostic overrides for the audio path, one per `PHOTON_AUDIO_*` variable.
///
/// These exist so a live session with choppy audio can be diagnosed and worked around in
/// minutes rather than a rebuild. They are **inputs to this module**, not a parallel path: an
/// override that is set moves the number this module answers with, and every answer still passes
/// the same clamps. `None` everywhere reproduces the shipped defaults exactly.
///
/// `sink_buffer_ms` / `sink_latency_ms` are the two #209 added: they are the terms the platform
/// sink's ring buffer is built from, and they are what the A/B sweeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioOverrides {
    /// `PHOTON_AUDIO_QUEUE_MS` — the decoded-audio queue's `max-size-time`.
    pub queue_ms: Option<u32>,
    /// `PHOTON_AUDIO_QUEUE_LEAKY` — the decoded-audio queue's drop policy.
    pub queue_leaky: Option<QueueLeaky>,
    /// `PHOTON_AUDIO_SINK_SYNC` — whether the platform sink renders on the pipeline clock.
    /// `false` renders as fast as data arrives, which trades away every drift diagnostic for a
    /// sink that can never itself be the reason audio falls behind.
    pub sink_sync: Option<bool>,
    /// `PHOTON_AUDIO_SINK_BUFFER_MS` — `GstAudioBaseSink`'s `buffer-time`, the ring #209 found
    /// nobody was setting.
    pub sink_buffer_ms: Option<u32>,
    /// `PHOTON_AUDIO_SINK_LATENCY_MS` — `GstAudioBaseSink`'s `latency-time`, one write to the
    /// device.
    pub sink_latency_ms: Option<u32>,
}

impl AudioOverrides {
    /// Parse the five variables from their raw string values.
    ///
    /// Pure: the caller reads the environment (or a test hands in literals) and this decides what
    /// the strings mean. Unset, empty, non-numeric, zero, and unrecognized all read as **unset**
    /// rather than as a value, so a typo in a diagnostic variable can never quietly build an
    /// audio path nobody chose. Clamping happens later, in [`DelayBudget`]; this only parses.
    pub fn from_raw(
        queue_ms: Option<&str>,
        queue_leaky: Option<&str>,
        sink_sync: Option<&str>,
        sink_buffer_ms: Option<&str>,
        sink_latency_ms: Option<&str>,
    ) -> Self {
        Self {
            queue_ms: parse_positive_ms(queue_ms),
            queue_leaky: queue_leaky.and_then(QueueLeaky::from_env_name),
            sink_sync: parse_bool(sink_sync),
            sink_buffer_ms: parse_positive_ms(sink_buffer_ms),
            sink_latency_ms: parse_positive_ms(sink_latency_ms),
        }
    }
}

/// A millisecond count that is only a value when it is a positive integer. Whitespace a shell
/// script leaves behind (`PHOTON_AUDIO_QUEUE_MS="150 "`) is trimmed.
fn parse_positive_ms(raw: Option<&str>) -> Option<u32> {
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
}

/// `true`/`false` and `1`/`0`. Anything else is unset.
fn parse_bool(raw: Option<&str>) -> Option<bool> {
    match raw.map(str::trim) {
        Some("true") | Some("1") => Some(true),
        Some("false") | Some("0") => Some(false),
        _ => None,
    }
}

/// One ~1 Hz reading of the audio path, every field measured locally.
///
/// There is deliberately no field here that only RTCP could fill. `mod.rs` rejected RTCP-driven
/// A/V clock coupling and #217 keeps that decision: this module answers from what the client can
/// see on its own side of the wire, so its answer can never become a reason to reopen it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioPathMeasurement {
    /// How much decoded audio is sitting in the queue in front of the sink, in milliseconds —
    /// the queue's `current-level-time`.
    pub decoded_queue_residency_ms: f64,
    /// What the sink itself needs between receiving a buffer and rendering it, in milliseconds:
    /// the min of its latency query **less the min the element feeding it reports** (#225). A
    /// sink's latency answer is the whole chain above it, jitter buffer included, so taking it
    /// whole would count every upstream stage a second time on top of `jitter_latency_ms`.
    ///
    /// `None` when that step could not be read, in which case the programmed `latency-time` is
    /// used instead. A *zero* or negative step belongs in that same `None`: an unclocked sink
    /// answers 0 because it has no defined relationship to the pipeline clock, not because it
    /// renders instantly, and it still holds its ring. The engine-side probe normalizes that
    /// before it gets here.
    pub sink_render_latency_ms: Option<f64>,
    /// Where the video controller currently sits. The audio budget is defined relative to this:
    /// audio that leads the speaker by more than video leads the display is delay nobody asked
    /// for.
    pub video_playout_target_ms: u32,
}

impl AudioPathMeasurement {
    /// How far ahead of the speaker the audio path is sitting, in milliseconds — every stage of
    /// it, summed once, here.
    ///
    /// Three terms, and all three are load-bearing:
    ///
    /// 1. **The receive jitter depth** `depths.jitter_latency_ms`. Taken from what is programmed
    ///    rather than measured, because the audio jitter buffer holds one depth for the session
    ///    by construction. It used to be left out, which biased every verdict toward `trim`: the
    ///    lead was compared against a budget while silently under-counting itself by 80 ms.
    ///    The ear experiences it, so it is in the lead.
    /// 2. **Decoded-queue residency**, measured from the queue's `current-level-time`.
    /// 3. **The sink's own render latency** — its latency answer less its upstream's (never the
    ///    whole answer, which already holds terms 1 and everything between: #225's double
    ///    count), falling back to what was programmed into it when that step cannot be read.
    ///    Not zero: a sink that has not been asked still holds its ring.
    ///
    /// This is the number the #209 A/B reads, and [`DelayBudget::reevaluate`] judges the same one,
    /// so a `photon-audio:` line and a `budget=` verdict can never disagree about what was
    /// measured.
    pub fn lead_ms(&self, depths: &AudioDepths) -> f64 {
        f64::from(depths.jitter_latency_ms)
            + self.decoded_queue_residency_ms
            + self
                .sink_render_latency_ms
                .unwrap_or(depths.sink_latency_ms())
    }
}

/// The depths the media engine programs — one field per property it sets.
///
/// Units are the ones GStreamer takes, converted here once, so no call site does arithmetic on a
/// number whose unit it had to infer: `queue`'s `max-size-time` is nanoseconds, and
/// `GstAudioBaseSink`'s `buffer-time` / `latency-time` are microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioDepths {
    /// `rtpjitterbuffer`'s `latency` on the audio peer connection, in milliseconds.
    pub jitter_latency_ms: u32,
    /// The decoded-audio queue's `max-size-time`, in nanoseconds. A bound against a stalled
    /// sink, not a latency target: with a non-dropping queue the actual depth tracks how far the
    /// sink lags real time, and this only caps how far that can grow.
    pub queue_max_size_time_ns: u64,
    /// The decoded-audio queue's `leaky` policy.
    pub queue_leaky: QueueLeaky,
    /// The platform sink's `buffer-time` (ring size), in microseconds.
    pub sink_buffer_time_us: u64,
    /// The platform sink's `latency-time` (one device write), in microseconds.
    pub sink_latency_time_us: u64,
    /// Whether the platform sink renders on the pipeline clock.
    pub sink_sync: bool,
}

impl AudioDepths {
    /// The sink ring in milliseconds, for a diagnostics line or a comparison against a
    /// measurement.
    pub fn sink_buffer_ms(&self) -> f64 {
        self.sink_buffer_time_us as f64 / 1_000.0
    }

    /// The sink's render period in milliseconds.
    pub fn sink_latency_ms(&self) -> f64 {
        self.sink_latency_time_us as f64 / 1_000.0
    }

    /// The decoded queue's ceiling in milliseconds.
    pub fn queue_max_ms(&self) -> f64 {
        self.queue_max_size_time_ns as f64 / 1_000_000.0
    }
}

/// Receive jitter depth the audio peer connection holds for the session, and the floor below
/// which no override or proposal may take it. Both are 80 ms in this PR — see the module docs.
pub const DEFAULT_JITTER_LATENCY_MS: u32 = 80;
/// See [`DEFAULT_JITTER_LATENCY_MS`].
pub const JITTER_LATENCY_FLOOR_MS: u32 = 80;
/// A jitter depth past this is not a diagnostic, it is a mistake.
const JITTER_LATENCY_CEILING_MS: u32 = 400;

/// Decoded-audio slack, in milliseconds. Generous headroom above the steady-state depth observed
/// in practice; it exists to bound a stalled sink, not to describe normal operation.
pub const DEFAULT_QUEUE_MS: u32 = 500;
/// One Opus frame at the host's framing. A queue that cannot hold a single frame is not a queue.
const QUEUE_FLOOR_MS: u32 = 10;
/// A decoded-audio queue past this stops being a stall bound and becomes a memory leak with a
/// schedule.
const QUEUE_CEILING_MS: u32 = 5_000;

/// The platform sink's ring, in microseconds. `GstAudioBaseSink` defaults to 200 000 — the term
/// #209 identified as never set, and the bulk of the measured lead. 60 ms is the low end of the
/// 40–60 ms #209 nominated, chosen at the top of that range because the first change should be
/// the one that is safe to ship, not the one that measures best on a clean LAN.
pub const DEFAULT_SINK_BUFFER_US: u64 = 60_000;
/// One write to the device, in microseconds. `GstAudioBaseSink`'s own default, kept: it is a
/// render period, not a queue, and shortening it buys latency only in exchange for wakeups.
pub const DEFAULT_SINK_LATENCY_US: u64 = 10_000;
/// A render period below this asks the audio thread for more wakeups than a client should.
const SINK_LATENCY_FLOOR_US: u64 = 2_000;
/// A render period past this is not a diagnostic, it is a mistake — four Opus frames per device
/// write is already far outside anything a low-latency client wants.
///
/// It is its own number rather than borrowing the ring's default, which is what it used to do.
/// Coupling them meant `PHOTON_AUDIO_SINK_LATENCY_MS=100` raised the *ring* to 120 ms (twice the
/// clamped period) even when the same operator had asked for a 40 ms ring — an override making
/// latency worse in the direction it was set to improve it.
const SINK_LATENCY_CEILING_US: u64 = 40_000;
/// A ring larger than this is the default this module exists to replace.
const SINK_BUFFER_CEILING_US: u64 = 200_000;
/// A ring must hold at least this many render periods, or the sink starves between writes.
const SINK_BUFFER_PERIODS: u64 = 2;

// The ring clamp's lower bound is derived from the clamped render period, so a period ceiling
// that could push that bound above the ring ceiling would make `clamp` panic (`min > max`).
// Checked here, at compile time, rather than left as a relationship between two constants that
// a later edit to either one could silently break.
const _: () = assert!(SINK_LATENCY_CEILING_US * SINK_BUFFER_PERIODS <= SINK_BUFFER_CEILING_US);

/// The most of the sink ring one proposal may give back, as a fraction denominator: at most half
/// of what is currently programmed.
///
/// The measured excess is mostly *not* the ring's — it is dominated by decoded-queue residency,
/// which `buffer-time` does not control. Handing the whole excess to the one term that can move
/// attributes to the sink a delay that belongs to the queue, and with #209's numbers it slams the
/// ring straight to its two-period floor on a single 1 Hz reading. A bounded step still converges
/// (each tick re-measures), and it cannot overshoot on one noisy sample.
const SINK_BUFFER_TRIM_DIVISOR: u64 = 2;

/// How far the measured lead may exceed the budget before a proposal is worth making.
///
/// Four Opus frames. Below that the difference is inside what a 1 Hz sample of a queue level can
/// tell you, and proposing a sink rebuild on it would trade a real audible gap for an
/// unmeasurable latency gain.
const LEAD_DEADBAND_MS: f64 = 40.0;

/// The one owner of the audio path's delay decision.
///
/// Built once per engine from the parsed overrides and then asked two questions: what to program
/// when a branch (or a replacement sink) is built, and — on the engine's 1 Hz tick — whether a
/// fresh measurement is far enough from the budget to be worth acting on.
#[derive(Debug, Clone, Copy, Default)]
pub struct DelayBudget {
    overrides: AudioOverrides,
}

impl DelayBudget {
    pub fn new(overrides: AudioOverrides) -> Self {
        Self { overrides }
    }

    /// The overrides this budget was built from, for a diagnostics line that wants to say which
    /// numbers were chosen and which were asked for.
    pub fn overrides(&self) -> AudioOverrides {
        self.overrides
    }

    /// The depths to build with: at branch-build time, and again on an output-device swap.
    ///
    /// Infallible by construction. Every term has a default, every override is clamped, and the
    /// result satisfies the invariants [`Self::sanitize`] enforces — so a caller never has to
    /// decide what to do when the policy has no answer, because it always does.
    pub fn initial(&self) -> AudioDepths {
        self.sanitize(AudioDepths {
            jitter_latency_ms: DEFAULT_JITTER_LATENCY_MS,
            queue_max_size_time_ns: u64::from(self.overrides.queue_ms.unwrap_or(DEFAULT_QUEUE_MS))
                * 1_000_000,
            queue_leaky: self.overrides.queue_leaky.unwrap_or_default(),
            sink_buffer_time_us: self
                .overrides
                .sink_buffer_ms
                .map_or(DEFAULT_SINK_BUFFER_US, |ms| u64::from(ms) * 1_000),
            sink_latency_time_us: self
                .overrides
                .sink_latency_ms
                .map_or(DEFAULT_SINK_LATENCY_US, |ms| u64::from(ms) * 1_000),
            sink_sync: self.overrides.sink_sync.unwrap_or(true),
        })
    }

    /// Whether a fresh measurement asks for different depths. `None` means hold.
    ///
    /// Conservative on purpose (#217 puts an adaptive audio controller out of scope): the jitter
    /// depth and the decoded-queue bound are never moved, and the only proposal this can make is
    /// a smaller sink ring. `None` whenever the measurement is inside [`LEAD_DEADBAND_MS`] of
    /// what `current` already implies, and whenever the ring is already as small as the
    /// invariants allow.
    ///
    /// ## Why the step is bounded rather than the whole excess
    ///
    /// The excess is a property of the *path*, and the ring is one stage of it — usually the
    /// smaller one. On #209's numbers the decoded queue holds ~220 ms against a 60 ms ring, so
    /// subtracting the whole excess from `buffer-time` would charge the sink for delay the queue
    /// is holding and drive the ring to its two-period floor on one sample. So a proposal gives
    /// back at most half the current ring ([`SINK_BUFFER_TRIM_DIVISOR`]), and the next tick
    /// re-measures: a genuine excess converges over a few seconds, and a single noisy reading
    /// cannot overshoot.
    ///
    /// A proposal is a *rebuild* request. `GstAudioBaseSink` latches `buffer-time` and
    /// `latency-time` when it opens the device, so the engine applies this through the same
    /// output-sink replacement path a device change uses, or logs it and applies nothing.
    pub fn reevaluate(&self, current: AudioDepths, m: AudioPathMeasurement) -> Option<AudioDepths> {
        let excess_ms = m.lead_ms(&current) - implied_lead_ms(&current, &m);
        if !excess_ms.is_finite() || excess_ms <= LEAD_DEADBAND_MS {
            return None;
        }
        let excess_us = (excess_ms * 1_000.0) as u64;
        let trim_us = excess_us.min(current.sink_buffer_time_us / SINK_BUFFER_TRIM_DIVISOR);
        let proposed = self.sanitize(AudioDepths {
            sink_buffer_time_us: current.sink_buffer_time_us.saturating_sub(trim_us),
            ..current
        });
        (proposed != self.sanitize(current)).then_some(proposed)
    }

    /// Every invariant this module owns, in one place, applied to every answer it gives.
    ///
    /// - the queue never drops unless an override explicitly asked it to (#208);
    /// - the jitter depth never falls below its floor;
    /// - the decoded queue holds at least one Opus frame;
    /// - both sink terms are nonzero, and the ring holds at least two render periods;
    /// - nothing exceeds a ceiling that would make it a fault rather than a diagnostic.
    fn sanitize(&self, depths: AudioDepths) -> AudioDepths {
        let sink_latency_time_us = depths
            .sink_latency_time_us
            .clamp(SINK_LATENCY_FLOOR_US, SINK_LATENCY_CEILING_US);
        // Raising the ring to two render periods can *increase* latency, and does so deliberately:
        // an operator asking for a 100 ms render period inside a 40 ms ring has asked for a sink
        // that starves between writes. The invariant wins over the override, which is what makes
        // it an invariant.
        let sink_buffer_time_us = depths.sink_buffer_time_us.clamp(
            SINK_BUFFER_PERIODS * sink_latency_time_us,
            SINK_BUFFER_CEILING_US,
        );
        // Clamped in milliseconds as `u64`, before any narrowing: a `queue_max_size_time_ns` past
        // ~4.3e15 would wrap a `u32` cast and land *inside* the range, turning an absurd value
        // into a plausible one instead of clamping it.
        let queue_ms = (depths.queue_max_size_time_ns / 1_000_000)
            .clamp(u64::from(QUEUE_FLOOR_MS), u64::from(QUEUE_CEILING_MS));
        AudioDepths {
            jitter_latency_ms: depths
                .jitter_latency_ms
                .clamp(JITTER_LATENCY_FLOOR_MS, JITTER_LATENCY_CEILING_MS),
            queue_max_size_time_ns: queue_ms * 1_000_000,
            // Not carried through from `depths`: the only thing that may ask the decoded-audio
            // queue to drop is an operator setting `PHOTON_AUDIO_QUEUE_LEAKY`, so no proposal and
            // no round-trip through a caller's struct can introduce one.
            queue_leaky: self.overrides.queue_leaky.unwrap_or_default(),
            sink_buffer_time_us,
            sink_latency_time_us,
            sink_sync: depths.sink_sync,
        }
    }
}

/// How far ahead it is *allowed* to sit: as far as video already leads the display, plus the
/// sink's own irreducible render period.
///
/// The render period is in here and not in the "allowance" sense — it is the one term of the lead
/// that cannot be given back at all, so charging the audio path for it would make every session
/// permanently over budget by a fixed amount. Everything else is compared against what video is
/// already paying, which is the whole of the budget: audio delay is only excessive relative to the
/// delay the other half of the session is holding.
fn implied_lead_ms(current: &AudioDepths, m: &AudioPathMeasurement) -> f64 {
    f64::from(m.video_playout_target_ms) + current.sink_latency_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget() -> DelayBudget {
        DelayBudget::new(AudioOverrides::default())
    }

    fn measurement(queue_ms: f64, sink_ms: Option<f64>, video_ms: u32) -> AudioPathMeasurement {
        AudioPathMeasurement {
            decoded_queue_residency_ms: queue_ms,
            sink_render_latency_ms: sink_ms,
            video_playout_target_ms: video_ms,
        }
    }

    /// The point of #217: the sink's ring is a term this codebase programs, not one it inherits.
    /// `GstAudioBaseSink` defaults to 200 ms / 10 ms and nothing was setting either, which is
    /// where the bulk of #209's ~220 ms lead came from.
    #[test]
    fn default_depths_program_the_sink_ring_explicitly() {
        let depths = budget().initial();
        assert_eq!(depths.sink_buffer_time_us, 60_000);
        assert_eq!(depths.sink_latency_time_us, 10_000);
        assert_ne!(
            depths.sink_buffer_time_us, 200_000,
            "200 ms is the GstAudioBaseSink default this module exists to replace"
        );
        assert!(depths.sink_sync, "the sink renders on the pipeline clock");
    }

    /// #209 says change the sink first and only then touch the jitter figure, so the default is
    /// the 80 ms the engine has always held.
    #[test]
    fn the_default_jitter_depth_is_the_one_the_engine_already_held() {
        assert_eq!(budget().initial().jitter_latency_ms, 80);
    }

    #[test]
    fn the_default_queue_bounds_a_stalled_sink_at_five_hundred_milliseconds() {
        let depths = budget().initial();
        assert_eq!(depths.queue_max_size_time_ns, 500_000_000);
        assert_eq!(depths.queue_max_ms(), 500.0);
    }

    /// #208: zero drops. A dropped decoded-audio buffer is audible corruption, not delay.
    #[test]
    fn an_override_cannot_make_the_queue_drop_unless_asked() {
        assert_eq!(budget().initial().queue_leaky, QueueLeaky::No);

        // Every other override set, and the queue still does not drop.
        let noisy = DelayBudget::new(AudioOverrides {
            queue_ms: Some(120),
            queue_leaky: None,
            sink_sync: Some(false),
            sink_buffer_ms: Some(40),
            sink_latency_ms: Some(5),
        });
        assert_eq!(noisy.initial().queue_leaky, QueueLeaky::No);
    }

    #[test]
    fn an_override_that_does_ask_is_honoured() {
        let leaky = DelayBudget::new(AudioOverrides {
            queue_leaky: Some(QueueLeaky::Downstream),
            ..AudioOverrides::default()
        });
        assert_eq!(leaky.initial().queue_leaky, QueueLeaky::Downstream);
    }

    #[test]
    fn the_leaky_nicks_are_the_ones_gstreamer_takes() {
        assert_eq!(QueueLeaky::No.as_gst_nick(), "no");
        assert_eq!(QueueLeaky::Downstream.as_gst_nick(), "downstream");
        assert_eq!(QueueLeaky::Upstream.as_gst_nick(), "upstream");
    }

    /// The env vocabulary is `none`, not `no`; the `GstQueueLeaky` vocabulary is `no`. The two
    /// have always differed and this module is where the translation lives.
    #[test]
    fn the_env_spelling_and_the_gstreamer_spelling_are_translated_not_confused() {
        let parsed = AudioOverrides::from_raw(None, Some("none"), None, None, None);
        assert_eq!(parsed.queue_leaky, Some(QueueLeaky::No));
        assert_eq!(
            DelayBudget::new(parsed).initial().queue_leaky.as_gst_nick(),
            "no"
        );
    }

    #[test]
    fn the_jitter_depth_never_falls_below_its_floor() {
        let budget = budget();
        let sunk = AudioDepths {
            jitter_latency_ms: 5,
            ..budget.initial()
        };
        // Anything that round-trips through the budget comes back at or above the floor.
        assert_eq!(
            budget.sanitize(sunk).jitter_latency_ms,
            JITTER_LATENCY_FLOOR_MS
        );
        assert!(budget.initial().jitter_latency_ms >= JITTER_LATENCY_FLOOR_MS);
    }

    #[test]
    fn a_queue_shorter_than_one_opus_frame_is_raised_to_one() {
        let tiny = DelayBudget::new(AudioOverrides {
            queue_ms: Some(1),
            ..AudioOverrides::default()
        });
        assert_eq!(tiny.initial().queue_max_ms(), 10.0);
    }

    #[test]
    fn an_absurd_queue_override_is_clamped_rather_than_trusted() {
        let absurd = DelayBudget::new(AudioOverrides {
            queue_ms: Some(600_000),
            ..AudioOverrides::default()
        });
        assert_eq!(absurd.initial().queue_max_ms(), 5_000.0);
    }

    #[test]
    fn the_sink_ring_always_holds_at_least_two_render_periods() {
        // A ring asked for below two render periods is raised, not accepted.
        let starved = DelayBudget::new(AudioOverrides {
            sink_buffer_ms: Some(5),
            sink_latency_ms: Some(10),
            ..AudioOverrides::default()
        });
        let depths = starved.initial();
        assert!(depths.sink_buffer_time_us >= 2 * depths.sink_latency_time_us);
        assert_eq!(depths.sink_buffer_time_us, 20_000);
    }

    #[test]
    fn both_sink_terms_are_always_nonzero() {
        for overrides in [
            AudioOverrides::default(),
            AudioOverrides {
                sink_buffer_ms: Some(1),
                sink_latency_ms: Some(1),
                ..AudioOverrides::default()
            },
        ] {
            let depths = DelayBudget::new(overrides).initial();
            assert!(depths.sink_buffer_time_us > 0);
            assert!(depths.sink_latency_time_us > 0);
        }
    }

    /// Milliseconds in, GStreamer's units out — converted once, here, so no call site has to
    /// infer a unit from a property name.
    #[test]
    fn overrides_arrive_in_milliseconds_and_leave_in_the_units_gstreamer_takes() {
        let depths = DelayBudget::new(AudioOverrides {
            queue_ms: Some(250),
            sink_buffer_ms: Some(40),
            sink_latency_ms: Some(8),
            ..AudioOverrides::default()
        })
        .initial();
        assert_eq!(depths.queue_max_size_time_ns, 250_000_000);
        assert_eq!(depths.sink_buffer_time_us, 40_000);
        assert_eq!(depths.sink_latency_time_us, 8_000);
    }

    /// A typo in a diagnostic variable must not quietly build an audio path nobody chose.
    #[test]
    fn an_unusable_override_reads_as_unset() {
        let parsed = AudioOverrides::from_raw(
            Some("0"),
            Some("sideways"),
            Some("yes"),
            Some("not a number"),
            Some(""),
        );
        assert_eq!(parsed, AudioOverrides::default());
        assert_eq!(DelayBudget::new(parsed).initial(), budget().initial());
    }

    #[test]
    fn a_valid_override_survives_the_whitespace_a_shell_leaves_behind() {
        let parsed = AudioOverrides::from_raw(
            Some(" 150 "),
            Some(" downstream "),
            Some(" false "),
            Some(" 40 "),
            Some(" 8 "),
        );
        assert_eq!(
            parsed,
            AudioOverrides {
                queue_ms: Some(150),
                queue_leaky: Some(QueueLeaky::Downstream),
                sink_sync: Some(false),
                sink_buffer_ms: Some(40),
                sink_latency_ms: Some(8),
            }
        );
    }

    #[test]
    fn the_sink_sync_override_reaches_the_answer() {
        let unclocked = DelayBudget::new(AudioOverrides {
            sink_sync: Some(false),
            ..AudioOverrides::default()
        });
        assert!(!unclocked.initial().sink_sync);
        assert!(budget().initial().sink_sync);
    }

    /// The lead is every stage the ear waits through, jitter depth included. Leaving the 80 ms
    /// jitter buffer out biased every verdict toward `trim`, because the lead was judged against
    /// a budget while under-counting itself by a fixed 80 ms.
    #[test]
    fn the_lead_counts_the_jitter_depth_the_ear_waits_through() {
        let current = budget().initial();
        assert_eq!(current.jitter_latency_ms, 80);
        // 80 jitter + 30 queue + 12 sink.
        assert_eq!(measurement(30.0, Some(12.0), 100).lead_ms(&current), 122.0);
        // An unanswered latency query reads as the programmed 10 ms `latency-time`, not as zero.
        assert_eq!(measurement(30.0, None, 100).lead_ms(&current), 120.0);
    }

    #[test]
    fn reevaluate_holds_inside_the_deadband() {
        let budget = budget();
        let current = budget.initial();
        // Budget = video 100 + render period 10 = 110 ms. Lead = 80 jitter + 15 queue + 10 sink
        // = 105 ms, which is under budget outright.
        assert_eq!(
            budget.reevaluate(current, measurement(15.0, Some(10.0), 100)),
            None
        );
        // And 145 ms is 35 ms over — inside the 40 ms deadband, so still a hold.
        assert_eq!(
            budget.reevaluate(current, measurement(55.0, Some(10.0), 100)),
            None
        );
    }

    /// #209's own numbers, pinned: a 220 ms decoded queue behind an 80 ms jitter buffer in front
    /// of a 10 ms render period, against a video target of 100 ms.
    ///
    /// The expected ring is written as an independent literal rather than derived from the
    /// constants, so a change to the trim rule has to be re-justified here instead of quietly
    /// recomputing its own expectation.
    #[test]
    fn reevaluate_trims_the_sink_ring_when_the_lead_exceeds_the_budget() {
        let budget = budget();
        let current = budget.initial();
        assert_eq!(current.sink_buffer_time_us, 60_000);
        let m = measurement(220.0, Some(10.0), 100);
        assert_eq!(
            m.lead_ms(&current),
            310.0,
            "80 jitter + 220 queue + 10 sink"
        );

        let proposal = budget
            .reevaluate(current, m)
            .expect("a 200 ms excess is worth a proposal");
        // 200 ms of excess, but at most half the current 60 ms ring may be given back in one
        // step: 60 ms -> 30 ms, not a slam to the 20 ms two-period floor.
        assert_eq!(proposal.sink_buffer_time_us, 30_000);
        assert_eq!(proposal.sink_latency_time_us, 10_000);
        assert!(proposal.sink_buffer_time_us >= 2 * proposal.sink_latency_time_us);
    }

    /// The step is bounded per proposal, so an excess far larger than the ring converges over
    /// ticks instead of collapsing it on one reading.
    #[test]
    fn a_huge_excess_still_only_gives_back_half_the_ring() {
        let budget = budget();
        let mut current = budget.initial();
        assert_eq!(current.sink_buffer_time_us, 60_000);
        // A 2 s decoded queue: the excess dwarfs the ring several times over.
        let m = measurement(2_000.0, Some(10.0), 100);
        for expected_us in [30_000, 20_000] {
            current = budget
                .reevaluate(current, m)
                .expect("an excess this large always proposes");
            assert_eq!(current.sink_buffer_time_us, expected_us);
        }
        // 20 ms is the two-period floor; there is nothing left to give.
        assert_eq!(budget.reevaluate(current, m), None);
    }

    #[test]
    fn reevaluate_holds_the_jitter_and_queue_depths() {
        let budget = budget();
        let current = budget.initial();
        let proposal = budget
            .reevaluate(current, measurement(400.0, Some(10.0), 100))
            .expect("a 380 ms excess is worth a proposal");
        assert_eq!(proposal.jitter_latency_ms, current.jitter_latency_ms);
        assert_eq!(
            proposal.queue_max_size_time_ns,
            current.queue_max_size_time_ns
        );
        assert_eq!(proposal.sink_sync, current.sink_sync);
    }

    /// A proposal is still an answer from this module, so it obeys the same invariants — no
    /// proposal can turn the decoded queue into a dropping one.
    #[test]
    fn reevaluate_never_proposes_a_dropping_queue() {
        let budget = budget();
        let smuggled = AudioDepths {
            queue_leaky: QueueLeaky::Downstream,
            ..budget.initial()
        };
        let proposal = budget
            .reevaluate(smuggled, measurement(400.0, Some(10.0), 100))
            .expect("a 380 ms excess is worth a proposal");
        assert_eq!(proposal.queue_leaky, QueueLeaky::No);
    }

    /// Nothing left to give: the ring is already at two render periods, so the excess is real
    /// and this module has no answer for it. Saying so is the honest response — proposing a
    /// rebuild that changes nothing would cost a device close/open per tick.
    #[test]
    fn reevaluate_holds_when_the_ring_is_already_at_its_floor() {
        let budget = budget();
        let floored = budget.sanitize(AudioDepths {
            sink_buffer_time_us: 0,
            ..budget.initial()
        });
        assert_eq!(floored.sink_buffer_time_us, 20_000);
        assert_eq!(
            budget.reevaluate(floored, measurement(400.0, Some(10.0), 100)),
            None
        );
    }

    /// The sink answers a latency query only once it has rendered; before that the measurement
    /// falls back to what was programmed rather than treating the term as zero.
    #[test]
    fn a_sink_that_does_not_answer_its_latency_is_read_from_what_was_programmed() {
        let budget = budget();
        let current = budget.initial();
        assert_eq!(
            budget.reevaluate(current, measurement(220.0, None, 100)),
            budget.reevaluate(current, measurement(220.0, Some(10.0), 100)),
            "an unanswered latency query reads as the programmed 10 ms latency-time"
        );
    }

    /// A measurement that is not a number is not evidence. It must not move the budget, and it
    /// must not panic.
    #[test]
    fn an_unreadable_measurement_holds() {
        let budget = budget();
        let current = budget.initial();
        assert_eq!(
            budget.reevaluate(current, measurement(f64::NAN, Some(10.0), 100)),
            None
        );
    }

    /// The budget is defined against the video target, so the same audio path is over budget or
    /// not depending on what video is holding. That is what makes this a *shared* policy rather
    /// than an audio constant with extra steps.
    #[test]
    fn the_budget_moves_with_the_video_playout_target() {
        let budget = budget();
        let current = budget.initial();
        // 80 jitter + 30 queue + 10 sink = 120 ms of lead, held constant across both halves.
        let lead = measurement(30.0, Some(10.0), 60);
        assert_eq!(lead.lead_ms(&current), 120.0);
        assert!(
            budget.reevaluate(current, lead).is_some(),
            "120 ms against a 70 ms budget is 50 ms over"
        );
        let deeper_video = AudioPathMeasurement {
            video_playout_target_ms: 100,
            ..lead
        };
        assert_eq!(
            budget.reevaluate(current, deeper_video),
            None,
            "the same audio path is inside budget when video holds 100 ms"
        );
    }

    /// A render period ceiling of its own (#221 review): asking for a 100 ms period inside a
    /// 40 ms ring used to clamp the *ring* up to 120 ms — an override set to reduce latency
    /// increasing it. The period is now clamped to its own ceiling first.
    #[test]
    fn an_absurd_render_period_is_clamped_before_it_can_inflate_the_ring() {
        let depths = DelayBudget::new(AudioOverrides {
            sink_latency_ms: Some(100),
            sink_buffer_ms: Some(40),
            ..AudioOverrides::default()
        })
        .initial();
        assert_eq!(
            depths.sink_latency_time_us, 40_000,
            "a 100 ms render period is clamped to the 40 ms ceiling"
        );
        assert_eq!(
            depths.sink_buffer_time_us, 80_000,
            "and the ring is raised only as far as two of those periods, not to 120 ms"
        );
        assert!(depths.sink_buffer_time_us >= 2 * depths.sink_latency_time_us);
    }

    /// The ring's lower clamp is derived from the clamped render period, so the two ceilings have
    /// to stay compatible or `clamp` panics with `min > max`. The relationship itself is a
    /// `const` assertion above; this drives the worst case through the real code path, which is
    /// the half a compile-time check cannot cover.
    #[test]
    fn the_largest_render_period_still_fits_inside_the_ring_ceiling() {
        let depths = DelayBudget::new(AudioOverrides {
            sink_latency_ms: Some(u32::MAX / 1_000),
            sink_buffer_ms: Some(u32::MAX / 1_000),
            ..AudioOverrides::default()
        })
        .initial();
        assert_eq!(depths.sink_latency_time_us, SINK_LATENCY_CEILING_US);
        assert_eq!(depths.sink_buffer_time_us, SINK_BUFFER_CEILING_US);
    }

    /// A queue depth large enough to wrap a `u32` millisecond cast must clamp, not fold back
    /// inside the range and read as plausible.
    #[test]
    fn a_queue_depth_past_the_width_of_a_u32_still_clamps() {
        let budget = budget();
        let absurd = budget.sanitize(AudioDepths {
            queue_max_size_time_ns: u64::MAX,
            ..budget.initial()
        });
        assert_eq!(absurd.queue_max_ms(), 5_000.0);
    }
}
