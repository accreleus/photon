//! The host -> client audio path: its delay policy inputs, its branch, its diagnostics, and
//! the output-device seam.
//!
//! Lifted out of [`super`] so the engine module holds signaling, negotiation, and the video
//! path, and one sibling holds audio. Nothing here is platform-specific: the two elements that
//! genuinely differ per operating system — the sink factory and the device-provider vocabulary —
//! are still answered by [`super::platform`].
//!
//! The delay decision itself is no longer here: [`crate::delay_budget`] owns it, and this
//! module is the GStreamer plumbing that programs the answer onto real elements (#217).

use super::*;

use crate::delay_budget::{AudioDepths, AudioOverrides, AudioPathMeasurement, DelayBudget};

static DELAY_BUDGET: OnceLock<DelayBudget> = OnceLock::new();

/// The process-lifetime [`DelayBudget`], built and logged once on first use (engine init).
///
/// This is the whole of the environment seam: `std::env` is read here, in five lines, and
/// [`AudioOverrides::from_raw`] decides what the strings mean. Everything downstream asks the
/// budget, so an override can never be a second path that disagrees with the policy.
pub(super) fn delay_budget() -> DelayBudget {
    *DELAY_BUDGET.get_or_init(|| {
        let raw = |name: &str| std::env::var(name).ok();
        let queue_ms = raw("PHOTON_AUDIO_QUEUE_MS");
        let queue_leaky = raw("PHOTON_AUDIO_QUEUE_LEAKY");
        let sink_sync = raw("PHOTON_AUDIO_SINK_SYNC");
        let sink_buffer_ms = raw("PHOTON_AUDIO_SINK_BUFFER_MS");
        let sink_latency_ms = raw("PHOTON_AUDIO_SINK_LATENCY_MS");
        let budget = DelayBudget::new(AudioOverrides::from_raw(
            queue_ms.as_deref(),
            queue_leaky.as_deref(),
            sink_sync.as_deref(),
            sink_buffer_ms.as_deref(),
            sink_latency_ms.as_deref(),
        ));
        let depths = budget.initial();
        crate::log_line!(
            "photon-gstreamer: delay budget jitter_ms={} queue_ms={:.0} queue_leaky={} \
             sink_buffer_ms={:.0} sink_latency_ms={:.0} sink_sync={} \
             (PHOTON_AUDIO_QUEUE_MS={} PHOTON_AUDIO_QUEUE_LEAKY={} PHOTON_AUDIO_SINK_SYNC={} \
             PHOTON_AUDIO_SINK_BUFFER_MS={} PHOTON_AUDIO_SINK_LATENCY_MS={})",
            depths.jitter_latency_ms,
            depths.queue_max_ms(),
            depths.queue_leaky.as_gst_nick(),
            depths.sink_buffer_ms(),
            depths.sink_latency_ms(),
            depths.sink_sync,
            queue_ms.as_deref().unwrap_or("unset"),
            queue_leaky.as_deref().unwrap_or("unset"),
            sink_sync.as_deref().unwrap_or("unset"),
            sink_buffer_ms.as_deref().unwrap_or("unset"),
            sink_latency_ms.as_deref().unwrap_or("unset"),
        );
        budget
    })
}

/// The receive jitter depth the audio peer connection opens at and holds for the session.
pub(super) fn audio_jitter_latency_ms() -> u32 {
    delay_budget().initial().jitter_latency_ms
}

/// Counts audio the sink actually failed to render (#168).
///
/// ## What this replaced, and why
///
/// The metric used to be wired to the decoded queue's `underrun` signal, on the reasoning that a
/// queue in front of a clocked sink running empty *is* the sink running dry. It is not. A live
/// source feeding a clocked sink empties that queue routinely -- the sink drains at the clock rate
/// and the source refills in packets -- so the signal fires roughly once a second on a perfectly
/// healthy stream. `a_queue_underrun_is_not_the_same_as_the_sink_running_dry` builds the exact
/// branch shape and shows four signals in four seconds while the sink renders every sample. That
/// is why a clean 45 s lab-host session reported ~34 "audio underruns" and a 60 s one reported 50:
/// the number was queue oscillation, and it scaled with session length rather than with anything
/// audible.
///
/// ## What it counts instead
///
/// A clocked sink renders one second of audio per second of pipeline time. So the honest question
/// is whether the audio it has rendered keeps pace with how long the pipeline has been running,
/// and an underrun is that gap *growing*: audio that should have been played and was not.
///
/// Absolute drift is deliberately not the trigger. A stream starts with a fixed offset -- the
/// jitter buffer's depth, the sink's own ring -- and holding a constant offset is exactly what a
/// healthy buffered path does. Only a widening gap means samples were missed.
///
/// ## Why a count and a duration, and not just a count
///
/// A dropout is counted once when the gap *opens*, not once per observation while it stays open.
/// The first version counted per observation, and on a lab-host run where the app died four seconds
/// in and audio never returned it reported 41 "underruns" -- one per tick for the rest of the
/// session. One permanent stall and 41 separate glitches are different defects with different
/// causes, and scoring them identically makes the count useless for the thing a count is for.
///
/// So the count answers "how many times did audio break" and [`Self::stalled_ms`] answers "how
/// much audio was lost". The permanent stall is now 1 dropout and ~41 000 ms stalled; 41 separate
/// glitches would be 41 dropouts and a few hundred ms. Neither number alone separates those two,
/// which is why both are reported.
#[derive(Debug, Default)]
struct AudioUnderrunDetector {
    /// Drift at the previous observation, if there was one.
    last_drift_ms: Option<f64>,
    /// The previous position and running-time readings, kept to spot the two discontinuities that
    /// are not audio loss: a sink swap resets the position, and a base-time redistribution resets
    /// the running time. See [`Self::observe`].
    last_position_ms: Option<f64>,
    last_running_ms: Option<f64>,
    underruns: u64,
    /// Total audio that should have been rendered and was not, in milliseconds: the sum of every
    /// widening of the gap. A gauge, and the honest measure of how bad a dropout was.
    stalled_ms: f64,
    /// Whether the gap is currently open. A dropout is counted on the transition into this state,
    /// so a gap that stays open is one dropout however long it lasts.
    in_gap: bool,
}

/// What one observation was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioSlip {
    /// The sink is keeping pace, or holding a steady offset. The gap, if one was open, is closed.
    Steady,
    /// The gap just opened: this is a new dropout, and the only case that increments the count.
    Opened,
    /// The gap is still widening from a dropout already counted. Adds to the stalled total only.
    Continuing,
    /// The clocks moved for a reason that is not audio loss, so the comparison baseline was
    /// rebuilt. Counts nothing and adds nothing, and deliberately does **not** close an open gap.
    Rebaselined,
}

impl AudioUnderrunDetector {
    /// One frame of the host's 10 ms Opus, and two orders of magnitude above the measured noise.
    ///
    /// The floor has to clear the instrument: position and running time are read a few
    /// microseconds apart and neither is exact. Measured rather than assumed -- across the three
    /// healthy 45 s lab-host runs on `Quasar Bench: Ball` (132 tick-to-tick transitions at 60 and
    /// 120 fps), the drift held at -420.0 ms and never moved by as much as the 0.1 ms the trace
    /// prints to. So observed per-tick noise is under 0.1 ms against a 10 ms threshold.
    ///
    /// It is not set at the noise floor, because the question this metric answers is "did the
    /// user lose audio", and the smallest amount that can be lost is one Opus frame. Anything
    /// below a frame is not a dropout however cleanly it is measured.
    const SLIP_THRESHOLD_MS: f64 = 10.0;

    /// One poll interval, in milliseconds. A position that falls back by more than a whole tick
    /// cannot be the same sink still playing -- see [`Self::observe`].
    const TICK_MS: f64 = STATS_POLL_INTERVAL.as_millis() as f64;

    /// Record one observation, and say what it was.
    ///
    /// `position_ms` is what the sink has rendered; `running_ms` is how long the pipeline has been
    /// playing. Both come from the same tick, so their *difference* is meaningful even though
    /// neither is anchored to anything absolute.
    ///
    /// ## Two discontinuities that are not audio loss
    ///
    /// Both of these move a clock without a sample going missing, and both corrupted the metric
    /// before they were guarded:
    ///
    /// - **The output device changed.** `SetAudioOutput` swaps the sink wholesale, and the new
    ///   sink's `query_position` starts from its own zero. The drift collapses by however far into
    ///   the session the swap happened, which read as one enormous dropout with `stalled_ms`
    ///   approaching the length of the session -- from a user picking a different pair of
    ///   headphones.
    /// - **The clock was lost.** `CLOCK_LOST` is handled by cycling PAUSED -> PLAYING so the
    ///   pipeline redistributes `base_time`, which moves running time *backwards*. That inflated
    ///   the drift, which looked like the sink catching up, which closed an open gap -- so a stall
    ///   spanning a clock loss was counted twice.
    ///
    /// A position falling back by more than a whole poll interval is not the same sink still
    /// playing, and running time never decreases within one base-time epoch. Either means the
    /// baseline describes a world that no longer exists, so it is rebuilt and nothing is counted.
    /// An open gap is deliberately left open: a re-baseline says the clocks moved, not that audio
    /// came back.
    fn observe(&mut self, position_ms: f64, running_ms: f64) -> AudioSlip {
        if !position_ms.is_finite() || !running_ms.is_finite() {
            // An unreadable observation is not evidence either way, and must not close an open
            // gap: a sink that stops answering mid-stall is still stalled.
            return if self.in_gap {
                AudioSlip::Continuing
            } else {
                AudioSlip::Steady
            };
        }

        let sink_swapped = self
            .last_position_ms
            .is_some_and(|last| last - position_ms > Self::TICK_MS);
        let base_time_moved = self.last_running_ms.is_some_and(|last| running_ms < last);
        self.last_position_ms = Some(position_ms);
        self.last_running_ms = Some(running_ms);
        if sink_swapped || base_time_moved {
            self.last_drift_ms = Some(position_ms - running_ms);
            return AudioSlip::Rebaselined;
        }

        let drift = position_ms - running_ms;
        // Positive means the sink fell further behind than it already was, so audio that should
        // have been rendered was not. The first observation has nothing to compare against, and a
        // stream's opening offset is its buffer depth rather than a fault.
        let widened = match self.last_drift_ms {
            Some(previous) => previous - drift,
            None => 0.0,
        };
        self.last_drift_ms = Some(drift);

        if widened <= Self::SLIP_THRESHOLD_MS {
            self.in_gap = false;
            return AudioSlip::Steady;
        }
        self.stalled_ms += widened;
        if self.in_gap {
            AudioSlip::Continuing
        } else {
            self.in_gap = true;
            self.underruns += 1;
            AudioSlip::Opened
        }
    }

    /// Total audio lost, in milliseconds.
    fn stalled_ms(&self) -> f64 {
        self.stalled_ms
    }

    fn underruns(&self) -> u64 {
        self.underruns
    }
}

/// Live observation points on the audio branch, shared with the engine's periodic tick.
///
/// The decoded-audio queue's *level* is an honest reading of playout health: it is sized in
/// decoded time and sits directly in front of the clocked sink, so it is how much audio is ready
/// to render (MED-04). Its `underrun` **signal** is not — that fires when the queue momentarily
/// empties, which a queue feeding a clocked sink does by design. Dropouts are read from the sink
/// instead, by [`AudioUnderrunDetector`].
#[derive(Clone, Default)]
pub(super) struct AudioProbe {
    queue: Arc<Mutex<Option<gst::Element>>>,
    /// The output sink, once the branch exists. Held so the output device can be changed
    /// mid-session (NCR-14 story 30). Replaced wholesale on a device change, so this is the
    /// *current* sink, not the one the branch was built with.
    sink: Arc<Mutex<Option<gst::Element>>>,
    /// The audio pipeline, so a device change can re-plumb it.
    pipeline: Arc<Mutex<Option<gst::Pipeline>>>,
    /// Underruns the sink actually suffered, per [`AudioUnderrunDetector`]. Advanced from the
    /// engine's periodic tick, which is the only place both the rendered position and the
    /// pipeline's running time are read together.
    detector: Arc<Mutex<AudioUnderrunDetector>>,
    /// Times the decoded queue ran empty. **Not** the underrun metric: on a live stream feeding a
    /// clocked sink this fires about once a second while every sample still renders (#168). Kept
    /// because it is a genuine signal about the *queue* -- a sudden change in its rate says the
    /// arrival pattern changed -- and reported as its own `AudioQueueUnderruns` series.
    queue_empties: Arc<AtomicU64>,
    /// The decoded-audio queue's `overrun` signal count: how many times it hit `max-size-time`
    /// and dropped buffered audio under the budget's `queue_leaky` (#audio-jitter-diagnostics).
    overruns: Arc<AtomicU64>,
    /// Buffers the queue pushed downstream toward the sink (survivor count, not what arrived).
    buffers_pushed: Arc<AtomicU64>,
    /// Frames `opusdec` produced, counted at its src pad.
    decoder_frames: Arc<AtomicU64>,
    /// UID of the selected output device; `None` is the system default. Set before the branch
    /// exists by a `SetAudioOutput` that arrived early, and applied when it is built.
    pub(super) selected_output: Arc<Mutex<Option<String>>>,
    /// The host's sound is held silent ([`crate::media_candidate::CandidateCommand::HoldStreamAudio`]):
    /// the shell's launch loader and quick-switch screen cover the picture, and nothing the app
    /// plays under them (Steam's startup sound) is heard. Set before the branch exists by a hold
    /// that arrived early, and read by the branch's silencing probe from the moment it exists.
    held: Arc<std::sync::atomic::AtomicBool>,
    /// #329's decoder stall, read from the 1 Hz counters (`audio_watch`).
    stall: Arc<Mutex<super::audio_watch::DecodeStallDetector>>,
    /// The stall's report, once, waiting for the engine tick to publish it as a diagnostic.
    stall_report: Arc<Mutex<Option<String>>>,
    /// The debug-only per-stage trace (#329), when `PHOTON_AUDIO_PROBE=1`.
    #[cfg(debug_assertions)]
    trace: Arc<Mutex<Option<Arc<super::audio_trace::AudioTrace>>>>,
}

