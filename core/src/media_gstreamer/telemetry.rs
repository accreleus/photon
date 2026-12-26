//! Session telemetry, input-latency probing, and stats/FEC counters for one candidate.
//!
//! Lifted out of [`super`] so the engine module holds signaling, negotiation, and the media
//! branches, and this sibling holds the observation surface: [`CandidateTelemetry`] (the event/
//! metric sink every other sibling and the platform adapters publish through), the input
//! DataChannel round-trip probe, and the `get-stats`/ULPFEC counters the 1 Hz poll reads.

use super::*;

#[derive(Clone)]
pub(crate) struct CandidateTelemetry {
    pub(super) output: Arc<Mutex<CandidateOutput>>,
    pub(super) runtime: CandidateRuntime,
    /// Cumulative counters kept outside `output` so a `drain` cannot erase the history the
    /// app-swap continuity check reasons about (MED-24).
    pub(super) observed: Arc<ObservedTotals>,
    /// Samples the bounded ring dropped since the last drain (MED-21).
    ///
    /// A percentile computed over a ring that silently evicted its oldest quarter is tail-biased,
    /// and nothing in the evidence would say so. Counting the discards makes that visible: a
    /// non-zero `metrics_discarded` on a run is a warning that the distribution is truncated.
    pub(super) discarded: Arc<AtomicU64>,
    /// This engine run is finished: it reported `RecoveryExhausted` for the video peer (it is
    /// stopping so policy rebuilds every peer connection), or a rebuild replaced it
    /// ([`Self::retire`]). One per run ([`GstreamerCandidate`]'s `telemetry`). Set and read under
    /// the output lock, so no progress event ([`is_run_progress`]) from this run reaches policy
    /// after it; see [`Self::event`].
    pub(super) retired: Arc<AtomicBool>,
    /// A rebuild replaced this run ([`Self::retire`]): stronger than [`Self::retired`]. The
    /// session policy is running is now the replacement's, so nothing this run reports about its
    /// own pipeline or socket (a failure, a loss, a close) may reach policy either; see
    /// [`is_run_scoped`]. A run retired only by its own `RecoveryExhausted` has no replacement yet,
    /// and its losses still pass.
    pub(super) replaced: Arc<AtomicBool>,
    /// The replacement is cleared to attach ([`Self::clear_for_replacement`]). Its attach, the
    /// last for the session, displaces this run's socket with `4410` if it is still open, so from
    /// here on a session-ending signal ([`ends_the_session`]) from this run is its replacement's
    /// own doing and fenced like any other run-scoped event. Until then it is a real takeover or
    /// end and reaches policy.
    pub(super) displaced: Arc<AtomicBool>,
}

/// Session-lifetime observation totals. Monotonic; never reset by a drain.
#[derive(Debug, Default)]
pub(super) struct ObservedTotals {
    /// Frames actually put on screen (one per `PresentIntervalMs`, so the first frame of the
    /// session is not counted — a swap only ever happens well after it).
    pub(super) presented_frames: AtomicU64,
    /// Offers, answers, and trickled candidates, on either peer connection.
    pub(super) negotiations: AtomicU64,
}

/// The events that tell policy a run is negotiating, connecting or presenting: the ones a
/// finished run must not report ([`CandidateTelemetry::retired`]). Losses, failures, closes and
/// diagnostics still pass while the run has no replacement: they are true of the old run and
/// policy already handles them late. Once a rebuild has replaced it they do not
/// ([`is_run_scoped`]).
pub(super) fn is_run_progress(event: &CandidateEvent) -> bool {
    matches!(
        event,
        CandidateEvent::SignalingOpened
            | CandidateEvent::SdpObserved { .. }
            | CandidateEvent::TrickleIce { .. }
            | CandidateEvent::PeerConnected { .. }
            | CandidateEvent::TrackReady { .. }
            | CandidateEvent::InputChannelReady { .. }
            | CandidateEvent::FirstFrame
            | CandidateEvent::Recovered { .. }
            | CandidateEvent::Reattached
            | CandidateEvent::SwapContinuous
            | CandidateEvent::IcePathObserved { .. }
    )
}

fn event_name(event: &CandidateEvent) -> &'static str {
    match event {
        CandidateEvent::SignalingOpened => "SignalingOpened",
        CandidateEvent::SdpObserved { .. } => "SdpObserved",
        CandidateEvent::TrickleIce { .. } => "TrickleIce",
        CandidateEvent::PeerConnected { .. } => "PeerConnected",
        CandidateEvent::TrackReady { .. } => "TrackReady",
        CandidateEvent::InputChannelReady { .. } => "InputChannelReady",
        CandidateEvent::FirstFrame => "FirstFrame",
        CandidateEvent::Recovered { .. } => "Recovered",
        CandidateEvent::Reattached => "Reattached",
        CandidateEvent::SwapContinuous => "SwapContinuous",
        CandidateEvent::IcePathObserved { .. } => "IcePathObserved",
        CandidateEvent::AttachServed { .. } => "AttachServed",
        _ => "event",
    }
}

/// The events a run reports about its own pipeline and socket that would end, drop or re-route
/// the session policy is running: a failure, a loss, a recovery step, a close, a signaling error,
/// the decoder it chose. Once a rebuild has replaced the run ([`CandidateTelemetry::replaced`])
/// they describe a pipeline and a socket that are gone, and policy would apply them to the
/// replacement: a `Failed` tore down the rebuilt stream and released the session (#118). Device
/// state (microphone, audio output), diagnostics and log lines are not about the run and pass.
pub(super) fn is_run_scoped(event: &CandidateEvent) -> bool {
    matches!(
        event,
        CandidateEvent::Failed { .. }
            | CandidateEvent::Disconnected
            | CandidateEvent::Interrupted { .. }
            | CandidateEvent::RecoveryAttempt { .. }
            | CandidateEvent::RecoveryExhausted { .. }
            | CandidateEvent::CloseObserved { .. }
            | CandidateEvent::SignalingError { .. }
            | CandidateEvent::DecoderObserved { .. }
            | CandidateEvent::DecodedCodec { .. }
    )
}

/// The run-scoped events that end this client's session, not just the run that carried them:
/// another client took the session over (`taken_over`, `4410`; amendment 54, terminal for this
/// client, which must not mint a token or reconnect), the session is gone (`4404`), or the host
/// ended it (`bye`, `1000`). Retiring a run never fences these: a rebuild that hid them would
/// attach its replacement with an already-minted token and displace the client that won
/// (#125 review). Only the replacement's own attach ([`CandidateTelemetry::displaced`]) makes
/// them the old run's business.
pub(super) fn ends_the_session(event: &CandidateEvent) -> bool {
    match event {
        CandidateEvent::CloseObserved { code } => matches!(
            CloseCode::from_u16(*code),
            CloseCode::TakenOver | CloseCode::SessionNotFound | CloseCode::Normal
        ),
        CandidateEvent::SignalingError { code, .. } => {
            matches!(code, Some(crate::wire::SignalingErrorCode::TakenOver))
        }
        _ => false,
    }
}

/// A replaced run's run-scoped event, kept as evidence and nothing more: policy ignores a
/// diagnostic that is not about an app swap.
fn replaced_run_diagnostic(event: &CandidateEvent) -> CandidateEvent {
    CandidateEvent::Diagnostic {
        message: format!(
            "not reported to policy; from an engine run a rebuild replaced: {event:?}"
        ),
    }
}

impl CandidateTelemetry {
    pub(super) fn event(&self, event: CandidateEvent) {
        if let Ok(mut output) = self.output.lock() {
            // A replaced run's failure, loss or close is about a pipeline and socket that are
            // gone; policy would apply it to the replacement (#118). Checked under the output
            // lock, as `retire` sets it, so nothing slips in between.
            if self.fenced(&event) {
                output.events.push(replaced_run_diagnostic(&event));
                return;
            }
            // A finished run is stopping, or already replaced. A late SDP answer, ICE result or
            // frame from it (an answer callback firing during teardown, the restart's ICE landing
            // just past the deadline, a buffered frame) would read to policy as the session making
            // progress: `SdpObserved` moves a `Reattaching` session to `Signaling`, where the
            // scheduled rebuild never runs; `Recovered`, `Reattached` or `FirstFrame` mark the
            // stopped engine, or the replacement that has presented nothing, attached and ready.
            if is_run_progress(&event) && self.retired.load(Ordering::SeqCst) {
                crate::log_line!(
                    "photon-gstreamer: {} not reported; this run is finished (video peer connection lost, or replaced by a rebuild)",
                    event_name(&event)
                );
                return;
            }
            if matches!(
                event,
                CandidateEvent::SdpObserved { .. } | CandidateEvent::TrickleIce { .. }
            ) {
                self.observed.negotiations.fetch_add(1, Ordering::Relaxed);
            }
            if let CandidateEvent::RecoveryExhausted {
                peer: PeerConnection::Video,
                ..
            } = event
            {
                self.retired.store(true, Ordering::SeqCst);
            }
            output.events.push(event);
        }
    }

    /// A rebuild is replacing this run. From here on it reports no progress and no run-scoped
    /// event ([`is_run_scoped`]), and what it queued since policy's last drain is fenced the
    /// same way: the queue is shared with the replacement, and policy, which has marked the
    /// replacement attached, would credit the progress to the new run and end it for the
    /// failure (#118). Run-scoped events become diagnostics, in place.
    /// A session-ending signal ([`ends_the_session`]) is not fenced: it still reaches policy.
    pub(super) fn retire(&self) {
        if let Ok(mut output) = self.output.lock() {
            self.retired.store(true, Ordering::SeqCst);
            self.replaced.store(true, Ordering::SeqCst);
            output.events.retain(|event| !is_run_progress(event));
            // `VideoPeerHeard` is a claim about the peer connection policy holds now: the
            // replaced run's, still queued, would say the replacement was heard before it was.
            output
                .metrics
                .retain(|sample| sample.name != MetricName::VideoPeerHeard);
            for event in output.events.iter_mut() {
                if self.fenced(event) {
                    *event = replaced_run_diagnostic(event);
                }
            }
        }
    }

    /// Whether this replaced run's `event` is kept from policy. Called under the output lock.
    fn fenced(&self, event: &CandidateEvent) -> bool {
        is_run_scoped(event)
            && self.replaced.load(Ordering::SeqCst)
            && (!ends_the_session(event) || self.displaced.load(Ordering::SeqCst))
    }

    /// The retired run has stopped; may its replacement attach? `false` when a session-ending
    /// signal from this run is waiting for policy: the session is over, and an attach would only
    /// displace the client that took it over. Otherwise the replacement attaches, and from here
    /// on a `4410` on this run's socket is that attach's doing ([`Self::displaced`]). Checked
    /// and set under the output lock, so no such signal lands in between. The run's stop for the
    /// rebuild has already taken in what its socket received (`drain_before_rebuild`, #127), so a
    /// takeover sent before the stop is here to be seen.
    pub(super) fn clear_for_replacement(&self) -> bool {
        let Ok(output) = self.output.lock() else {
            return true;
        };
        if output.events.iter().any(ends_the_session) {
            return false;
        }
        self.displaced.store(true, Ordering::SeqCst);
        true
    }

    /// Record a metric from a thread that must not block — the Core Animation presented handler.
    ///
    /// A sample that loses the race for the output lock is counted as a ring discard rather than
    /// waiting, so the honesty accounting already in place covers it (MED-21).
    /// Apple's scanout observer is the only caller: it must never block the compositor's
    /// callback thread, so it drops a sample rather than wait for the telemetry lock.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    pub(super) fn try_metric(
        &self,
        name: MetricName,
        source: crate::media_candidate::MeasurementSource,
        value: f64,
    ) {
        let Ok(mut output) = self.output.try_lock() else {
            self.discarded.fetch_add(1, Ordering::Relaxed);
            return;
        };
        self.push_metric(&mut output, name, source, value);
    }

    pub(super) fn metric(
        &self,
        name: MetricName,
        source: crate::media_candidate::MeasurementSource,
        value: f64,
    ) {
        if let Ok(mut output) = self.output.lock() {
            // The app-swap verdict counts frames in session-wide totals the replacement shares.
            // A finished run's late intervals (a retiring Linux run still presenting while it
            // tears down) would prove a swap continuous before the replacement presented
            // anything (#118). Its samples stay in the evidence; its frames do not count.
            // Checked under the output lock, which `retire` holds as it sets the flag.
            if name == MetricName::PresentIntervalMs && !self.retired.load(Ordering::SeqCst) {
                self.observed
                    .presented_frames
                    .fetch_add(1, Ordering::Relaxed);
            }
            self.push_metric(&mut output, name, source, value);
        }
    }

    pub(super) fn push_metric(
        &self,
        output: &mut CandidateOutput,
        name: MetricName,
        source: crate::media_candidate::MeasurementSource,
        value: f64,
    ) {
        // A finished run's peer is not the one policy holds: it is never reported heard. (Its
        // other samples stay in the evidence; policy takes none of them as proof about the
        // replacement before the replacement's `FirstFrame`.) Checked under the output lock,
        // which `retire` holds as it sets the flag.
        if name == MetricName::VideoPeerHeard && self.retired.load(Ordering::SeqCst) {
            return;
        }
        // The product shell does not consume bake-off output. Keep its long-running session
        // bounded while retaining ample raw samples for a harness run between drains.
        if output.metrics.len() == CANDIDATE_METRIC_BUFFER_CAPACITY {
            output.metrics.drain(..CANDIDATE_METRIC_BUFFER_CAPACITY / 4);
            self.discarded.fetch_add(
                (CANDIDATE_METRIC_BUFFER_CAPACITY / 4) as u64,
                Ordering::Relaxed,
            );
        }
        output.metrics.push(MetricSample {
            name,
            source,
            observed_at_ns: self.runtime.clock.now_ns(),
            value,
        });
    }
}