impl AudioProbe {
    /// Hold the host's sound silent, or let it play. The decode, the queue and the sink keep
    /// running either way (a hold is a mute, not a pause), so letting go is immediate and the
    /// audio clock never stops.
    pub(super) fn hold(&self, held: bool) {
        self.held.store(held, Ordering::Relaxed);
    }

    /// Decoded audio currently queued in front of the sink, in milliseconds.
    pub(super) fn depth_ms(&self) -> Option<f64> {
        let queue = self.queue.lock().ok()?.clone()?;
        let level = queue.property::<u64>("current-level-time");
        Some(level as f64 / 1_000_000.0)
    }

    /// The decoded-audio queue's configured `max-size-time`, in milliseconds, or `None` before
    /// the branch is attached.
    fn max_depth_ms(&self) -> Option<f64> {
        let queue = self.queue.lock().ok()?.clone()?;
        let max = queue.property::<u64>("max-size-time");
        Some(max as f64 / 1_000_000.0)
    }

    pub(super) fn underruns(&self) -> u64 {
        self.detector
            .lock()
            .map(|detector| detector.underruns())
            .unwrap_or_default()
    }

    /// Times the decoded queue ran empty. A diagnostic, not a dropout count -- see the field.
    pub(super) fn queue_empties(&self) -> u64 {
        self.queue_empties.load(Ordering::Relaxed)
    }

    /// Total audio the sink failed to render, in milliseconds.
    pub(super) fn stalled_ms(&self) -> f64 {
        self.detector
            .lock()
            .map(|detector| detector.stalled_ms())
            .unwrap_or_default()
    }

    /// Read the audio path and advance the underrun detector. Called once per tick.
    ///
    /// Returns the trace line when there was anything to read. Advancing the detector here rather
    /// than in the trace keeps the metric correct whether or not tracing is on.
    pub(super) fn poll(&self) -> Option<String> {
        let queue_ms = self.depth_ms();
        let position_ms = self
            .sink
            .lock()
            .ok()?
            .clone()
            .and_then(|sink| sink.query_position::<gst::ClockTime>())
            .map(|position| position.nseconds() as f64 / 1_000_000.0);
        let running_ms = self.pipeline.lock().ok()?.clone().and_then(|pipeline| {
            let clock = pipeline.clock()?;
            let now = clock.time();
            let base = pipeline.base_time()?;
            now.checked_sub(base)
                .map(|running| running.nseconds() as f64 / 1_000_000.0)
        });

        let mut slip = AudioSlip::Steady;
        if let (Some(position), Some(running)) = (position_ms, running_ms) {
            if let Ok(mut detector) = self.detector.lock() {
                slip = detector.observe(position, running);
            }
        }

        let drift_ms = match (position_ms, running_ms) {
            (Some(position), Some(running)) => Some(position - running),
            _ => None,
        };
        Some(format!(
            "queue_ms={} queue_empties={} underruns={} stalled_ms={:.0} position_ms={} \
             running_ms={} drift_ms={}{}",
            queue_ms.map_or("-".into(), |value| format!("{value:.1}")),
            self.queue_empties.load(Ordering::Relaxed),
            self.underruns(),
            self.stalled_ms(),
            position_ms.map_or("-".into(), |value| format!("{value:.1}")),
            running_ms.map_or("-".into(), |value| format!("{value:.1}")),
            drift_ms.map_or("-".into(), |value| format!("{value:+.1}")),
            // Distinguished in the trace because they are the two halves of the fix: DROPOUT is a
            // new break, STALL is the same one still running.
            match slip {
                AudioSlip::Opened => " DROPOUT",
                AudioSlip::Continuing => " STALL",
                AudioSlip::Rebaselined => " REBASELINE",
                AudioSlip::Steady => "",
            },
        ))
    }

    fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }

    fn buffers_pushed(&self) -> u64 {
        self.buffers_pushed.load(Ordering::Relaxed)
    }

    fn decoder_frames(&self) -> u64 {
        self.decoder_frames.load(Ordering::Relaxed)
    }

    /// How far behind the pipeline clock's current running time the sink's own playout position
    /// is, in milliseconds. Positive means the sink is rendering behind the live edge — the
    /// clocked-sink counterpart to `depth_ms`, read from the sink itself rather than the queue in
    /// front of it. `None` before the branch is attached or while the sink has not rendered a
    /// first buffer yet (`query_position` has nothing to report).
    fn sink_drift_ms(&self) -> Option<f64> {
        let pipeline = self.pipeline.lock().ok()?.clone()?;
        let sink = self.sink.lock().ok()?.clone()?;
        let clock = pipeline.clock()?;
        let base_time = pipeline.base_time()?;
        let clock_running_time = clock.time().checked_sub(base_time)?;
        let sink_running_time = sink.query_position::<gst::ClockTime>()?;
        let drift_ns = clock_running_time.nseconds() as i64 - sink_running_time.nseconds() as i64;
        Some(drift_ns as f64 / 1_000_000.0)
    }

    /// The output device UID currently selected, or `None` for the system default.
    pub(super) fn selected_output(&self) -> Option<String> {
        self.selected_output
            .lock()
            .map(|selected| selected.clone())
            .unwrap_or_default()
    }

    /// Point the audio at `device_uid`, or at the system default when it is `None`.
    ///
    /// `osxaudiosink` takes the CoreAudio UID directly through `unique-id`, so there is no numeric
    /// `AudioDeviceID` to look up and nothing to get wrong when the numbering changes across a
    /// re-plug.
    ///
    /// A request that arrives before the audio branch exists is remembered and applied when it is
    /// built, so a shell restoring a saved device at startup does not race the host's offer.
    pub(super) fn set_output_device(&self, device_uid: Option<String>) -> anyhow::Result<()> {
        if let Ok(mut selected) = self.selected_output.lock() {
            selected.clone_from(&device_uid);
        }
        let (Some(pipeline), Some(queue), Some(sink)) = (
            self.pipeline.lock().ok().and_then(|slot| slot.clone()),
            self.queue.lock().ok().and_then(|slot| slot.clone()),
            self.sink.lock().ok().and_then(|slot| slot.clone()),
        ) else {
            // No branch yet. The selection is remembered above and applied when it is built.
            return Ok(());
        };
        let replacement = replace_output_sink(&pipeline, &queue, &sink, device_uid.as_deref())?;
        if let Ok(mut slot) = self.sink.lock() {
            *slot = Some(replacement);
        }
        Ok(())
    }

    /// What the sink itself says it needs between receiving a buffer and rendering it: the
    /// `(min, max)` of its own `GST_QUERY_LATENCY`, in milliseconds.
    ///
    /// This is the one term of the audio path's lead that is *reported* rather than programmed,
    /// which is exactly why it is worth logging next to what was programmed: a sink whose answer
    /// does not track its `latency-time` is a sink that has quietly chosen its own ring.
    ///
    /// A `min` of exactly zero reads as **no answer**, not as a zero-latency sink. An unclocked
    /// sink (`sync=false`, `PHOTON_AUDIO_SINK_SYNC=false`) reports 0 because it renders as fast as
    /// data arrives and has no defined relationship to the pipeline clock — but it still holds a
    /// ring, so taking that 0 literally would under-count the lead by the whole sink stage. The
    /// programmed `latency-time` is the honest fallback, and [`AudioPathMeasurement::lead_ms`]
    /// applies it. The outer `None` is "no answer at all": before the branch exists or when the
    /// sink declines the query. Inside, only the `min` is discarded on a zero; the `max` is
    /// kept, because the sink did answer.
    pub(super) fn sink_reported_latency_ms(&self) -> Option<(Option<f64>, Option<f64>)> {
        let sink = self.sink.lock().ok()?.clone()?;
        let mut query = gst::query::Latency::new();
        if !sink.query(&mut query) {
            return None;
        }
        let (_live, min, max) = query.result();
        let min_ms = min.nseconds() as f64 / 1_000_000.0;
        let min_ms = (min_ms > 0.0).then_some(min_ms);
        Some((min_ms, max.map(|max| max.nseconds() as f64 / 1_000_000.0)))
    }

    /// #329's stall report, once, for the engine tick to publish as a diagnostic.
    pub(super) fn take_stall_report(&self) -> Option<String> {
        self.stall_report.lock().ok()?.take()
    }

    /// The audio pipeline's latency, element by element (#225): `latency_chain=… latency_sinks=…
    /// pipeline_latency_ms=…`, with the chain itself for the lead's composition. `None` before the
    /// branch exists.
    fn latency_picture(&self) -> Option<(String, Vec<super::latency_chain::LatencyHop>)> {
        let pipeline = self.pipeline.lock().ok()?.clone()?;
        let sink = self.sink.lock().ok()?.clone()?;
        let chain = super::latency_chain::latency_chain(&sink);
        Some((super::latency_chain::describe(&pipeline, &chain), chain))
    }

    /// The ring terms actually programmed into the *current* sink, in milliseconds — read back
    /// from the element rather than from the budget, so a sink that was rebuilt at other depths
    /// shows up as itself.
    ///
    /// `None` for the whole pair before the branch exists; a `None` *term* is one this sink does
    /// not carry. `pipewiresink` is a `GstBaseSink` rather than a `GstAudioBaseSink` and has
    /// neither (#222), and a term the budget could not program must read as `-` on the
    /// diagnostics line rather than as a number it chose.
    pub(super) fn programmed_sink_terms_ms(&self) -> Option<ProgrammedSinkTerms> {
        let sink = self.sink.lock().ok()?.clone()?;
        let read = |name: &str| {
            sink.find_property(name)
                .map(|_| sink.property::<i64>(name) as f64 / 1_000.0)
        };
        Some(ProgrammedSinkTerms {
            buffer_ms: read("buffer-time"),
            latency_ms: read("latency-time"),
        })
    }
}

/// The ring terms a built sink actually carries. See [`AudioProbe::programmed_sink_terms_ms`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ProgrammedSinkTerms {
    pub(super) buffer_ms: Option<f64>,
    pub(super) latency_ms: Option<f64>,
}

/// Cumulative counters the `photon-audio:` line reports as "in the last second" deltas
/// (#audio-jitter-diagnostics). Threaded through the engine tick rather than living on
/// [`AudioProbe`] because it exists only to be diffed once a second — nothing else reads it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AudioDiagnosticsSnapshot {
    underruns: u64,
    overruns: u64,
    buffers_pushed: u64,
    decoder_frames: u64,
    jitter_pushed: u64,
}

/// Emit the per-second `photon-audio:` diagnostics line for the audio peer connection and return
/// the counters the next tick should diff against.
///
/// Every field answers a specific question about the decoded-audio queue and the jitter buffer
/// feeding it (see [`attach_audio_branch`]'s doc comment for the branch shape):
///
/// * `queue_ms`/`queue_max_ms` — how full the decoded-audio slack queue is against its
///   budget-configured ceiling.
/// * `overruns`/`underruns` — how many times in the last second the queue dropped buffered audio
///   (overrun) or the sink found it empty (underrun). A steady overrun rate alongside a healthy
///   `queue_ms` is the queue being asked to absorb bursts bigger than it holds — the working
///   hypothesis behind this diagnostics line existing at all.
/// * `pushed` — buffers the queue actually forwarded toward the sink in the last second, the
///   survivor count next to whatever `overruns` dropped.
/// * `sink_drift_ms` — how far behind the pipeline clock's current running time the sink's own
///   playout position is; a large or growing value points at the sink falling behind, not the
///   queue in front of it.
/// * `decoder_frames` — Opus frames `opusdec` produced in the last second, independent of what
///   the queue downstream kept or dropped.
/// * `jitter_*` — `rtpjitterbuffer`'s own counters for the audio PC: whether the burst that
///   empties into the decoded queue is itself carrying loss, lateness, or duplication, as opposed
///   to arriving clean and simply bursty.
/// * `sink_buffer_ms`/`sink_latency_ms` — the ring terms actually programmed into the current
///   sink, read back from the element (#209/#217). Until this PR nothing set them, so nothing
///   could report them and the 200 ms default sat outside every number on this line.
/// * `sink_reported_ms` — the `min` of the sink's own latency query, and `sink_reported_max_ms`
///   its upper bound. What the sink says, next to what it was told. That answer is the *whole
///   chain* above the sink, not the sink's own term (#225).
/// * `sink_own_ms` — the sink's own term: its answer less the answer of the element feeding it
///   (`latency_chain`'s first step down).
/// * `lead_ms` — the composition #209 is about, added up in one place: the receive jitter depth
///   plus decoded queue residency plus the sink's own render latency. This is how far ahead of
///   the speaker audio is sitting, and it is [`AudioPathMeasurement::lead_ms`] — the same number
///   the budget judges, not a second sum that could drift from it. It used to take the sink's
///   whole answer as its render term, which counted the jitter buffer and everything else
///   upstream twice (#225: 540 ms logged against a 340 ms path).
/// * `latency_chain` — #225's instrument: from the sink upstream, through `webrtcbin` to the
///   jitter buffer, what each element's src pad answers to a `Latency` query (`elem:min/max`).
///   `latency_sinks` is every sink in the pipeline with its own answer (the pipeline configures
///   the largest live `min`, so a send-side sink answering live would show here), and
///   `pipeline_latency_ms` what the pipeline answers as a whole.
/// * `video_ms`/`budget` — the video playout target the lead is judged against, and the
///   [`crate::delay_budget`]'s verdict. `hold` means the lead is inside the deadband; a
///   `trim` line names the sink ring it would rebuild at. Reported, not applied: the ring is
///   latched when the sink opens the device, so acting on it means replacing the sink
///   mid-session, and #217 leaves that to the operator's A/B rather than doing it unasked.
pub(super) fn log_audio_diagnostics(
    audio: &PeerPipeline,
    previous: AudioDiagnosticsSnapshot,
    video_playout_target_ms: u32,
) -> AudioDiagnosticsSnapshot {
    let probe = &audio.audio_probe;
    let current = AudioDiagnosticsSnapshot {
        underruns: probe.underruns(),
        overruns: probe.overruns(),
        buffers_pushed: probe.buffers_pushed(),
        decoder_frames: probe.decoder_frames(),
        jitter_pushed: 0,
    };
    let jitter = audio.jitter_buffer_stats().unwrap_or_default();
    let current = AudioDiagnosticsSnapshot {
        jitter_pushed: jitter.num_pushed,
        ..current
    };
    let jitter_names: Vec<String> = audio
        .jitter_buffers
        .lock()
        .map(|buffers| {
            buffers
                .iter()
                .map(|buffer| buffer.name().to_string())
                .collect()
        })
        .unwrap_or_default();
    super::audio_watch::StartWarnings::tick(&jitter_names);
    if let Ok(mut detector) = probe.stall.lock() {
        if let Some(report) = detector.observe(
            super::audio_watch::clock_ms(),
            current.jitter_pushed.saturating_sub(previous.jitter_pushed),
            current
                .decoder_frames
                .saturating_sub(previous.decoder_frames),
        ) {
            crate::log_line!("photon-gstreamer: {report}");
            if let Ok(mut slot) = probe.stall_report.lock() {
                *slot = Some(report);
            }
        }
    }
    #[cfg(debug_assertions)]
    if let Some(trace) = probe.trace.lock().ok().and_then(|slot| slot.clone()) {
        let buffers = audio
            .jitter_buffers
            .lock()
            .map(|buffers| buffers.clone())
            .unwrap_or_default();
        trace.tick(&buffers);
    }
    let fmt_ms =
        |value: Option<f64>| value.map_or_else(|| "-".to_string(), |ms| format!("{ms:.1}"));

    let programmed = probe.programmed_sink_terms_ms().unwrap_or_default();
    let reported = probe.sink_reported_latency_ms();
    let queue_ms = probe.depth_ms();
    let (latency, chain) = probe.latency_picture().unwrap_or_default();
    let sink_own_ms = super::latency_chain::sink_own_latency_ms(&chain);
    let verdict = budget_verdict(programmed, sink_own_ms, queue_ms, video_playout_target_ms);

    crate::log_line!(
        "photon-audio: queue_ms={} queue_max_ms={} overruns={} underruns={} pushed={} \
         sink_drift_ms={} decoder_frames={} jitter_num_lost={} jitter_num_late={} \
         jitter_num_duplicates={} jitter_num_pushed={} sink_buffer_ms={} sink_latency_ms={} \
         sink_reported_ms={} sink_reported_max_ms={} sink_own_ms={} lead_ms={} video_ms={} \
         budget={} {}",
        fmt_ms(queue_ms),
        fmt_ms(probe.max_depth_ms()),
        current.overruns.saturating_sub(previous.overruns),
        current.underruns.saturating_sub(previous.underruns),
        current
            .buffers_pushed
            .saturating_sub(previous.buffers_pushed),
        fmt_ms(probe.sink_drift_ms()),
        current
            .decoder_frames
            .saturating_sub(previous.decoder_frames),
        jitter.num_lost,
        jitter.num_late,
        jitter.num_duplicates,
        jitter.num_pushed,
        fmt_ms(programmed.buffer_ms),
        fmt_ms(programmed.latency_ms),
        fmt_ms(reported.and_then(|(min, _)| min)),
        fmt_ms(reported.and_then(|(_, max)| max)),
        fmt_ms(sink_own_ms),
        fmt_ms(verdict.lead_ms),
        video_playout_target_ms,
        verdict.label,
        latency,
    );
    current
}

/// What the [`crate::delay_budget`] makes of this tick: the measured lead, and whether it would
/// propose different sink terms.
struct BudgetVerdict {
    lead_ms: Option<f64>,
    label: String,
}

/// Feed one tick's readings to the budget and turn its answer into the `photon-audio:` fields.
///
/// The depths handed in are the ones the *current sink actually carries*, not the ones the budget
/// answered with at build time, so a session whose sink was rebuilt (an output-device change) is
/// judged against what is really programmed. A tick missing either ring term or the queue level
/// reports `unread` and holds: a lead this module cannot compose is not evidence, and a sink whose
/// ring the budget never programmed (`pipewiresink`, #222) is exactly that case.
///
/// The lead itself is [`AudioPathMeasurement::lead_ms`] — the same function
/// [`crate::delay_budget::DelayBudget::reevaluate`] judges against, so the `lead_ms` field and the
/// `budget=` verdict on one line can never disagree about what was measured.
fn budget_verdict(
    programmed: ProgrammedSinkTerms,
    sink_own_ms: Option<f64>,
    queue_ms: Option<f64>,
    video_playout_target_ms: u32,
) -> BudgetVerdict {
    let budget = delay_budget();
    let (Some(buffer_ms), Some(latency_ms), Some(queue_ms)) =
        (programmed.buffer_ms, programmed.latency_ms, queue_ms)
    else {
        return BudgetVerdict {
            lead_ms: None,
            label: "unread".into(),
        };
    };
    let current = AudioDepths {
        sink_buffer_time_us: (buffer_ms * 1_000.0) as u64,
        sink_latency_time_us: (latency_ms * 1_000.0) as u64,
        ..budget.initial()
    };
    let measurement = AudioPathMeasurement {
        decoded_queue_residency_ms: queue_ms,
        sink_render_latency_ms: sink_own_ms,
        video_playout_target_ms,
    };
    let label = match budget.reevaluate(current, measurement) {
        None => "hold".to_string(),
        Some(proposed) => format!(
            "trim:sink_buffer_ms={:.0}->{:.0}",
            current.sink_buffer_ms(),
            proposed.sink_buffer_ms()
        ),
    };
    BudgetVerdict {
        lead_ms: Some(measurement.lead_ms(&current)),
        label,
    }
}

/// Swap the audio output device by **replacing the sink element**, not by reconfiguring it.
///
/// ## Why replacement rather than a state cycle
///
/// Neither `unique-id` nor `device` is changeable in `PLAYING`, and three attempts at cycling the
/// existing sink through `READY` all wedged the pipeline at `PAUSED` with the sink stuck in
/// `READY` and the audio stopped for good — a plain cycle, a cycle inside `set_locked_state`, and
/// a cycle behind a `BLOCK_DOWNSTREAM` pad block. The cause is that a `GstBin` recalculates its
/// own state from its children, so a *child of the bin* dropping out of `PLAYING` takes the bin
/// with it.
///
/// Removing the old sink before its state drops sidesteps that entirely: the bin never sees a
/// child in a lower state, because by then it is not a child. This is GStreamer's canonical
/// dynamic-relinking recipe ("Dynamically changing the pipeline").
///
/// ## Order, and why each step is where it is
///
/// 1. Block the queue's src pad, so nothing is pushed into a sink that is being unplumbed.
/// 2. Unlink, then `remove` the old sink **while it is still PLAYING**, then set it to `NULL`.
///    Reversing the last two is what demotes the bin.
/// 3. Build, add, link and `sync_state_with_parent` the new sink, which brings it straight to the
///    pipeline's state.
/// 4. Release the block; the queue drains into the new device.
///
/// On failure the old sink is put back if it can be, so a bad device UID costs the session its
/// audio for the length of this function and nothing more.
///
/// The change is audibly discontinuous: the device is genuinely closed and reopened, and
/// whatever the queue happens to hold at that instant (bounded above by the budget's queue
/// depth,
/// typically well under it since the queue does not drop) is what covers the gap. That is
/// inherent to changing an output device, not an artefact of this implementation.
fn replace_output_sink(
    pipeline: &gst::Pipeline,
    queue: &gst::Element,
    old_sink: &gst::Element,
    device_uid: Option<&str>,
) -> anyhow::Result<gst::Element> {
    let src_pad = queue
        .static_pad("src")
        .ok_or_else(|| anyhow::anyhow!("decoded-audio queue has no src pad"))?;
    let block = block_pad(&src_pad);

    // Open the device BEFORE anything is disturbed. `GstAudioBaseSink` acquires the device on
    // NULL -> READY, so a UID that does not resolve fails right here — outside the pipeline,
    // where it is an ordinary `Err` and not a bus `ERROR` that the engine's watch would treat as
    // fatal and end the session over. Nothing has been unplumbed yet, so this failure costs the
    // session nothing at all.
    let staged = build_audio_sink_at_budget(device_uid).and_then(|new_sink| {
        new_sink.set_state(gst::State::Ready).map_err(|error| {
            anyhow::anyhow!("audio output device could not be opened: {error:?}")
        })?;
        Ok(new_sink)
    });

    let result = staged.and_then(|new_sink| {
        if let Some(sink_pad) = old_sink.static_pad("sink") {
            let _ = src_pad.unlink(&sink_pad);
        }
        // Remove first, drop the state second. The other order demotes the bin.
        let detached = pipeline.remove(old_sink).is_ok();
        let _ = old_sink.set_state(gst::State::Null);

        let swapped = (|| -> anyhow::Result<()> {
            pipeline.add(&new_sink)?;
            queue.link(&new_sink)?;
            new_sink.sync_state_with_parent().map_err(|error| {
                anyhow::anyhow!("replacement audio sink would not start: {error:?}")
            })
        })();

        match swapped {
            Ok(()) => Ok(new_sink),
            Err(error) => {
                // The device opened but the swap did not complete. Take the half-installed sink
                // back out — leaving it in the bin is what stops the old one going back — and
                // restore the previous device.
                let _ = new_sink.set_state(gst::State::Null);
                let _ = pipeline.remove(&new_sink);
                let restored = detached
                    && pipeline.add(old_sink).is_ok()
                    && queue.link(old_sink).is_ok()
                    && old_sink.sync_state_with_parent().is_ok();
                crate::log_line!(
                    "photon-gstreamer: audio output device change failed ({error:#}); \
                     previous device restored={restored}"
                );
                Err(error)
            }
        }
    });

    src_pad.remove_probe(block);
    let new_sink = result?;
    crate::log_line!(
        "photon-gstreamer: audio output device = {} (sink replaced)",
        device_uid.unwrap_or("system default")
    );
    Ok(new_sink)
}

/// Park whatever is pushing into `pad` until the returned probe id is removed.
///
/// Returns as soon as the block is in effect, or after a bounded wait: a pad that happens to be
/// idle never fires the probe, and waiting forever for a stream that is not flowing would hang
/// the engine tick.
fn block_pad(pad: &gst::Pad) -> gst::PadProbeId {
    let (blocked_tx, blocked_rx) = std_mpsc::sync_channel::<()>(1);
    let probe = pad
        .add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, move |_pad, _info| {
            // A `BLOCK` probe stays blocked while it returns `Ok`; removing it releases the pad.
            let _ = blocked_tx.try_send(());
            gst::PadProbeReturn::Ok
        })
        .expect("a block probe is always installed");
    let _ = blocked_rx.recv_timeout(PAD_BLOCK_TIMEOUT);
    probe
}