/// Client→host round trip over the input DataChannel (`input.md` §"Clock sync + latency (T7)").
///
/// The engine measures this itself rather than making a shell do it. A shell-measured round trip
/// includes however long the shell took to notice the reply and dispatch an action; measuring at
/// the channel gives the transport's own number, which is the one an operator is trying to read
/// off the HUD.
///
/// ## Why the reply is matched by id and not by its contents
///
/// `input.md` shows the host echoing the client's `tc` back in the pong. The shipped node agent
/// does not — it replies `{"t":"pong","id":<n>,"ts":<host unix epoch ms>}`
/// (`quasar/node-agent/src/session/pipeline/webrtc.rs`), and `ts` is a *wall clock on the host*,
/// which is useless for a round trip: subtracting it from a local reading would measure the
/// offset between two machines' clocks, not the time on the wire.
///
/// So the client keeps its own send instant, keyed by id, and the round trip is entirely local:
/// one monotonic clock, two readings, no cross-machine arithmetic and no dependence on a field the
/// host may or may not send. An echoed `tc` would be accepted and ignored.
#[derive(Clone, Default)]
pub(super) struct InputLatencyProbe {
    pub(super) inner: Arc<Mutex<InputLatencyState>>,
}

#[derive(Default)]
pub(super) struct InputLatencyState {
    pub(super) next_id: u64,
    /// Pings still awaiting a pong, oldest first.
    pub(super) in_flight: VecDeque<InFlightPing>,
    /// Pongs matched to their ping so far: the input channel's own proof that the path to the
    /// host is alive (#42).
    pub(super) answered: u64,
}

/// One ping awaiting its pong.
#[derive(Clone, Copy)]
pub(super) struct InFlightPing {
    pub(super) id: u64,
    /// Monotonic send instant: the round trip is measured against it.
    pub(super) sent_at: Instant,
    /// The client's wall clock at send, UNIX milliseconds: the one reading that can be compared
    /// with the pong's host `ts` to estimate the offset between the two clocks.
    pub(super) sent_wall_ms: f64,
    /// The monotonic clock at send, ms since the first reading in this process. With the wall
    /// reading it gives `wall - monotonic`, which jumps if the wall clock is stepped.
    pub(super) sent_mono_ms: f64,
}

/// Unanswered pings kept before the oldest is abandoned. At 1 Hz, more than a few outstanding
/// means the channel has stopped replying, and holding them forever would leak a slow entry per
/// second for the life of the session.
pub(super) const INPUT_PING_BACKLOG: usize = 8;

impl InputLatencyProbe {
    /// Compose the next ping, recording when it left. `None` if the state lock is poisoned.
    pub(super) fn next_ping(&self, session_elapsed: Duration) -> Option<String> {
        let mut state = self.inner.lock().ok()?;
        let id = state.next_id.wrapping_add(1);
        state.next_id = id;
        while state.in_flight.len() >= INPUT_PING_BACKLOG {
            state.in_flight.pop_front();
        }
        state.in_flight.push_back(InFlightPing {
            id,
            sent_at: Instant::now(),
            sent_wall_ms: unix_now_ms(),
            sent_mono_ms: mono_now_ms(),
        });
        // `tc` is documented as a client monotonic millisecond reading. The host ignores it today;
        // it is sent because the protocol asks for it and a host that echoes it costs us nothing.
        Some(format!(
            r#"{{"t":"ping","id":{id},"tc":{:.1}}}"#,
            session_elapsed.as_secs_f64() * 1000.0
        ))
    }

    /// Pongs answered so far.
    pub(super) fn answered(&self) -> u64 {
        self.inner.lock().map_or(0, |state| state.answered)
    }

    /// Match a pong to its ping and return the round trip and the client wall clock at send.
    /// `None` for an id we never sent, or one already resolved or aged out of the backlog — a
    /// duplicate or very late reply must not invent a measurement.
    pub(super) fn resolve_ping(&self, id: u64) -> Option<(Duration, f64, f64)> {
        let mut state = self.inner.lock().ok()?;
        let position = state.in_flight.iter().position(|ping| ping.id == id)?;
        let ping = state.in_flight.remove(position)?;
        // Everything older than the reply is never going to be answered.
        state.in_flight.drain(..position);
        state.answered += 1;
        Some((ping.sent_at.elapsed(), ping.sent_wall_ms, ping.sent_mono_ms))
    }
}

fn mono_now_ms() -> f64 {
    static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

fn unix_now_ms() -> f64 {
    crate::timing::SystemTime::now()
        .duration_since(crate::timing::UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

/// What one matched pong yields: the round trip, and -- when the host stamped `ts` -- the
/// host-minus-client wall-clock offset that exchange implies (`crate::clock_offset`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PongSample {
    pub(super) rtt: Duration,
    /// Host minus client wall clock, ms.
    pub(super) offset_ms: Option<f64>,
    /// Client wall clock minus monotonic clock at send; a jump means the wall clock was stepped.
    pub(super) wall_minus_mono_ms: f64,
}

/// The round trip a `pong` implies, or `None` when the message is not a well-formed pong for a
/// ping this client sent.
///
/// Split out from the channel callback so the wire handling is testable without a peer.
#[cfg(test)]
pub(super) fn round_trip_from_pong(probe: &InputLatencyProbe, message: &str) -> Option<Duration> {
    pong_sample(probe, message).map(|sample| sample.rtt)
}

/// [`round_trip_from_pong`], plus the clock offset the exchange implies. The offset is `None`
/// when the pong carries no usable `ts`; the round trip stands either way.
pub(super) fn pong_sample(probe: &InputLatencyProbe, message: &str) -> Option<PongSample> {
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    if value.get("t").and_then(serde_json::Value::as_str) != Some("pong") {
        return None;
    }
    // `id` is the whole correlation. `ts` is the host's wall clock and `tc` may be absent; neither
    // is needed, and neither is trusted.
    let id = value.get("id").and_then(serde_json::Value::as_u64)?;
    // The first pong verbatim, once, under the debug flag. `input.md` and the shipped agent
    // disagree about whether `tc` comes back, and a run's evidence should be able to say which
    // one this host did rather than inferring it from the fact that matching worked.
    if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            crate::log_line!("photon-gstreamer: first pong on the input channel: {message}");
        });
    }
    let (rtt, sent_wall_ms, sent_mono_ms) = probe.resolve_ping(id)?;
    let offset_ms = value
        .get("ts")
        .and_then(serde_json::Value::as_f64)
        .and_then(|host_ts| {
            crate::clock_offset::offset_from_exchange(
                sent_wall_ms,
                rtt.as_secs_f64() * 1000.0,
                host_ts,
            )
        });
    Some(PongSample {
        rtt,
        offset_ms,
        wall_minus_mono_ms: sent_wall_ms - sent_mono_ms,
    })
}

/// One `rtpulpfecdec`'s two counters, behind a trait so the summing can be tested without a
/// pipeline.
///
/// The element exposes `recovered` and `unrecovered` as read-only `guint` properties. Reading a
/// GObject property needs a live element and a running GLib type system, neither of which belongs
/// in a unit test of arithmetic that has to be right across a variable number of decoders.
///
/// `None` rather than a number when the property is not there to read. PR #177 review: the first
/// cut used `property::<u32>`, which **panics** on an unknown property or a type mismatch -- and
/// panics inside a metrics tick, on a thread whose job is to publish telemetry, would cost the
/// player the session over a diagnostic. The property names and types are `rtpulpfecdec`'s ABI and
/// could change in any GStreamer release; a client that must survive a plugin it did not build
/// reads them defensively and reports the counter as absent when it cannot.
pub(crate) trait FecCounterSource {
    fn recovered(&self) -> Option<u32>;
    fn unrecovered(&self) -> Option<u32>;
}

impl FecCounterSource for gst::Element {
    fn recovered(&self) -> Option<u32> {
        read_u32_property(self, "recovered")
    }

    fn unrecovered(&self) -> Option<u32> {
        read_u32_property(self, "unrecovered")
    }
}

/// Read a `guint` GObject property without trusting that it exists or has that type.
pub(super) fn read_u32_property(element: &gst::Element, name: &str) -> Option<u32> {
    element.find_property(name)?;
    element.property_value(name).get::<u32>().ok()
}

/// Add an adopted `rtpulpfecdec` to a peer's set, if it is not already there.
///
/// `deep-element-added` can fire more than once for one element (webrtcbin nests bins, and an
/// element re-parented within the tree is announced again), and a decoder counted twice would
/// double its contribution to the total.
pub(super) fn adopt_fec_decoder(adopted: &mut Vec<gst::Element>, element: &gst::Element) {
    if adopted.iter().any(|known| known == element) {
        return;
    }
    adopted.push(element.clone());
}

/// Drop a torn-down `rtpulpfecdec` from a peer's set.
pub(super) fn release_fec_decoder(adopted: &mut Vec<gst::Element>, element: &gst::Element) {
    adopted.retain(|known| known != element);
}

/// Cumulative ULPFEC recovery across every decoder on one peer connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FecCounters {
    pub recovered: u64,
    pub unrecovered: u64,
}

/// Sum the counters across a peer's FEC decoders.
///
/// `None` when there are none: webrtcbin only inserts `rtpulpfecdec` once the transceiver has
/// negotiated ULPFEC, so a session without it has no counter to report — and reporting zero would
/// claim FEC recovered nothing, when in fact it was never in the pipeline. That distinction is
/// the whole point of the metric.
///
/// Summed as `u64` because each element's counter is a `u32` that never resets for the life of
/// the session, and a long run with several decoders could otherwise wrap the total.
///
/// A decoder whose counters cannot be read contributes nothing rather than a zero, and a set where
/// *none* can be read is `None` -- the same "absent, not zero" rule as having no decoder at all,
/// for the same reason: a published zero is a claim that FEC recovered nothing.
pub(crate) fn total_fec_counters(decoders: &[impl FecCounterSource]) -> Option<FecCounters> {
    let mut totals = FecCounters {
        recovered: 0,
        unrecovered: 0,
    };
    let mut readable = false;
    for decoder in decoders {
        if let Some(recovered) = decoder.recovered() {
            totals.recovered += u64::from(recovered);
            readable = true;
        }
        if let Some(unrecovered) = decoder.unrecovered() {
            totals.unrecovered += u64::from(unrecovered);
            readable = true;
        }
    }
    readable.then_some(totals)
}

/// Sample standard deviation. Fewer than two samples is not evidence of smoothness.
pub(super) fn standard_deviation(samples: &[f64]) -> Option<f64> {
    // One definition, shared with the latency report and the HUD aggregator: this window's sigma
    // is compared against `playout.rs`'s thresholds and `health.rs`'s, so the three must agree.
    crate::stream_health::sample_std_dev(samples)
}

/// `rtpjitterbuffer`'s `stats` GstStructure, the fields this crate reads
/// (#audio-jitter-diagnostics). Cumulative counters for the buffer's lifetime, not per-tick
/// deltas — like [`PeerStats`]'s counters, the newest reading is the one that means something.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct JitterBufferStats {
    pub(super) num_pushed: u64,
    pub(super) num_lost: u64,
    pub(super) num_late: u64,
    pub(super) num_duplicates: u64,
}

/// One `get-stats` reading from a webrtcbin (MED-18).
///
/// Every field is optional: webrtcbin's stats structure differs by GStreamer version and by
/// which transports have produced a report yet, so this reads defensively and reports what it
/// actually saw rather than defaulting a missing counter to zero.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PeerStats {
    pub(super) packets_received: Option<u64>,
    pub(super) packets_lost: Option<i64>,
    /// RTP interarrival jitter, milliseconds.
    pub(super) jitter_ms: Option<f64>,
    /// Round-trip time from the most recent receiver report, milliseconds.
    pub(super) rtt_ms: Option<f64>,
    pub(super) nack_count: Option<u64>,
    pub(super) pli_count: Option<u64>,
    /// Cumulative RTP payload bytes received (`RTCInboundRtpStreamStats.bytesReceived`), read
    /// from the same `inbound-rtp` section as `packets_received`. A monotonic counter for the
    /// life of the peer connection; the caller differences successive readings against a
    /// wall-clock delta to derive a live receive bitrate (NEEDS CORE #3 — no dedicated bitrate
    /// stat exists in webrtcbin, so this is the same byte counter the browser's `getStats()`
    /// bitrate readout is derived from).
    pub(super) bytes_received: Option<u64>,
}