/// Bound on waiting for a pad block to take effect before re-plumbing behind it.
const PAD_BLOCK_TIMEOUT: Duration = Duration::from_millis(500);

/// One audio device the system offers, as GStreamer's own device provider reports it.
///
/// The identifier is the CoreAudio **UID** rather than the numeric `AudioDeviceID`: the numeric
/// id is reassigned across reboots and re-plugs, so a shell that remembered one would silently
/// select a different device later. `osxaudiosink`/`osxaudiosrc` accept the UID directly through
/// their `unique-id` property, which is why no CoreAudio lookup is needed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Stable CoreAudio UID, e.g. `BuiltInSpeakerDevice`.
    pub uid: String,
    /// Human-readable name for a device picker.
    pub name: String,
    /// Whether the system currently routes to this device by default.
    pub is_default: bool,
}

/// Which half of the audio path a device serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDirection {
    Output,
    Input,
}

impl AudioDirection {
    fn device_class(self) -> &'static str {
        platform::audio_device_class(self)
    }
}

/// Enumerate the system's audio devices through `osxaudiodeviceprovider`.
///
/// This deliberately uses GStreamer's device provider rather than CoreAudio directly. The
/// provider lives in `libgstosxaudio.dylib`, which Photon already stages and already depends on
/// for the sink itself, so the device list and the element that consumes it can never disagree
/// about what a device is. It also keeps this file free of `unsafe` and of a second audio API,
/// and the UID it reports is exactly what `unique-id` accepts — there is no id to map.
pub fn list_audio_devices(direction: AudioDirection) -> anyhow::Result<Vec<AudioDevice>> {
    initialize_gstreamer()?;
    let monitor = gst::DeviceMonitor::new();
    monitor
        .add_filter(Some(direction.device_class()), None)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no {} device provider is available",
                direction.device_class()
            )
        })?;
    // A one-shot enumeration: `devices()` answers from the provider without starting the monitor,
    // so nothing is left running behind this call.
    let devices = monitor
        .devices()
        .into_iter()
        .filter_map(|device| audio_device_from(&device))
        .collect();
    Ok(devices)
}

/// Watches for the selected audio output device being unplugged.
///
/// An output device disappearing is not an error the user caused, and an `osxaudiosink` pointed
/// at a device that no longer exists renders nowhere — silently. So the session watches the same
/// device provider the picker enumerates from, and when the selected device goes away it returns
/// to the system default and *says so*, unprompted, because the shell needs to correct its own
/// display without having asked a question.
pub(super) struct AudioOutputWatch {
    monitor: gst::DeviceMonitor,
    bus: gst::Bus,
}

impl AudioOutputWatch {
    pub(super) fn start() -> Option<Self> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Sink"), None)?;
        let bus = monitor.bus();
        if monitor.start().is_err() {
            crate::log_line!("photon-gstreamer: audio output device monitor unavailable");
            return None;
        }
        Some(Self { monitor, bus })
    }

    /// UIDs removed since the last call. Non-blocking; drains what the provider has posted.
    pub(super) fn removed_uids(&self) -> Vec<String> {
        let mut removed = Vec::new();
        while let Some(message) = self.bus.timed_pop(gst::ClockTime::ZERO) {
            if let gst::MessageView::DeviceRemoved(event) = message.view() {
                if let Some(device) = audio_device_from(&event.device()) {
                    removed.push(device.uid);
                }
            }
        }
        removed
    }
}

impl Drop for AudioOutputWatch {
    fn drop(&mut self) {
        self.monitor.stop();
    }
}

pub(super) fn audio_device_from(device: &gst::Device) -> Option<AudioDevice> {
    let properties = device.properties()?;
    // A device with no stable identifier cannot be selected later, so it is not offered as a
    // choice. Which property carries that identifier is the platform's answer, not this one's.
    let uid = platform::audio_device_uid(&properties)?;
    Some(AudioDevice {
        uid,
        name: device.display_name().to_string(),
        is_default: properties.get::<bool>("is-default").unwrap_or(false),
    })
}

/// Host -> client audio: Opus over RTP to the default CoreAudio output device.
///
/// Three things this deliberately does differently from the NCR-05 shape (MED-04):
///
/// 1. There is **no queue in front of the depayloader**. A buffer there is one RTP packet, and
///    leaking one silently destroys the very gap `opusdec`'s in-band FEC and PLC need to see.
///    The RTP side is bounded by the receive jitter buffer, which the playout policy owns.
/// 2. The slack queue sits **after** `opusdec` and is sized in decoded time. It does not drop by
///    default (see [`crate::delay_budget::QueueLeaky`]); `max-size-time` bounds a stalled sink,
///    not steady-state latency.
/// 3. The sink is **clocked** (`sync=true`). An unclocked sink renders as fast as data arrives
///    and has no defined relationship to the pipeline clock, so drift is unbounded and
///    unmeasurable; a clocked sink makes queue depth and underruns mean something.
///
/// Every depth here comes from [`crate::delay_budget::DelayBudget::initial`] — including the
/// sink's `buffer-time`/`latency-time`, which nothing used to set and which #209 measured as the
/// bulk of the audio path's lead.
///
/// TODO(#66): output-device selection. `osxaudiosink` exposes `device` (AudioDeviceID) and
/// `unique-id` (persistent), but the candidate contract has no audio-output command to carry a
/// choice from the policy layer, so this uses the system default device.
pub(super) fn attach_audio_branch(
    pipeline: &gst::Pipeline,
    source: &gst::Pad,
    probe: &AudioProbe,
) -> anyhow::Result<()> {
    let depths = delay_budget().initial();
    let depay = gst::ElementFactory::make("rtpopusdepay")
        .name("audio-depayloader")
        .build()?;
    let decoder = build_opus_decoder()?;
    let convert = gst::ElementFactory::make("audioconvert")
        .name("audio-convert")
        .build()?;
    let resample = gst::ElementFactory::make("audioresample")
        .name("audio-resample")
        .build()?;
    let queue = gst::ElementFactory::make("queue")
        .name("decoded-audio-queue")
        .property("max-size-buffers", 0u32)
        .property("max-size-bytes", 0u32)
        .property("max-size-time", depths.queue_max_size_time_ns)
        .property_from_str("leaky", depths.queue_leaky.as_gst_nick())
        .build()?;
    // Pinned to a device chosen before the branch existed, if there was one, so a restored
    // selection costs no replacement at all.
    let selected = probe.selected_output();
    let sink = build_audio_sink_at_budget(selected.as_deref())?;

    // Counts queue-empty events, which is what this signal reports. It is *not* the underrun
    // metric: a live stream feeding a clocked sink empties this queue about once a second while
    // rendering every sample (#168).
    let queue_empties = probe.queue_empties.clone();
    queue.connect("underrun", false, move |_values| {
        queue_empties.fetch_add(1, Ordering::Relaxed);
        None
    });
    let overruns = probe.overruns.clone();
    queue.connect("overrun", false, move |_values| {
        overruns.fetch_add(1, Ordering::Relaxed);
        None
    });

    // Frames leaving `opusdec`, counted at its src pad (#audio-jitter-diagnostics): the honest
    // count of what the decoder actually produced, independent of what the queue downstream keeps
    // or drops.
    let decoder_frames = probe.decoder_frames.clone();
    let decoder_src = decoder.static_pad("src").expect("opusdec has a src pad");
    decoder_src.add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
        decoder_frames.fetch_add(1, Ordering::Relaxed);
        gst::PadProbeReturn::Ok
    });

    // Buffers the queue actually pushed on toward the sink, counted at its src pad: the survivor
    // count on the other side of whatever the budget's `queue_leaky` dropped.
    let buffers_pushed = probe.buffers_pushed.clone();
    let queue_src = queue.static_pad("src").expect("queue has a src pad");
    queue_src.add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
        buffers_pushed.fetch_add(1, Ordering::Relaxed);
        gst::PadProbeReturn::Ok
    });

    // The hold (`HoldStreamAudio`): while it lasts every buffer the queue hands the sink is
    // silence. On the queue's src pad, the last pad before the sink, so a hold or a release is
    // heard from the next buffer rendered (nothing already queued escapes it), and a device
    // change, which relinks this pad to a new sink, keeps it. No plugin beyond the branch's own:
    // the sink is fed as before, so its clock and the underrun detector see an unbroken stream.
    let held = probe.held.clone();
    let silence_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    queue
        .static_pad("src")
        .expect("queue has a src pad")
        .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
            if !held.load(Ordering::Relaxed) {
                return gst::PadProbeReturn::Ok;
            }
            if let Some(gst::PadProbeData::Buffer(buffer)) = info.data.as_mut() {
                let silent = silence_byte(pad.current_caps().as_ref());
                match (silent, buffer.make_mut().map_writable()) {
                    (Some(byte), Ok(mut map)) => map.as_mut_slice().fill(byte),
                    (silent, map) => {
                        if !silence_failed.swap(true, Ordering::Relaxed) {
                            crate::log_line!(
                                "photon-gstreamer: audio hold could not silence a buffer \
                                 (format {silent:?}, writable {})",
                                map.is_ok()
                            );
                        }
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });

    let elements = [&depay, &decoder, &convert, &resample, &queue, &sink];
    // #329's start window keeps only these elements' lines.
    let branch_names: Vec<String> = elements
        .iter()
        .map(|element| element.name().to_string())
        .collect();
    pipeline.add_many(elements)?;
    gst::Element::link_many(elements)?;
    for element in elements {
        element.sync_state_with_parent()?;
    }
    source.link(&depay.static_pad("sink").expect("depayloader has sink pad"))?;
    #[cfg(debug_assertions)]
    if super::audio_trace::enabled() {
        let trace = super::audio_trace::AudioTrace::install(
            pipeline, source, &depay, &decoder, &sink, &elements,
        );
        if let Ok(mut slot) = probe.trace.lock() {
            *slot = Some(trace);
        }
    }
    if let Ok(mut slot) = probe.queue.lock() {
        *slot = Some(queue);
    }

    if let Ok(mut slot) = probe.sink.lock() {
        *slot = Some(sink.clone());
    }
    if let Ok(mut slot) = probe.pipeline.lock() {
        *slot = Some(pipeline.clone());
    }
    // Read back rather than reprinted: what the budget answered with and what the element
    // accepted are different claims, and only the second one is evidence. A sink that does not
    // carry a ring term at all (`pipewiresink`, #222) prints `-` here instead of a number nobody
    // programmed.
    let accepted = probe.programmed_sink_terms_ms().unwrap_or_default();
    let fmt_ms = |value: Option<f64>| value.map_or_else(|| "-".into(), |ms| format!("{ms:.0}"));
    crate::log_line!(
        "photon-gstreamer: audio branch attached: Opus -> decoded queue {:.0} ms (leaky={}) -> \
         {} (sync={} buffer_ms={} latency_ms={})",
        depths.queue_max_ms(),
        depths.queue_leaky.as_gst_nick(),
        platform::AUDIO_SINK_LABEL,
        depths.sink_sync,
        fmt_ms(accepted.buffer_ms),
        fmt_ms(accepted.latency_ms),
    );
    // #225: the chain as it stands at attach (before the pipeline has configured a latency, so
    // the 1 Hz line is where the settled figures are), and #329: the start window's warnings.
    if let Some((latency, _)) = probe.latency_picture() {
        crate::log_line!("photon-gstreamer: audio branch latency at attach: {latency}");
    }
    super::audio_watch::StartWarnings::arm(branch_names);
    Ok(())
}

/// Fills the buffer in `info` with silence for `pad`'s caps (the hold's probe body). A format
/// with no one-byte silence is left as is. Only the WebTransport path's audio uses it, which is
/// macOS-only (`wt_media`).
#[cfg_attr(
    not(all(target_os = "macos", feature = "webtransport")),
    allow(dead_code)
)]
pub(super) fn silence_buffer(pad: &gst::Pad, info: &mut gst::PadProbeInfo) {
    if let Some(gst::PadProbeData::Buffer(buffer)) = info.data.as_mut() {
        if let (Some(byte), Ok(mut map)) = (
            silence_byte(pad.current_caps().as_ref()),
            buffer.make_mut().map_writable(),
        ) {
            map.as_mut_slice().fill(byte);
        }
    }
}

/// The byte a raw audio buffer of `caps` is silent at, filled across it: zero for the signed
/// integer and float formats the sinks negotiate (`S16LE`, `S32LE`, `F32LE`, ...), the
/// midpoint for an 8-bit unsigned one; `None` for any other unsigned format (a 16-bit unsigned
/// midpoint is not one repeated byte) or caps that are not raw audio.
fn silence_byte(caps: Option<&gst::Caps>) -> Option<u8> {
    let format = caps?.structure(0)?.get::<&str>("format").ok()?;
    match format {
        "U8" => Some(0x80),
        f if f.starts_with('S') || f.starts_with('F') => Some(0),
        _ => None,
    }
}