impl PeerStats {
    /// Interarrival jitter in milliseconds, or 0 when the peer has reported none yet.
    ///
    /// Reported by the Apple present worker from the scanout series. The Linux tail has no
    /// presented-frame callback to derive it from, so it is not computed there.
    #[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "tvos")))]
    pub(super) fn present_jitter_ms(&self) -> f64 {
        self.jitter_ms.unwrap_or_default()
    }

    /// Extract the fields Photon reports from webrtcbin's nested stats structure.
    ///
    /// Read defensively on purpose. webrtcbin's `type` field is a `GstWebRTCStatsType` **enum**,
    /// not a string, and the first live run against lab-host proved the cost of assuming otherwise:
    /// every field came back `None` for the whole session and the run reported no loss, no RTT and
    /// no NACK on a connection that was in fact failing. So the section is identified by the
    /// nested structure's name (which is what webrtcbin actually sets) with the enum's nick as a
    /// fallback, and every numeric field is read through whichever integer width it was stored as.
    pub(super) fn from_structure(stats: &gst::StructureRef) -> Self {
        let mut out = Self::default();
        for (_, value) in stats.iter() {
            let Ok(entry) = value.get::<gst::Structure>() else {
                continue;
            };
            let kind = stats_section(&entry);
            if kind.contains("inbound") && kind.contains("remote") {
                // The host's view of what we sent it — where RTT lives for a receive-only client.
                out.rtt_ms = out
                    .rtt_ms
                    .or_else(|| number(&entry, "round-trip-time").map(|rtt| rtt * 1000.0))
                    .or_else(|| number(&entry, "rtt").map(|rtt| rtt * 1000.0));
            } else if kind.contains("inbound") {
                out.packets_received = out
                    .packets_received
                    .or_else(|| number(&entry, "packets-received").map(|value| value as u64));
                out.packets_lost = out
                    .packets_lost
                    .or_else(|| number(&entry, "packets-lost").map(|value| value as i64));
                out.bytes_received = out
                    .bytes_received
                    .or_else(|| number(&entry, "bytes-received").map(|value| value as u64));
                out.jitter_ms = out
                    .jitter_ms
                    .or_else(|| number(&entry, "jitter").map(|jitter| jitter * 1000.0));
                out.nack_count = out
                    .nack_count
                    .or_else(|| number(&entry, "nack-count").map(|value| value as u64));
                out.pli_count = out
                    .pli_count
                    .or_else(|| number(&entry, "pli-count").map(|value| value as u64));
            }
        }
        out
    }
}

/// Identify one nested stats structure: its name, else its `type` enum's nick, else empty.
pub(super) fn stats_section(entry: &gst::Structure) -> String {
    let name = entry.name().to_ascii_lowercase();
    if name.contains("inbound") || name.contains("outbound") || name.contains("candidate") {
        return name.to_string();
    }
    entry
        .value("type")
        .ok()
        .and_then(|value| {
            value
                .serialize()
                .ok()
                .map(|nick| nick.to_ascii_lowercase().to_string())
        })
        .unwrap_or_default()
}

/// Read one numeric field regardless of the integer width webrtcbin stored it as.
pub(super) fn number(entry: &gst::Structure, field: &str) -> Option<f64> {
    if let Ok(value) = entry.get::<f64>(field) {
        return Some(value);
    }
    if let Ok(value) = entry.get::<u64>(field) {
        return Some(value as f64);
    }
    if let Ok(value) = entry.get::<i64>(field) {
        return Some(value as f64);
    }
    if let Ok(value) = entry.get::<u32>(field) {
        return Some(f64::from(value));
    }
    if let Ok(value) = entry.get::<i32>(field) {
        return Some(f64::from(value));
    }
    None
}

/// One ICE candidate resolved from a `local-candidate` or `remote-candidate` stats entry.
///
/// Every field is optional because GStreamer versions differ in which `RTCIceCandidateStats`
/// members they populate, and debug logging reports what exists rather than failing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct IceCandidateInfo {
    pub(super) address: Option<String>,
    pub(super) port: Option<u64>,
    pub(super) candidate_type: Option<String>,
    pub(super) protocol: Option<String>,
    pub(super) priority: Option<u64>,
}

/// The active/nominated ICE candidate pair parsed from one `webrtcbin` `get-stats` snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SelectedIcePair {
    pub(super) pair_id: String,
    pub(super) local_id: Option<String>,
    pub(super) remote_id: Option<String>,
    pub(super) local: Option<IceCandidateInfo>,
    pub(super) remote: Option<IceCandidateInfo>,
    /// Pair `state` field when `webrtcbin` populates it (absent in GStreamer 1.24–1.28, where
    /// `_get_stats_from_ice_transport` emits only the selected pair without W3C pair-state fields).
    pub(super) state: Option<String>,
}

/// One `candidate-pair` entry's id and optional state, kept for fallback diagnostics when no
/// selected pair can be identified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CandidatePairSummary {
    pub(super) id: String,
    pub(super) state: Option<String>,
}