/// The shortest gap the branch lets reach `opusdec`: the 2.5 ms step its packet-loss concealment
/// works in. This is the smallest gap guaranteed to round to at least one step whatever
/// concealment leftover the decoder is carrying (see [`drop_gaps_too_short_to_conceal`]).
const OPUS_PLC_MIN: gst::ClockTime = gst::ClockTime::from_useconds(2_500);

/// `opusdec` as the audio branch runs it: in-band FEC and packet-loss concealment on, and
/// guarded against the gap that wedges that combination (#329).
fn build_opus_decoder() -> anyhow::Result<gst::Element> {
    let decoder = gst::ElementFactory::make("opusdec")
        .name("audio-decoder")
        .property("use-inband-fec", true)
        .property("plc", true)
        .build()?;
    drop_gaps_too_short_to_conceal(&decoder);
    Ok(decoder)
}

/// Keep GAP events shorter than [`OPUS_PLC_MIN`] away from `opusdec` (#329).
///
/// ## The wedge
///
/// With `use-inband-fec=true`, `opusdec` holds every input back by one so it can recover a lost
/// packet from the next packet's FEC data: it decodes `last_buffer`, then stores the current input
/// as the new `last_buffer`. A GAP event (the depayloader's rendering of a jitter-buffer
/// `GstRTPPacketLost`) reaches it as an empty buffer carrying the gap's duration, and becomes
/// `last_buffer` like any other input.
///
/// `opusdec` sizes its concealment as the gap's duration plus a carried leftover, rounded to the
/// *nearest* multiple of 2.5 ms. When that comes to under 2.5 ms it returns early: no output, the
/// input frame left pending in `GstAudioDecoder`, and -- the bug -- `last_buffer` *not* replaced.
/// So every following packet takes the same path. Each adds the stale gap's duration to the
/// leftover, which releases the decoder only once it has accumulated enough to round up to 2.5 ms
/// (about 1.25 ms), which at a few hundred nanoseconds per packet is thousands of packets: tens
/// of seconds of silence. When it does release, every packet that arrived in the meantime is
/// still queued in front of the decoder's timestamping, so the audio comes back stamped that far
/// in the past and the sink plays it that late for the rest of the session.
///
/// ## Where such a gap comes from
///
/// The live sessions that stalled (#329) all opened the same way: one audio packet, then the
/// next ~110-120 sequence numbers missing and the stream resuming 12 ms later with an RTP
/// timestamp 1.1-1.3 s ahead. `rtpjitterbuffer` spreads the missing packets across the *arrival*
/// time between the two it has, so each lost event covered 129-310 ns. Sessions that opened with
/// the gap arriving in real time got ~10 ms lost events and never stalled.
///
/// ## Why the bound is 2.5 ms, and not 1.25 ms
///
/// Because of the rounding, a gap from 1.25 ms to just under 2.5 ms is normally concealed: it
/// rounds up to one 2.5 ms step (measured: 1.3 ms and 2.4999 ms each gave 2.5 ms of
/// concealment). But the carried leftover lies in [-1.25, +1.25) ms, so only a gap of at least
/// 2.5 ms is *guaranteed* to round to at least one step whatever the leftover is. With a 1.25 ms
/// bound, a 1.3 ms gap arriving behind a -1.25 ms leftover would round to zero and wedge the
/// decoder again. At 2.5 ms the early return cannot be reached from a gap event.
///
/// ## What this gives up
///
/// A real loss of 1.25 to 2.5 ms is no longer concealed: at most 2.5 ms of audio, inaudible, and
/// the timestamps on the next real packet carry the stream's position regardless. Gaps of 2.5 ms
/// and longer pass unchanged, as do gaps of unknown or zero duration (which `opusdec` fills with
/// its last packet's duration, at least 2.5 ms, or 20 ms).
///
/// ## A known side effect
///
/// In a session that hits the opening pattern above (one packet, ~120 sub-millisecond gaps, then
/// a discontinuity), the decoder's first output after the discontinuity is stamped with the new
/// time but carries the held first packet's audio. That session's audio then runs a constant
/// 10 ms (one frame) late for its life. Small next to the 280 ms the sink already holds, and not
/// fixed here.
fn drop_gaps_too_short_to_conceal(decoder: &gst::Element) {
    let sink = decoder.static_pad("sink").expect("opusdec has a sink pad");
    sink.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, |_pad, info| {
        let Some(gst::EventView::Gap(gap)) = info.event().map(|event| event.view()) else {
            return gst::PadProbeReturn::Ok;
        };
        match gap.get().1 {
            Some(duration) if !duration.is_zero() && duration < OPUS_PLC_MIN => {
                gst::PadProbeReturn::Drop
            }
            _ => gst::PadProbeReturn::Ok,
        }
    });
}