/// Outcome of locating the selected ICE candidate pair in a `get-stats` structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IcePairLookup {
    Selected(Box<SelectedIcePair>),
    Unidentified(Vec<CandidatePairSummary>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IceStatsEntryKind {
    Transport,
    CandidatePair,
    LocalCandidate,
    RemoteCandidate,
}

struct RawCandidatePair {
    id: String,
    aliases: Vec<String>,
    local_id: Option<String>,
    remote_id: Option<String>,
    selected: Option<bool>,
    nominated: Option<bool>,
    state: Option<String>,
}

fn string_or_nick(entry: &gst::Structure, field: &str) -> Option<String> {
    if let Ok(value) = entry.get::<Option<String>>(field) {
        return value.filter(|text| !text.is_empty());
    }
    entry
        .value(field)
        .ok()
        .and_then(|value| value.serialize().ok())
        .map(|serialized| serialized.trim_matches('"').to_owned())
        .filter(|text| !text.is_empty() && text != "NULL")
}

fn uint_field(entry: &gst::Structure, field: &str) -> Option<u64> {
    if let Ok(value) = entry.get::<u32>(field) {
        return Some(u64::from(value));
    }
    if let Ok(value) = entry.get::<u64>(field) {
        return Some(value);
    }
    if let Ok(value) = entry.get::<i32>(field) {
        return u64::try_from(value).ok();
    }
    if let Ok(value) = entry.get::<i64>(field) {
        return u64::try_from(value).ok();
    }
    None
}

fn ice_stats_entry_kind(entry: &gst::Structure) -> Option<IceStatsEntryKind> {
    if let Ok(stats_type) = entry.get::<gst_webrtc::WebRTCStatsType>("type") {
        return match stats_type {
            gst_webrtc::WebRTCStatsType::Transport => Some(IceStatsEntryKind::Transport),
            gst_webrtc::WebRTCStatsType::CandidatePair => Some(IceStatsEntryKind::CandidatePair),
            gst_webrtc::WebRTCStatsType::LocalCandidate => Some(IceStatsEntryKind::LocalCandidate),
            gst_webrtc::WebRTCStatsType::RemoteCandidate => {
                Some(IceStatsEntryKind::RemoteCandidate)
            }
            _ => None,
        };
    }
    if let Some(kind) = string_or_nick(entry, "type") {
        let kind = kind.to_ascii_lowercase();
        return match kind.as_str() {
            "transport" => Some(IceStatsEntryKind::Transport),
            "candidate-pair" => Some(IceStatsEntryKind::CandidatePair),
            "local-candidate" => Some(IceStatsEntryKind::LocalCandidate),
            "remote-candidate" => Some(IceStatsEntryKind::RemoteCandidate),
            _ => None,
        };
    }
    let name = entry.name().to_ascii_lowercase();
    if name.contains("candidate-pair") {
        Some(IceStatsEntryKind::CandidatePair)
    } else if name.contains("candidate") && name.contains("local") {
        Some(IceStatsEntryKind::LocalCandidate)
    } else if name.contains("candidate") && name.contains("remote") {
        Some(IceStatsEntryKind::RemoteCandidate)
    } else if name.starts_with("transport") {
        Some(IceStatsEntryKind::Transport)
    } else {
        None
    }
}

fn parse_candidate_info(entry: &gst::Structure) -> IceCandidateInfo {
    IceCandidateInfo {
        address: string_or_nick(entry, "address").or_else(|| string_or_nick(entry, "ip")),
        port: uint_field(entry, "port"),
        candidate_type: string_or_nick(entry, "candidate-type"),
        protocol: string_or_nick(entry, "protocol"),
        priority: uint_field(entry, "priority"),
    }
}

fn insert_candidate_aliases(
    map: &mut std::collections::HashMap<String, IceCandidateInfo>,
    field_name: &str,
    entry: &gst::Structure,
    info: IceCandidateInfo,
) {
    let mut keys = Vec::with_capacity(3);
    if let Some(id) = string_or_nick(entry, "id") {
        keys.push(id);
    }
    if !field_name.is_empty() && !keys.iter().any(|existing| existing == field_name) {
        keys.push(field_name.to_owned());
    }
    let struct_name = entry.name().as_str();
    if !struct_name.is_empty() && !keys.iter().any(|existing| existing == struct_name) {
        keys.push(struct_name.to_owned());
    }
    for key in keys {
        map.entry(key).or_insert_with(|| info.clone());
    }
}

/// Extract the selected/nominated ICE candidate pair and resolve its local and remote candidate
/// entries from a `webrtcbin` `get-stats` structure.
///
/// In GStreamer 1.24–1.28 (`gstwebrtcstats.c`), `webrtcbin` emits `transport-stats_*` with
/// `selected-candidate-pair-id` pointing at `ice-candidate-pair_*`, and only populates
/// `local-candidate-id` / `remote-candidate-id` on that pair once `get_selected_candidate_pair`
/// returns one — without `nominated`, `selected`, or `state` fields. Later GStreamer releases or
/// W3C-complete reports may emit multiple `candidate-pair` entries carrying those fields; this
/// parser handles both shapes defensively.
pub(super) fn parse_selected_ice_pair(stats: &gst::StructureRef) -> IcePairLookup {
    let mut selected_pair_ids: Vec<String> = Vec::new();
    let mut local_candidates: std::collections::HashMap<String, IceCandidateInfo> =
        std::collections::HashMap::new();
    let mut remote_candidates: std::collections::HashMap<String, IceCandidateInfo> =
        std::collections::HashMap::new();
    let mut pairs: Vec<RawCandidatePair> = Vec::new();

    for (field_name, value) in stats.iter() {
        let Ok(entry) = value.get::<gst::Structure>() else {
            continue;
        };
        let field_name = field_name.as_str();
        match ice_stats_entry_kind(&entry) {
            Some(IceStatsEntryKind::Transport) => {
                if let Some(pair_id) = string_or_nick(&entry, "selected-candidate-pair-id") {
                    selected_pair_ids.push(pair_id);
                }
            }
            Some(IceStatsEntryKind::LocalCandidate) => {
                let info = parse_candidate_info(&entry);
                insert_candidate_aliases(&mut local_candidates, field_name, &entry, info);
            }
            Some(IceStatsEntryKind::RemoteCandidate) => {
                let info = parse_candidate_info(&entry);
                insert_candidate_aliases(&mut remote_candidates, field_name, &entry, info);
            }
            Some(IceStatsEntryKind::CandidatePair) => {
                let id = string_or_nick(&entry, "id").unwrap_or_else(|| {
                    if !field_name.is_empty() {
                        field_name.to_owned()
                    } else {
                        entry.name().to_string()
                    }
                });
                let mut aliases = Vec::with_capacity(2);
                if !field_name.is_empty() && field_name != id {
                    aliases.push(field_name.to_owned());
                }
                let struct_name = entry.name().as_str();
                if !struct_name.is_empty()
                    && struct_name != id
                    && !aliases.iter().any(|existing| existing == struct_name)
                {
                    aliases.push(struct_name.to_owned());
                }
                pairs.push(RawCandidatePair {
                    id,
                    aliases,
                    local_id: string_or_nick(&entry, "local-candidate-id"),
                    remote_id: string_or_nick(&entry, "remote-candidate-id"),
                    selected: entry.get::<bool>("selected").ok(),
                    nominated: entry.get::<bool>("nominated").ok(),
                    state: string_or_nick(&entry, "state"),
                });
            }
            None => {}
        }
    }

    let chosen = pairs
        .iter()
        .filter_map(|pair| {
            // GStreamer emits an empty `ice-candidate-pair_*` before ICE picks a pair.
            if pair.local_id.is_none() && pair.remote_id.is_none() {
                return None;
            }
            let transport_selected = selected_pair_ids
                .iter()
                .any(|sid| sid == &pair.id || pair.aliases.iter().any(|alias| alias == sid));
            let state_succeeded = pair
                .state
                .as_deref()
                .is_some_and(|state| state.eq_ignore_ascii_case("succeeded"));
            let rank = if pair.selected == Some(true) {
                Some(0_u8)
            } else if transport_selected
                && pair.selected != Some(false)
                && pair.nominated != Some(false)
            {
                Some(if state_succeeded { 1 } else { 2 })
            } else if pair.nominated == Some(true) {
                Some(if state_succeeded { 3 } else { 4 })
            } else if state_succeeded
                && pair.selected != Some(false)
                && pair.nominated != Some(false)
            {
                Some(5)
            } else if pair.selected.is_none() && pair.nominated.is_none() && pair.state.is_none() {
                Some(6)
            } else {
                None
            };
            rank.map(|rank| (rank, pair))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, pair)| pair);

    match chosen {
        Some(pair) => {
            let local = pair
                .local_id
                .as_deref()
                .and_then(|id| local_candidates.get(id).cloned());
            let remote = pair
                .remote_id
                .as_deref()
                .and_then(|id| remote_candidates.get(id).cloned());
            IcePairLookup::Selected(Box::new(SelectedIcePair {
                pair_id: pair.id.clone(),
                local_id: pair.local_id.clone(),
                remote_id: pair.remote_id.clone(),
                local,
                remote,
                state: pair.state.clone(),
            }))
        }
        None => IcePairLookup::Unidentified(
            pairs
                .into_iter()
                .map(|pair| CandidatePairSummary {
                    id: pair.id,
                    state: pair.state,
                })
                .collect(),
        ),
    }
}

/// The sections of a `get-stats` structure and their field names, without a single value: enough
/// to see what a parser missed. A value may be a relay's URL.
pub(super) fn stats_shape(stats: &gst::StructureRef) -> String {
    stats
        .iter()
        .map(|(name, value)| match value.get::<gst::Structure>() {
            Ok(entry) => format!(
                "{name}{{{}}}",
                entry
                    .fields()
                    .map(|field| field.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Err(_) => name.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_relay(candidate: &IceCandidateInfo) -> bool {
    candidate
        .candidate_type
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("relay"))
}

/// The transport a local relay candidate reaches its relay over, by the type preference in its
/// priority (RFC 8445, 5.1.2.1). libnice gives a relay over UDP 30 and any other 20
/// (`agent/candidate.c:333` and `:335`, the same in 0.1.23 and 0.1.24). `None` for any other
/// value.
///
/// The statistics' `relay-protocol` cannot say. GStreamer fills it from the `turn-server` property
/// alone (`gst-libs/gst/webrtc/nice/nice.c:1222` in 1.28.6, `:1223` in 1.28.10), and this client
/// adds its relays with `add-turn-server` (`configure_ice_servers`).
fn relay_transport(candidate: &IceCandidateInfo) -> Option<crate::relay::RelayTransport> {
    match candidate.priority? >> 24 {
        30 => Some(crate::relay::RelayTransport::Udp),
        20 => Some(crate::relay::RelayTransport::Tcp),
        _ => None,
    }
}

/// The kind of path the selected pair is, or `None` until both ends of one are known.
pub(super) fn selected_ice_path(lookup: &IcePairLookup) -> Option<crate::relay::IcePath> {
    use crate::relay::IcePath;
    let IcePairLookup::Selected(pair) = lookup else {
        return None;
    };
    let (local, remote) = (pair.local.as_ref()?, pair.remote.as_ref()?);
    local
        .candidate_type
        .as_ref()
        .and(remote.candidate_type.as_ref())?;
    Some(if is_relay(local) {
        IcePath::Relay(relay_transport(local))
    } else if is_relay(remote) {
        IcePath::HostRelay
    } else {
        IcePath::Direct
    })
}

/// Take in the path a statistics poll read. `true` when it is not the last one, and so news: the
/// polls come every second.
pub(super) fn is_new_path(
    last: &Mutex<Option<crate::relay::IcePath>>,
    path: crate::relay::IcePath,
) -> bool {
    last.lock()
        .is_ok_and(|mut last| last.replace(path) != Some(path))
}

fn format_endpoint(candidate: &IceCandidateInfo) -> String {
    match (&candidate.address, candidate.port) {
        (Some(addr), Some(port)) if addr.contains(':') => format!("[{addr}]:{port}"),
        (Some(addr), Some(port)) => format!("{addr}:{port}"),
        (Some(addr), None) => format!("{addr}:?"),
        (None, Some(port)) => format!("?:{port}"),
        (None, None) => "?:?".to_owned(),
    }
}

pub(super) fn ice_connection_state_label(
    state: gst_webrtc::WebRTCICEConnectionState,
) -> &'static str {
    match state {
        gst_webrtc::WebRTCICEConnectionState::New => "new",
        gst_webrtc::WebRTCICEConnectionState::Checking => "checking",
        gst_webrtc::WebRTCICEConnectionState::Connected => "connected",
        gst_webrtc::WebRTCICEConnectionState::Completed => "completed",
        gst_webrtc::WebRTCICEConnectionState::Failed => "failed",
        gst_webrtc::WebRTCICEConnectionState::Disconnected => "disconnected",
        gst_webrtc::WebRTCICEConnectionState::Closed => "closed",
        _ => "unknown",
    }
}

pub(super) fn is_ice_connected(state: gst_webrtc::WebRTCICEConnectionState) -> bool {
    matches!(
        state,
        gst_webrtc::WebRTCICEConnectionState::Connected
            | gst_webrtc::WebRTCICEConnectionState::Completed
    )
}

/// Format a selected ICE candidate pair into the single-line `QUASAR_MEDIA_DEBUG` log entry.
pub(super) fn format_selected_ice_pair(
    peer: PeerConnectionId,
    pair: &SelectedIcePair,
    ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
    relays: crate::relay::RelaySummary,
) -> String {
    let local = match (&pair.local, &pair.local_id) {
        (Some(info), _) if is_relay(info) => {
            format!(
                "{} {}",
                format_endpoint(info),
                relays.label(relay_transport(info))
            )
        }
        (Some(info), _) => format!(
            "{} {}/{}",
            format_endpoint(info),
            info.candidate_type.as_deref().unwrap_or("?"),
            info.protocol.as_deref().unwrap_or("?"),
        ),
        (None, Some(id)) => format!("unresolved({id}) ?/?"),
        (None, None) => "<missing> ?/?".to_owned(),
    };
    let remote = match (&pair.remote, &pair.remote_id) {
        (Some(info), _) => format!(
            "{} {}",
            format_endpoint(info),
            info.candidate_type.as_deref().unwrap_or("?"),
        ),
        (None, Some(id)) => format!("unresolved({id}) ?"),
        (None, None) => "<missing> ?".to_owned(),
    };
    let state = pair
        .state
        .as_deref()
        .or_else(|| ice_state.map(ice_connection_state_label))
        .unwrap_or("unknown");
    format!(
        "photon-gstreamer: {} ice pair local={local} remote={remote} state={state}",
        peer.as_str(),
    )
}

fn format_candidate_pair_summaries(entries: &[CandidatePairSummary]) -> String {
    if entries.is_empty() {
        return "no candidate-pair entries".to_owned();
    }
    entries
        .iter()
        .map(|entry| {
            format!(
                "{} state={}",
                entry.id,
                entry.state.as_deref().unwrap_or("absent")
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Format a diagnostic line when no selected ICE candidate pair could be identified.
pub(super) fn format_unidentified_ice_pairs(
    peer: PeerConnectionId,
    entries: &[CandidatePairSummary],
    ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
) -> String {
    let state = ice_state.map_or("unknown", ice_connection_state_label);
    let summary = format_candidate_pair_summaries(entries);
    format!(
        "photon-gstreamer: {} ice pair none state={state}: {summary}",
        peer.as_str(),
    )
}

/// What triggered an ICE candidate-pair `get-stats` reading under `QUASAR_MEDIA_DEBUG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IcePairLogTrigger {
    IceStateChange,
    StatsPoll,
}

/// Per-peer deduplication and trigger state for `QUASAR_MEDIA_DEBUG` ICE pair logging.
///
/// Logs:
/// 1. the first selected-pair reading after ICE reaches `Connected`/`Completed`,
/// 2. every `ice-connection-state` notification (without duplicating an identical racing poll),
/// 3. regular stats polls while ICE is not `Connected`/`Completed` or whenever the selected pair
///    changes, without repeating identical lines every second.
///
/// When no selected pair can be identified, logs the `candidate-pair` entries' ids and states once
/// per distinct summary rather than staying silent or spamming every tick.
#[derive(Debug)]
pub(super) struct IcePairLogState {
    /// What this client configured, for a relay whose transport the statistics do not tell.
    pub(super) relays: crate::relay::RelaySummary,
    ice_state: gst_webrtc::WebRTCICEConnectionState,
    awaiting_connected_pair: bool,
    last_pair: Option<SelectedIcePair>,
    last_pair_ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
    last_unidentified_summary: Option<String>,
    last_unidentified_ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
}

impl Default for IcePairLogState {
    fn default() -> Self {
        Self {
            relays: crate::relay::RelaySummary::default(),
            ice_state: gst_webrtc::WebRTCICEConnectionState::New,
            awaiting_connected_pair: false,
            last_pair: None,
            last_pair_ice_state: None,
            last_unidentified_summary: None,
            last_unidentified_ice_state: None,
        }
    }
}

impl IcePairLogState {
    pub(super) fn for_relays(relays: crate::relay::RelaySummary) -> Self {
        Self {
            relays,
            ..Self::default()
        }
    }

    pub(super) fn note_ice_state(&mut self, state: gst_webrtc::WebRTCICEConnectionState) {
        self.ice_state = state;
        self.awaiting_connected_pair = is_ice_connected(state);
    }

    pub(super) fn decide(
        &mut self,
        peer: PeerConnectionId,
        trigger: IcePairLogTrigger,
        override_ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
        lookup: IcePairLookup,
    ) -> Option<String> {
        let ice_state = override_ice_state.unwrap_or(self.ice_state);
        let connected = is_ice_connected(ice_state);

        match lookup {
            IcePairLookup::Selected(pair) => {
                let pair = *pair;
                let pair_changed = self.last_pair.as_ref() != Some(&pair);
                let state_changed = self.last_pair_ice_state != Some(ice_state);
                let should_log = match trigger {
                    IcePairLogTrigger::IceStateChange => pair_changed || state_changed,
                    IcePairLogTrigger::StatsPoll => {
                        if connected {
                            self.awaiting_connected_pair || pair_changed
                        } else {
                            pair_changed || state_changed
                        }
                    }
                };
                if connected && ice_state == self.ice_state {
                    self.awaiting_connected_pair = false;
                }
                self.last_unidentified_summary = None;
                self.last_unidentified_ice_state = None;
                if should_log {
                    let line = format_selected_ice_pair(peer, &pair, Some(ice_state), self.relays);
                    self.last_pair = Some(pair);
                    self.last_pair_ice_state = Some(ice_state);
                    Some(line)
                } else {
                    None
                }
            }
            IcePairLookup::Unidentified(entries) => {
                if trigger == IcePairLogTrigger::StatsPoll
                    && ice_state == gst_webrtc::WebRTCICEConnectionState::New
                    && entries.is_empty()
                {
                    return None;
                }
                let pair_disappeared = self.last_pair.is_some();
                let interested = trigger == IcePairLogTrigger::IceStateChange
                    || !connected
                    || self.awaiting_connected_pair
                    || pair_disappeared;
                if !interested {
                    return None;
                }
                let summary = format_candidate_pair_summaries(&entries);
                let same_summary = self.last_unidentified_summary.as_deref() == Some(&summary);
                let same_state = self.last_unidentified_ice_state == Some(ice_state);
                let duplicate = match trigger {
                    IcePairLogTrigger::StatsPoll => same_summary,
                    IcePairLogTrigger::IceStateChange => same_summary && same_state,
                };
                if duplicate {
                    return None;
                }
                self.last_pair = None;
                self.last_pair_ice_state = None;
                self.last_unidentified_summary = Some(summary);
                self.last_unidentified_ice_state = Some(ice_state);
                Some(format_unidentified_ice_pairs(
                    peer,
                    &entries,
                    Some(ice_state),
                ))
            }
        }
    }
}

/// How long the video branch may receive RTP while its decoder produces nothing before the
/// engine asks the sender for a keyframe, and how often it asks again while that lasts (#42).
/// One stats tick: at any frame rate the decoder outputs many frames a second, so a whole tick
/// of packets with no frame is a decoder waiting for a reference it never got.
pub(super) const KEYFRAME_STALL_AFTER: Duration = Duration::from_secs(1);

/// How long the video peer may receive nothing at all (no RTP on the branch and no pong on the
/// input channel), once it has played, before the engine asks for an ICE restart itself (#42).
///
/// Longer than a short network drop on purpose. Neither `webrtcbin` restarts ICE (the host
/// re-sends its offer with the same credentials, and so does this side's answer), so a restart
/// cannot repair a pair; libnice does, and reports it as `Failed` then `Connected`. Asked for at
/// 5 s, the restarts ran during the drop itself, spent the ladder while nothing could answer,
/// and twice in three live 10 s drops ended a session whose video had come back. At 15 s a drop
/// that libnice recovers from never reaches it, and a peer stuck reading `Completed` with nothing
/// arriving still gets the ladder, and policy its `RecoveryExhausted`, instead of a frozen
/// picture under a `playing` phase.
pub(super) const VIDEO_SILENT_RESTART_AFTER: Duration = Duration::from_secs(15);

/// How long keyframe requests may go unanswered (packets arrive, the decoder still makes
/// nothing) before the engine escalates to the next rung, an ICE restart through the bounded
/// ladder, and how often it asks again while that lasts (#49, review note on #50). A sender
/// that ignores PLI/FIR would otherwise leave the picture frozen under `playing` for good.
/// Five requests: one lost RTCP packet, or a slow encoder, is not a sender ignoring them.
pub(super) const KEYFRAME_IGNORED_AFTER: Duration = Duration::from_secs(5);

/// What [`VideoWatch::observe`] asks of the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VideoWatchAction {
    /// Packets arrive and the decoder makes nothing of them: ask the sender for a keyframe.
    pub(super) keyframe: bool,
    /// Nothing arrives at all while the peer reads connected: ask for an ICE restart.
    pub(super) restart: bool,
    /// Keyframe requests have gone unanswered for [`KEYFRAME_IGNORED_AFTER`]: escalate to an ICE
    /// restart through the ladder.
    pub(super) keyframe_ignored: bool,
    /// Packets arrived and the decoder made frames of them since the last reading: the path
    /// works, whatever the peer's state says. A recovery in flight is complete.
    pub(super) flowing: bool,
}

/// Watches the playing video branch for the two ways it stops without its peer's state saying
/// so (#42).
///
/// **A decoder with nothing to decode from.** After a network drop the sender's frames resume
/// as deltas against references the receiver lost, and the sender does not know: it sends the
/// next keyframe only when asked. RTP flows, the decoder outputs nothing, and the picture stays
/// frozen. So when packets keep reaching the branch and no frame leaves the decoder for
/// [`KEYFRAME_STALL_AFTER`], the engine asks for a keyframe (RTCP PLI/FIR), and again each
/// [`KEYFRAME_STALL_AFTER`] until a frame comes out. A sender that ignores the requests for
/// [`KEYFRAME_IGNORED_AFTER`] gets the next rung, an ICE restart through the ladder (#49).
///
/// **A path with nothing on it.** libnice can keep a pair `Completed` while nothing arrives.
/// When neither RTP nor an input-channel pong has arrived for [`VIDEO_SILENT_RESTART_AFTER`],
/// the engine asks for an ICE restart through the bounded ladder, and again each
/// [`VIDEO_SILENT_RESTART_AFTER`] the silence lasts: a recovery that completed on a `Connected`
/// with still nothing arriving must not leave a frozen picture under a `playing` phase. Each ask
/// goes through the ladder, which ignores one while an attempt is out and reports
/// `RecoveryExhausted` once its budget is spent. A static screen sends no media but its pongs
/// keep coming, so it is not a silence; until a pong has been seen the check stays off rather
/// than guess.
///
/// The counts are the branch's own (`VideoFlow`), never `get-stats`, whose `inbound-rtp`
/// section can be a stale stream's after an SSRC change.
#[derive(Debug, Default)]
pub(super) struct VideoWatch {
    last: Option<(FlowReading, u64)>,
    /// When packets last arrived with the decoder keeping up, or the last keyframe request.
    decoding_since: Option<Duration>,
    /// When anything (a packet or a pong) last arrived.
    heard_since: Option<Duration>,
    /// When the first keyframe request of the current stall went out, or the last escalation.
    keyframe_asked_since: Option<Duration>,
}

impl VideoWatch {
    /// One reading at `now` (the engine's elapsed time): the branch's counts and the input
    /// channel's pongs answered.
    pub(super) fn observe(
        &mut self,
        flow: Option<FlowReading>,
        pongs: u64,
        now: Duration,
    ) -> VideoWatchAction {
        let mut action = VideoWatchAction::default();
        let Some(flow) = flow else {
            *self = Self::default();
            return action;
        };
        let Some((last, last_pongs)) = self.last.replace((flow, pongs)) else {
            self.decoding_since = Some(now);
            self.heard_since = Some(now);
            return action;
        };
        let packets_arrived = flow.rtp_packets != last.rtp_packets;
        action.flowing = packets_arrived && flow.decoded != last.decoded;
        if packets_arrived || pongs != last_pongs {
            self.heard_since = Some(now);
        }
        if flow.decoded != last.decoded || !packets_arrived || flow.parked {
            // Frames are coming out, or there is nothing to decode or to draw on: no stall to repair.
            // A surface that comes and goes starts this clock again each time; the decoder's own
            // loop asks for the keyframes then and ends the session (`media_android::decode_loop`).
            // Either way the stall, if there was one, is over: a later one gets its full
            // interval of requests before it escalates (#49 review).
            self.decoding_since = Some(now);
            self.keyframe_asked_since = None;
        } else {
            let since = *self.decoding_since.get_or_insert(now);
            if now.saturating_sub(since) >= KEYFRAME_STALL_AFTER {
                action.keyframe = true;
                self.decoding_since = Some(now);
                // The sender has had a whole interval of requests and sent nothing decodable:
                // the next rung. Counted again from here, so it asks again an interval later.
                let asked = *self.keyframe_asked_since.get_or_insert(now);
                if now.saturating_sub(asked) >= KEYFRAME_IGNORED_AFTER {
                    action.keyframe_ignored = true;
                    self.keyframe_asked_since = Some(now);
                }
            }
        }
        let heard_since = *self.heard_since.get_or_insert(now);
        if pongs > 0 && now.saturating_sub(heard_since) >= VIDEO_SILENT_RESTART_AFTER {
            // Counted again from here: the next ask comes a whole interval later.
            self.heard_since = Some(now);
            action.restart = true;
        }
        action
    }

    /// Forget everything (the video starts over, e.g. a re-attach that renegotiates it).
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(rtp_packets: u64, decoded: u64) -> Option<FlowReading> {
        Some(FlowReading {
            rtp_packets,
            access_units: decoded,
            decoded,
            parked: false,
        })
    }

    fn parked(rtp_packets: u64, decoded: u64) -> Option<FlowReading> {
        flow(rtp_packets, decoded).map(|flow| FlowReading {
            parked: true,
            ..flow
        })
    }

    /// #248: a decoder without a surface decodes nothing on purpose. Nobody is asked for a keyframe
    /// and ICE is not restarted for it, however long it lasts; a path with nothing on it is still
    /// noticed; and once there is a surface again, a stall gets its full interval.
    #[test]
    fn a_decoder_without_a_surface_is_no_stall_but_a_silent_path_still_is() {
        let mut watch = VideoWatch::default();
        let at = Duration::from_secs;
        watch.observe(flow(100, 10), 1, at(0));
        for second in 1..=10 {
            let action = watch.observe(parked(100 + 300 * second, 10), 1 + second, at(second));
            assert_eq!(action, VideoWatchAction::default(), "second {second}");
        }
        let back = watch.observe(flow(3_400, 10), 12, at(10) + KEYFRAME_STALL_AFTER / 2);
        assert!(!back.keyframe, "half an interval after the surface is back");
        let stalled = watch.observe(flow(3_700, 10), 13, at(10) + KEYFRAME_STALL_AFTER);
        assert!(stalled.keyframe, "and a whole one: a stall like any other");

        let mut watch = VideoWatch::default();
        watch.observe(parked(100, 10), 1, at(0));
        let silent = watch.observe(parked(100, 10), 1, VIDEO_SILENT_RESTART_AFTER);
        assert!(silent.restart, "neither packets nor pongs arrive");
    }

    /// Policy's `Playing` stall clock and its frame deadline are backstops behind this engine's
    /// own silence rung: this engine speaks first (its `RecoveryAttempt` leaves `Playing` and
    /// holds the deadline), so neither may be as short as the rung. Asked for sooner, restarts
    /// ran during a drop libnice would have ridden out (see `VIDEO_SILENT_RESTART_AFTER`).
    #[test]
    fn policys_stall_bounds_are_longer_than_the_engines_silence_rung() {
        use crate::player::stall_watch::{PLAYING_STALL_AFTER_MS, RECOVERY_FRAME_DEADLINE_MS};
        let rung = u64::try_from(VIDEO_SILENT_RESTART_AFTER.as_millis()).unwrap();
        assert!(PLAYING_STALL_AFTER_MS > rung);
        assert!(RECOVERY_FRAME_DEADLINE_MS > rung);
    }

    /// #49, review note on #50: a sender that ignores keyframe requests gets the next rung. After
    /// five seconds of unanswered requests the watch escalates to an ICE restart, and again five
    /// seconds later while the stall lasts; a decoded frame ends it.
    #[test]
    fn ignored_keyframe_requests_escalate_to_a_restart() {
        let mut watch = VideoWatch::default();
        let at = Duration::from_secs;
        watch.observe(flow(100, 10), 1, at(0));
        let mut packets = 100;
        let mut escalated_at = Vec::new();
        for second in 1..=11 {
            packets += 300;
            let action = watch.observe(flow(packets, 10), 1 + second, at(second));
            assert!(
                action.keyframe,
                "a keyframe is asked for each second ({second})"
            );
            assert!(!action.restart, "pongs keep coming: not a silence");
            if action.keyframe_ignored {
                escalated_at.push(second);
            }
        }
        assert_eq!(
            escalated_at,
            vec![6, 11],
            "five seconds after the first request, then each five"
        );

        // A frame decodes: the stall is over and the count starts again.
        packets += 300;
        let action = watch.observe(flow(packets, 11), 20, at(12));
        assert!(!action.keyframe && !action.keyframe_ignored);
        for second in 13..=17 {
            packets += 300;
            let action = watch.observe(flow(packets, 11), 20 + second, at(second));
            assert!(
                !action.keyframe_ignored,
                "a new stall gets its full five seconds ({second})"
            );
        }
    }

    #[test]
    fn packets_the_decoder_makes_nothing_of_ask_for_a_keyframe_each_second() {
        let mut watch = VideoWatch::default();
        let at = Duration::from_millis;
        assert_eq!(
            watch.observe(flow(100, 10), 1, at(0)),
            VideoWatchAction::default()
        );
        assert!(
            !watch.observe(flow(400, 70), 2, at(1_000)).keyframe,
            "decoding"
        );
        // A network drop ends: packets again, no frame out of them.
        assert!(
            !watch.observe(flow(400, 70), 3, at(2_000)).keyframe,
            "nothing arrived"
        );
        assert!(
            !watch.observe(flow(700, 70), 4, at(2_500)).keyframe,
            "half a second is not a stall"
        );
        assert!(
            watch.observe(flow(900, 70), 5, at(3_000)).keyframe,
            "a second of packets"
        );
        assert!(
            !watch.observe(flow(1_000, 70), 6, at(3_500)).keyframe,
            "not before the next second"
        );
        assert!(
            watch.observe(flow(1_200, 70), 7, at(4_000)).keyframe,
            "asked again"
        );
        assert!(
            !watch.observe(flow(1_500, 71), 8, at(5_000)).keyframe,
            "a frame: repaired"
        );
        assert!(!watch.observe(flow(1_800, 130), 9, at(6_000)).keyframe);
    }

    #[test]
    fn a_static_screen_is_neither_a_stall_nor_a_silence() {
        let mut watch = VideoWatch::default();
        let at = Duration::from_millis;
        watch.observe(flow(100, 10), 1, at(0));
        for step in 1..=10_u64 {
            assert_eq!(
                watch.observe(flow(100, 10), 1 + step, at(step * 1_000)),
                VideoWatchAction::default(),
                "no media, but the input channel answers"
            );
        }
    }

    #[test]
    fn nothing_at_all_asks_for_a_restart_each_fifteen_seconds() {
        let mut watch = VideoWatch::default();
        let at = Duration::from_millis;
        assert!(
            !watch.observe(None, 3, at(0)).restart,
            "no branch is not silence"
        );
        assert!(!watch.observe(flow(100, 10), 0, at(0)).restart);
        assert!(
            !watch.observe(flow(100, 10), 0, at(19_000)).restart,
            "off until a pong has been seen"
        );
        assert!(!watch.observe(flow(100, 10), 1, at(20_000)).restart);
        assert!(
            !watch.observe(flow(100, 10), 1, at(30_000)).restart,
            "a ten-second drop is libnice's to recover"
        );
        assert!(!watch.observe(flow(100, 10), 1, at(34_999)).restart);
        assert!(
            watch.observe(flow(100, 10), 1, at(35_000)).restart,
            "fifteen seconds of nothing"
        );
        assert!(
            !watch.observe(flow(100, 10), 1, at(45_000)).restart,
            "not before the next interval"
        );
        assert!(
            watch.observe(flow(100, 10), 1, at(50_000)).restart,
            "still nothing after a recovery: asked again"
        );
        assert!(
            !watch.observe(flow(101, 10), 1, at(51_000)).restart,
            "packets re-arm it"
        );
        assert!(!watch.observe(flow(101, 10), 1, at(65_000)).restart);
        assert!(
            watch.observe(flow(101, 10), 1, at(66_000)).restart,
            "a new silence"
        );
    }

    #[test]
    fn a_matched_pong_counts_as_answered() {
        let probe = InputLatencyProbe::default();
        let ping = probe.next_ping(Duration::from_secs(1)).expect("ping");
        let sent: serde_json::Value = serde_json::from_str(&ping).unwrap();
        assert_eq!(probe.answered(), 0);
        assert!(probe.resolve_ping(sent["id"].as_u64().unwrap()).is_some());
        assert_eq!(probe.answered(), 1);
        assert!(probe.resolve_ping(sent["id"].as_u64().unwrap()).is_none());
        assert_eq!(probe.answered(), 1, "a duplicate is not counted");
    }
    /// The shipped host replies `{"t":"pong","id":N,"ts":<host wall clock>}` — no `tc`, and a `ts`
    /// on a clock this machine shares nothing with. The round trip has to come from the client's
    /// own send instant, matched by id, or it is not a round trip at all.
    #[test]
    fn a_pong_without_tc_still_yields_a_round_trip() {
        let probe = InputLatencyProbe::default();
        let ping = probe.next_ping(Duration::from_secs(3)).expect("ping");
        let sent: serde_json::Value = serde_json::from_str(&ping).unwrap();
        assert_eq!(sent["t"], "ping");
        assert!(
            sent["tc"].is_number(),
            "input.md asks for a client monotonic tc"
        );
        let id = sent["id"].as_u64().expect("ping carries an id");

        // Exactly what the node agent sends back.
        let pong = format!(r#"{{"t":"pong","id":{id},"ts":1788388606279}}"#);
        let rtt = round_trip_from_pong(&probe, &pong).expect("a matched pong is a round trip");
        assert!(
            rtt < Duration::from_secs(1),
            "the round trip is local elapsed time, not a difference of two machines' clocks: {rtt:?}"
        );
    }

    #[test]
    fn a_pong_with_a_host_ts_yields_a_clock_offset_and_without_one_does_not() {
        let probe = InputLatencyProbe::default();
        let ping = probe.next_ping(Duration::ZERO).expect("ping");
        let id = serde_json::from_str::<serde_json::Value>(&ping).unwrap()["id"]
            .as_u64()
            .unwrap();
        // A host clock a known 5 s behind this machine's: host minus client is -5 s.
        let host_ts = unix_now_ms() - 5_000.0;
        let pong = format!(r#"{{"t":"pong","id":{id},"ts":{host_ts}}}"#);
        let sample = pong_sample(&probe, &pong).expect("matched");
        let offset = sample.offset_ms.expect("ts present");
        assert!(
            (offset + 5_000.0).abs() < 250.0,
            "host is ~5 s behind the client (offset about -5000), got {offset}"
        );

        let ping = probe.next_ping(Duration::ZERO).expect("ping");
        let id = serde_json::from_str::<serde_json::Value>(&ping).unwrap()["id"]
            .as_u64()
            .unwrap();
        let pong = format!(r#"{{"t":"pong","id":{id}}}"#);
        let sample = pong_sample(&probe, &pong).expect("still a round trip");
        assert_eq!(sample.offset_ms, None, "no ts, no offset -- never a zero");
    }

    #[test]
    fn a_pong_that_echoes_tc_is_accepted_and_its_clock_ignored() {
        // `input.md` shows the host echoing `tc`. A host that does must not change the answer:
        // the measurement stays the client's own elapsed time.
        let probe = InputLatencyProbe::default();
        let ping = probe.next_ping(Duration::ZERO).expect("ping");
        let id = serde_json::from_str::<serde_json::Value>(&ping).unwrap()["id"]
            .as_u64()
            .unwrap();

        let pong = format!(r#"{{"t":"pong","id":{id},"tc":123456.7,"ts":998877.1}}"#);
        assert!(round_trip_from_pong(&probe, &pong).is_some());
    }

    #[test]
    fn only_a_pong_for_a_ping_we_sent_counts() {
        let probe = InputLatencyProbe::default();
        let ping = probe.next_ping(Duration::ZERO).expect("ping");
        let id = serde_json::from_str::<serde_json::Value>(&ping).unwrap()["id"]
            .as_u64()
            .unwrap();

        // Not a pong at all.
        assert!(round_trip_from_pong(&probe, r#"{"t":"mm","dx":1,"dy":2}"#).is_none());
        // Not JSON.
        assert!(round_trip_from_pong(&probe, "not json").is_none());
        // A pong with no id has nothing to correlate against.
        assert!(round_trip_from_pong(&probe, r#"{"t":"pong","ts":1}"#).is_none());
        // An id this client never sent.
        let unknown = format!(r#"{{"t":"pong","id":{},"ts":1}}"#, id + 4_000);
        assert!(round_trip_from_pong(&probe, &unknown).is_none());

        // The real one resolves exactly once: a duplicate or retransmitted pong must not invent a
        // second measurement out of the same ping.
        let pong = format!(r#"{{"t":"pong","id":{id},"ts":1}}"#);
        assert!(round_trip_from_pong(&probe, &pong).is_some());
        assert!(round_trip_from_pong(&probe, &pong).is_none());
    }

    #[test]
    fn unanswered_pings_do_not_accumulate_forever() {
        // At 1 Hz a channel that has stopped replying would otherwise leak one entry per second
        // for the life of the session.
        let probe = InputLatencyProbe::default();
        for _ in 0..(INPUT_PING_BACKLOG * 4) {
            probe.next_ping(Duration::ZERO).expect("ping");
        }
        let held = probe.inner.lock().unwrap().in_flight.len();
        assert!(
            held <= INPUT_PING_BACKLOG,
            "backlog grew to {held}, cap is {INPUT_PING_BACKLOG}"
        );
    }

    #[test]
    fn answering_a_later_ping_abandons_the_ones_it_overtook() {
        // A reply to a newer ping means the older ones were lost. Keeping them would let a much
        // later duplicate resolve against a stale send instant and report an absurd round trip.
        let probe = InputLatencyProbe::default();
        let first = serde_json::from_str::<serde_json::Value>(
            &probe.next_ping(Duration::ZERO).expect("ping"),
        )
        .unwrap()["id"]
            .as_u64()
            .unwrap();
        let second = serde_json::from_str::<serde_json::Value>(
            &probe.next_ping(Duration::ZERO).expect("ping"),
        )
        .unwrap()["id"]
            .as_u64()
            .unwrap();

        let pong = format!(r#"{{"t":"pong","id":{second},"ts":1}}"#);
        assert!(round_trip_from_pong(&probe, &pong).is_some());

        let stale = format!(r#"{{"t":"pong","id":{first},"ts":1}}"#);
        assert!(
            round_trip_from_pong(&probe, &stale).is_none(),
            "a ping the host skipped is gone, not answerable later"
        );
    }

    /// The first live lab-host run reported every `get-stats` field as `None` for a whole session,
    /// including one that was failing — which reads exactly like a healthy idle link. Cause:
    /// webrtcbin stores `type` as a `GstWebRTCStatsType` **enum**, so matching it as a string
    /// matched nothing. This asserts the real shape: enum discriminator, kebab-case field names,
    /// and the inbound / remote-inbound split that decides where RTT comes from.
    #[test]
    fn stats_parse_webrtcbins_real_structure_shape() {
        initialize_gstreamer().unwrap();
        let inbound = gst::Structure::builder("rtp-inbound-stream-stats")
            .field("type", gst_webrtc::WebRTCStatsType::InboundRtp)
            .field("id", "rtp-inbound-stream-stats_0")
            .field("packets-received", 46_960_u64)
            .field("bytes-received", 12_345_678_u64)
            // webrtcbin reports this one signed, and negative is legal per RFC 3550.
            .field("packets-lost", 2_i32)
            // Seconds on the wire; milliseconds in the report.
            .field("jitter", 0.001_388_888_888_888_888_8_f64)
            .field("nack-count", 1941_u64)
            .field("pli-count", 0_u64)
            .build();
        let remote_inbound = gst::Structure::builder("rtp-remote-inbound-stream-stats")
            .field("type", gst_webrtc::WebRTCStatsType::RemoteInboundRtp)
            .field("id", "rtp-remote-inbound-stream-stats_0")
            .field("round-trip-time", 0.021_f64)
            .build();
        // Present in every real reading, and carrying none of the fields being read.
        let peer_connection = gst::Structure::builder("peer-connection")
            .field("type", gst_webrtc::WebRTCStatsType::PeerConnection)
            .field("data-channels-opened", 1_u32)
            .build();
        let stats = gst::Structure::builder("application/x-webrtc-stats")
            .field("peer-connection-stats", peer_connection)
            .field("rtp-inbound-stream-stats_0", inbound)
            .field("rtp-remote-inbound-stream-stats_0", remote_inbound)
            .build();

        // The regression itself, asserted directly: reading `type` as a string finds nothing.
        // Without this line a future "simplification" back to string matching would leave the
        // test passing only because the section names happen to carry the same information.
        let inbound_entry = stats
            .get::<gst::Structure>("rtp-inbound-stream-stats_0")
            .unwrap();
        assert!(
            inbound_entry.get::<String>("type").is_err(),
            "webrtcbin stores `type` as an enum; a string read must not succeed"
        );

        let parsed = PeerStats::from_structure(&stats);
        assert_eq!(parsed.packets_received, Some(46_960));
        assert_eq!(parsed.bytes_received, Some(12_345_678));
        assert_eq!(parsed.packets_lost, Some(2));
        assert_eq!(parsed.nack_count, Some(1941));
        assert_eq!(parsed.pli_count, Some(0));
        // Present jitter is derived from the Apple scanout series; `gtk4paintablesink` reports no
        // presented-frame callback, so there is nothing to derive it from on Linux. The *parsing*
        // above is what both platforms share, and it is the part worth running in both.
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
        {
            let jitter = parsed.present_jitter_ms();
            assert!(
                (jitter - 1.388_888_888_888_888_8).abs() < 1e-9,
                "jitter must be reported in milliseconds, got {jitter}"
            );
        }
        let rtt = parsed.rtt_ms.expect("remote-inbound carries the RTT");
        assert!(
            (rtt - 21.0).abs() < 1e-9,
            "rtt must be in milliseconds, got {rtt}"
        );
    }

    /// The failure this replaced: a structure carrying only sections we read nothing from must
    /// parse to nothing, so the one-shot raw dump fires instead of the run reporting a clean link.
    #[test]
    fn stats_with_no_inbound_section_parse_to_nothing() {
        initialize_gstreamer().unwrap();
        let stats = gst::Structure::builder("application/x-webrtc-stats")
            .field(
                "peer-connection-stats",
                gst::Structure::builder("peer-connection")
                    .field("type", gst_webrtc::WebRTCStatsType::PeerConnection)
                    .field("data-channels-opened", 0_u32)
                    .build(),
            )
            .build();
        assert_eq!(PeerStats::from_structure(&stats), PeerStats::default());
    }

    /// A stand-in for `rtpulpfecdec`, so the summing is testable without a pipeline. Either
    /// counter can be made unreadable, which is what an element whose property ABI moved looks
    /// like from here.
    struct FakeFecDecoder {
        recovered: Option<u32>,
        unrecovered: Option<u32>,
    }

    impl FecCounterSource for FakeFecDecoder {
        fn recovered(&self) -> Option<u32> {
            self.recovered
        }

        fn unrecovered(&self) -> Option<u32> {
            self.unrecovered
        }
    }

    fn fake_fec(recovered: u32, unrecovered: u32) -> FakeFecDecoder {
        FakeFecDecoder {
            recovered: Some(recovered),
            unrecovered: Some(unrecovered),
        }
    }

    /// No decoder means no reading — not a reading of zero.
    ///
    /// webrtcbin inserts `rtpulpfecdec` only once ULPFEC has been negotiated, so a session
    /// without it has no counter at all. Publishing zero would claim FEC recovered nothing, when
    /// the truthful statement is that FEC was never in the pipeline; those are different findings
    /// and the metric exists to tell them apart.
    #[test]
    fn a_peer_with_no_fec_decoder_reports_nothing_rather_than_zero() {
        let none: [FakeFecDecoder; 0] = [];
        assert_eq!(total_fec_counters(&none), None);
    }

    /// A negotiated decoder that recovered nothing *does* report zero.
    #[test]
    fn a_decoder_that_recovered_nothing_still_reports() {
        assert_eq!(
            total_fec_counters(&[fake_fec(0, 0)]),
            Some(FecCounters {
                recovered: 0,
                unrecovered: 0,
            }),
            "the decoder existed and did nothing, which is a measurement"
        );
    }

    #[test]
    fn counters_sum_across_every_decoder_on_the_peer() {
        assert_eq!(
            total_fec_counters(&[fake_fec(12, 3), fake_fec(7, 0), fake_fec(1, 4)]),
            Some(FecCounters {
                recovered: 20,
                unrecovered: 7,
            })
        );
    }

    /// The per-element counters are `u32` and never reset; the total is `u64` so a long run with
    /// several decoders cannot wrap it.
    #[test]
    fn a_total_past_u32_does_not_wrap() {
        let totals = total_fec_counters(&[fake_fec(u32::MAX, u32::MAX), fake_fec(10, 5)])
            .expect("two decoders");
        assert_eq!(totals.recovered, u64::from(u32::MAX) + 10);
        assert_eq!(totals.unrecovered, u64::from(u32::MAX) + 5);
    }

    /// PR #177 review: a decoder whose properties cannot be read is absent, not zero.
    ///
    /// The property names and types are `rtpulpfecdec`'s ABI. If a GStreamer release moved them,
    /// the old code panicked; the honest replacement reports no reading, because a published zero
    /// would be a claim that FEC recovered nothing.
    #[test]
    fn a_decoder_whose_counters_cannot_be_read_is_absent_rather_than_zero() {
        let unreadable = FakeFecDecoder {
            recovered: None,
            unrecovered: None,
        };
        assert_eq!(total_fec_counters(&[unreadable]), None);
    }

    /// And one unreadable decoder does not erase a readable one beside it.
    #[test]
    fn an_unreadable_decoder_does_not_suppress_a_readable_one() {
        let decoders = [
            FakeFecDecoder {
                recovered: None,
                unrecovered: None,
            },
            FakeFecDecoder {
                recovered: Some(9),
                unrecovered: Some(2),
            },
        ];
        assert_eq!(
            total_fec_counters(&decoders),
            Some(FecCounters {
                recovered: 9,
                unrecovered: 2,
            }),
            "the peer still has a measurement; it is just missing one contributor"
        );
    }

    /// A half-readable element contributes the half it has, rather than nothing or a zero.
    #[test]
    fn a_half_readable_decoder_contributes_the_half_it_has() {
        let half = FakeFecDecoder {
            recovered: Some(4),
            unrecovered: None,
        };
        assert_eq!(
            total_fec_counters(&[half]),
            Some(FecCounters {
                recovered: 4,
                unrecovered: 0,
            })
        );
    }

    // --- adoption bookkeeping (PR #177 review) --------------------------------------------
    //
    // The counters are only as good as the set they are summed over, and that set is maintained
    // by two GStreamer callbacks. These drive the same two functions those callbacks call, with
    // real elements, which is where the double-count and the leak would show up.

    fn an_element(factory: &str) -> gst::Element {
        initialize_gstreamer().unwrap();
        gst::ElementFactory::make(factory).build().unwrap()
    }

    /// `deep-element-added` can fire twice for one element (webrtcbin nests bins, and a
    /// re-parented element is announced again). Counted twice, a decoder would double its
    /// contribution to every subsequent total.
    #[test]
    fn adopting_the_same_decoder_twice_counts_it_once() {
        let decoder = an_element("identity");
        let mut adopted = Vec::new();
        adopt_fec_decoder(&mut adopted, &decoder);
        adopt_fec_decoder(&mut adopted, &decoder);
        assert_eq!(adopted.len(), 1);
    }

    /// Two distinct decoders on one peer are both kept -- the set is per peer, not per element.
    #[test]
    fn two_distinct_decoders_are_both_adopted() {
        let first = an_element("identity");
        let second = an_element("identity");
        let mut adopted = Vec::new();
        adopt_fec_decoder(&mut adopted, &first);
        adopt_fec_decoder(&mut adopted, &second);
        assert_eq!(adopted.len(), 2);
    }

    /// A torn-down decoder leaves the set. Without this, a peer that renegotiated would sum each
    /// generation's counter alongside the live one, and the set would hold a strong reference to
    /// elements the pipeline had finished with for the life of the session.
    #[test]
    fn a_removed_decoder_leaves_the_set_and_only_that_one() {
        let kept = an_element("identity");
        let torn_down = an_element("identity");
        let mut adopted = Vec::new();
        adopt_fec_decoder(&mut adopted, &kept);
        adopt_fec_decoder(&mut adopted, &torn_down);

        release_fec_decoder(&mut adopted, &torn_down);

        assert_eq!(adopted.len(), 1);
        assert!(
            adopted[0] == kept,
            "the surviving decoder must be the one that was not removed"
        );

        // Removing something never adopted is a no-op, not a panic: the callback fires for every
        // element webrtcbin tears down.
        release_fec_decoder(&mut adopted, &torn_down);
        assert_eq!(adopted.len(), 1);
    }

    /// The real element's properties read through the real path -- the half `FakeFecDecoder`
    /// cannot cover. A fresh `rtpulpfecdec` has recovered nothing, and that is a reading.
    #[test]
    fn a_real_rtpulpfecdec_reports_its_counters_through_the_property_path() {
        initialize_gstreamer().unwrap();
        let Ok(decoder) = gst::ElementFactory::make("rtpulpfecdec").build() else {
            // The plugin ships with gst-plugins-good; if a build lacks it there is nothing to
            // assert about its ABI.
            crate::log_line!("rtpulpfecdec unavailable; skipping the real-element read");
            return;
        };
        assert_eq!(
            total_fec_counters(std::slice::from_ref(&decoder)),
            Some(FecCounters {
                recovered: 0,
                unrecovered: 0,
            }),
            "a negotiated decoder that has recovered nothing yet is a measurement of zero"
        );
    }

    /// And an element that is not an `rtpulpfecdec` has neither property: absent, no panic. This
    /// is the case that used to abort the metrics thread.
    #[test]
    fn an_element_without_the_counters_reports_nothing_instead_of_panicking() {
        let not_a_decoder = an_element("identity");
        assert_eq!(
            total_fec_counters(std::slice::from_ref(&not_a_decoder)),
            None
        );
    }

    // --- ICE candidate-pair debug logging (`QUASAR_MEDIA_DEBUG`) ---------------------------

    /// A path is told once, and again only when it changes: to another kind, or to a relay reached
    /// another way.
    #[test]
    fn a_path_is_told_when_it_changes() {
        use crate::relay::{IcePath, RelayTransport};
        let udp = IcePath::Relay(Some(RelayTransport::Udp));
        let tcp = IcePath::Relay(Some(RelayTransport::Tcp));
        let last = Mutex::new(None);
        let told: Vec<bool> = [udp, udp, tcp, tcp, IcePath::Direct, udp]
            .into_iter()
            .map(|path| is_new_path(&last, path))
            .collect();
        assert_eq!(told, [true, false, true, false, true, true]);
    }

    /// The kind of path comes from the candidates' types, and a relay's transport from its
    /// candidate's priority. `relay-protocol` and the URL change neither.
    #[test]
    fn a_relay_is_named_by_its_candidates_priority() {
        use crate::relay::{IcePath, RelaySummary, RelayTransport};
        initialize_gstreamer().unwrap();
        // As libnice composes them: type preference, local preference, component.
        let priority = |preference: u32| (preference << 24) | (0x0101 << 8) | 255;
        let stats_with = |local: &str, remote: &str, preference: u32| {
            let candidate = |id: &str, kind: gst_webrtc::WebRTCStatsType, of: &str| {
                gst::Structure::builder(id)
                    .field("type", kind)
                    .field("id", id)
                    .field("address", "192.0.2.1")
                    .field("port", 5_u32)
                    .field("candidate-type", of)
                    .field("protocol", "udp")
                    .field("priority", priority(preference))
                    .field("relay-protocol", "tls")
                    .field("url", "turns:relay-user:s3cret@h.example")
                    .build()
            };
            gst::Structure::builder("application/x-webrtc-stats")
                .field(
                    "l",
                    candidate("l", gst_webrtc::WebRTCStatsType::LocalCandidate, local),
                )
                .field(
                    "r",
                    candidate("r", gst_webrtc::WebRTCStatsType::RemoteCandidate, remote),
                )
                .field(
                    "p",
                    gst::Structure::builder("p")
                        .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
                        .field("id", "p")
                        .field("local-candidate-id", "l")
                        .field("remote-candidate-id", "r")
                        .build(),
                )
                .build()
        };
        // A preference that names no transport.
        let stats = |local: &str, remote: &str| stats_with(local, remote, 25);
        for (local, remote, path) in [
            ("host", "host", IcePath::Direct),
            ("srflx", "prflx", IcePath::Direct),
            ("relay", "host", IcePath::Relay(None)),
            ("relay", "relay", IcePath::Relay(None)),
            ("host", "relay", IcePath::HostRelay),
        ] {
            assert_eq!(
                selected_ice_path(&parse_selected_ice_pair(&stats(local, remote))),
                Some(path),
                "{local} to {remote}"
            );
        }
        for (preference, over) in [
            (30, Some(RelayTransport::Udp)),
            (20, Some(RelayTransport::Tcp)),
            // Half of either: a candidate that is itself TCP.
            (15, None),
            (10, None),
            (0, None),
        ] {
            assert_eq!(
                selected_ice_path(&parse_selected_ice_pair(&stats_with(
                    "relay", "host", preference
                ))),
                Some(IcePath::Relay(over)),
                "{preference}"
            );
        }
        let shape = stats_shape(&stats("relay", "host"));
        assert!(shape.contains("l{type,id,address,"), "{shape}");
        assert!(
            !shape.contains("s3cret") && !shape.contains("192.0.2.1"),
            "{shape}"
        );
        let none = gst::Structure::new_empty("application/x-webrtc-stats");
        assert_eq!(selected_ice_path(&parse_selected_ice_pair(&none)), None);

        const TCP: &str = "relay (TCP, not TLS-protected; media remains encrypted)";
        for (preference, name) in [(30, "relay (UDP)"), (20, TCP), (25, TCP)] {
            let mut tracker = IcePairLogState::for_relays(RelaySummary {
                udp: 1,
                tcp: 1,
                ..Default::default()
            });
            let line = tracker
                .decide(
                    PeerConnectionId::Video,
                    IcePairLogTrigger::IceStateChange,
                    Some(gst_webrtc::WebRTCICEConnectionState::Connected),
                    parse_selected_ice_pair(&stats_with("relay", "host", preference)),
                )
                .unwrap();
            assert!(line.contains(name), "{preference}: {line}");
            for absent in ["tls ", "relay-user", "s3cret"] {
                assert!(!line.contains(absent), "{absent}: {line}");
            }
        }
    }

    /// Real GStreamer 1.24–1.28 `webrtcbin` `get-stats` shape: `transport-stats_*` points
    /// `selected-candidate-pair-id` at `ice-candidate-pair_*`, which carries only
    /// `local-candidate-id` and `remote-candidate-id` (no `nominated`/`selected`/`state` fields),
    /// and the candidate entries use `WebRTCStatsType` enums with `address`/`port`/
    /// `candidate-type`/`protocol`.
    #[test]
    fn ice_pair_parses_webrtcbins_real_structure_shape() {
        initialize_gstreamer().unwrap();
        let local_id = "ice-candidate-local_1_192.0.2.1_54321";
        let remote_id = "ice-candidate-remote_1_198.51.100.7_41234";
        let pair_id = "ice-candidate-pair_webrtcicetransport0";
        let transport_id = "transport-stats_webrtcdtlstransport0";

        let local = gst::Structure::builder(local_id)
            .field("type", gst_webrtc::WebRTCStatsType::LocalCandidate)
            .field("id", local_id)
            .field("transport-id", transport_id)
            .field("address", "192.0.2.1")
            .field("port", 54321_u32)
            .field("candidate-type", "host")
            .field("protocol", "udp")
            .build();
        let remote = gst::Structure::builder(remote_id)
            .field("type", gst_webrtc::WebRTCStatsType::RemoteCandidate)
            .field("id", remote_id)
            .field("transport-id", transport_id)
            .field("address", "198.51.100.7")
            .field("port", 41234_u32)
            .field("candidate-type", "host")
            .field("protocol", "udp")
            .build();
        let pair = gst::Structure::builder(pair_id)
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", pair_id)
            .field("local-candidate-id", local_id)
            .field("remote-candidate-id", remote_id)
            .build();
        let transport = gst::Structure::builder(transport_id)
            .field("type", gst_webrtc::WebRTCStatsType::Transport)
            .field("id", transport_id)
            .field("selected-candidate-pair-id", pair_id)
            .build();
        let stats = gst::Structure::builder("application/x-webrtc-stats")
            .field(transport_id, transport)
            .field(pair_id, pair)
            .field(local_id, local)
            .field(remote_id, remote)
            .build();

        let IcePairLookup::Selected(selected) = parse_selected_ice_pair(&stats) else {
            panic!("expected a selected ICE pair");
        };
        assert_eq!(selected.pair_id, pair_id);
        assert_eq!(selected.state, None);
        assert_eq!(
            format_selected_ice_pair(
                PeerConnectionId::Video,
                &selected,
                Some(gst_webrtc::WebRTCICEConnectionState::Connected),
                Default::default(),
            ),
            "photon-gstreamer: video ice pair local=192.0.2.1:54321 host/udp remote=198.51.100.7:41234 host state=connected"
        );
    }

    /// When multiple `candidate-pair` entries are present with W3C fields (`nominated`,
    /// `selected`, `state`), prefer `selected=true` over `nominated=true` over unnominated pairs,
    /// and surface the pair's own `state` field when present.
    #[test]
    fn ice_pair_prefers_selected_or_nominated_entry_among_multiple_pairs() {
        initialize_gstreamer().unwrap();
        let local_host = gst::Structure::builder("local-host")
            .field("type", gst_webrtc::WebRTCStatsType::LocalCandidate)
            .field("id", "local-host")
            .field("address", "192.0.2.10")
            .field("port", 50000_u32)
            .field("candidate-type", "host")
            .field("protocol", "udp")
            .build();
        let local_relay = gst::Structure::builder("local-relay")
            .field("type", gst_webrtc::WebRTCStatsType::LocalCandidate)
            .field("id", "local-relay")
            .field("address", "203.0.113.5")
            .field("port", 60000_u32)
            .field("candidate-type", "relay")
            .field("protocol", "udp")
            .build();
        let remote_srflx = gst::Structure::builder("remote-srflx")
            .field("type", gst_webrtc::WebRTCStatsType::RemoteCandidate)
            .field("id", "remote-srflx")
            .field("address", "198.51.100.20")
            .field("port", 3478_u32)
            .field("candidate-type", "srflx")
            .field("protocol", "udp")
            .build();

        let waiting_pair = gst::Structure::builder("pair-waiting")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-waiting")
            .field("local-candidate-id", "local-host")
            .field("remote-candidate-id", "remote-srflx")
            .field("nominated", false)
            .field("state", "in-progress")
            .build();
        let nominated_pair = gst::Structure::builder("pair-nominated")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-nominated")
            .field("local-candidate-id", "local-host")
            .field("remote-candidate-id", "remote-srflx")
            .field("nominated", true)
            .field("state", "succeeded")
            .build();
        let selected_pair = gst::Structure::builder("pair-selected")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-selected")
            .field("local-candidate-id", "local-relay")
            .field("remote-candidate-id", "remote-srflx")
            .field("nominated", true)
            .field("selected", true)
            .field("state", "succeeded")
            .build();

        let stats = gst::Structure::builder("application/x-webrtc-stats")
            .field("local-host", local_host)
            .field("local-relay", local_relay)
            .field("remote-srflx", remote_srflx)
            .field("pair-waiting", waiting_pair)
            .field("pair-nominated", nominated_pair)
            .field("pair-selected", selected_pair)
            .build();

        let IcePairLookup::Selected(selected) = parse_selected_ice_pair(&stats) else {
            panic!("expected selected pair");
        };
        assert_eq!(selected.pair_id, "pair-selected");
        assert_eq!(
            format_selected_ice_pair(
                PeerConnectionId::Audio,
                &selected,
                Some(gst_webrtc::WebRTCICEConnectionState::Completed),
                crate::relay::RelaySummary {
                    udp: 1,
                    ..Default::default()
                },
            ),
            "photon-gstreamer: audio ice pair local=203.0.113.5:60000 relay (UDP) remote=198.51.100.20:3478 srflx state=succeeded"
        );
        assert_eq!(
            selected_ice_path(&IcePairLookup::Selected(selected)),
            Some(crate::relay::IcePath::Relay(None))
        );
    }

    /// Missing candidate fields or an unresolved remote candidate id must degrade gracefully to
    /// what exists rather than failing or panicking; IPv6 addresses are bracketed cleanly.
    #[test]
    fn ice_pair_logs_what_exists_when_fields_or_candidates_are_missing() {
        initialize_gstreamer().unwrap();
        let local = gst::Structure::builder("local-v6")
            .field("type", gst_webrtc::WebRTCStatsType::LocalCandidate)
            .field("id", "local-v6")
            .field("ip", "2001:db8::1")
            .field("port", 51000_i32)
            .field("candidate-type", "host")
            // `protocol` intentionally omitted
            .build();
        let pair = gst::Structure::builder("pair-partial")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-partial")
            .field("local-candidate-id", "local-v6")
            .field("remote-candidate-id", "remote-missing")
            .build();
        let stats = gst::Structure::builder("application/x-webrtc-stats")
            .field("local-v6", local)
            .field("pair-partial", pair)
            .build();

        let IcePairLookup::Selected(selected) = parse_selected_ice_pair(&stats) else {
            panic!("expected partial selected pair");
        };
        assert_eq!(
            format_selected_ice_pair(PeerConnectionId::Video, &selected, None, Default::default()),
            "photon-gstreamer: video ice pair local=[2001:db8::1]:51000 host/? remote=unresolved(remote-missing) ? state=unknown"
        );
    }

    /// Before ICE picks a pair, GStreamer emits an `ice-candidate-pair_*` structure with no
    /// `local-candidate-id` or `remote-candidate-id`. And if multiple pairs exist with none
    /// nominated/selected/succeeded, report all candidate-pair ids and states so logs are never
    /// silent.
    #[test]
    fn ice_pair_reports_unidentified_pair_ids_and_states() {
        initialize_gstreamer().unwrap();
        let empty_pair = gst::Structure::builder("ice-candidate-pair_webrtcicetransport0")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "ice-candidate-pair_webrtcicetransport0")
            .build();
        let transport = gst::Structure::builder("transport-stats_webrtcdtlstransport0")
            .field("type", gst_webrtc::WebRTCStatsType::Transport)
            .field("id", "transport-stats_webrtcdtlstransport0")
            .field(
                "selected-candidate-pair-id",
                "ice-candidate-pair_webrtcicetransport0",
            )
            .build();
        let stats_empty = gst::Structure::builder("application/x-webrtc-stats")
            .field("transport-stats_webrtcdtlstransport0", transport)
            .field("ice-candidate-pair_webrtcicetransport0", empty_pair)
            .build();

        let lookup = parse_selected_ice_pair(&stats_empty);
        assert_eq!(
            lookup,
            IcePairLookup::Unidentified(vec![CandidatePairSummary {
                id: "ice-candidate-pair_webrtcicetransport0".to_owned(),
                state: None,
            }])
        );
        if let IcePairLookup::Unidentified(entries) = lookup {
            assert_eq!(
                format_unidentified_ice_pairs(
                    PeerConnectionId::Video,
                    &entries,
                    Some(gst_webrtc::WebRTCICEConnectionState::Checking),
                ),
                "photon-gstreamer: video ice pair none state=checking: ice-candidate-pair_webrtcicetransport0 state=absent"
            );
        }

        let pair_a = gst::Structure::builder("pair-a")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-a")
            .field("local-candidate-id", "l1")
            .field("remote-candidate-id", "r1")
            .field("nominated", false)
            .field("state", "in-progress")
            .build();
        let pair_b = gst::Structure::builder("pair-b")
            .field("type", gst_webrtc::WebRTCStatsType::CandidatePair)
            .field("id", "pair-b")
            .field("local-candidate-id", "l2")
            .field("remote-candidate-id", "r2")
            .field("nominated", false)
            .field("state", "waiting")
            .build();
        let stats_unnominated = gst::Structure::builder("application/x-webrtc-stats")
            .field("pair-a", pair_a)
            .field("pair-b", pair_b)
            .build();

        assert_eq!(
            parse_selected_ice_pair(&stats_unnominated),
            IcePairLookup::Unidentified(vec![
                CandidatePairSummary {
                    id: "pair-a".to_owned(),
                    state: Some("in-progress".to_owned()),
                },
                CandidatePairSummary {
                    id: "pair-b".to_owned(),
                    state: Some("waiting".to_owned()),
                },
            ])
        );
    }

    fn sample_pair(local_port: u64, remote_port: u64) -> SelectedIcePair {
        SelectedIcePair {
            pair_id: "ice-candidate-pair_webrtcicetransport0".to_owned(),
            local_id: Some(format!("ice-candidate-local_1_192.0.2.1_{local_port}")),
            remote_id: Some(format!("ice-candidate-remote_1_198.51.100.7_{remote_port}")),
            local: Some(IceCandidateInfo {
                address: Some("192.0.2.1".to_owned()),
                port: Some(local_port),
                candidate_type: Some("host".to_owned()),
                protocol: Some("udp".to_owned()),
                priority: None,
            }),
            remote: Some(IceCandidateInfo {
                address: Some("198.51.100.7".to_owned()),
                port: Some(remote_port),
                candidate_type: Some("host".to_owned()),
                protocol: Some("udp".to_owned()),
                priority: None,
            }),
            state: None,
        }
    }

    /// Exercise the three logging triggers and deduplication:
    /// 1. first stats reading after Connected/Completed logs once, then stays quiet while unchanged;
    /// 2. every `ice-connection-state` notify logs the pair (without duplicating a racing poll);
    /// 3. regular polls while not Connected/Completed stay quiet when unchanged, and log
    ///    immediately whenever the selected pair changes (in any state);
    /// 4. unidentified pairs log once rather than repeating every second.
    #[test]
    fn ice_pair_log_state_deduplicates_polls_and_logs_state_or_pair_changes() {
        use gst_webrtc::WebRTCICEConnectionState as Ice;

        let mut tracker = IcePairLogState::default();
        let pair_a = sample_pair(54321, 41234);
        let pair_b = sample_pair(59999, 41234);
        let unidentified = || {
            IcePairLookup::Unidentified(vec![CandidatePairSummary {
                id: "ice-candidate-pair_webrtcicetransport0".to_owned(),
                state: None,
            }])
        };

        // Before ICE leaves New with no candidate-pair entries yet: stay quiet.
        assert_eq!(
            tracker.decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Unidentified(Vec::new()),
            ),
            None
        );

        // Checking notify with no pair yet: logs once; subsequent identical polls stay quiet.
        tracker.note_ice_state(Ice::Checking);
        let line = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::IceStateChange,
                Some(Ice::Checking),
                unidentified(),
            )
            .expect("unidentified pair must log once on Checking");
        assert!(line.contains("ice pair none state=checking"));
        assert_eq!(
            tracker.decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                unidentified(),
            ),
            None,
            "identical unidentified reading must not repeat every second"
        );

        // Connected notify races ahead of pair selection (still unidentified), so the first
        // regular stats poll after Connected must log the pair when it appears.
        tracker.note_ice_state(Ice::Connected);
        let line = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::IceStateChange,
                Some(Ice::Connected),
                unidentified(),
            )
            .expect("Connected notify logs unidentified state change");
        assert!(line.contains("state=connected"));

        let first_connected = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_a.clone())),
            )
            .expect("first stats reading after Connected must log the selected pair");
        assert_eq!(
            first_connected,
            "photon-gstreamer: video ice pair local=192.0.2.1:54321 host/udp remote=198.51.100.7:41234 host state=connected"
        );

        // Subsequent identical polls while Connected stay silent.
        assert_eq!(
            tracker.decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_a.clone())),
            ),
            None
        );

        // Pair changes while still Connected -> logs immediately.
        let migrated = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_b.clone())),
            )
            .expect("a selected-pair change while Connected must log");
        assert!(migrated.contains("local=192.0.2.1:59999"));

        // Disconnected notify -> logs even though the pair itself did not change; identical
        // regular polls while Disconnected do not repeat every second.
        tracker.note_ice_state(Ice::Disconnected);
        let disconnected = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::IceStateChange,
                Some(Ice::Disconnected),
                IcePairLookup::Selected(Box::new(pair_b.clone())),
            )
            .expect("Disconnected notify must log the active pair");
        assert!(disconnected.contains("state=disconnected"));
        assert_eq!(
            tracker.decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_b.clone())),
            ),
            None,
            "identical poll while Disconnected must not repeat every second"
        );

        // Pair changes during Disconnected -> logs on regular poll.
        let changed_while_disconnected = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_a.clone())),
            )
            .expect("pair change while Disconnected must log");
        assert!(changed_while_disconnected.contains("local=192.0.2.1:54321"));

        // Completed notify logs once; a racing poll on Completed does not duplicate it.
        tracker.note_ice_state(Ice::Completed);
        let completed = tracker
            .decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::IceStateChange,
                Some(Ice::Completed),
                IcePairLookup::Selected(Box::new(pair_a.clone())),
            )
            .expect("Completed notify must log");
        assert!(completed.contains("state=completed"));
        assert_eq!(
            tracker.decide(
                PeerConnectionId::Video,
                IcePairLogTrigger::StatsPoll,
                None,
                IcePairLookup::Selected(Box::new(pair_a)),
            ),
            None
        );
    }
}