/// Build the audio sink at the depths the budget answered with.
///
/// The budget is read *here* rather than passed in, so the initial branch build and a later
/// output-device swap cannot end up at different depths. That matters more now than it did when
/// `sync` was the only term: `GstAudioBaseSink` latches `buffer-time` and `latency-time` when it
/// opens the device, so a replacement sink built from a different answer would silently change
/// the session's audio latency mid-stream.
fn build_audio_sink_at_budget(device_uid: Option<&str>) -> anyhow::Result<gst::Element> {
    build_audio_sink(device_uid, &delay_budget().initial())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_gstreamer::tests::skip_without_element;

    /// Skip the calling test when this machine has no audio output device, printing why.
    ///
    /// Same reasoning as `skip_without_hardware_decode`: a GitHub-hosted macOS VM has no audio
    /// hardware, but a developer machine and a self-hosted runner do, and those are exactly where
    /// the device-selection paths need asserting.
    fn skip_without_audio_output(test: &str) -> Option<AudioDevice> {
        let default = list_audio_devices(AudioDirection::Output)
            .unwrap_or_default()
            .into_iter()
            .find(|device| device.is_default);
        if default.is_none() {
            crate::log_line!(
                "SKIP {test}: no default audio output device on this machine, so there is no \
                 device selection to exercise. Expected on a headless CI VM; on a machine with \
                 audio the test runs and asserts."
            );
        }
        default
    }

    /// Opus packets as the host sends them: 10 ms frames, stereo, 48 kHz.
    fn encoded_opus_packets(count: u64) -> Vec<gst::Buffer> {
        let pipeline = gst::parse::launch(&format!(
            "audiotestsrc num-buffers={count} samplesperbuffer=480 wave=sine ! \
             audio/x-raw,rate=48000,channels=2 ! opusenc frame-size=10 ! \
             appsink name=out sync=false"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let sink = pipeline
            .by_name("out")
            .unwrap()
            .downcast::<gst_app::AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let mut packets = Vec::new();
        while let Ok(sample) = sink.pull_sample() {
            let buffer = sample.buffer_owned().unwrap();
            if !buffer.flags().contains(gst::BufferFlags::HEADER) {
                packets.push(buffer);
            }
        }
        pipeline.set_state(gst::State::Null).unwrap();
        packets
    }

    /// The branch's decoder in a bare pipeline, fed synchronously the way the depayloader feeds it.
    struct OpusRig {
        pipeline: gst::Pipeline,
        decoder: gst::Element,
        source: gst::Pad,
        decoded: Arc<AtomicU64>,
    }

    impl OpusRig {
        fn new() -> Self {
            let pipeline = gst::Pipeline::new();
            let decoder = build_opus_decoder().unwrap();
            let sink = gst::ElementFactory::make("fakesink")
                .property("sync", false)
                .build()
                .unwrap();
            pipeline.add_many([&decoder, &sink]).unwrap();
            decoder.link(&sink).unwrap();
            let decoded = Arc::new(AtomicU64::new(0));
            let counter = decoded.clone();
            decoder.static_pad("src").unwrap().add_probe(
                gst::PadProbeType::BUFFER,
                move |_pad, _info| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    gst::PadProbeReturn::Ok
                },
            );
            pipeline.set_state(gst::State::Playing).unwrap();

            let source = gst::Pad::builder(gst::PadDirection::Src)
                .name("test-src")
                .build();
            source.set_active(true).unwrap();
            source.link(&decoder.static_pad("sink").unwrap()).unwrap();
            assert!(source.push_event(gst::event::StreamStart::new("opus-329")));
            let caps = gst::Caps::builder("audio/x-opus")
                .field("channel-mapping-family", 0i32)
                .field("channels", 2i32)
                .field("rate", 48_000i32)
                .build();
            assert!(source.push_event(gst::event::Caps::new(&caps)));
            let segment = gst::FormattedSegment::<gst::ClockTime>::new();
            assert!(source.push_event(gst::event::Segment::new(&segment)));
            Self {
                pipeline,
                decoder,
                source,
                decoded,
            }
        }

        /// Push `packet` at `pts`, flagged DISCONT when the stream jumped.
        fn packet(&self, packet: &gst::Buffer, pts: gst::ClockTime, discont: bool) {
            let mut packet = packet.copy();
            {
                let packet = packet.get_mut().unwrap();
                packet.set_pts(pts);
                packet.set_duration(FRAME);
                if discont {
                    packet.set_flags(gst::BufferFlags::DISCONT);
                }
            }
            assert_eq!(self.source.push(packet), Ok(gst::FlowSuccess::Ok));
        }

        /// Push a lost-packet GAP event; `duration` of `None` is a gap of unknown length.
        fn gap(&self, at: gst::ClockTime, duration: Option<gst::ClockTime>) {
            let mut gap = gst::event::Gap::builder(at);
            if let Some(duration) = duration {
                gap = gap.duration(duration);
            }
            self.source.push_event(gap.build());
        }

        /// Buffers `opusdec` has produced so far.
        fn decoded(&self) -> u64 {
            self.decoded.load(Ordering::Relaxed)
        }

        /// The decoder's own statistics: gap events it received (`num-gap`) and the concealment
        /// it generated for them (`plc-duration`).
        fn stats(&self) -> (u64, gst::ClockTime) {
            let stats = self.decoder.property::<gst::Structure>("stats");
            (
                stats.get::<u64>("num-gap").unwrap_or(0),
                gst::ClockTime::from_nseconds(stats.get::<u64>("plc-duration").unwrap_or(0)),
            )
        }
    }

    impl Drop for OpusRig {
        fn drop(&mut self) {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }

    const FRAME: gst::ClockTime = gst::ClockTime::from_mseconds(10);

    fn opus_test_packets() -> Vec<gst::Buffer> {
        let packets = encoded_opus_packets(PACKETS);
        assert!(
            packets.len() as u64 >= PACKETS - 2,
            "encoder made {} packets",
            packets.len()
        );
        packets
    }

    /// Feed the branch's decoder one packet, a lost-packet GAP of `gap`, then the rest of
    /// `PACKETS`, synchronously the way the depayloader does. Returns the buffers `opusdec`
    /// produced and the concealment it reported (`plc-duration`).
    fn decode_across_a_gap(gap: gst::ClockTime) -> (u64, gst::ClockTime) {
        let rig = OpusRig::new();
        for (index, packet) in opus_test_packets().iter().enumerate() {
            rig.packet(packet, FRAME * index as u64, false);
            if index == 0 {
                rig.gap(FRAME, Some(gap));
            }
        }
        (rig.decoded(), rig.stats().1)
    }

    const PACKETS: u64 = 200;

    /// #329: one packet, a lost-packet GAP far shorter than Opus can conceal, then a steady
    /// stream. Live, the jitter buffer produced exactly this when a session opened with a burst
    /// of missing sequence numbers, and `opusdec` (in-band FEC on) then decoded nothing for 32 s
    /// to over two minutes. The branch's decoder must keep decoding through it.
    #[test]
    fn a_gap_too_short_to_conceal_does_not_wedge_the_opus_decoder() {
        skip_without_element!(
            "a_gap_too_short_to_conceal_does_not_wedge_the_opus_decoder",
            "audiotestsrc",
            "opusenc",
            "opusdec",
            "fakesink"
        );
        // The 310 ns lost event of the live P04 session.
        let (decoded, _) = decode_across_a_gap(gst::ClockTime::from_nseconds(310));
        // FEC mode holds one packet back, so the last one is still pending.
        assert!(
            decoded >= PACKETS - 3,
            "opusdec produced {decoded} buffers from {PACKETS} packets after a 310 ns gap"
        );
    }

    /// The guard is only for gaps Opus cannot conceal: an ordinary one-packet loss still reaches
    /// `opusdec` and is concealed.
    #[test]
    fn a_concealable_gap_still_reaches_the_opus_decoder() {
        skip_without_element!(
            "a_concealable_gap_still_reaches_the_opus_decoder",
            "audiotestsrc",
            "opusenc",
            "opusdec",
            "fakesink"
        );
        let (decoded, concealed) = decode_across_a_gap(gst::ClockTime::from_mseconds(10));
        assert_eq!(concealed, gst::ClockTime::from_mseconds(10));
        assert!(decoded >= PACKETS - 3, "opusdec produced {decoded} buffers");
    }

    /// What reached `opusdec` and what it did with it, for one row of the bound table below.
    struct GapOutcome {
        decoded: u64,
        reached: u64,
        concealed: gst::ClockTime,
    }

    /// One row of the bound table: what is pushed, whether it must reach the decoder, and the
    /// concealment expected (`None`: not asserted per row).
    struct GapRow {
        name: &'static str,
        count: u64,
        duration: Option<gst::ClockTime>,
        reaches: bool,
        concealed: Option<gst::ClockTime>,
    }

    /// Packet 0, then `count` GAP events of `duration` (`None`: unknown), then the rest.
    fn decode_across_gaps(count: u64, duration: Option<gst::ClockTime>) -> GapOutcome {
        let rig = OpusRig::new();
        for (index, packet) in opus_test_packets().iter().enumerate() {
            rig.packet(packet, FRAME * index as u64, false);
            if index == 0 {
                for _ in 0..count {
                    rig.gap(FRAME, duration);
                }
            }
        }
        let (reached, concealed) = rig.stats();
        GapOutcome {
            decoded: rig.decoded(),
            reached,
            concealed,
        }
    }

    /// The live opening of #329: one packet, ~120 sub-microsecond gaps, then a discontinuity with
    /// the stream resuming 1.2 s ahead.
    fn decode_across_the_opening_pattern() -> GapOutcome {
        let rig = OpusRig::new();
        let jump = gst::ClockTime::from_mseconds(1_200);
        for (index, packet) in opus_test_packets().iter().enumerate() {
            match index {
                0 => {
                    rig.packet(packet, gst::ClockTime::ZERO, false);
                    for _ in 0..120 {
                        rig.gap(FRAME, Some(gst::ClockTime::from_nseconds(310)));
                    }
                }
                1 => rig.packet(packet, FRAME + jump, true),
                _ => rig.packet(packet, FRAME * index as u64 + jump, false),
            }
        }
        let (reached, concealed) = rig.stats();
        GapOutcome {
            decoded: rig.decoded(),
            reached,
            concealed,
        }
    }

    /// Pins the probe's 2.5 ms bound from both sides, through the real `opusenc` and `opusdec`.
    ///
    /// Below it a gap must not reach the decoder; at and above it, and for gaps of zero or unknown
    /// length, it must, and be concealed in 2.5 ms steps. Every row must also leave the decoder
    /// producing output. A bound moved down to 1.25 ms fails the 1.3 ms and 2 499 999 ns rows;
    /// one that drops every gap fails the rows that must reach the decoder.
    #[test]
    fn the_gap_probe_drops_exactly_the_gaps_under_the_plc_step() {
        skip_without_element!(
            "the_gap_probe_drops_exactly_the_gaps_under_the_plc_step",
            "audiotestsrc",
            "opusenc",
            "opusdec",
            "fakesink"
        );
        let ns = gst::ClockTime::from_nseconds;
        // The step is written out, not read from the constant under test.
        let step = gst::ClockTime::from_useconds(2_500);
        let row = |name, count, duration, reaches, concealed| GapRow {
            name,
            count,
            duration,
            reaches,
            concealed,
        };
        let rows = [
            row(
                "310 ns",
                1,
                Some(ns(310)),
                false,
                Some(gst::ClockTime::ZERO),
            ),
            row(
                "1.3 ms",
                1,
                Some(ns(1_300_000)),
                false,
                Some(gst::ClockTime::ZERO),
            ),
            row(
                "2 499 999 ns",
                1,
                Some(ns(2_499_999)),
                false,
                Some(gst::ClockTime::ZERO),
            ),
            row("2 500 000 ns", 1, Some(ns(2_500_000)), true, Some(step)),
            row("2.6 ms", 1, Some(ns(2_600_000)), true, Some(step)),
            // 50 x 2.6 ms: the rounding leftover carries, so the total is 130 ms to within a step.
            row("50 x 2.6 ms", 50, Some(ns(2_600_000)), true, None),
            row("duration 0", 1, Some(gst::ClockTime::ZERO), true, None),
            row("duration NONE", 1, None, true, None),
        ];
        let mut failures = Vec::new();
        for GapRow {
            name: row,
            count,
            duration,
            reaches,
            concealed,
        } in rows
        {
            let outcome = decode_across_gaps(count, duration);
            let expected_reached = if reaches { count } else { 0 };
            if outcome.reached != expected_reached {
                failures.push(format!(
                    "{row}: {} gap events reached opusdec, expected {expected_reached}",
                    outcome.reached
                ));
            }
            if let Some(concealed) = concealed {
                if outcome.concealed != concealed {
                    failures.push(format!(
                        "{row}: concealed {} ns, expected {} ns",
                        outcome.concealed.nseconds(),
                        concealed.nseconds()
                    ));
                }
            }
            if count == 50 {
                let total = outcome.concealed.nseconds().abs_diff(130_000_000);
                if total > step.nseconds() {
                    failures.push(format!(
                        "{row}: concealed {} ns in total, expected about 130 ms",
                        outcome.concealed.nseconds()
                    ));
                }
            }
            if outcome.decoded < PACKETS - 3 {
                failures.push(format!(
                    "{row}: opusdec produced {} buffers from {PACKETS} packets (wedged)",
                    outcome.decoded
                ));
            }
        }
        let opening = decode_across_the_opening_pattern();
        if opening.reached != 0 {
            failures.push(format!(
                "opening pattern: {} gap events reached opusdec, expected 0",
                opening.reached
            ));
        }
        if opening.decoded < PACKETS - 3 {
            failures.push(format!(
                "opening pattern: opusdec produced {} buffers from {PACKETS} packets (wedged)",
                opening.decoded
            ));
        }
        assert!(
            failures.is_empty(),
            "gap probe bound table:\n{}",
            failures.join("\n")
        );
    }

    /// A sink keeping pace reports no underruns, however far behind it started (#168).
    ///
    /// This is the case the old counter got wrong. The stream opens with a fixed offset -- the
    /// jitter buffer's depth plus the sink's own ring -- and holds it. Nothing is lost, so nothing
    /// should be counted, and a detector triggering on *absolute* drift would report an underrun
    /// every second of a healthy session.
    #[test]
    fn a_sink_holding_a_steady_offset_reports_no_underruns() {
        let mut detector = AudioUnderrunDetector::default();
        // 140 ms behind throughout: 80 ms audio jitter buffer + 60 ms decoded queue.
        for second in 0..30 {
            let running = f64::from(second) * 1000.0;
            assert_eq!(
                detector.observe(running - 140.0, running),
                AudioSlip::Steady
            );
        }
        assert_eq!(detector.underruns(), 0);
        assert_eq!(detector.stalled_ms(), 0.0);
    }

    /// Two separate breaks, each recovered from, are two dropouts.
    #[test]
    fn a_gap_that_opens_twice_counts_twice() {
        let mut detector = AudioUnderrunDetector::default();
        assert_eq!(detector.observe(860.0, 1000.0), AudioSlip::Steady); // -140, opening offset
        assert_eq!(detector.observe(1860.0, 2000.0), AudioSlip::Steady); // -140, steady
        assert_eq!(detector.observe(2760.0, 3000.0), AudioSlip::Opened); // -240: lost 100 ms
        assert_eq!(detector.observe(3760.0, 4000.0), AudioSlip::Steady); // -240, recovered
        assert_eq!(detector.observe(4660.0, 5000.0), AudioSlip::Opened); // -340: lost 100 ms
        assert_eq!(detector.underruns(), 2);
        assert_eq!(detector.stalled_ms(), 200.0);
    }

    /// One stall that never recovers is **one** dropout, however long it lasts (#168).
    ///
    /// This is the case the first version of the detector got wrong. On a lab-host run where the
    /// streamed app exited four seconds in and audio never came back, it counted one underrun per
    /// tick and reported 41 -- indistinguishable from 41 separate glitches, which is a completely
    /// different defect with a completely different cause. The break is counted once; the damage
    /// is reported as duration.
    #[test]
    fn one_permanent_stall_is_one_dropout_not_forty_one() {
        let mut detector = AudioUnderrunDetector::default();
        // Four healthy seconds at a steady offset, as the real run had.
        for second in 1..=4 {
            let running = f64::from(second) * 1000.0;
            assert_eq!(
                detector.observe(running - 420.0, running),
                AudioSlip::Steady
            );
        }
        // Then the sink's position freezes while the pipeline clock runs on for another 41 s.
        // 4520 rather than 4580: the freeze has to actually lose time against the 420 ms offset
        // the run was holding, or the first frozen reading is still the same drift as the last
        // moving one and there is nothing yet to detect.
        let frozen_position = 4_520.0;
        assert_eq!(
            detector.observe(frozen_position, 5_000.0),
            AudioSlip::Opened,
            "the moment it stops advancing is the dropout"
        );
        for second in 6..=46 {
            assert_eq!(
                detector.observe(frozen_position, f64::from(second) * 1000.0),
                AudioSlip::Continuing,
                "the same break, still running -- not a new one"
            );
        }

        assert_eq!(
            detector.underruns(),
            1,
            "audio broke once and stayed broken; the old counter said 41"
        );
        // 41 s of pipeline time during which nothing rendered.
        assert!(
            (detector.stalled_ms() - 41_000.0).abs() < 100.0,
            "the duration is where the severity lives, got {} ms",
            detector.stalled_ms()
        );
    }

    /// Changing the output device is not a dropout (#168).
    ///
    /// `SetAudioOutput` swaps the sink wholesale and the replacement's `query_position` starts
    /// from its own zero. Unguarded, the drift collapsed by however far into the session the swap
    /// happened: one enormous dropout with `stalled_ms` approaching the whole session, caused by
    /// a user picking different headphones.
    #[test]
    fn swapping_the_output_device_rebaselines_rather_than_counting_a_dropout() {
        let mut detector = AudioUnderrunDetector::default();
        // Thirty healthy seconds on the first sink.
        for second in 1..=30 {
            let running = f64::from(second) * 1000.0;
            assert_eq!(
                detector.observe(running - 420.0, running),
                AudioSlip::Steady
            );
        }
        // The device changes: the new sink has rendered 200 ms of its own.
        assert_eq!(
            detector.observe(200.0, 31_000.0),
            AudioSlip::Rebaselined,
            "a position that fell back 29 s is a different sink, not 29 s of lost audio"
        );
        assert_eq!(detector.underruns(), 0);
        assert_eq!(detector.stalled_ms(), 0.0);

        // And the new sink is judged on its own terms from here.
        for second in 32..=40 {
            let running = f64::from(second) * 1000.0;
            assert_eq!(
                detector.observe(running - 30_800.0, running),
                AudioSlip::Steady
            );
        }
        assert_eq!(detector.underruns(), 0);
    }

    /// A base-time redistribution is not the sink catching up (#168).
    ///
    /// `CLOCK_LOST` is handled by cycling PAUSED -> PLAYING, which makes the pipeline redistribute
    /// `base_time` and moves running time backwards. Unguarded that inflated the drift, which read
    /// as recovery and closed an open gap -- so a stall spanning a clock loss was counted twice.
    #[test]
    fn a_base_time_redistribution_does_not_close_an_open_gap() {
        let mut detector = AudioUnderrunDetector::default();
        for second in 1..=4 {
            let running = f64::from(second) * 1000.0;
            detector.observe(running - 420.0, running);
        }
        // Audio stops. The gap opens and widens.
        let frozen = 4_520.0;
        assert_eq!(detector.observe(frozen, 5_000.0), AudioSlip::Opened);
        assert_eq!(detector.observe(frozen, 6_000.0), AudioSlip::Continuing);

        // Now the clock is lost and running time jumps backwards.
        assert_eq!(
            detector.observe(frozen, 1_000.0),
            AudioSlip::Rebaselined,
            "running time never goes backwards within one base-time epoch"
        );
        // The same stall continues against the new epoch.
        assert_eq!(
            detector.observe(frozen, 2_000.0),
            AudioSlip::Continuing,
            "the gap was open before the clock moved and is still open after it"
        );
        assert_eq!(detector.observe(frozen, 3_000.0), AudioSlip::Continuing);

        assert_eq!(
            detector.underruns(),
            1,
            "one break, counted once, however many times the clock was redistributed under it"
        );
    }

    /// A re-baseline must not be a way to erase a stall that is still happening.
    ///
    /// The dangerous version of the guard treats a discontinuity as "all clear" and resets
    /// `in_gap`. Then a stall spanning a clock loss reports two dropouts for one break -- the same
    /// double count, arrived at from the other direction.
    #[test]
    fn a_rebaseline_leaves_an_open_gap_open() {
        let mut detector = AudioUnderrunDetector::default();
        detector.observe(1_000.0, 1_000.0);
        detector.observe(1_900.0, 2_000.0); // -100: the gap opens
        assert_eq!(detector.underruns(), 1);

        detector.observe(1_900.0, 500.0); // clock redistributed
        detector.observe(1_900.0, 1_500.0); // still stalled, against the new epoch
        detector.observe(1_900.0, 2_500.0);

        assert_eq!(
            detector.underruns(),
            1,
            "the break never ended, so there is still only one of them"
        );
    }

    /// Position wobble smaller than a poll interval is still judged, not waved through.
    ///
    /// The sink-swap guard keys on a fall greater than one whole tick precisely so it cannot
    /// become a blanket excuse: a sink that slips half a second is a dropout, not a new device.
    #[test]
    fn a_small_position_slip_is_a_dropout_not_a_rebaseline() {
        let mut detector = AudioUnderrunDetector::default();
        detector.observe(5_000.0, 5_000.0);
        assert_eq!(
            detector.observe(5_500.0, 6_000.0),
            AudioSlip::Opened,
            "500 ms of lost audio is under one tick and must still count"
        );
        assert_eq!(detector.underruns(), 1);
    }

    /// Catching up is not an underrun.
    ///
    /// A sink that recovers -- the buffer refills and it renders ahead of where it was -- has lost
    /// nothing. Counting the *magnitude* of drift change rather than its direction would report
    /// recovery as a fault.
    #[test]
    fn closing_the_gap_is_never_counted() {
        let mut detector = AudioUnderrunDetector::default();
        detector.observe(700.0, 1000.0); // -300
        assert_eq!(detector.observe(1900.0, 2000.0), AudioSlip::Steady); // caught up 200 ms
        assert_eq!(detector.observe(2950.0, 3000.0), AudioSlip::Steady); // caught up further
        assert_eq!(detector.underruns(), 0);
        assert_eq!(detector.stalled_ms(), 0.0);
    }

    /// Sub-frame wobble is measurement noise, not audio loss.
    ///
    /// Position and running time are sampled microseconds apart and neither is exact, so a
    /// detector with no threshold would count the jitter of its own instrument.
    #[test]
    fn drift_smaller_than_an_opus_frame_is_noise() {
        let mut detector = AudioUnderrunDetector::default();
        detector.observe(1000.0, 1000.0);
        for (position, running) in [
            (1994.0, 2000.0),
            (2991.0, 3000.0),
            (3985.0, 4000.0),
            (4979.0, 5000.0),
        ] {
            assert_eq!(
                detector.observe(position, running),
                AudioSlip::Steady,
                "a {} ms step must not count",
                running - position
            );
        }
        assert_eq!(detector.underruns(), 0);
        assert_eq!(detector.stalled_ms(), 0.0);
    }

    /// A non-finite reading is ignored rather than counted or allowed to poison the baseline.
    #[test]
    fn an_unreadable_position_is_skipped() {
        let mut detector = AudioUnderrunDetector::default();
        detector.observe(860.0, 1000.0);
        assert_eq!(detector.observe(f64::NAN, 2000.0), AudioSlip::Steady);
        assert_eq!(
            detector.observe(1860.0, 2000.0),
            AudioSlip::Steady,
            "the baseline survived"
        );
        assert_eq!(
            detector.observe(2760.0, 3000.0),
            AudioSlip::Opened,
            "and still detects a slip"
        );
        assert_eq!(detector.underruns(), 1);
    }

    /// The rate the old counter produced, against the rate the new one does, on the same run.
    ///
    /// A 45 s session whose queue empties once a second scored ~34 under the old wiring while the
    /// sink rendered every sample. The same session scores 0 here, which is the number that
    /// belongs in a certification.
    #[test]
    fn a_healthy_45_second_session_scores_zero_not_thirty_four() {
        let mut detector = AudioUnderrunDetector::default();
        for second in 0..45 {
            let running = f64::from(second) * 1000.0;
            // A couple of milliseconds of wobble around a steady 140 ms offset.
            let wobble = if second % 2 == 0 { 2.0 } else { -2.0 };
            detector.observe(running - 140.0 + wobble, running);
        }
        assert_eq!(
            detector.underruns(),
            0,
            "a session that rendered every sample must score zero"
        );
    }

    /// What `queue`'s `underrun` signal actually reports (#168).
    ///
    /// The audio underrun metric is wired to it, and `AudioProbe`'s docs claim it "*is* the sink
    /// running dry". This builds the same shape the audio branch does — a `queue` bounded by
    /// the budget's queue depth, in front of a clocked sink — feeds it in real time, and counts
    /// both
    /// the signal and whether the sink actually fell behind. The `leaky` policy plays no part in
    /// `underrun` (that signal fires on the queue running low, not on what it does when full), so
    /// this keeps `downstream` rather than the branch's `no` default.
    #[test]
    fn a_queue_underrun_is_not_the_same_as_the_sink_running_dry() {
        skip_without_element!(
            "a_queue_underrun_is_not_the_same_as_the_sink_running_dry",
            "audiotestsrc",
            "audioconvert",
            "fakesink"
        );

        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("audiotestsrc")
            .property("is-live", true)
            .property_from_str("wave", "silence")
            .build()
            .unwrap();
        let convert = gst::ElementFactory::make("audioconvert").build().unwrap();
        let queue = gst::ElementFactory::make("queue")
            .property("max-size-buffers", 0u32)
            .property("max-size-bytes", 0u32)
            .property(
                "max-size-time",
                delay_budget().initial().queue_max_size_time_ns,
            )
            .property_from_str("leaky", "downstream")
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", true)
            .build()
            .unwrap();

        let underruns = Arc::new(AtomicU64::new(0));
        let counter = underruns.clone();
        queue.connect("underrun", false, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            None
        });

        let elements = [&src, &convert, &queue, &sink];
        pipeline.add_many(elements).unwrap();
        gst::Element::link_many(elements).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let _ = pipeline.state(gst::ClockTime::from_seconds(5));

        std::thread::sleep(Duration::from_secs(4));

        let signalled = underruns.load(Ordering::Relaxed);
        let position = sink
            .query_position::<gst::ClockTime>()
            .map(|p| p.nseconds() as f64 / 1_000_000.0);
        pipeline.set_state(gst::State::Null).unwrap();

        let rendered = position.expect("a clocked sink reports a position");
        crate::log_line!(
            "photon-gstreamer: queue-underrun probe: signalled={signalled} rendered_ms={rendered:.0}"
        );

        // The sink kept up: ~4 s of audio rendered in ~4 s of wall time, so no audio was lost.
        assert!(
            rendered > 3_000.0,
            "the sink should have rendered about 4 s of audio, got {rendered:.0} ms"
        );

        // And yet the signal fired. That is the whole of #168: a live source feeding a clocked
        // sink empties the queue routinely — roughly once a second here — because the sink drains
        // at the clock rate and the source refills in packets. `underrun` reports "the queue is
        // momentarily empty", which is the normal steady state of this pipeline, not a dropout.
        //
        // Wiring the audio-underrun metric to it made a healthy 45 s session report ~34 "audio
        // underruns" (#157) while rendering every sample. The metric measured queue oscillation.
        assert!(
            signalled > 0,
            "if the signal ever stops firing on a healthy live pipeline, the premise of the \
             replacement detector below is wrong and it should be re-derived"
        );
    }

    /// The two audio series are separate counters and neither leaks into the other (#168).
    ///
    /// The bug was one counter doing two jobs, so the regression to guard is a queue event
    /// reaching the dropout series or a dropout reaching the queue series. Both are reachable
    /// from `AudioProbe` without a pipeline, which is why this is a unit test rather than
    /// another four-second live one.
    #[test]
    fn queue_oscillation_and_sink_dropouts_are_counted_separately() {
        let probe = AudioProbe::default();

        // Ten queue-empty events, which is what the `queue`'s `underrun` signal delivers.
        for _ in 0..10 {
            probe.queue_empties.fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(probe.queue_empties(), 10);
        assert_eq!(
            probe.underruns(),
            0,
            "queue oscillation must not read as audio the user lost -- that was the #168 bug"
        );

        // And a real dropout: the sink's rendered position falling behind the running clock.
        if let Ok(mut detector) = probe.detector.lock() {
            detector.observe(1_000.0, 1_000.0);
            detector.observe(1_050.0, 1_100.0);
        }
        assert_eq!(probe.underruns(), 1);
        assert_eq!(
            probe.queue_empties(),
            10,
            "a sink dropout must not inflate the queue diagnostic either"
        );
    }

    /// MED-04: the leaky slack queue must sit behind `opusdec`, so what it drops is decoded
    /// audio and not Opus packets `use-inband-fec`/`plc` still need to see, and the sink must be
    /// clocked so queue depth and underruns mean something.
    #[test]
    fn audio_branch_decodes_before_it_leaks_and_renders_on_the_clock() {
        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let source = gst::Pad::builder(gst::PadDirection::Src).build();
        let probe = AudioProbe::default();
        attach_audio_branch(&pipeline, &source, &probe).unwrap();

        let depay = pipeline.by_name("audio-depayloader").unwrap();
        let decoder = pipeline.by_name("audio-decoder").unwrap();
        let queue = pipeline.by_name("decoded-audio-queue").unwrap();
        let sink = pipeline.by_name("audio-sink").unwrap();
        assert_eq!(
            source.peer().unwrap(),
            depay.static_pad("sink").unwrap(),
            "RTP must reach the depayloader with nothing leaky in front of it"
        );
        assert!(
            depay
                .static_pad("src")
                .unwrap()
                .peer()
                .unwrap()
                .parent_element()
                .unwrap()
                == decoder,
            "the depayloader must feed opusdec directly"
        );
        let depths = delay_budget().initial();
        assert_eq!(
            queue.property::<u64>("max-size-time"),
            depths.queue_max_size_time_ns
        );
        assert_eq!(queue.property::<u32>("max-size-buffers"), 0);
        assert_eq!(queue.property::<u32>("max-size-bytes"), 0);
        assert_eq!(
            queue
                .property_value("leaky")
                .transform::<String>()
                .unwrap()
                .get::<String>()
                .unwrap(),
            "Not Leaky", // `GstQueueLeaky::NONE` — the queue blocks/stalls rather than dropping.
            "the decoded-audio queue must not drop by default: a dropped buffer here is audible \
             corruption, not just delay"
        );
        assert!(
            sink.property::<bool>("sync"),
            "the audio sink must be clocked"
        );
        assert!(
            probe.depth_ms().is_some(),
            "the queue must be reachable for depth sampling"
        );
        assert_eq!(probe.underruns(), 0);
        assert_eq!(probe.overruns(), 0);
        assert_eq!(probe.decoder_frames(), 0);
        assert_eq!(probe.buffers_pushed(), 0);
        assert_eq!(probe.max_depth_ms(), Some(depths.queue_max_ms()));
        // #209: the sink's own ring is part of the branch's delay and is programmed, not
        // inherited.
        assert_eq!(
            sink.property::<i64>("buffer-time"),
            depths.sink_buffer_time_us as i64
        );
        assert_eq!(
            sink.property::<i64>("latency-time"),
            depths.sink_latency_time_us as i64
        );
    }

    fn terms(buffer_ms: f64, latency_ms: f64) -> ProgrammedSinkTerms {
        ProgrammedSinkTerms {
            buffer_ms: Some(buffer_ms),
            latency_ms: Some(latency_ms),
        }
    }

    /// The `photon-audio:` line's `budget=` field is the budget's verdict on this tick, and a
    /// tick it cannot read is `unread` rather than a guess.
    #[test]
    fn a_tick_with_nothing_to_read_holds_rather_than_guessing() {
        let verdict = budget_verdict(ProgrammedSinkTerms::default(), None, None, 100);
        assert_eq!(verdict.label, "unread");
        assert_eq!(verdict.lead_ms, None);
    }

    /// A sink carrying only some of the ring is `unread` too, not a partial verdict.
    ///
    /// `pipewiresink` is a `GstBaseSink` and has neither term (#222). Judging a ring the budget
    /// never programmed would be inventing the half of the lead that is missing.
    #[test]
    fn a_sink_whose_ring_the_budget_never_programmed_reads_as_unread() {
        let half = ProgrammedSinkTerms {
            buffer_ms: None,
            latency_ms: Some(10.0),
        };
        let verdict = budget_verdict(half, Some(10.0), Some(210.0), 100);
        assert_eq!(verdict.label, "unread");
        assert_eq!(verdict.lead_ms, None);
    }

    /// The lead the #209 A/B reads is every stage the ear waits through: the 80 ms receive jitter
    /// depth, the decoded queue, and what the sink says it needs.
    #[test]
    fn the_reported_lead_counts_the_jitter_queue_and_sink_together() {
        let verdict = budget_verdict(terms(60.0, 10.0), Some(12.0), Some(210.0), 100);
        assert_eq!(
            verdict.lead_ms,
            Some(302.0),
            "80 jitter + 210 queue + 12 sink"
        );
        assert_eq!(
            verdict.label, "trim:sink_buffer_ms=60->30",
            "a 302 ms lead against a 110 ms budget (100 video + 10 programmed latency-time) gives back half the ring"
        );
    }

    /// #225: the sink's latency answer is the whole chain above it (jitter buffer included), so
    /// the lead takes only the sink's own step. #225's numbers: sink 280, the queue above it 220,
    /// queue residency 200 -- a 340 ms path, logged as 540 while the whole answer was the term.
    #[test]
    fn the_lead_takes_the_sinks_own_step_not_its_whole_answer() {
        use super::super::latency_chain::{sink_own_latency_ms, LatencyAnswer, LatencyHop};
        let hop = |element: &str, min_ms: f64| LatencyHop {
            element: element.into(),
            answer: Some(LatencyAnswer {
                live: true,
                min_ms,
                max_ms: None,
            }),
        };
        let chain = [hop("audio-sink", 280.0), hop("decoded-audio-queue", 220.0)];
        let own = sink_own_latency_ms(&chain);
        assert_eq!(own, Some(60.0));
        let verdict = budget_verdict(terms(60.0, 10.0), own, Some(200.0), 100);
        assert_eq!(
            verdict.lead_ms,
            Some(340.0),
            "80 jitter + 200 queue + 60 sink"
        );
    }

    /// A path inside the deadband holds, and says so.
    #[test]
    fn a_lead_inside_the_deadband_reports_hold() {
        let verdict = budget_verdict(terms(60.0, 10.0), Some(10.0), Some(45.0), 100);
        assert_eq!(
            verdict.lead_ms,
            Some(135.0),
            "80 jitter + 45 queue + 10 sink"
        );
        assert_eq!(verdict.label, "hold", "25 ms over is inside the deadband");
    }

    /// A sink that declines the latency query — or answers 0 because it is unclocked — still
    /// yields a lead, read from what was programmed into it rather than treated as zero.
    #[test]
    fn an_unanswered_latency_query_falls_back_to_the_programmed_term() {
        let verdict = budget_verdict(terms(60.0, 10.0), None, Some(45.0), 100);
        assert_eq!(verdict.lead_ms, Some(135.0));
        assert_eq!(verdict.label, "hold");
    }

    /// #209/#217: the two `GstAudioBaseSink` ring terms nothing used to set now come from the
    /// budget and reach the real element.
    ///
    /// This is the assertion the #209 A/B rests on. `buffer-time` defaults to 200 000 µs and
    /// `latency-time` to 10 000, and until this PR the branch accepted both — so a client that
    /// believed it held 80 ms of jitter plus a 500 ms stall bound was in fact holding a 200 ms
    /// ring nobody had written down.
    #[test]
    fn the_sink_ring_is_programmed_rather_than_inherited_from_gstreamer() {
        skip_without_element!(
            "the_sink_ring_is_programmed_rather_than_inherited_from_gstreamer",
            "queue",
        );
        initialize_gstreamer().unwrap();
        let depths = delay_budget().initial();
        let sink = build_audio_sink(None, &depths).unwrap();
        assert_eq!(
            sink.property::<i64>("buffer-time"),
            depths.sink_buffer_time_us as i64,
            "the sink ring must be the budget's answer, not GstAudioBaseSink's 200 ms default"
        );
        assert_eq!(
            sink.property::<i64>("latency-time"),
            depths.sink_latency_time_us as i64
        );
        assert_eq!(sink.property::<bool>("sync"), depths.sink_sync);
    }

    /// The `sink_sync` override reaches the built sink.
    ///
    /// Driven through hand-built depths rather than the process-lifetime budget, so the assertion
    /// is independent of whatever another test in this binary may already have cached into the
    /// `OnceLock` — and of the environment the suite happens to run under.
    #[test]
    fn a_sink_built_unclocked_is_unclocked() {
        skip_without_element!("a_sink_built_unclocked_is_unclocked", "queue");
        initialize_gstreamer().unwrap();
        let depths = DelayBudget::new(AudioOverrides {
            sink_sync: Some(false),
            sink_buffer_ms: Some(40),
            sink_latency_ms: Some(8),
            ..AudioOverrides::default()
        })
        .initial();
        let sink = build_audio_sink(None, &depths).unwrap();
        assert!(
            !sink.property::<bool>("sync"),
            "PHOTON_AUDIO_SINK_SYNC=false must reach the built sink"
        );
        assert_eq!(sink.property::<i64>("buffer-time"), 40_000);
        assert_eq!(sink.property::<i64>("latency-time"), 8_000);
    }

    /// NCR-14 story 30: the device list must be selectable, not just displayable. A UID that
    /// `osxaudiosink` will not take back is a picker that cannot pick.
    ///
    /// Asserted against the *default* device, because that is the one every machine has —
    /// including CI, where there may be no other.
    #[test]
    fn the_default_output_device_round_trips_through_the_sink() {
        initialize_gstreamer().unwrap();
        let Some(default) = skip_without_audio_output("the_default_output_device_round_trips")
        else {
            return;
        };
        let devices = list_audio_devices(AudioDirection::Output).unwrap();
        assert!(!default.uid.is_empty(), "a selectable device needs a UID");
        assert!(!default.name.is_empty(), "a picker needs a display name");
        assert_eq!(
            devices.iter().filter(|device| device.is_default).count(),
            1,
            "exactly one output device can be the system default"
        );

        // In a pipeline, at READY: `GstAudioBaseSink` acquires the device on NULL->READY, so
        // this really does hand the UID to CoreAudio — while never reaching PLAYING and so never
        // rendering anything on a test machine.
        let pipeline = gst::Pipeline::new();
        let sink = build_audio_sink(Some(&default.uid), &delay_budget().initial()).unwrap();
        pipeline.add(&sink).unwrap();
        pipeline
            .set_state(gst::State::Ready)
            .expect("the sink must accept the UID the provider reported — no id mapping");
        assert_eq!(
            sink.property::<Option<String>>("unique-id").as_deref(),
            Some(default.uid.as_str())
        );
        pipeline.set_state(gst::State::Null).unwrap();

        // And a sink built with no UID is the system default.
        let default_sink = build_audio_sink(None, &delay_budget().initial()).unwrap();
        assert_eq!(default_sink.property::<Option<String>>("unique-id"), None);
        assert!(
            !default_sink.property::<bool>("provide-clock"),
            "the sink must not offer a clock the shared one would have to compete with"
        );
    }

    /// A request that arrives before the audio branch exists must be remembered, not dropped: a
    /// shell restoring a saved device at startup races the host's audio offer and would
    /// otherwise lose.
    #[test]
    fn an_output_device_chosen_before_the_branch_exists_is_remembered() {
        let probe = AudioProbe::default();
        assert_eq!(probe.selected_output(), None);

        probe
            .set_output_device(Some("SavedDeviceUID".into()))
            .expect("no sink yet is not a failure");
        assert_eq!(probe.selected_output().as_deref(), Some("SavedDeviceUID"));

        probe.set_output_device(None).unwrap();
        assert_eq!(probe.selected_output(), None);
    }

    /// Input devices come from the same provider, which is what lets the microphone's
    /// `device_id` and the output picker speak the same vocabulary.
    #[test]
    fn audio_device_enumeration_covers_both_directions() {
        initialize_gstreamer().unwrap();
        for direction in [AudioDirection::Output, AudioDirection::Input] {
            let devices = list_audio_devices(direction).unwrap();
            for device in &devices {
                assert!(
                    !device.uid.is_empty(),
                    "{direction:?} device {:?} has no UID",
                    device.name
                );
            }
            assert!(
                devices.iter().filter(|device| device.is_default).count() <= 1,
                "{direction:?} reported more than one default device"
            );
        }
    }

    /// NCR-14 criterion 2: the output device changes on a *playing* pipeline, and audio resumes.
    ///
    /// Reconfiguring the existing sink cannot do this — three attempts (a plain `READY` cycle,
    /// one inside `set_locked_state`, one behind a pad block) all wedged the pipeline at `PAUSED`
    /// with the sink stuck in `READY`, because a `GstBin` recalculates its own state from its
    /// children. Replacing the element sidesteps it: the old sink is removed *before* its state
    /// drops, so the bin never sees a child in a lower state.
    ///
    /// Asserted end to end on a real `audiotestsrc` -> `queue` -> `osxaudiosink` pipeline at
    /// PLAYING: the pipeline stays playing, the shared clock is untouched, the new sink carries
    /// the requested UID, and — the part that actually matters — buffers reach it.
    #[test]
    fn switching_output_device_while_playing_replaces_the_sink_and_audio_resumes() {
        initialize_gstreamer().unwrap();
        let Some(default) = skip_without_audio_output("switching_output_device_while_playing")
        else {
            return;
        };

        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("is-live", true)
            // Silence: this test opens the machine's real speakers.
            .property("volume", 0.0_f64)
            .build()
            .unwrap();
        let queue = gst::ElementFactory::make("queue")
            .name("decoded-audio-queue")
            .build()
            .unwrap();
        let sink = build_audio_sink(None, &delay_budget().initial()).unwrap();
        pipeline.add_many([&source, &queue, &sink]).unwrap();
        gst::Element::link_many([&source, &queue, &sink]).unwrap();

        // The same arrangement `run_engine` uses: one explicit shared clock, pinned.
        let clock = gst::SystemClock::obtain();
        share_pipeline_clock(&pipeline, &clock, clock.time());
        pipeline.set_state(gst::State::Playing).unwrap();
        pipeline
            .state(gst::ClockTime::from_seconds(5))
            .0
            .expect("the pipeline must reach PLAYING before the device is switched");
        let clock_before = pipeline.clock().expect("a playing pipeline has a clock");
        assert_eq!(
            clock_before.name(),
            clock.name(),
            "the shared clock must be the selected one, not the sink's — provide-clock=false"
        );

        let replacement = replace_output_sink(&pipeline, &queue, &sink, Some(&default.uid)).expect(
            "replacing the sink is how a device change works; a failure here is the whole bug",
        );

        // Count what actually reaches the new device. A pipeline that is "PLAYING" with no
        // buffers flowing is exactly the failure the earlier attempts produced.
        let delivered = Arc::new(AtomicU64::new(0));
        let counter = delivered.clone();
        replacement
            .static_pad("sink")
            .expect("a sink has a sink pad")
            .add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
                counter.fetch_add(1, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            })
            .expect("buffer probe installs");

        let (result, state, _) = pipeline.state(gst::ClockTime::from_seconds(5));
        result.expect("the pipeline must still be playing after the swap");
        assert_eq!(state, gst::State::Playing);
        assert_eq!(
            replacement
                .property::<Option<String>>("unique-id")
                .as_deref(),
            Some(default.uid.as_str()),
            "the new sink must carry the requested device UID"
        );
        assert_eq!(
            pipeline.clock().map(|clock| clock.name()),
            Some(clock_before.name()),
            "replacing the sink must not change the pipeline clock"
        );

        // A live source at the default rate delivers well inside a second; this waits rather than
        // sleeping a fixed time so a slow machine does not make the test flaky.
        let deadline = Instant::now() + Duration::from_secs(5);
        while delivered.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            delivered.load(Ordering::Relaxed) > 0,
            "audio must resume through the replacement sink; buffers reaching it is the only \
             evidence that the swap worked rather than merely not erroring"
        );

        let bus = pipeline.bus().unwrap();
        let mut clock_lost = false;
        while let Some(message) = bus.timed_pop(gst::ClockTime::ZERO) {
            if matches!(message.view(), gst::MessageView::ClockLost(_)) {
                clock_lost = true;
            }
        }
        assert!(
            !clock_lost,
            "provide-clock=false must keep a sink swap from posting CLOCK_LOST"
        );
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// The fallback: a device that cannot be opened must cost the session nothing but the
    /// request. The old sink goes back and audio keeps playing.
    #[test]
    fn a_bad_output_device_restores_the_previous_sink() {
        initialize_gstreamer().unwrap();
        if skip_without_audio_output("a_bad_output_device").is_none() {
            return;
        }

        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("is-live", true)
            .property("volume", 0.0_f64)
            .build()
            .unwrap();
        let queue = gst::ElementFactory::make("queue")
            .name("decoded-audio-queue")
            .build()
            .unwrap();
        let sink = build_audio_sink(None, &delay_budget().initial()).unwrap();
        pipeline.add_many([&source, &queue, &sink]).unwrap();
        gst::Element::link_many([&source, &queue, &sink]).unwrap();
        let clock = gst::SystemClock::obtain();
        share_pipeline_clock(&pipeline, &clock, clock.time());
        pipeline.set_state(gst::State::Playing).unwrap();
        pipeline.state(gst::ClockTime::from_seconds(5)).0.unwrap();

        let outcome = replace_output_sink(
            &pipeline,
            &queue,
            &sink,
            Some("photon-test-device-that-does-not-exist"),
        );

        // Whether CoreAudio rejects an unknown UID or quietly falls back to the default is its
        // business; what this asserts is that either way the session is still playing audio.
        let (result, state, _) = pipeline.state(gst::ClockTime::from_seconds(5));
        result.expect("a failed device change must leave the pipeline playing");
        assert_eq!(
            state,
            gst::State::Playing,
            "a bad device UID must not cost the session its audio (outcome was {:?})",
            outcome
                .as_ref()
                .map(|_| "accepted")
                .map_err(|e| e.to_string()),
        );
        pipeline.set_state(gst::State::Null).unwrap();
    }
}
