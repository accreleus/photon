//! Offer/answer/ICE application and the bounded ICE-recovery ladder for one peer connection.
//!
//! Lifted out of [`super`] so the engine module holds the engine loop and the media branches, and
//! this sibling holds signaling: the WebSocket connect and its trust policy, admitting and
//! deferring re-offers ([`OfferAdmission`], [`admit_offer`]), the asynchronous offer/answer
//! exchange ([`OfferApplier`]), and the restart_ice ladder ([`RecoveryState`], [`arm_recovery_attempt`],
//! [`complete_recovery`]). The wire-level `crate::signaling` (the answerer driver itself) stays
//! where it is; this module is the engine-side plumbing that drives it against a real
//! `webrtcbin`.

use super::microphone::*;
use super::pipeline::*;
use super::telemetry::*;
use super::video::*;
use super::*;

/// Open the signaling WebSocket under this server's trust policy (#102).
///
/// The decision itself lives in [`crate::tls_pin`], shared with every other TLS client in the
/// workspace, so the signaling socket and the control plane cannot disagree about what "trusted"
/// means for a given server — which is the whole of #102. This function is only the plumbing:
/// check the scheme the policy allows, build the connector, connect.
///
/// `ws://` is refused unless the player acknowledged unencrypted transport for this server. The
/// shell gates that too, before it ever hands the URL over; checking again here is deliberate,
/// because the engine must not depend on a caller having remembered to ask.
pub(super) async fn connect_signaling(
    connect_url: &str,
    trust: crate::media_candidate::TrustPolicy,
) -> anyhow::Result<(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::handshake::client::Response,
)> {
    let url = url::Url::parse(connect_url)?;
    trust.permits_scheme(url.scheme()).map_err(|error| {
        // Never logs the URL: it carries the single-use signaling token in its query string.
        anyhow::anyhow!("signaling transport refused: {error}")
    })?;

    let connector = if url.scheme() == "wss" {
        let config = crate::tls_pin::client_config(&trust)
            .map_err(|error| anyhow::anyhow!("signaling TLS setup failed: {error}"))?;
        // Which of the two trust paths was available, on every run. The pin itself is a
        // fingerprint of a public certificate, not a secret — but it identifies the server, so
        // the full value is kept behind the debug flag and the default line only says whether a
        // pin was in play at all.
        // PR #158 review: matching on `leaf_sha256()` alone collapsed "no pin" and "a CA pin"
        // into the same `None` arm — `leaf_sha256()` is `None` for `ServerPin::Ca` too, so a
        // player who pinned a CA saw "public roots only" logged, indistinguishable from having
        // pinned nothing at all. Match on the pin itself so every kind gets its own line.
        match &trust.pin {
            crate::media_candidate::ServerPin::Leaf { sha256 }
                if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() =>
            {
                crate::log_line!(
                    "photon-gstreamer: signaling trust = public roots + pinned leaf {}",
                    crate::tls_pin::hex_lower(sha256)
                )
            }
            crate::media_candidate::ServerPin::Leaf { .. } => {
                crate::log_line!("photon-gstreamer: signaling trust = public roots + pinned leaf")
            }
            crate::media_candidate::ServerPin::Ca { .. } => {
                crate::log_line!("photon-gstreamer: signaling trust = public roots + pinned CA")
            }
            crate::media_candidate::ServerPin::None => {
                crate::log_line!("photon-gstreamer: signaling trust = public roots only")
            }
        }
        Some(tokio_tungstenite::Connector::Rustls(std::sync::Arc::new(
            config,
        )))
    } else {
        None
    };

    Ok(
        tokio_tungstenite::connect_async_tls_with_config(connect_url, None, false, connector)
            .await?,
    )
}

pub(super) fn handle_signal(
    frame: SignalingFrame,
    video: &mut PeerPipeline,
    audio: &PeerPipeline,
) -> anyhow::Result<bool> {
    // By `pc`, `error` included: an amendment-42 refusal on `pc:"audio"` belongs to the audio
    // driver, and attributing every error to video blamed the wrong stream.
    let peer = frame.peer();
    let pipeline = if peer == PeerConnectionId::Audio {
        audio
    } else {
        video
    };

    // NCR-19/POL-03: the driver consumes `SignalingFrame` directly now, so the frame no longer
    // has to be flattened into a second, `pc`-less signaling type on the way in.
    pipeline.apply_inbound(frame)
}

/// Index of the video peer connection in the engine loop's per-peer arrays.
///
/// The arrays are indexed `usize::from(peer == PeerConnectionId::Audio)`, so video is 0. Named
/// because a bare `[0]` in a restart gate is exactly the kind of thing that is silently wrong.
pub(super) const VIDEO_SIGNAL_INDEX: usize = 0;

/// How many times a restart nudge may stand down while it waits for an answer.
///
/// Not unbounded. The recovery ladder's terminal state is the only thing that ends a session which
/// will not start, and the ladder is only ever reached by *spending* an attempt — so a deferral
/// that repeats forever converts a bounded failure into a hang with no error at all. Three
/// intervals is long enough to cover an answer that is merely slow.
pub(super) const MAX_ANSWER_WAIT_DEFERRALS: u32 = 3;

/// Whether a restart nudge may go out now, or must stand down and re-arm.
///
/// Three cases, and the middle one is the reason this exists:
///
/// * **No offer has arrived.** Nudge. There is no exchange to disturb, and the nudge is precisely
///   the thing that asks the host to offer — withholding it here hangs a session that never got an
///   offer at all, which is the one state nothing else can recover from.
/// * **An offer arrived and has not been answered.** Stand down. Asking now makes the host
///   re-offer into the outstanding `create-answer`, and webrtcbin abandons the promise.
/// * **Answered.** Nudge; the exchange is complete and a stalled ICE path is what is left.
///
/// `deferrals` bounds the middle case: past [`MAX_ANSWER_WAIT_DEFERRALS`] the answer is not merely
/// slow, and letting the ladder run to its terminal state beats waiting silently forever.
pub(super) fn may_request_restart(offer_seen: bool, answer_sent: bool, deferrals: u32) -> bool {
    !offer_seen || answer_sent || deferrals >= MAX_ANSWER_WAIT_DEFERRALS
}

/// What should happen to an offer that has just arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OfferAdmission {
    /// The peer connection was idle; this offer claimed it and must be applied now.
    ApplyNow,
    /// An exchange is already running. The offer is queued and applied when that one finishes;
    /// `superseded` says it displaced an earlier deferred offer.
    Defer { superseded: bool },
}

/// Claim the peer connection for `sdp`, or queue it behind the exchange already running.
///
/// Split out from [`PeerPipeline::accept_offer`] because the interesting part is a race — an offer
/// arriving inside the window between `set-remote-description` and `create-answer` completing —
/// and a race that can only be exercised against a live peer connection is a race with no
/// regression test.
pub(super) fn admit_offer(
    in_flight: &AtomicBool,
    queued: &Mutex<Option<(String, u64)>>,
    sdp: &str,
    epoch: u64,
) -> anyhow::Result<OfferAdmission> {
    if !in_flight.swap(true, Ordering::SeqCst) {
        return Ok(OfferAdmission::ApplyNow);
    }
    let mut queued = queued
        .lock()
        .map_err(|_| anyhow::anyhow!("queued offer lock poisoned"))?;
    // Latest-wins, and the epoch travels with the SDP: a queued offer that is itself superseded
    // never reaches `create-answer`, so nothing downstream can reconstruct which offer an answer
    // belongs to from ordering alone.
    let superseded = queued.replace((sdp.to_string(), epoch)).is_some();
    Ok(OfferAdmission::Defer { superseded })
}

/// Release the peer connection and hand back the deferred offer, if one is waiting.
///
/// The claim is released *before* the queue is read, so an offer arriving concurrently sees an idle
/// peer connection and applies itself rather than queueing behind an exchange that has already
/// finished. If it wins that race this returns `None`, and the newer offer is the one in flight —
/// which is what latest-wins wants anyway.
pub(super) fn take_deferred_offer(
    in_flight: &AtomicBool,
    queued: &Mutex<Option<(String, u64)>>,
) -> anyhow::Result<Option<(String, u64)>> {
    in_flight.store(false, Ordering::SeqCst);
    let deferred = queued
        .lock()
        .map_err(|_| anyhow::anyhow!("queued offer lock poisoned"))?
        .take();
    let Some(offer) = deferred else {
        return Ok(None);
    };
    if in_flight.swap(true, Ordering::SeqCst) {
        if let Ok(mut slot) = queued.lock() {
            slot.get_or_insert(offer);
        }
        return Ok(None);
    }
    Ok(Some(offer))
}

/// The asynchronous half of one peer connection's offer/answer exchange.
///
/// Everything [`PeerPipeline::accept_offer`] needs, in a handle the promise callbacks can clone —
/// which is what lets a completed exchange apply the offer that arrived while it was running,
/// rather than that offer having to start a second, overlapping one.
#[derive(Clone)]
pub(super) struct OfferApplier {
    #[cfg(test)]
    pub(super) probe: Option<Arc<EngineProbe>>,
    pub(super) peer: PeerConnectionId,
    pub(super) pipeline: gst::Pipeline,
    pub(super) webrtc: gst::Element,
    pub(super) signal_tx: mpsc::UnboundedSender<OutgoingSignal>,
    pub(super) driver: Arc<Mutex<SignalingDriver>>,
    pub(super) fatal_tx: mpsc::UnboundedSender<FatalReason>,
    /// The video codecs this client offered to decode for the session: every offer is cut down
    /// to them before it is applied, or refused.
    pub(super) advertised: crate::advertised_codecs::AdvertisedCodecs,
    pub(super) telemetry: Option<CandidateTelemetry>,
    pub(super) abs_capture_time_ext_id: Arc<AtomicU32>,
    pub(super) remote_description_set: Arc<AtomicBool>,
    pub(super) pending_remote_ice: Arc<Mutex<Vec<IceCandidate>>>,
    pub(super) microphone: Arc<Mutex<Option<MicrophoneBranch>>>,
    pub(super) microphone_pending: Arc<Mutex<Option<MicrophoneRequest>>>,
    pub(super) microphone_negotiated: Arc<AtomicBool>,
    pub(super) microphone_attempted: Arc<AtomicBool>,
    pub(super) offer_in_flight: Arc<AtomicBool>,
    pub(super) queued_offer: Arc<Mutex<Option<(String, u64)>>>,
    pub(super) answer_sent: Arc<AtomicBool>,
    pub(super) local_candidates: Arc<Mutex<Vec<IceCandidate>>>,
    pub(super) answers_sent: Arc<AtomicU64>,
}

/// Serialize answer validation, native local-description scheduling and completion bookkeeping
/// with every driver retirement. The GStreamer set-local-description action schedules its work;
/// finish() must run after this returns because it can begin another offer exchange.
fn with_current_offer_epoch<T>(
    driver: &Mutex<SignalingDriver>,
    epoch: u64,
    complete: impl FnOnce(&mut SignalingDriver) -> anyhow::Result<T>,
    failed: impl FnOnce(anyhow::Error),
) -> Option<T> {
    let Ok(mut driver) = driver.lock() else {
        failed(anyhow::anyhow!("signaling driver lock poisoned"));
        return None;
    };
    if driver.is_closed() || driver.offer_epoch() != epoch || !driver.offer_outstanding() {
        return None;
    }
    match complete(&mut driver) {
        Ok(value) => Some(value),
        // Publish while still fenced: a stale promise cannot report failure after replacement.
        Err(error) => {
            failed(error);
            None
        }
    }
}

fn complete_answer_for_epoch(
    driver: &Mutex<SignalingDriver>,
    answer_sent: &AtomicBool,
    epoch: u64,
    complete: impl FnOnce(&mut SignalingDriver) -> anyhow::Result<bool>,
    failed: impl FnOnce(anyhow::Error),
) {
    with_current_offer_epoch(
        driver,
        epoch,
        |driver| {
            if complete(driver)? {
                answer_sent.store(true, Ordering::SeqCst);
            }
            Ok(())
        },
        failed,
    );
}

/// Classify why an answer could not be sent. A fingerprint failure keeps its type so policy and
/// logs can tell it from a generic pipeline error.
fn answer_failure(peer: PeerConnectionId, error: anyhow::Error) -> FatalReason {
    match error.downcast_ref::<crate::wire::AnswerFingerprintError>() {
        Some(fingerprint) => FatalReason::AnswerFingerprint {
            message: format!(
                "{} answer rejected before sending: {fingerprint}",
                peer.as_str()
            ),
            error: fingerprint.clone(),
        },
        None => FatalReason::Pipeline(format!("{} answer failed: {error:#}", peer.as_str())),
    }
}

/// Declare the receive extensions implemented by rtpbin and our capture-time reader.
/// GStreamer's answer builder gets codec caps from the offer without media attributes;
/// receive-only transceivers therefore need explicit extension preferences. These caps
/// leave codec/profile selection to the offer and let webrtcbin produce the answer.
fn configure_receive_extensions(webrtc: &gst::Element, offer: &gst_sdp::SDPMessageRef) {
    for (index, media) in offer.medias().enumerate() {
        if media.media() != Some("video") {
            continue;
        }
        let mut caps = gst::Caps::builder("application/x-rtp")
            .field("media", "video")
            .build();
        let structure = caps.make_mut().structure_mut(0).unwrap();
        for attribute in media.attributes().filter(|a| a.key() == "extmap") {
            let Some(value) = attribute.value() else {
                continue;
            };
            let mut parts = value.split_whitespace();
            let (Some(id_direction), Some(uri)) = (parts.next(), parts.next()) else {
                continue;
            };
            if !matches!(
                uri,
                "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"
                    | "http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time"
            ) {
                continue;
            }
            let mut id_direction = id_direction.split('/');
            let Some(id) = id_direction
                .next()
                .and_then(|id| id.parse::<u8>().ok())
                .filter(|id| *id > 0)
            else {
                continue;
            };
            let direction = match id_direction.next() {
                None | Some("sendrecv") => "",
                Some("sendonly") => "recvonly",
                _ => continue,
            };
            let field = format!("extmap-{id}");
            let attributes = parts.collect::<Vec<_>>().join(" ");
            if direction.is_empty() && attributes.is_empty() {
                structure.set(field, uri);
            } else {
                structure.set(
                    field,
                    gst::Array::new([direction, uri, attributes.as_str()]),
                );
            }
        }
        if let Some(transceiver) = webrtc.emit_by_name::<Option<gst_webrtc::WebRTCRTPTransceiver>>(
            "get-transceiver",
            &[&(index as i32)],
        ) {
            transceiver.set_property("codec-preferences", caps);
        }
    }
}

/// Read an offer as the media stack does.
fn parse_offer(peer: PeerConnectionId, sdp: &str) -> anyhow::Result<gst_sdp::SDPMessage> {
    gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes())
        .map_err(|_| anyhow::anyhow!("invalid {} SDP offer", peer.as_str()))
}

impl OfferApplier {
    /// Where the microphone branch gets its capture source: the platform's, or under a test probe
    /// that asks for it, a test tone.
    #[cfg(not(test))]
    fn microphone_source(&self) -> fn() -> anyhow::Result<gst::Element> {
        platform::build_microphone_source
    }

    #[cfg(test)]
    fn microphone_source(&self) -> fn() -> anyhow::Result<gst::Element> {
        if self
            .probe
            .as_ref()
            .is_some_and(|probe| probe.no_microphone_device)
        {
            super::engine_probe::no_device_microphone_source
        } else if self
            .probe
            .as_ref()
            .is_some_and(|probe| probe.fake_microphone)
        {
            super::engine_probe::fake_microphone_source
        } else {
            platform::build_microphone_source
        }
    }

    /// End this exchange before it starts: the offer goes unanswered, the refusal is the peer's
    /// failure, and the claim is released, since no exchange will complete to release it.
    fn refuse(
        &self,
        refused: &crate::advertised_codecs::OfferRefused,
        epoch: u64,
    ) -> anyhow::Result<()> {
        crate::log_line!(
            "photon-gstreamer: {} offer refused (epoch {epoch}): {refused}",
            self.peer.as_str()
        );
        let _ = self
            .fatal_tx
            .send(FatalReason::OfferRefused(refused.to_string()));
        self.finish();
        Ok(())
    }

    /// Start one offer/answer exchange. The caller has already claimed `offer_in_flight`.
    pub(super) fn apply(&self, sdp: &str, epoch: u64) -> anyhow::Result<()> {
        // Before the peer connection sees the offer, and so for the first offer and every later
        // one alike: it is cut down to the codecs this client offered to decode, so the answer
        // names no other and no payload type of another codec is ever mapped. An offer that
        // names none of them is not applied at all.
        let offered = parse_offer(self.peer, sdp)?.as_text()?;
        let restricted = match crate::advertised_codecs::restrict_offer(&offered, self.advertised) {
            Ok(restricted) => restricted,
            Err(refused) => return self.refuse(&refused, epoch),
        };
        if !restricted.withheld.is_empty() {
            crate::log_line!(
                "photon-gstreamer: {} offer: not answering {} (not offered by this client)",
                self.peer.as_str(),
                restricted.withheld.join(", ")
            );
        }
        // The engine reads the text that was checked: from here on it is the offer. It must also
        // read back as written, so that what the peer connection holds is what was checked.
        let sdp = restricted.sdp.as_ref();
        let parsed = parse_offer(self.peer, sdp)?;
        if parsed.as_text()? != sdp {
            let media = self.peer.as_str();
            return self.refuse(
                &crate::advertised_codecs::OfferRefused::unreadable(media),
                epoch,
            );
        }
        if self.peer == PeerConnectionId::Video {
            let negotiated = abs_capture_time_ext_id(sdp).unwrap_or(ABS_CAPTURE_TIME_EXT_ABSENT);
            self.abs_capture_time_ext_id
                .store(negotiated, Ordering::SeqCst);
            if negotiated == ABS_CAPTURE_TIME_EXT_ABSENT {
                crate::log_line!(
                    "photon-gstreamer: offer declares no abs-capture-time extmap; glass-to-glass \
                     will not be measured"
                );
            } else {
                crate::log_line!(
                    "photon-gstreamer: abs-capture-time negotiated as extmap-{negotiated}"
                );
            }
        }
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        // `signaling.md`: the mic m-line is in every audio offer of the session or in none
        // (amendment 27), and the client answers it `sendonly` every time. The send branch must
        // therefore exist before the first `create-answer` runs (MED-06); a re-offer reuses it.
        let microphone_mline = (self.peer == PeerConnectionId::Audio)
            .then(|| microphone_mline(offer.sdp()))
            .flatten();
        self.remote_description_set.store(false, Ordering::SeqCst);
        let microphone_pipeline = self.pipeline.clone();
        let microphone_source = self.microphone_source();
        #[cfg(test)]
        let probe = self.probe.clone();
        let microphone_slot = self.microphone.clone();
        let microphone_pending = self.microphone_pending.clone();
        let microphone_negotiated = self.microphone_negotiated.clone();
        let microphone_attempted = self.microphone_attempted.clone();
        let microphone_telemetry = self.telemetry.clone();
        let remote_webrtc = self.webrtc.clone();
        let peer = self.peer;
        let remote_fatal = self.fatal_tx.clone();
        let signal_tx = self.signal_tx.clone();
        let driver = self.driver.clone();
        let telemetry = self.telemetry.clone();
        let remote_description_set = self.remote_description_set.clone();
        let remote_applier = self.clone();
        let pending_remote_ice = self.pending_remote_ice.clone();
        let extension_offer = offer.clone();
        let remote_promise = gst::Promise::with_change_func(move |reply| {
            #[cfg(test)]
            if let Some(probe) = &probe {
                probe.remote_description_applied(peer, epoch);
            }
            // A retired socket's SRD may finish after a replacement has opened. Keep the
            // in-flight serialization claim until it finishes, but never answer that offer or
            // mark the replacement remote description ready on its behalf.
            let ready = with_current_offer_epoch(
                &driver,
                epoch,
                |_driver| {
                    reply.map_err(|error| {
                        anyhow::anyhow!("set remote description promise failed: {error:?}")
                    })?;
                    configure_receive_extensions(&remote_webrtc, extension_offer.sdp());
                    crate::log_line!("photon-gstreamer: {} remote description set", peer.as_str());

                    let mut pending = pending_remote_ice
                        .lock()
                        .map_err(|_| anyhow::anyhow!("pending remote ICE lock poisoned"))?;
                    let buffered = pending.len();
                    for candidate in pending.drain(..) {
                        let index = inbound_mline_index(&remote_webrtc, &candidate);
                        remote_webrtc.emit_by_name::<()>(
                            "add-ice-candidate",
                            &[&index, &candidate.candidate],
                        );
                    }
                    remote_description_set.store(true, Ordering::SeqCst);
                    if buffered > 0 {
                        crate::log_line!(
                            "photon-gstreamer: {} flushed {} buffered ICE candidates",
                            peer.as_str(),
                            buffered
                        );
                    }
                    drop(pending);

                    if let Some(mline) = microphone_mline {
                        attach_microphone_once(
                            microphone_source,
                            &microphone_pipeline,
                            &remote_webrtc,
                            mline,
                            MicrophoneState {
                                slot: &microphone_slot,
                                pending: &microphone_pending,
                                attempted: &microphone_attempted,
                            },
                            microphone_telemetry.as_ref(),
                        );
                    }
                    microphone_negotiated.store(true, Ordering::SeqCst);

                    let webrtc = remote_webrtc.clone();
                    let answer_tx = signal_tx.clone();
                    let answer_driver = driver.clone();
                    let answer_fatal = remote_fatal.clone();
                    let answer_telemetry = telemetry.clone();
                    let answer_webrtc = webrtc.clone();
                    let answer_applier = remote_applier.clone();
                    let answer_sent = remote_applier.answer_sent.clone();
                    let answer_candidates = remote_applier.local_candidates.clone();
                    let answers_sent = remote_applier.answers_sent.clone();
                    let answer_promise = gst::Promise::with_change_func(move |reply| {
                        complete_answer_for_epoch(
                            &answer_driver,
                            &answer_sent,
                            epoch,
                            |driver| {
                                // Parse only after the epoch fence: a cancelled/failed promise from
                                // a retired socket is irrelevant to the replacement media session.
                                let reply = reply
                                    .map_err(|error| {
                                        anyhow::anyhow!("answer promise failed: {error:?}")
                                    })?
                                    .ok_or_else(|| {
                                        anyhow::anyhow!("answer promise had no reply")
                                    })?;
                                let answer = reply
                                    .value("answer")?
                                    .get::<gst_webrtc::WebRTCSessionDescription>()?;
                                let sdp = answer.sdp().as_text()?;
                                // Fail before the driver sees it: an answer without a usable
                                // fingerprint must never reach the socket (ACC-37).
                                crate::wire::require_answer_fingerprint(&sdp)?;
                                let actions =
                                    driver.on_local_event(LocalEvent::AnswerCreated { sdp, epoch });
                                if let Some(telemetry) = &answer_telemetry {
                                    telemetry.event(CandidateEvent::SdpObserved {
                                        peer: candidate_peer(peer),
                                        role: SdpRole::ClientAnswer,
                                        signature: normalize_sdp(answer.sdp().as_text()?.as_str())?,
                                    });
                                }
                                // The driver fence remains held through native SLD scheduling and
                                // answer_sent. Socket replacement and another offer cannot retire
                                // this epoch between its validation and these effects.
                                let sent = apply_answer_actions(
                                    peer,
                                    epoch,
                                    &answer_webrtc,
                                    &answer_tx,
                                    actions,
                                )?;
                                if sent && answers_sent.fetch_add(1, Ordering::SeqCst) > 0 {
                                    resend_local_candidates(peer, &answer_tx, &answer_candidates)?;
                                }
                                Ok(sent)
                            },
                            |error| {
                                let reason = answer_failure(peer, error);
                                // For policy it is a pipeline failure like any other, so what it
                                // was is said here.
                                if matches!(reason, FatalReason::AnswerFingerprint { .. }) {
                                    engine_log(
                                        LogLevel::Error,
                                        LogText::of(&[
                                            &peer.as_str(),
                                            &" answer not sent: it has no usable fingerprint",
                                        ]),
                                    );
                                }
                                let _ = answer_fatal.send(reason);
                            },
                        );
                        // Success or failure, this exchange is over: release the peer connection and
                        // apply whatever arrived while it was busy. A failed answer that kept the
                        // claim would defer every later offer for the rest of the session, which is
                        // strictly worse than the overlap the claim exists to prevent.
                        answer_applier.finish();
                    });
                    Ok((webrtc, answer_promise))
                },
                |error| {
                    let _ = remote_fatal.send(FatalReason::Pipeline(format!(
                        "{} remote description failed: {error:#}",
                        peer.as_str()
                    )));
                },
            );
            if let Some((webrtc, answer_promise)) = ready {
                // Release the fence before scheduling another promise. Its callback reacquires
                // the epoch fence; an intervening retirement will discard it before effects.
                webrtc.emit_by_name::<()>(
                    "create-answer",
                    &[&None::<gst::Structure>, &answer_promise],
                );
            } else {
                remote_applier.finish();
            }
        });
        self.answer_sent.store(false, Ordering::SeqCst);
        self.webrtc
            .emit_by_name::<()>("set-remote-description", &[&offer, &remote_promise]);
        Ok(())
    }

    /// End the exchange, and start the deferred one if an offer arrived while this ran.
    pub(super) fn finish(&self) {
        // A loop, not a single take. `apply` failing releases the claim, and an offer that arrived
        // while *it* was starting would then sit in the queue with nothing running to apply it —
        // the peer connection idle, an offer pending, and no further event to drain it. Keep
        // draining until either an exchange is genuinely in flight or the queue is empty.
        loop {
            let deferred = match take_deferred_offer(&self.offer_in_flight, &self.queued_offer) {
                Ok(deferred) => deferred,
                Err(error) => {
                    let _ = self.fatal_tx.send(FatalReason::Pipeline(format!(
                        "{} {error:#}",
                        self.peer.as_str()
                    )));
                    return;
                }
            };
            let Some((sdp, epoch)) = deferred else {
                return;
            };
            crate::log_line!(
                "photon-gstreamer: {} applying the deferred re-offer (epoch {epoch})",
                self.peer.as_str()
            );
            match self.apply(&sdp, epoch) {
                // In flight now; its own completion drains whatever arrives next.
                Ok(()) => return,
                Err(error) => {
                    let _ = self.fatal_tx.send(FatalReason::Pipeline(format!(
                        "{} deferred offer failed: {error:#}",
                        self.peer.as_str()
                    )));
                    self.offer_in_flight.store(false, Ordering::SeqCst);
                }
            }
        }
    }
}

pub(super) fn outbound_peer(peer: PeerConnectionId) -> Option<PeerConnectionId> {
    (!peer.is_video()).then_some(peer)
}

pub(super) fn candidate_peer(peer: PeerConnectionId) -> PeerConnection {
    match peer {
        PeerConnectionId::Video => PeerConnection::Video,
        PeerConnectionId::Audio => PeerConnection::Audio,
    }
}

/// Internal-only metadata; the wire remains the frozen SignalingFrame JSON. Answers carry
/// their offer epoch until the actual socket write, closing the callback-to-writer race.
#[derive(Debug)]
pub(super) struct OutgoingSignal {
    pub(super) message: Message,
    pub(super) answer_epoch: Option<(PeerConnectionId, u64)>,
    /// For a close: the code policy is told the socket closed with, when it is not the code on
    /// the wire. `taken_over` closes with `1000` (a client may not send the control plane's
    /// `4410`) but is reported as `4410`, so it can never read as a graceful end.
    pub(super) close_reported_as: Option<u16>,
}
impl From<Message> for OutgoingSignal {
    fn from(message: Message) -> Self {
        Self {
            message,
            answer_epoch: None,
            close_reported_as: None,
        }
    }
}

pub(super) fn send_frame(
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    frame: SignalingFrame,
) -> anyhow::Result<()> {
    let text = serde_json::to_string(&frame)?;
    signal_tx
        .send(Message::Text(text).into())
        .map_err(|_| anyhow::anyhow!("signaling writer stopped"))
}

/// After an answer that is not the peer's first (an ICE restart, a re-offer), send every local
/// candidate again. webrtcbin keeps its ICE credentials across a restart and gathers nothing new,
/// and the answer carries no candidates of its own (they are trickled), so without this the host
/// has no address to check after a restart, and its ICE stays `Failed` until the peer is rebuilt
/// (#61). A host that already has them ignores the repeats. Returns how many went out.
///
/// The frames go out on the answer's channel right behind it. They carry no answer epoch: the
/// writer counts an epoch-tagged frame as an answer. If a socket swap drops the answer, the
/// candidates are only stray trickles that the next exchange repeats.
pub(super) fn resend_local_candidates(
    peer: PeerConnectionId,
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    cache: &Mutex<Vec<IceCandidate>>,
) -> anyhow::Result<usize> {
    let candidates = cache.lock().map(|cache| cache.clone()).unwrap_or_default();
    for candidate in &candidates {
        send_frame(
            signal_tx,
            SignalingFrame::Ice {
                candidate: candidate.clone(),
                pc: outbound_peer(peer),
            },
        )?;
    }
    crate::log_line!(
        "photon-gstreamer: {} restart answer: {} local candidates sent again",
        peer.as_str(),
        candidates.len()
    );
    Ok(candidates.len())
}

pub(super) fn send_local_actions(
    peer: PeerConnectionId,
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    actions: Vec<SignalingAction>,
) -> anyhow::Result<()> {
    for action in actions {
        match action {
            SignalingAction::SendLocalIce { candidate, .. } => send_frame(
                signal_tx,
                SignalingFrame::Ice {
                    candidate,
                    pc: outbound_peer(peer),
                },
            )?,
            other => {
                return Err(anyhow::anyhow!(
                    "unexpected local ICE signaling action: {other:?}"
                ));
            }
        }
    }
    Ok(())
}

/// Perform the actions the driver returned for an `AnswerCreated`, reporting whether an answer
/// actually went out.
///
/// **An empty action list is a success, not a failure.** The driver drops an answer owed to an
/// offer that was superseded before it was answered — it describes a remote description that has
/// already been replaced — and says so by returning nothing. Treating that as "the driver did not
/// set the local answer" turned a correct drop into a fatal error and ended the session, which is
/// the opposite of what superseding is for.
pub(super) fn apply_answer_actions(
    peer: PeerConnectionId,
    epoch: u64,
    webrtc: &gst::Element,
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    actions: Vec<SignalingAction>,
) -> anyhow::Result<bool> {
    if actions.is_empty() {
        return Ok(false);
    }
    let mut local_description_set = false;
    for action in actions {
        match action {
            SignalingAction::SetLocalDescription { sdp } => {
                let parsed = gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes())
                    .map_err(|_| anyhow::anyhow!("invalid {} SDP answer", peer.as_str()))?;
                let answer = gst_webrtc::WebRTCSessionDescription::new(
                    gst_webrtc::WebRTCSDPType::Answer,
                    parsed,
                );
                webrtc
                    .emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
                local_description_set = true;
            }
            SignalingAction::SendAnswer { sdp, .. } if local_description_set => {
                crate::log_line!(
                    "photon-gstreamer: {} answer epoch={epoch} {}",
                    peer.as_str(),
                    sdp_brief(&sdp)
                );
                signal_tx
                    .send(OutgoingSignal {
                        message: Message::Text(serde_json::to_string(&SignalingFrame::Answer {
                            sdp,
                            pc: outbound_peer(peer),
                        })?),
                        answer_epoch: Some((peer, epoch)),
                        close_reported_as: None,
                    })
                    .map_err(|_| anyhow::anyhow!("signaling writer stopped"))?;
            }
            SignalingAction::SendAnswer { .. } => {
                return Err(anyhow::anyhow!(
                    "signaling driver attempted to send an answer before setting it locally"
                ));
            }
            other => {
                return Err(anyhow::anyhow!(
                    "unexpected answer signaling action: {other:?}"
                ));
            }
        }
    }
    if !local_description_set {
        return Err(anyhow::anyhow!(
            "signaling driver did not set the local answer"
        ));
    }
    Ok(true)
}

/// Everything one peer connection's bounded ICE recovery ladder needs, in one clonable handle.
/// Bundled so the present worker and the selected-pair observer can complete a recovery without
/// each growing another four `Arc` parameters.
#[derive(Clone)]
pub(crate) struct RecoveryState {
    /// ICE retries cannot make progress while policy is replacing signaling.
    pub(super) signaling_available: Arc<AtomicBool>,
    /// Attempt bounds and timeouts, supplied by policy through [`CandidateConfig`].
    pub(super) config: crate::media_candidate::CandidateConfig,
    /// A recovery attempt is in flight.
    pub(super) active: Arc<AtomicBool>,
    /// When the in-flight attempt must have produced a new nominated pair.
    pub(super) deadline: Arc<Mutex<Option<Instant>>>,
    /// When the *first* attempt of the current outage started, for `RecoveryMs`.
    pub(super) started: Arc<Mutex<Option<Instant>>>,
    /// Attempts spent on the current outage (MED-10).
    pub(super) attempts: Arc<AtomicU64>,
    /// The peer connection dropped (ICE disconnected or failed) while signaling was being
    /// replaced, so no `restart_ice` could be sent. The engine asks once the new socket is open
    /// (P06-013); otherwise nothing would, and the peer would stay frozen behind a "playing" view.
    pub(super) deferred: Arc<AtomicBool>,
    /// Until when this peer sends no `restart_ice` of its own accord (ACC-40): policy is waiting
    /// out the host's `takeover_rate_limited` window, and every restart would spend it. See
    /// [`crate::media_candidate::CandidateCommand::HoldIceRestarts`].
    pub(super) held_until: Arc<Mutex<Option<Instant>>>,
    /// When the last recovery completed, while its attempts are still owed (#36 follow-up). A
    /// completed recovery returns its attempts only once the peer has stayed up for
    /// [`Self::budget_restored_after`]; until then the next outage continues the same count. So a
    /// link that flaps `Failed` → `Connected` → `Failed` runs out of attempts and reaches
    /// `RecoveryExhausted` instead of re-arming for ever.
    pub(super) restored_at: Arc<Mutex<Option<Instant>>>,
    /// See [`Self::restored_at`]. [`RECOVERY_BUDGET_RESTORED_AFTER`] outside tests.
    pub(super) budget_restored_after: Duration,
    /// A `restart_ice` for this peer went out on the current socket and no `offer` for it has
    /// arrived since (#49, accreleus/quasar#1774). Another request is not sent until one does or
    /// the socket is replaced. Requests made while the path is down queue in the socket and reach
    /// the host together when it comes back; the host made a fresh offer for each, so a burst left
    /// it holding an offer no answer matched. On one socket a request can only be lost with the
    /// socket, so sending it again cannot help either.
    pub(super) restart_unanswered: Arc<AtomicBool>,
    /// This peer connection reported `Failed` and no media has been heard on it since (#64).
    /// libnice reports `Failed` for short drops too, and repairs those by itself, so this alone
    /// does not decide anything; see [`Self::host_ice_lost`].
    pub(super) ice_failed: Arc<AtomicBool>,
    /// When media was last heard on this peer connection: the engine's tick sets it while the
    /// video branch's RTP count or the input channel's pongs move ([`MediaHeard`], #64). `None`
    /// until it first does, and never set for the audio peer, whose recovery keeps the
    /// `restart_ice` ladder.
    pub(super) media_heard_at: Arc<Mutex<Option<Instant>>>,
    /// The engine decided this recovery ends in new peer connections (#64). Latched so the
    /// service tick that escalates acts on that decision even if media is heard in between, and
    /// so the decision is logged once. Cleared when a recovery completes or signaling resumes.
    pub(super) rebuild_due: Arc<AtomicBool>,
    /// See [`Self::host_ice_lost`]. [`HOST_ICE_LOST_AFTER`] outside tests.
    pub(super) host_ice_lost_after: Duration,
    /// TEST-ONLY (feature `test-hold-rebuild`): how long after this peer's media stopped the
    /// engine holds its own move to new peer connections. See [`Self::rebuild_held`]. Shared by
    /// every clone, so the callbacks a peer pipeline captured before the engine set the hold
    /// (the `connection-state` handler among them) see it too.
    #[cfg(feature = "test-hold-rebuild")]
    pub(super) rebuild_hold: Arc<Mutex<Option<Duration>>>,
    /// TEST-ONLY: a rebuild was deferred by [`Self::rebuild_hold`] and the hold has not ended
    /// yet, so the tick logs the deferral once and the hold's end once.
    #[cfg(feature = "test-hold-rebuild")]
    pub(super) rebuild_deferred: Arc<AtomicBool>,
    /// TEST-ONLY: when the hold on a spent ladder's `RecoveryExhausted` ends, fixed at its first
    /// deferral ([`Self::defer_exhaustion`]). Media heard after that moves nothing: a spent
    /// ladder's hold ends only when this passes or the recovery completes. Cleared with the
    /// recovery (completion, a new socket, or the exhaustion reported).
    #[cfg(feature = "test-hold-rebuild")]
    pub(super) exhausted_hold_until: Arc<Mutex<Option<Instant>>>,
}

/// TEST-ONLY: the environment variable that sets [`RecoveryState::rebuild_hold`], in seconds.
/// Read once at engine start, and only in a build with the `test-hold-rebuild` feature.
#[cfg(feature = "test-hold-rebuild")]
pub(super) const REBUILD_HOLD_ENV: &str = "PHOTON_TEST_HOLD_CLIENT_REBUILD_S";

/// TEST-ONLY: the hold [`REBUILD_HOLD_ENV`] asks for: a whole number of seconds above zero.
#[cfg(feature = "test-hold-rebuild")]
pub(super) fn parse_rebuild_hold(value: Option<&str>) -> Option<Duration> {
    value?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
}

/// TEST-ONLY: the hold on the engine's own rebuild that this run was started with. A build
/// without the `test-hold-rebuild` feature never reads the environment: always `None`.
pub(super) fn rebuild_hold_from_env() -> Option<Duration> {
    #[cfg(feature = "test-hold-rebuild")]
    {
        parse_rebuild_hold(std::env::var(REBUILD_HOLD_ENV).ok().as_deref())
    }
    #[cfg(not(feature = "test-hold-rebuild"))]
    {
        None
    }
}

/// How long a peer must stay up after a recovery before that recovery's attempts are returned
/// (#36 follow-up). Longer than one whole ladder of attempts, so a link that comes back for a few
/// seconds between drops cannot reset its own budget.
pub(super) const RECOVERY_BUDGET_RESTORED_AFTER: Duration = Duration::from_secs(30);

/// How long a peer connection that reported `Failed` may go without media before its recovery
/// skips `restart_ice` and goes straight to new peer connections (#64, accreleus/quasar#1775).
///
/// The host's ICE fails on consent expiry, about 29 s into an outage, and the host never restarts
/// ICE (its `webrtcbin` ignores `ice-restart` and keeps its credentials), so after that only new
/// peer connections recover. Before it, libnice repairs a short drop on its own: the 10 s lab
/// drops report `Failed` on this side and still come back in place, which is why `Failed` alone
/// does not decide. A little under the host's window, so a drop that outlasts it is not first
/// spent on `restart_ice` attempts that cannot work; a drop that ends between the two pays for
/// one rebuild it might not have needed, which still recovers.
pub(super) const HOST_ICE_LOST_AFTER: Duration = Duration::from_secs(25);

/// What the engine's tick has seen of the video peer's media (#64): the branch's RTP count and
/// the input channel's pongs. Either moving is media heard on that peer connection: a static
/// screen sends no RTP but its pongs keep coming, as [`super::telemetry::VideoWatch`] also
/// assumes. Kept by the engine loop, socket or no socket, so an outage's length survives an
/// in-place re-attach.
#[derive(Debug, Default)]
pub(super) struct MediaHeard {
    packets: Option<u64>,
    pongs: u64,
}

impl MediaHeard {
    /// One tick's reading: tell `recovery` if anything arrived since the last one, and return
    /// whether it did (what the engine reports to policy as `MetricName::VideoPeerHeard`).
    pub(super) fn observe(
        &mut self,
        packets: Option<u64>,
        pongs: u64,
        recovery: &RecoveryState,
    ) -> bool {
        let packets_moved = packets.is_some_and(|now| now > 0 && self.packets != Some(now));
        let pongs_moved = pongs != self.pongs;
        if packets.is_some() {
            self.packets = packets;
        }
        self.pongs = pongs;
        let heard = packets_moved || pongs_moved;
        if heard {
            recovery.media_heard();
        }
        heard
    }

    /// One tick's reading, reported to policy when it may be: [`Self::observe`], and a
    /// `MetricName::VideoPeerHeard` sample for a heard tick once the input channel has answered
    /// ([`Self::reportable`]). Policy's `Playing` stall clock reads it: it cannot time decoded
    /// frames, which a static screen does not send.
    pub(super) fn observe_and_report(
        &mut self,
        packets: Option<u64>,
        pongs: u64,
        recovery: &RecoveryState,
        telemetry: Option<&CandidateTelemetry>,
    ) -> bool {
        let heard = self.observe(packets, pongs, recovery);
        if heard && self.reportable() {
            if let Some(telemetry) = telemetry {
                telemetry.metric(
                    MetricName::VideoPeerHeard,
                    crate::media_candidate::MeasurementSource::CandidateInternal,
                    1.0,
                );
            }
        }
        heard
    }

    /// Whether a heard reading may be reported to policy as `MetricName::VideoPeerHeard`: only
    /// once the input channel has answered. Policy takes the report to mean that silence says
    /// something, and until a pong has been seen it does not: on a host that answers no ping a
    /// static screen is silent (no RTP, no pong) and healthy. The same proof the silence watch
    /// and [`Self::may_end_recovery`] ask for.
    pub(super) fn reportable(&self) -> bool {
        self.pongs > 0
    }

    /// Whether this tick may end a recovery in new peer connections (#64): a recovery is in
    /// flight, or the input channel has answered before, so its silence means something. A peer
    /// that has had neither (no channel yet, a recovery completed on `Connected`) is left to
    /// the ladder and the silence watch, which needs the same proof.
    pub(super) fn may_end_recovery(&self, recovery: &RecoveryState) -> bool {
        self.pongs > 0 || recovery.active.load(Ordering::SeqCst)
    }
}

impl RecoveryState {
    /// Return a completed recovery's attempts if the peer has stayed up long enough since.
    pub(super) fn restore_budget_if_stable(&self) {
        let Ok(mut restored_at) = self.restored_at.lock() else {
            return;
        };
        if restored_at.is_some_and(|at| at.elapsed() >= self.budget_restored_after) {
            *restored_at = None;
            self.attempts.store(0, Ordering::SeqCst);
        }
    }

    /// Whether a hold is in force now.
    pub(super) fn held(&self) -> bool {
        self.held_until
            .lock()
            .ok()
            .and_then(|until| *until)
            .is_some_and(|until| Instant::now() < until)
    }

    pub(super) fn new(config: crate::media_candidate::CandidateConfig) -> Self {
        Self {
            signaling_available: Arc::new(AtomicBool::new(true)),
            config,
            active: Arc::new(AtomicBool::new(false)),
            deadline: Arc::new(Mutex::new(None)),
            started: Arc::new(Mutex::new(None)),
            attempts: Arc::new(AtomicU64::new(0)),
            deferred: Arc::new(AtomicBool::new(false)),
            held_until: Arc::new(Mutex::new(None)),
            restored_at: Arc::new(Mutex::new(None)),
            budget_restored_after: RECOVERY_BUDGET_RESTORED_AFTER,
            restart_unanswered: Arc::new(AtomicBool::new(false)),
            ice_failed: Arc::new(AtomicBool::new(false)),
            media_heard_at: Arc::new(Mutex::new(None)),
            rebuild_due: Arc::new(AtomicBool::new(false)),
            host_ice_lost_after: HOST_ICE_LOST_AFTER,
            #[cfg(feature = "test-hold-rebuild")]
            rebuild_hold: Arc::new(Mutex::new(None)),
            #[cfg(feature = "test-hold-rebuild")]
            rebuild_deferred: Arc::new(AtomicBool::new(false)),
            #[cfg(feature = "test-hold-rebuild")]
            exhausted_hold_until: Arc::new(Mutex::new(None)),
        }
    }

    /// TEST-ONLY: hold this peer's own rebuild for `hold` after its media stops, in every clone
    /// of this state. A no-op in a build without the `test-hold-rebuild` feature.
    #[cfg_attr(
        not(feature = "test-hold-rebuild"),
        allow(unused_variables, clippy::unused_self)
    )]
    pub(super) fn hold_rebuilds_for(&self, hold: Duration) {
        #[cfg(feature = "test-hold-rebuild")]
        if let Ok(mut slot) = self.rebuild_hold.lock() {
            *slot = Some(hold);
        }
    }

    /// TEST-ONLY: when the hold on this peer's own rebuild ends: [`Self::rebuild_hold`] after
    /// media was last heard. `None` with no hold, before any media, and always without the
    /// `test-hold-rebuild` feature.
    #[cfg_attr(not(feature = "test-hold-rebuild"), allow(clippy::unused_self))]
    pub(super) fn rebuild_hold_until(&self) -> Option<Instant> {
        #[cfg(feature = "test-hold-rebuild")]
        {
            let hold = (*self.rebuild_hold.lock().ok()?)?;
            let heard = (*self.media_heard_at.lock().ok()?)?;
            heard.checked_add(hold)
        }
        #[cfg(not(feature = "test-hold-rebuild"))]
        {
            None
        }
    }

    /// TEST-ONLY: the engine's own move to new peer connections is held now. While it is, the
    /// host-ICE-lost rule does not end a recovery (the `restart_ice` ladder runs as it would
    /// inside the host's window). Measured from [`Self::media_heard_at`], what the host-ICE-lost
    /// rule itself counts (the video branch's RTP count or the input channel's pongs moving), so
    /// media heard moves the end on; a spent ladder's hold does not move
    /// ([`Self::defer_exhaustion`]). Always `false` without the feature.
    pub(super) fn rebuild_held(&self) -> bool {
        self.rebuild_hold_until()
            .is_some_and(|until| Instant::now() < until)
    }

    /// TEST-ONLY: if [`Self::rebuild_held`], log that a rebuild for `why` was deferred (once per
    /// hold) and return `true`; otherwise log the end of a hold that deferred
    /// one, and return `false`.
    #[cfg_attr(
        not(feature = "test-hold-rebuild"),
        allow(unused_variables, clippy::unused_self)
    )]
    pub(super) fn defer_rebuild(&self, peer: PeerConnectionId, why: &str) -> bool {
        #[cfg(feature = "test-hold-rebuild")]
        {
            if let Some(until) = self
                .rebuild_hold_until()
                .filter(|until| Instant::now() < *until)
            {
                if !self.rebuild_deferred.swap(true, Ordering::SeqCst) {
                    crate::log_line!(
                        "photon-gstreamer: TEST-ONLY: {} rebuild deferred ({why}); hold ends in {} s",
                        peer.as_str(),
                        until.saturating_duration_since(Instant::now()).as_secs(),
                    );
                }
                return true;
            }
            self.note_rebuild_hold_expired(peer);
        }
        false
    }

    /// TEST-ONLY: a spent ladder is due to report `RecoveryExhausted`. If the engine's own
    /// rebuild is held, return when the hold ends: fixed at the first deferral of this ladder
    /// ([`Self::exhausted_hold_until`]), so media heard since (pongs, or RTP that never decodes)
    /// cannot put the rebuild off beyond the hold's length while the recovery stays incomplete.
    /// `None` once that has passed (logged once), with no hold, and always without the feature.
    #[cfg_attr(
        not(feature = "test-hold-rebuild"),
        allow(unused_variables, clippy::unused_self)
    )]
    pub(super) fn defer_exhaustion(&self, peer: PeerConnectionId) -> Option<Instant> {
        #[cfg(feature = "test-hold-rebuild")]
        {
            let now = Instant::now();
            let until = {
                let mut pinned = self.exhausted_hold_until.lock().ok()?;
                match *pinned {
                    Some(until) => until,
                    None => {
                        let until = self.rebuild_hold_until().filter(|until| now < *until)?;
                        *pinned = Some(until);
                        until
                    }
                }
            };
            if now < until {
                self.rebuild_deferred.store(true, Ordering::SeqCst);
                crate::log_line!(
                    "photon-gstreamer: TEST-ONLY: {} rebuild deferred (recovery ladder exhausted); hold ends in {} s",
                    peer.as_str(),
                    until.saturating_duration_since(now).as_secs(),
                );
                return Some(until);
            }
            if self.rebuild_deferred.swap(false, Ordering::SeqCst) {
                crate::log_line!(
                    "photon-gstreamer: TEST-ONLY: {} rebuild hold expired; the normal rebuild path runs",
                    peer.as_str(),
                );
            }
        }
        None
    }

    /// TEST-ONLY: a spent ladder's `RecoveryExhausted` was deferred by the hold in this recovery.
    /// Always `false` without the feature.
    #[cfg_attr(not(feature = "test-hold-rebuild"), allow(clippy::unused_self))]
    pub(super) fn exhaustion_was_deferred(&self) -> bool {
        #[cfg(feature = "test-hold-rebuild")]
        {
            self.exhausted_hold_until
                .lock()
                .is_ok_and(|pinned| pinned.is_some())
        }
        #[cfg(not(feature = "test-hold-rebuild"))]
        {
            false
        }
    }

    /// TEST-ONLY: the recovery a spent ladder's hold belonged to is over. A no-op without the
    /// feature.
    #[cfg_attr(not(feature = "test-hold-rebuild"), allow(clippy::unused_self))]
    pub(super) fn clear_exhausted_hold(&self) {
        #[cfg(feature = "test-hold-rebuild")]
        {
            if let Ok(mut pinned) = self.exhausted_hold_until.lock() {
                *pinned = None;
            }
            self.rebuild_deferred.store(false, Ordering::SeqCst);
        }
    }

    /// TEST-ONLY: a hold that deferred a rebuild has run out with no media: say so once. The
    /// normal path decides from here.
    #[cfg_attr(
        not(feature = "test-hold-rebuild"),
        allow(unused_variables, clippy::unused_self)
    )]
    pub(super) fn note_rebuild_hold_expired(&self, peer: PeerConnectionId) {
        #[cfg(feature = "test-hold-rebuild")]
        if !self.rebuild_held() && self.rebuild_deferred.swap(false, Ordering::SeqCst) {
            crate::log_line!(
                "photon-gstreamer: TEST-ONLY: {} rebuild hold expired; the normal rebuild path runs",
                peer.as_str(),
            );
        }
    }

    /// Media arrived on this peer connection: whatever `Failed` it reported is behind it (#64).
    pub(super) fn media_heard(&self) {
        if let Ok(mut heard) = self.media_heard_at.lock() {
            *heard = Some(Instant::now());
        }
        self.ice_failed.store(false, Ordering::SeqCst);
        // A spent ladder's hold is not ended by media (`defer_exhaustion`): only its expiry or the
        // recovery completing ends it.
        #[cfg(feature = "test-hold-rebuild")]
        if !self.exhaustion_was_deferred() && self.rebuild_deferred.swap(false, Ordering::SeqCst) {
            crate::log_line!(
                "photon-gstreamer: TEST-ONLY: media heard again; the rebuild hold ends without a rebuild"
            );
        }
    }

    /// The peer connection reported `Failed` and has heard no media for
    /// [`Self::host_ice_lost_after`]: the host's ICE has failed too, `restart_ice` on this peer
    /// connection cannot bring it back, and only new peer connections can (#64). `false` before
    /// any media was heard: the first-frame watchdogs own a peer that never played.
    pub(super) fn host_ice_lost(&self) -> bool {
        self.ice_failed.load(Ordering::SeqCst)
            && self
                .media_heard_at
                .lock()
                .ok()
                .and_then(|heard| *heard)
                .is_some_and(|heard| heard.elapsed() >= self.host_ice_lost_after)
    }

    /// An `offer` or an `error` for this peer arrived, its recovery completed, or the socket was
    /// replaced: a later attempt may ask again.
    pub(super) fn offer_received(&self) {
        self.restart_unanswered.store(false, Ordering::SeqCst);
    }
}

/// What tells one negotiation from another, for the log: the `o=` session id and version, the
/// first ICE ufrag, the first fingerprint's last bytes and the first `a=ssrc`. Nothing secret
/// (no `ice-pwd`), and short enough for every offer and answer.
pub(super) fn sdp_brief(sdp: &str) -> String {
    let first = |prefix: &str| {
        sdp.lines()
            .find_map(|line| line.trim().strip_prefix(prefix))
            .unwrap_or("-")
            .trim()
            .to_owned()
    };
    let origin = first("o=");
    let origin: Vec<&str> = origin.split_whitespace().collect();
    let fingerprint = first("a=fingerprint:");
    let tail = fingerprint.len().saturating_sub(8);
    format!(
        "o={}/{} ufrag={} fp=..{} ssrc={}",
        origin.get(1).unwrap_or(&"-"),
        origin.get(2).unwrap_or(&"-"),
        first("a=ice-ufrag:"),
        fingerprint.get(tail..).unwrap_or("-"),
        first("a=ssrc:").split_whitespace().next().unwrap_or("-"),
    )
}

/// Read the `a=mid:` of one m-line out of a webrtcbin SDP property.
///
/// webrtcbin's mids are not the bare index (`video0`, `audio1`), and a peer that validates
/// `sdpMid` against its remote description rejects a mirrored index outright.
pub(super) fn mid_for_mline(webrtc: &gst::Element, property: &str, index: u32) -> Option<String> {
    let description = webrtc.property::<Option<gst_webrtc::WebRTCSessionDescription>>(property)?;
    let media = description.sdp().media(index)?;
    media.attribute_val("mid").map(str::to_owned)
}

/// Resolve an inbound candidate to an m-line index, preferring its `sdpMid` (MED-11).
///
/// The mid is the stable identifier; the index is positional and only meaningful against the
/// exact description the sender held. Fall back to the index, then to 0 (the BUNDLE tag), which
/// is what the pre-fix code always did.
pub(super) fn inbound_mline_index(webrtc: &gst::Element, candidate: &IceCandidate) -> u32 {
    if let Some(mid) = candidate.sdp_mid.as_deref() {
        if let Some(description) =
            webrtc.property::<Option<gst_webrtc::WebRTCSessionDescription>>("remote-description")
        {
            let sdp = description.sdp();
            for index in 0..sdp.medias_len() {
                if sdp
                    .media(index)
                    .and_then(|media| media.attribute_val("mid"))
                    == Some(mid)
                {
                    return index;
                }
            }
        }
    }
    candidate.sdp_mline_index.unwrap_or(0)
}

/// Start one bounded ICE-recovery attempt (MED-10).
///
/// Every attempt resets the answerer driver, drops candidates gathered against the dead
/// generation, and asks the host for a fresh offer. Attempts after the first back off so a host
/// that is itself restarting is not hammered.
#[allow(clippy::too_many_arguments)]
pub(super) fn arm_recovery_attempt(
    peer: PeerConnectionId,
    recovery: &RecoveryState,
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    driver: &Arc<Mutex<SignalingDriver>>,
    remote_description_set: &Arc<AtomicBool>,
    pending_remote_ice: &Arc<Mutex<Vec<IceCandidate>>>,
    observer: Option<&Arc<dyn SessionObserver>>,
    telemetry: Option<&CandidateTelemetry>,
) -> anyhow::Result<bool> {
    if !recovery.signaling_available.load(Ordering::SeqCst) {
        // No socket to ask on. Remember the drop rather than lose it; see `deferred`.
        recovery.deferred.store(true, Ordering::SeqCst);
        return Ok(false);
    }
    if recovery.held() {
        // Policy is waiting out `takeover_rate_limited` on this peer and will ask for the restart
        // itself when the window has passed. Asking now would spend that window. Nothing is
        // counted and nothing is in flight, so the ladder stays where it was.
        recovery.active.store(false, Ordering::SeqCst);
        crate::log_line!(
            "photon-gstreamer: {} restart_ice held while the host's takeover window passes",
            peer.as_str()
        );
        return Ok(false);
    }
    // TEST-ONLY (`test-hold-rebuild`): while the engine's own rebuild is held, this attempt is a
    // `restart_ice` as it would be inside the host's window.
    if recovery.host_ice_lost() && !recovery.defer_rebuild(peer, "host ICE lost") {
        // #64: no `restart_ice` can repair this peer connection now. Send nothing and count
        // nothing; the deadline, due now, makes the next service tick report
        // `RecoveryExhausted`, and policy's next rung is new peer connections.
        recovery.rebuild_due.store(true, Ordering::SeqCst);
        if let Ok(mut deadline) = recovery.deadline.lock() {
            *deadline = Some(Instant::now());
        }
        if let Some(observer) = observer {
            observer.on_conn_event(ConnEvent::IceDrop(peer));
        }
        crate::log_line!(
            "photon-gstreamer: {} ICE failed with no media for {} s; no restart_ice, new peer connections next",
            peer.as_str(),
            recovery.host_ice_lost_after.as_secs(),
        );
        return Ok(false);
    }
    recovery.restore_budget_if_stable();
    // The peer is down again: whatever stretch it stayed up for ends here, so a later completion
    // starts the 30 s over instead of counting time spent inside this outage.
    if let Ok(mut restored_at) = recovery.restored_at.lock() {
        *restored_at = None;
    }
    if recovery.attempts.load(Ordering::SeqCst) as u32 >= recovery.config.ice_restart_attempts {
        // A link that keeps dropping inside the window a recovery's attempts are owed for has
        // spent the budget (#36 follow-up). Send nothing; the deadline, due now, makes the next
        // service tick report `RecoveryExhausted` once, as a ladder that ran out does.
        if let Ok(mut deadline) = recovery.deadline.lock() {
            *deadline = Some(Instant::now());
        }
        crate::log_line!(
            "photon-gstreamer: {} dropped again within {} s of its last recovery; no attempts left",
            peer.as_str(),
            recovery.budget_restored_after.as_secs(),
        );
        return Ok(false);
    }
    let attempt = recovery.attempts.fetch_add(1, Ordering::SeqCst) + 1;
    // One request per socket until the host answers it with an offer (#49, quasar#1774). The
    // attempt is still counted and timed, so the ladder runs out as it would have; it only does
    // not add a request to a socket that has not answered the last one. The driver from the
    // attempt that asked is kept, still waiting for that offer.
    let unanswered = recovery.restart_unanswered.swap(true, Ordering::SeqCst);
    if !unanswered {
        remote_description_set.store(false, Ordering::SeqCst);
        if let Ok(mut pending) = pending_remote_ice.lock() {
            pending.clear();
        }
    }
    if let Some(observer) = observer {
        observer.on_conn_event(ConnEvent::IceDrop(peer));
    }
    // Replace the driver and ask *it* for the restart rather than hand-building the frame
    // (NCR-19/P92-2), for two reasons: the wire shape stays defined in one place, and the
    // replacement starts with no offer outstanding, which is what lets the restart's own offer be
    // accepted.
    //
    // The replacement **continues the offer epoch** rather than restarting it. Only the driver is
    // swapped here — the engine's in-flight claim, its deferred offer, and any `create-answer`
    // promise still resolving all outlive the swap. A driver that began again at 0 would hand the
    // host's post-restart offer the same epoch a pre-restart promise is already carrying, and that
    // stale answer would then be sent against a remote description it was never created for: the
    // exact failure the epoch exists to prevent, reintroduced by the recovery path.
    let restart_actions = match driver.lock() {
        _ if unanswered => Vec::new(),
        Ok(mut driver) => {
            *driver = SignalingDriver::for_pc_continuing(peer, driver.offer_epoch());
            driver.request_restart_ice()
        }
        // A poisoned driver cannot be trusted to sequence anything, but the restart is still worth
        // asking for; fall back to the action the driver would have produced.
        Err(_) => vec![SignalingAction::SendRestartIce { pc: peer }],
    };
    let backoff = recovery.config.ice_restart_backoff * (attempt.saturating_sub(1).min(4) as u32);
    let now = Instant::now();
    if let Ok(mut started) = recovery.started.lock() {
        // Keep the first attempt's origin so `RecoveryMs` reports the whole outage rather than
        // only its last attempt.
        started.get_or_insert(now);
    }
    if let Ok(mut deadline) = recovery.deadline.lock() {
        *deadline = Some(now + backoff + recovery.config.ice_restart_timeout);
    }
    for action in restart_actions {
        match action {
            SignalingAction::SendRestartIce { pc } => {
                send_frame(signal_tx, SignalingFrame::RestartIce { pc: Some(pc) })?;
            }
            other => {
                return Err(anyhow::anyhow!(
                    "unexpected signaling action for an ICE restart: {other:?}"
                ));
            }
        }
    }
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::RecoveryAttempt {
            peer: candidate_peer(peer),
            attempt: attempt as u32,
        });
    }
    crate::log_line!(
        "photon-gstreamer: {} recovery attempt {attempt}/{} timeout_ms={} backoff_ms={}{}",
        peer.as_str(),
        recovery.config.ice_restart_attempts,
        recovery.config.ice_restart_timeout.as_millis(),
        backoff.as_millis(),
        if unanswered {
            "; the last restart_ice is unanswered, so none is sent again on this socket"
        } else {
            ""
        },
    );
    Ok(true)
}

/// Observe the transport's nominated ICE pair directly. GStreamer's aggregate connection and ICE
/// state properties may remain `Connected`/`Completed` throughout a successful restart, so they
/// cannot prove the replacement generation won. The selected-pair-change signal is the precise
/// post-restart evidence used to complete recovery.
pub(super) fn observe_selected_pair_changes(
    pad: &gst::Pad,
    peer: PeerConnectionId,
    recovery: RecoveryState,
    observer: Arc<dyn SessionObserver>,
    telemetry: Option<CandidateTelemetry>,
) -> anyhow::Result<()> {
    let transceiver = pad.property::<gst_webrtc::WebRTCRTPTransceiver>("transceiver");
    let receiver = transceiver
        .receiver()
        .ok_or_else(|| anyhow::anyhow!("{} transceiver has no receiver", peer.as_str()))?;
    let dtls = receiver
        .transport()
        .ok_or_else(|| anyhow::anyhow!("{} receiver has no DTLS transport", peer.as_str()))?;
    let ice = dtls
        .transport()
        .ok_or_else(|| anyhow::anyhow!("{} DTLS transport has no ICE transport", peer.as_str()))?;
    ice.connect_on_selected_candidate_pair_change(move |_| {
        crate::log_line!(
            "photon-gstreamer: {} selected ICE candidate pair changed",
            peer.as_str()
        );
        if recovery.active.load(Ordering::SeqCst) {
            complete_recovery(peer, &observer, telemetry.as_ref(), &recovery);
        }
    });
    Ok(())
}

/// The peer connection reported `Connected` (a `connection-state` notification). Outside a
/// recovery that is the peer's first connect. During one it is the peer coming back: GStreamer
/// notifies only a change, so this is a transition out of `Failed` or `Disconnected`, and so
/// proof that the peer reconnected. Completing the recovery here stops its timeout from counting
/// a reconnected peer as still failing. On GStreamer 1.28 on macOS the selected-pair signal never
/// fired at all, so three attempts ran out and a ten-second network drop ended the session (#34).
/// A restart during which the aggregate state stays `Connected` raises no notification; the
/// selected-pair change still covers it. Returns whether a recovery was completed.
pub(super) fn peer_connected(
    peer: PeerConnectionId,
    observer: &Arc<dyn SessionObserver>,
    telemetry: Option<&CandidateTelemetry>,
    recovery: &RecoveryState,
) -> bool {
    if complete_recovery(peer, observer, telemetry, recovery) {
        return true;
    }
    observer.on_conn_event(ConnEvent::Connected(peer));
    false
}

pub(super) fn complete_recovery(
    peer: PeerConnectionId,
    observer: &Arc<dyn SessionObserver>,
    telemetry: Option<&CandidateTelemetry>,
    recovery: &RecoveryState,
) -> bool {
    if !recovery.active.swap(false, Ordering::SeqCst) {
        return false;
    }
    // A drop the socket outage swallowed has come back on its own: nothing is owed.
    recovery.deferred.store(false, Ordering::SeqCst);
    // A rebuild decided on is re-decided by the next tick if nothing arrives (#64).
    recovery.rebuild_due.store(false, Ordering::SeqCst);
    recovery.clear_exhausted_hold();
    // The path is back. A request the host never answered (absorbed, or ignored) must not keep
    // the next outage from asking at all (#49 review).
    recovery.offer_received();
    if let Ok(mut deadline) = recovery.deadline.lock() {
        *deadline = None;
    }
    // The attempts stay spent until the peer has stayed up (#36 follow-up); see `restored_at`.
    let attempts = recovery.attempts.load(Ordering::SeqCst);
    if let Ok(mut restored_at) = recovery.restored_at.lock() {
        *restored_at = Some(Instant::now());
    }
    let elapsed_ms = recovery
        .started
        .lock()
        .ok()
        .and_then(|mut started| started.take())
        .map(|started| started.elapsed().as_secs_f64() * 1000.0);
    observer.on_conn_event(ConnEvent::IceRestored(peer));
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::Recovered {
            peer: candidate_peer(peer),
        });
        if let Some(elapsed_ms) = elapsed_ms {
            telemetry.metric(
                MetricName::RecoveryMs,
                crate::media_candidate::MeasurementSource::CandidateInternal,
                elapsed_ms,
            );
        }
    }
    crate::log_line!(
        "photon-gstreamer: {} recovery complete attempts={attempts}",
        peer.as_str()
    );
    true
}

/// The socket lifetime is shorter than the two media pipelines' lifetime. Polling this bounded
/// future in the engine select keeps Stop, input and presentation commands live during a dial.
pub(super) type SignalingSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
pub(super) type SocketConnect =
    std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<SignalingSocket>> + Send>>;

pub(super) fn connect_socket(
    url: String,
    trust: crate::media_candidate::TrustPolicy,
) -> SocketConnect {
    Box::pin(async move {
        tokio::time::timeout(Duration::from_secs(10), connect_signaling(&url, trust))
            .await
            .map_err(|_| anyhow::anyhow!("signaling connect timed out"))?
            .map(|(socket, _)| socket)
    })
}

/// Emit one loss event per socket; policy owns fresh coordinates and retry backoff. Only a
/// terminal close ends media here. A missing signaling socket alone says nothing about RTP.
pub(super) fn report_socket_loss(
    video: &PeerPipeline,
    audio: &PeerPipeline,
    observer: &Arc<dyn SessionObserver>,
    telemetry: &Option<CandidateTelemetry>,
    code: u16,
) -> bool {
    let close = video.observe_ws_close(code);
    audio.observe_ws_close(code);
    video.suspend_signaling();
    audio.suspend_signaling();
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::CloseObserved { code });
    }
    observer.on_conn_event(if close == CloseCode::TakenOver {
        ConnEvent::TakenOver
    } else {
        ConnEvent::FullDrop
    });
    matches!(
        close,
        CloseCode::Normal | CloseCode::TakenOver | CloseCode::SessionNotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_gstreamer::tests::{
        negotiable_offer, skip_without_element, trust, FixedClock, SilentObserver,
    };

    fn answer_for(offer_sdp: &str) -> String {
        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property("latency", WEBRTC_LATENCY_MS)
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        webrtc.connect_closure(
            "on-new-transceiver",
            false,
            glib::closure!(
                move |_webrtc: &gst::Element, transceiver: gst_webrtc::WebRTCRTPTransceiver| {
                    configure_receive_transceiver(PeerConnectionId::Video, &transceiver);
                }
            ),
        );
        pipeline.set_state(gst::State::Ready).unwrap();

        let parsed = gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()).unwrap();
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);
        configure_receive_extensions(&webrtc, offer.sdp());

        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);
        let reply = promise
            .get_reply()
            .expect("answer promise replied")
            .to_owned();
        let answer = reply
            .value("answer")
            .unwrap()
            .get::<gst_webrtc::WebRTCSessionDescription>()
            .unwrap();
        let text = answer.sdp().as_text().unwrap();
        pipeline.set_state(gst::State::Null).unwrap();
        text
    }

    #[test]
    fn answer_preserves_offered_h264_profiles_and_hevc() {
        skip_without_element!(
            "answer_preserves_offered_h264_profiles_and_hevc",
            "webrtcbin"
        );
        let baseline =
            include_str!("../../../fixtures/quasar-wire/git-597b704/sdp/video-h264-abr-fec.sdp");
        for profile in ["42e02a", "4d402a", "64002a"] {
            let offer = negotiable_offer(&baseline.replace("42e02a", profile));
            assert!(answer_for(&offer).contains(&format!("profile-level-id={profile}")));
        }
        let offer = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-597b704/sdp/video-h265.sdp"
        ));
        assert!(answer_for(&offer).contains("H265/90000"));
    }

    /// ACC-37: the answers webrtcbin really produces carry the fingerprint the host checks, in
    /// the first m-section of the BUNDLE group. The offers get their DTLS credentials from
    /// `negotiable_offer`; the fingerprint under test is the one webrtcbin generates itself.
    #[test]
    fn real_webrtcbin_answers_for_video_and_audio_carry_a_valid_fingerprint() {
        skip_without_element!(
            "real_webrtcbin_answers_for_video_and_audio_carry_a_valid_fingerprint",
            "webrtcbin"
        );
        for offer in [
            include_str!("../../../fixtures/quasar-wire/git-597b704/sdp/video-h264-basic.sdp"),
            include_str!("../../../fixtures/quasar-wire/git-597b704/sdp/audio-no-mic.sdp"),
        ] {
            let answer = answer_for(&negotiable_offer(offer));
            crate::wire::require_answer_fingerprint(&answer)
                .unwrap_or_else(|error| panic!("{error}\n{answer}"));
        }
    }

    #[test]
    fn a_missing_fingerprint_becomes_a_typed_fatal_reason() {
        let missing = crate::wire::require_answer_fingerprint(
            "v=0\r\na=group:BUNDLE 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\n",
        )
        .unwrap_err();
        let reason = answer_failure(PeerConnectionId::Audio, missing.clone().into());
        assert_eq!(
            reason,
            FatalReason::AnswerFingerprint {
                error: missing,
                message: reason.to_string(),
            }
        );
        assert!(reason.to_string().contains("audio answer rejected"));
        assert!(matches!(
            answer_failure(PeerConnectionId::Video, anyhow::anyhow!("other")),
            FatalReason::Pipeline(_)
        ));
    }

    /// A second offer arriving while the first is still being applied must NOT start a second
    /// exchange on the same peer connection.
    ///
    /// Live on gpu-test, the startup nudge asked the host for a video ICE restart 4 s after attach
    /// whenever no frame had arrived — including while the *initial* answer was still outstanding.
    /// The host re-offered, the re-offer landed inside the `set-remote-description` ->
    /// `create-answer` window, webrtcbin abandoned a promise, and the client never answered the
    /// video offer at all. Four runs stalled in `Signaling` with two inbound video offers and no
    /// answer; the run that received one offer played. `GST_DEBUG` shifted the timing enough to
    /// hide it, which is why this is asserted on the admission logic rather than on a live run.
    #[test]
    fn a_re_offer_arriving_mid_exchange_is_deferred_not_applied_concurrently() {
        let in_flight = AtomicBool::new(false);
        let queued = Mutex::new(None);

        assert_eq!(
            admit_offer(&in_flight, &queued, "first", 1).expect("admission decides"),
            OfferAdmission::ApplyNow
        );
        assert!(in_flight.load(Ordering::SeqCst));

        assert_eq!(
            admit_offer(&in_flight, &queued, "second", 2).expect("admission decides"),
            OfferAdmission::Defer { superseded: false }
        );
        // Latest-wins: an offer superseded before it was ever applied describes a session state
        // that no longer exists.
        assert_eq!(
            admit_offer(&in_flight, &queued, "third", 3).expect("admission decides"),
            OfferAdmission::Defer { superseded: true }
        );

        assert_eq!(
            take_deferred_offer(&in_flight, &queued).expect("the queue drains"),
            Some(("third".to_string(), 3))
        );
        assert!(
            in_flight.load(Ordering::SeqCst),
            "the deferred offer must hold the connection while it is applied"
        );
        assert_eq!(
            take_deferred_offer(&in_flight, &queued).expect("the queue drains"),
            None
        );
        assert!(
            !in_flight.load(Ordering::SeqCst),
            "an idle peer connection must not stay claimed, or every later offer defers forever"
        );
    }

    /// The deferred offer that survives is the newest one **and its epoch travels with it**.
    ///
    /// This is the engine half of the epoch: the driver can only drop a stale answer if the answer
    /// quotes the epoch of the offer it was actually created for, and an offer that waits in the
    /// queue has to carry its own. Pairing the SDP with a number recovered later — from ordering,
    /// or from a count — is what broke: an offer superseded while queued never reaches
    /// `create-answer` at all, so there is no ordering to recover it from.
    #[test]
    fn a_deferred_offer_keeps_its_own_epoch() {
        let in_flight = AtomicBool::new(false);
        let queued = Mutex::new(None);

        assert_eq!(
            admit_offer(&in_flight, &queued, "O1", 1).expect("admission decides"),
            OfferAdmission::ApplyNow
        );
        assert_eq!(
            admit_offer(&in_flight, &queued, "O2", 2).expect("admission decides"),
            OfferAdmission::Defer { superseded: false }
        );
        assert_eq!(
            admit_offer(&in_flight, &queued, "O3", 3).expect("admission decides"),
            OfferAdmission::Defer { superseded: true }
        );

        // O2 never reaches `create-answer`; O3 does, under epoch 3.
        assert_eq!(
            take_deferred_offer(&in_flight, &queued).expect("the queue drains"),
            Some(("O3".to_string(), 3)),
            "the surviving offer must carry the epoch it was admitted under, not O2's"
        );
        assert_eq!(
            take_deferred_offer(&in_flight, &queued).expect("the queue drains"),
            None
        );
        assert!(!in_flight.load(Ordering::SeqCst));
    }

    /// Under concurrent offers, **at most one exchange is ever in flight**. That is the whole
    /// invariant: two overlapping `set-remote-description` / `create-answer` exchanges on one
    /// `webrtcbin` is what left a promise unresolved and the video offer unanswered.
    #[test]
    fn concurrent_offers_never_produce_two_exchanges_at_once() {
        use std::sync::atomic::AtomicUsize;

        let in_flight = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicUsize::new(0));
        let overlaps = Arc::new(AtomicUsize::new(0));

        let mut threads = Vec::new();
        for thread in 0..4 {
            let in_flight = in_flight.clone();
            let queued = queued.clone();
            let active = active.clone();
            let overlaps = overlaps.clone();
            threads.push(std::thread::spawn(move || {
                for round in 0..200 {
                    let sdp = format!("offer-{thread}-{round}");
                    if admit_offer(&in_flight, &queued, &sdp, round as u64 + 1)
                        .expect("admission decides")
                        != OfferAdmission::ApplyNow
                    {
                        continue;
                    }
                    if active.fetch_add(1, Ordering::SeqCst) != 0 {
                        overlaps.fetch_add(1, Ordering::SeqCst);
                    }
                    std::thread::yield_now();
                    active.fetch_sub(1, Ordering::SeqCst);
                    while let Some(_deferred) =
                        take_deferred_offer(&in_flight, &queued).expect("the queue drains")
                    {
                        if active.fetch_add(1, Ordering::SeqCst) != 0 {
                            overlaps.fetch_add(1, Ordering::SeqCst);
                        }
                        std::thread::yield_now();
                        active.fetch_sub(1, Ordering::SeqCst);
                    }
                }
            }));
        }
        for thread in threads {
            thread.join().expect("probe thread finishes");
        }

        assert_eq!(
            overlaps.load(Ordering::SeqCst),
            0,
            "two offer/answer exchanges ran concurrently on one peer connection"
        );
        assert!(
            !in_flight.load(Ordering::SeqCst),
            "the peer connection was left claimed, so every later offer would defer forever"
        );
        assert!(
            queued.lock().expect("queue lock").is_none(),
            "an offer was left queued with nothing running to apply it"
        );
    }

    /// The other half of the fix, driven the way the engine drives it: **re-entrant, from inside
    /// the answer promise's change function**.
    ///
    /// Deferral is only correct if applying the deferred offer afterwards works, and
    /// `OfferApplier::finish` applies it from a GStreamer promise thread while that promise is
    /// still being resolved. A test that instead calls `promise.wait()` from the test thread proves
    /// something the engine never does — the interesting question is whether webrtcbin tolerates a
    /// *new* `set-remote-description` issued from inside the completion of the previous exchange,
    /// and only re-entry asks it.
    ///
    /// Two exchanges are chained: the first offer's answer promise fires the second offer, and the
    /// second's answer completes the test. The assertion is that both answers arrive; the timeout
    /// is what fails if a promise is abandoned, which is the failure mode under test.
    #[test]
    fn a_serialized_re_offer_still_produces_an_answer() {
        skip_without_element!(
            "a_serialized_re_offer_still_produces_an_answer",
            "webrtcbin"
        );
        use std::sync::mpsc;

        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property("latency", WEBRTC_LATENCY_MS)
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        pipeline.set_state(gst::State::Ready).unwrap();

        let offer_sdp = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-597b704/sdp/video-h264-abr-fec.sdp"
        ));
        let (answers_tx, answers_rx) = mpsc::channel::<Result<String, String>>();

        /// One exchange, exactly as `OfferApplier::apply` runs it: remote description, then
        /// `create-answer` from inside that promise, then the local description and — for the first
        /// exchange — the next offer, from inside the answer promise.
        fn exchange(
            webrtc: &gst::Element,
            offer_sdp: &str,
            remaining: usize,
            answers: mpsc::Sender<Result<String, String>>,
        ) {
            let parsed = match gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()) {
                Ok(parsed) => parsed,
                Err(_) => {
                    let _ = answers.send(Err("the fixture offer did not parse".into()));
                    return;
                }
            };
            let offer =
                gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
            let answer_webrtc = webrtc.clone();
            let offer_sdp = offer_sdp.to_owned();
            let remote_promise = gst::Promise::with_change_func(move |reply| {
                if reply.is_err() {
                    let _ = answers.send(Err("set-remote-description was abandoned".into()));
                    return;
                }
                let inner_webrtc = answer_webrtc.clone();
                let emit_webrtc = answer_webrtc.clone();
                let answers = answers.clone();
                let answer_promise = gst::Promise::with_change_func(move |reply| {
                    let Ok(Some(reply)) = reply else {
                        let _ = answers.send(Err("create-answer was abandoned".into()));
                        return;
                    };
                    let Some(answer) = reply
                        .value("answer")
                        .ok()
                        .and_then(|value| value.get::<gst_webrtc::WebRTCSessionDescription>().ok())
                    else {
                        let _ = answers.send(Err("the answer promise carried no answer".into()));
                        return;
                    };
                    let text = answer
                        .sdp()
                        .as_text()
                        .unwrap_or_else(|_| "<unserializable>".into());
                    inner_webrtc.emit_by_name::<()>(
                        "set-local-description",
                        &[&answer, &None::<gst::Promise>],
                    );
                    let _ = answers.send(Ok(text));
                    // Re-entry: the next offer starts from inside this promise's change function,
                    // which is precisely where `OfferApplier::finish` starts it.
                    if remaining > 0 {
                        exchange(&inner_webrtc, &offer_sdp, remaining - 1, answers);
                    }
                });
                emit_webrtc.emit_by_name::<()>(
                    "create-answer",
                    &[&None::<gst::Structure>, &answer_promise],
                );
            });
            webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &remote_promise]);
        }

        exchange(&webrtc, &offer_sdp, 1, answers_tx);

        for exchange_index in 0..2 {
            let answer = answers_rx
                .recv_timeout(crate::timing::Duration::from_secs(10))
                .unwrap_or_else(|_| {
                    panic!(
                        "exchange {exchange_index}: no answer within 10s — a promise was abandoned"
                    )
                });
            let text = answer.unwrap_or_else(|error| panic!("exchange {exchange_index}: {error}"));
            assert!(
                text.contains("m=video"),
                "exchange {exchange_index}: the answer has no video m-line:\n{text}"
            );
        }
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// A peer connection that has received **no offer at all** must still get the nudge.
    ///
    /// `answer_sent` is false before any offer arrives as well as during an exchange, so a gate
    /// written as "stand down unless the answer went out" stands down forever on a session the host
    /// never offered for — both timers re-arm indefinitely and the session hangs with no terminal
    /// error, which is worse than the stall the gate exists to prevent. The nudge is the very thing
    /// that asks the host to offer.
    #[test]
    fn a_never_offered_peer_still_gets_its_restart_nudge() {
        assert!(
            may_request_restart(false, false, 0),
            "no offer has arrived: there is nothing to disturb and the nudge is what asks for one"
        );
        assert!(
            !may_request_restart(true, false, 0),
            "an offer is being answered: asking now makes the host re-offer into it"
        );
        assert!(
            may_request_restart(true, true, 0),
            "the exchange is complete; a stalled ICE path is what is left to restart"
        );
    }

    /// Standing down is bounded. An answer that never arrives must not defer forever: the recovery
    /// ladder's terminal state is the only thing that ends a session that will not start, and the
    /// ladder is only reached by spending an attempt.
    #[test]
    fn waiting_for_an_answer_does_not_defer_forever() {
        for deferrals in 0..MAX_ANSWER_WAIT_DEFERRALS {
            assert!(
                !may_request_restart(true, false, deferrals),
                "deferral {deferrals} is within budget and should still stand down"
            );
        }
        assert!(
            may_request_restart(true, false, MAX_ANSWER_WAIT_DEFERRALS),
            "past the budget the answer is not merely slow; let the ladder reach its terminal state"
        );
    }

    /// MED-05: the answer this client sends must keep the sender's loss-recovery negotiation
    /// alive. Quasar offers NACK-driven RTX (`rtx-time=125`) and ULPFEC/RED; an answer that drops
    /// `a=rtcp-fb:… nack` or the RED/ULPFEC payload types makes both mechanisms dead weight, and
    /// the client then never emits the NACKs the sender's RTX exists to answer.
    #[test]
    fn the_answer_keeps_the_senders_nack_and_ulpfec_negotiation() {
        skip_without_element!(
            "the_answer_keeps_the_senders_nack_and_ulpfec_negotiation",
            "webrtcbin",
        );
        let offer = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-597b704/sdp/video-h264-abr-fec.sdp"
        ));
        let answer = answer_for(&offer);
        let lowered = answer.to_ascii_lowercase();

        assert!(
            lowered.contains("a=rtcp-fb:96 transport-cc"),
            "answer dropped transport-cc: {answer}"
        );
        assert!(
            lowered.contains(
                "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"
            ),
            "answer dropped TWCC extension: {answer}"
        );
        assert!(
            lowered.contains("http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time"),
            "answer dropped capture-time extension: {answer}"
        );

        assert!(
            lowered.contains("a=rtcp-fb:96 nack"),
            "the answer dropped NACK feedback, so the sender's RTX is unreachable:\n{answer}"
        );
        assert!(
            lowered.contains("red/90000"),
            "the answer dropped the RED payload type:\n{answer}"
        );
        assert!(
            lowered.contains("ulpfec/90000"),
            "the answer dropped the ULPFEC payload type:\n{answer}"
        );
        assert!(
            lowered.contains("rtx/90000"),
            "the answer dropped the RTX payload type:\n{answer}"
        );
    }

    /// Build one real audio `PeerPipeline` plus the channels and telemetry to observe it.
    #[allow(clippy::type_complexity)]
    fn recovery_fixture_for(
        peer: PeerConnectionId,
        config: crate::media_candidate::CandidateConfig,
    ) -> (
        PeerPipeline,
        mpsc::UnboundedReceiver<OutgoingSignal>,
        Arc<Mutex<CandidateOutput>>,
    ) {
        initialize_gstreamer().unwrap();
        let (signal_tx, signal_rx) = mpsc::unbounded_channel();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let output = Arc::new(Mutex::new(CandidateOutput::default()));
        let telemetry = CandidateTelemetry {
            output: output.clone(),
            runtime: CandidateRuntime {
                surface: crate::media_candidate::NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: config.clone(),
            },
            observed: Arc::new(ObservedTotals::default()),
            discarded: Arc::new(AtomicU64::new(0)),
            retired: Arc::new(AtomicBool::new(false)),
            replaced: Arc::new(AtomicBool::new(false)),
            displaced: Arc::new(AtomicBool::new(false)),
        };
        let pipeline = match peer {
            PeerConnectionId::Video => PeerPipeline::base(
                PeerConnectionId::Video,
                signal_tx,
                fatal_tx,
                Arc::new(SilentObserver),
                Some(telemetry),
                config,
                &SessionTerms::default(),
            )
            .unwrap(),
            PeerConnectionId::Audio => PeerPipeline::audio(
                signal_tx,
                fatal_tx,
                Arc::new(SilentObserver),
                Some(telemetry),
                config,
                &SessionTerms::default(),
            )
            .unwrap(),
        };
        (pipeline, signal_rx, output)
    }

    fn recovery_fixture(
        config: crate::media_candidate::CandidateConfig,
    ) -> (
        PeerPipeline,
        mpsc::UnboundedReceiver<OutgoingSignal>,
        Arc<Mutex<CandidateOutput>>,
    ) {
        recovery_fixture_for(PeerConnectionId::Video, config)
    }

    /// #61: a restart answer is followed by every candidate the peer gathered, as `ice` frames
    /// on the peer's own `pc`.
    #[test]
    fn a_restart_answer_sends_the_gathered_candidates_again() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cache = Mutex::new(
            ["candidate:1 1 UDP 2122260223 192.0.2.10 50000 typ host", "candidate:2 1 UDP 1686052607 198.51.100.7 50000 typ srflx raddr 192.0.2.10 rport 50000"]
                .iter()
                .map(|line| IceCandidate {
                    candidate: (*line).to_owned(),
                    sdp_mid: Some("video0".to_owned()),
                    sdp_mline_index: Some(0),
                })
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            resend_local_candidates(PeerConnectionId::Video, &tx, &cache).unwrap(),
            2
        );
        let mut sent = Vec::new();
        while let Ok(OutgoingSignal {
            message: Message::Text(text),
            ..
        }) = rx.try_recv()
        {
            match serde_json::from_str::<SignalingFrame>(&text).unwrap() {
                SignalingFrame::Ice { candidate, pc } => {
                    assert_eq!(pc, outbound_peer(PeerConnectionId::Video));
                    sent.push(candidate.candidate);
                }
                other => panic!("unexpected frame {other:?}"),
            }
        }
        assert_eq!(sent.len(), 2);
        assert!(sent[0].contains("typ host") && sent[1].contains("typ srflx"));
        assert_eq!(
            resend_local_candidates(PeerConnectionId::Video, &tx, &Mutex::new(Vec::new())).unwrap(),
            0,
            "nothing gathered, nothing sent"
        );
    }

    fn restart_frames(rx: &mut mpsc::UnboundedReceiver<OutgoingSignal>) -> usize {
        let mut count = 0;
        while let Ok(OutgoingSignal {
            message: Message::Text(text),
            ..
        }) = rx.try_recv()
        {
            if matches!(
                serde_json::from_str::<SignalingFrame>(&text),
                Ok(SignalingFrame::RestartIce { .. })
            ) {
                count += 1;
            }
        }
        count
    }

    /// ACC-40: while policy waits out `takeover_rate_limited`, the engine's own nudges (first
    /// frame, startup, ICE drop) send nothing and spend nothing; each one would be another answer
    /// against the host's 6-in-60 s bound. Policy's own request ends the hold.
    #[test]
    fn a_held_peer_sends_no_restart_until_policy_asks() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (pipeline, mut signal_rx, _output) = recovery_fixture(config);

        pipeline.hold_restarts(Duration::from_secs(60));
        for _ in 0..3 {
            assert!(!pipeline.request_restart_ice().unwrap(), "held");
        }
        // The ICE-drop path arms an attempt directly; it is held as well.
        pipeline.recovery.active.store(true, Ordering::SeqCst);
        pipeline.escalate_recovery().unwrap();
        assert_eq!(
            restart_frames(&mut signal_rx),
            0,
            "nothing reaches the host"
        );
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 0);
        assert!(
            !pipeline.recovery.active.load(Ordering::SeqCst),
            "a held attempt is not left in flight"
        );

        pipeline.release_restart_hold();
        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 1);
    }

    /// Review item 7: a restart request that is *not* issued — because one is already in flight —
    /// must not consume an attempt. Otherwise a first-frame timer firing during an ICE outage
    /// spends the whole budget without a single restart reaching the host, and the session dies
    /// at attempt 3 having asked for one.
    #[test]
    fn a_restart_already_in_flight_costs_no_attempt() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (pipeline, mut signal_rx, _output) = recovery_fixture(config);

        assert!(
            pipeline.request_restart_ice().unwrap(),
            "first request wins"
        );
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 1);

        for _ in 0..5 {
            assert!(
                !pipeline.request_restart_ice().unwrap(),
                "a restart is already in flight"
            );
        }
        assert_eq!(restart_frames(&mut signal_rx), 0, "no duplicate restarts");
        assert_eq!(
            pipeline.recovery.attempts.load(Ordering::SeqCst),
            1,
            "waiting on an in-flight restart must not spend the budget"
        );
    }

    /// P06-013 (#292 re-review): an ICE drop while signaling is being replaced cannot send its
    /// `restart_ice`, and before this it was simply lost: the policy, which never heard of it,
    /// re-attached in place, and the peer stayed frozen. The drop is remembered and owed on the
    /// next socket; so is a restart that was in flight when the socket went.
    #[test]
    fn an_ice_drop_while_signaling_is_down_is_owed_on_the_next_socket() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (pipeline, mut signal_rx, _output) = recovery_fixture(config);

        pipeline.suspend_signaling();
        // What the peer-connection-state handler does on `Disconnected`/`Failed`.
        if !pipeline.recovery.active.swap(true, Ordering::SeqCst) {
            arm_recovery_attempt(
                pipeline.peer,
                &pipeline.recovery,
                &pipeline.signal_tx,
                &pipeline.driver,
                &pipeline.remote_description_set,
                &pipeline.pending_remote_ice,
                None,
                None,
            )
            .unwrap();
        }
        assert_eq!(restart_frames(&mut signal_rx), 0, "no socket to ask on");
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 0);

        pipeline.resume_signaling();
        assert!(pipeline.take_deferred_recovery(), "the drop is owed");
        assert!(!pipeline.take_deferred_recovery(), "and owed once");
        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(
            restart_frames(&mut signal_rx),
            1,
            "asked for on the new socket"
        );

        // A restart in flight when the socket goes is owed again too.
        pipeline.suspend_signaling();
        pipeline.resume_signaling();
        assert!(pipeline.take_deferred_recovery());
    }

    /// Review item 8: the candidate's job ends at the edge of its configured budget. It reports
    /// each attempt and then `RecoveryExhausted`, and stops — re-minting a token and reattaching
    /// is the policy layer's decision, not the engine's.
    #[test]
    fn recovery_reports_each_attempt_and_stops_at_the_configured_budget() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 2,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);

        assert!(pipeline.request_restart_ice().unwrap());
        // The first attempt's deadline has passed, so servicing escalates to the second.
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let terminal = pipeline.service().unwrap_err();

        // The second attempt is counted, but its request would only queue behind the first,
        // which the host never answered (#49): one request on this socket.
        assert_eq!(
            restart_frames(&mut signal_rx),
            1,
            "one unanswered request per socket"
        );
        assert!(
            terminal.to_string().contains("2 attempts"),
            "the terminal error must say how much was spent: {terminal}"
        );
        assert!(
            terminal
                .downcast_ref::<super::super::pipeline::RecoveryExhaustedStop>()
                .is_some(),
            "the engine's stop is told apart from a pipeline failure (#49): {terminal:?}"
        );
        let events = std::mem::take(&mut output.lock().unwrap().events);
        let attempts: Vec<u32> = events
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::RecoveryAttempt { attempt, .. } => Some(*attempt),
                _ => None,
            })
            .collect();
        assert_eq!(attempts, vec![1, 2]);
        assert!(
            events.iter().any(|event| matches!(
                event,
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts: 2
                }
            )),
            "policy needs an explicit exhaustion signal: {events:?}"
        );
    }

    #[test]
    fn audio_recovery_exhaustion_is_nonfatal_and_does_not_stop_engine() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 2,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, _signal_rx, output) = recovery_fixture_for(PeerConnectionId::Audio, config);

        assert!(pipeline.request_restart_ice().unwrap());
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        std::thread::sleep(Duration::from_millis(5));
        // Exhausting audio's recovery budget must NOT return RecoveryExhaustedStop (which would
        // tear down healthy video).
        pipeline
            .service()
            .expect("audio recovery exhaustion must be non-fatal");
        // Subsequent service ticks must stay quiet and not re-emit exhaustion.
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();

        let events = std::mem::take(&mut output.lock().unwrap().events);
        let exhausted: Vec<u32> = events
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Audio,
                    attempts,
                } => Some(*attempts),
                _ => None,
            })
            .collect();
        assert_eq!(
            exhausted,
            vec![2],
            "audio exhaustion emitted once: {events:?}"
        );
    }

    #[test]
    fn suppressed_restart_keeps_remote_description_and_pending_candidates() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, _output) = recovery_fixture(config);

        // Simulate an already-unanswered restart on this socket, with a remote description
        // already applied and a pending candidate queued.
        pipeline
            .recovery
            .restart_unanswered
            .store(true, Ordering::SeqCst);
        pipeline
            .remote_description_set
            .store(true, Ordering::SeqCst);
        pipeline
            .pending_remote_ice
            .lock()
            .unwrap()
            .push(IceCandidate {
                candidate: "candidate:1 1 UDP 2122252543 192.0.2.1 50000 typ host".into(),
                sdp_mid: Some("0".into()),
                sdp_mline_index: Some(0),
            });

        assert!(arm_recovery_attempt(
            pipeline.peer,
            &pipeline.recovery,
            &pipeline.signal_tx,
            &pipeline.driver,
            &pipeline.remote_description_set,
            &pipeline.pending_remote_ice,
            None,
            None,
        )
        .unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 0, "restart was suppressed");
        assert!(
            pipeline.remote_description_set.load(Ordering::SeqCst),
            "suppressed restart must not clear remote_description_set"
        );
        assert_eq!(
            pipeline.pending_remote_ice.lock().unwrap().len(),
            1,
            "suppressed restart must not discard pending remote ICE candidates"
        );

        // Once the previous restart is answered, sending a new restart DOES reset both.
        pipeline.recovery.offer_received();
        assert!(arm_recovery_attempt(
            pipeline.peer,
            &pipeline.recovery,
            &pipeline.signal_tx,
            &pipeline.driver,
            &pipeline.remote_description_set,
            &pipeline.pending_remote_ice,
            None,
            None,
        )
        .unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 1, "restart was sent");
        assert!(
            !pipeline.remote_description_set.load(Ordering::SeqCst),
            "sent restart resets remote_description_set"
        );
        assert!(
            pipeline.pending_remote_ice.lock().unwrap().is_empty(),
            "sent restart clears stale pending candidates"
        );
    }

    /// What the peer-connection-state handler does on `Failed` (#64), then on any drop.
    fn report_failed(pipeline: &PeerPipeline) -> bool {
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        if pipeline.recovery.active.swap(true, Ordering::SeqCst) {
            return false;
        }
        arm_recovery_attempt(
            pipeline.peer,
            &pipeline.recovery,
            &pipeline.signal_tx,
            &pipeline.driver,
            &pipeline.remote_description_set,
            &pipeline.pending_remote_ice,
            None,
            None,
        )
        .unwrap()
    }

    fn exhaustions(output: &Arc<Mutex<CandidateOutput>>) -> Vec<u32> {
        std::mem::take(&mut output.lock().unwrap().events)
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::RecoveryExhausted { attempts, .. } => Some(*attempts),
                _ => None,
            })
            .collect()
    }

    /// #64 (accreleus/quasar#1775): a peer connection that reports `Failed` after its media has
    /// been silent for longer than the host's ICE outlives an outage sends no `restart_ice` (the
    /// host cannot restart ICE) and reports `RecoveryExhausted` at the next service, with its
    /// whole budget unspent, so policy rebuilds the peer connections at once.
    #[test]
    fn failed_after_the_hosts_window_goes_straight_to_new_peer_connections() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (mut pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.recovery.media_heard();

        assert!(!report_failed(&pipeline), "no attempt is issued");
        assert_eq!(restart_frames(&mut signal_rx), 0, "no restart_ice is sent");
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 0);

        let terminal = pipeline.service().unwrap_err();
        assert!(
            terminal
                .downcast_ref::<super::super::pipeline::RecoveryExhaustedStop>()
                .is_some(),
            "a stop policy answers with new peer connections, not a failure: {terminal:?}"
        );
        assert_eq!(exhaustions(&output), vec![0]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// #64, the other branch: libnice reports `Failed` for short drops too and repairs them, and
    /// the host's ICE is still alive then. A `Failed` with media heard recently keeps the
    /// `restart_ice` ladder, its budget and its one-unanswered-request rule.
    #[test]
    fn failed_inside_the_hosts_window_keeps_the_restart_ice_ladder() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 2,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.media_heard();

        assert!(report_failed(&pipeline), "the first rung is a restart_ice");
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert!(!pipeline.end_recovery_if_host_ice_lost());
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        assert_eq!(
            restart_frames(&mut signal_rx),
            0,
            "the second attempt rides on the unanswered first"
        );
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap_err();
        assert_eq!(
            exhaustions(&output),
            vec![2],
            "the budget is spent as before"
        );
    }

    /// #64: a `Disconnected` (no `Failed`) after a long silence is transient loss: the ladder.
    #[test]
    fn a_long_silence_without_failed_keeps_the_restart_ice_ladder() {
        let (mut pipeline, mut signal_rx, _output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.recovery.media_heard();

        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert!(!pipeline.end_recovery_if_host_ice_lost());
    }

    /// #64: media heard after a `Failed` (libnice reported it late, after the path came back)
    /// clears it, and a `Failed` on a peer that never played leaves it to the first-frame
    /// watchdogs.
    #[test]
    fn media_after_failed_or_none_at_all_does_not_rebuild() {
        let (mut pipeline, _signal_rx, _output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;

        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(!pipeline.recovery.host_ice_lost(), "never played");

        pipeline.recovery.media_heard();
        assert!(!pipeline.recovery.host_ice_lost(), "media since the Failed");
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(pipeline.recovery.host_ice_lost());
    }

    /// #64: the outage can outlast the host's window after the ladder has started, or after
    /// libnice's `Connected` completed an attempt with nothing arriving. The engine's tick ends
    /// the recovery then, whatever attempts remain; not while signaling is being replaced or a
    /// `takeover_rate_limited` window is held.
    #[test]
    fn the_tick_ends_a_recovery_once_the_hosts_window_has_passed() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 5,
            ..Default::default()
        };
        let (mut pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.media_heard();
        assert!(report_failed(&pipeline));
        assert_eq!(restart_frames(&mut signal_rx), 1);
        // libnice's `Connected` completes the attempt, but nothing arrives.
        assert!(complete_recovery(
            pipeline.peer,
            &(Arc::new(SilentObserver) as Arc<dyn SessionObserver>),
            None,
            &pipeline.recovery,
        ));
        pipeline.service().unwrap();

        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.hold_restarts(Duration::from_secs(60));
        assert!(!pipeline.end_recovery_if_host_ice_lost(), "held");
        pipeline.release_restart_hold();
        pipeline.suspend_signaling();
        assert!(!pipeline.end_recovery_if_host_ice_lost(), "no socket");
        pipeline.resume_signaling();

        assert!(pipeline.end_recovery_if_host_ice_lost());
        assert!(
            !pipeline.end_recovery_if_host_ice_lost(),
            "decided once, logged once"
        );
        pipeline.service().unwrap_err();
        // `resume_signaling` returned the attempt; none was spent after it.
        assert_eq!(exhaustions(&output), vec![0]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// TEST-ONLY hold, default build: without the `test-hold-rebuild` feature the variable is
    /// never read, and a peer started the way the engine starts one rebuilds as it always has.
    #[cfg(not(feature = "test-hold-rebuild"))]
    #[test]
    fn without_the_feature_the_rebuild_hold_variable_changes_nothing() {
        std::env::set_var("PHOTON_TEST_HOLD_CLIENT_REBUILD_S", "600");
        assert_eq!(rebuild_hold_from_env(), None);
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (mut pipeline, mut signal_rx, output) = recovery_fixture(config);
        // As the engine does at start.
        pipeline
            .recovery
            .hold_rebuilds_for(Duration::from_secs(600));
        assert!(!pipeline.recovery.rebuild_held());
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.recovery.media_heard();
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(pipeline.end_recovery_if_host_ice_lost());
        pipeline.service().unwrap_err();
        assert_eq!(exhaustions(&output), vec![0]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
        std::env::remove_var("PHOTON_TEST_HOLD_CLIENT_REBUILD_S");
    }

    /// TEST-ONLY hold: the variable's value is whole seconds above zero.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn the_rebuild_hold_is_whole_seconds_above_zero() {
        assert_eq!(
            parse_rebuild_hold(Some(" 40 ")),
            Some(Duration::from_secs(40))
        );
        assert_eq!(parse_rebuild_hold(Some("0")), None);
        assert_eq!(parse_rebuild_hold(Some("forty")), None);
        assert_eq!(parse_rebuild_hold(None), None);
    }

    /// TEST-ONLY hold: the host's ICE counts as lost inside the hold, and the engine sends
    /// `restart_ice` as it would inside the host's window, reporting no `RecoveryExhausted`.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn host_ice_lost_inside_the_hold_keeps_restart_ice_and_no_rebuild() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (mut pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(Duration::from_secs(60));
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.recovery.media_heard();
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(pipeline.recovery.host_ice_lost());
        assert!(pipeline.recovery.rebuild_held());

        assert!(!pipeline.end_recovery_if_host_ice_lost(), "deferred");
        assert!(report_failed(&pipeline), "a restart_ice attempt is issued");
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert!(!pipeline.end_recovery_if_host_ice_lost(), "still deferred");
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty());
        assert!(!pipeline.recovery.rebuild_due.load(Ordering::SeqCst));
    }

    /// TEST-ONLY hold: past the hold, the normal host-ICE-lost rule rebuilds.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn after_the_hold_the_engine_rebuilds() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(Duration::from_secs(40));
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        heard_ago(&pipeline, Duration::from_secs(30));
        assert!(pipeline.recovery.host_ice_lost());
        assert!(!pipeline.end_recovery_if_host_ice_lost(), "30 s in: held");

        heard_ago(&pipeline, Duration::from_secs(41));
        assert!(!pipeline.recovery.rebuild_held());
        assert!(pipeline.end_recovery_if_host_ice_lost(), "41 s in: rebuilt");
        let terminal = pipeline.service().unwrap_err();
        assert!(terminal
            .downcast_ref::<super::super::pipeline::RecoveryExhaustedStop>()
            .is_some());
        assert_eq!(exhaustions(&output), vec![0]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// TEST-ONLY hold: media heard inside the hold ends the recovery as it always would, with
    /// no rebuild.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn media_inside_the_hold_recovers_without_a_rebuild() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(Duration::from_secs(60));
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        heard_ago(&pipeline, Duration::from_secs(30));
        assert!(report_failed(&pipeline));
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert!(!pipeline.end_recovery_if_host_ice_lost());

        pipeline.recovery.media_heard();
        assert!(complete_recovery(
            pipeline.peer,
            &(Arc::new(SilentObserver) as Arc<dyn SessionObserver>),
            None,
            &pipeline.recovery,
        ));
        assert!(!pipeline.recovery.host_ice_lost());
        assert!(!pipeline.end_recovery_if_host_ice_lost());
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty());
        assert!(!pipeline.recovery.rebuild_deferred.load(Ordering::SeqCst));
    }

    /// TEST-ONLY hold: a ladder that runs out inside the hold waits for the hold's end, then
    /// reports `RecoveryExhausted` as it always would.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn a_ladder_spent_inside_the_hold_escalates_when_it_ends() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 1,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(Duration::from_secs(60));
        pipeline.recovery.media_heard();
        assert!(report_failed(&pipeline));
        assert_eq!(restart_frames(&mut signal_rx), 1);
        std::thread::sleep(Duration::from_millis(5));

        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty(), "deferred");
        assert!(
            pipeline.recovery.active.load(Ordering::SeqCst),
            "still in flight"
        );
        let due = pipeline
            .recovery
            .deadline
            .lock()
            .unwrap()
            .expect("due at the hold's end");
        assert!(due > Instant::now() + Duration::from_secs(50));
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty(), "not due yet");

        // The hold ends: the escalation the ladder owed happens.
        heard_ago(&pipeline, Duration::from_secs(61));
        *pipeline.recovery.exhausted_hold_until.lock().unwrap() = Some(Instant::now());
        *pipeline.recovery.deadline.lock().unwrap() = Some(Instant::now());
        let terminal = pipeline.service().unwrap_err();
        assert!(terminal
            .downcast_ref::<super::super::pipeline::RecoveryExhaustedStop>()
            .is_some());
        assert_eq!(exhaustions(&output), vec![1]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// TEST-ONLY hold: the audio peer is never held (the engine sets the hold on video only),
    /// and an audio ladder is spent as before.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn the_audio_peer_is_never_held() {
        let (pipeline, _signal_rx, _output) = recovery_fixture_for(
            PeerConnectionId::Audio,
            crate::media_candidate::CandidateConfig::default(),
        );
        pipeline.recovery.media_heard();
        assert_eq!(*pipeline.recovery.rebuild_hold.lock().unwrap(), None);
        assert!(!pipeline.recovery.rebuild_held());
    }

    /// TEST-ONLY hold, review of #123: the engine sets the hold after the peer pipeline is built,
    /// so the `connection-state` handler holds a clone of the recovery state taken before it.
    /// A `Failed` reported through that clone 30 s into an outage must still see the hold: a
    /// `restart_ice` goes out and no rebuild is latched.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn the_connection_state_handler_sees_a_hold_set_after_start() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 3,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        // What `PeerPipeline::base` captures for its `connection-state` handler.
        let handler_recovery = pipeline.recovery.clone();
        // As the engine does after building the peer pipelines.
        pipeline.recovery.hold_rebuilds_for(Duration::from_secs(60));
        heard_ago(&pipeline, Duration::from_secs(30));

        // The handler's `Failed` branch.
        handler_recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(!handler_recovery.active.swap(true, Ordering::SeqCst));
        let issued = arm_recovery_attempt(
            pipeline.peer,
            &handler_recovery,
            &pipeline.signal_tx,
            &pipeline.driver,
            &pipeline.remote_description_set,
            &pipeline.pending_remote_ice,
            None,
            None,
        )
        .unwrap();
        assert!(issued, "a restart_ice attempt inside the hold");
        assert_eq!(restart_frames(&mut signal_rx), 1);
        assert!(!pipeline.recovery.rebuild_due.load(Ordering::SeqCst));
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty());
    }

    /// TEST-ONLY hold, review of #123: once a spent ladder's exhaustion is deferred, media heard
    /// (pongs, or RTP that never decodes) neither ends nor extends the hold. The rebuild comes
    /// no later than the hold's length after the first deferral.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn media_after_a_spent_ladder_does_not_extend_the_hold() {
        let hold = Duration::from_millis(300);
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 1,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(hold);
        pipeline.recovery.media_heard();
        assert!(report_failed(&pipeline));
        assert_eq!(restart_frames(&mut signal_rx), 1);
        std::thread::sleep(Duration::from_millis(5));
        let deferred_at = Instant::now();
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty(), "deferred");

        let mut exhausted_at = None;
        while deferred_at.elapsed() < hold * 3 {
            // Pongs keep coming; the video never decodes, so the recovery stays incomplete.
            pipeline.recovery.media_heard();
            assert!(
                pipeline.recovery.rebuild_deferred.load(Ordering::SeqCst),
                "media does not end a spent ladder's hold"
            );
            if pipeline.service().is_err() {
                exhausted_at = Some(deferred_at.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let exhausted_at = exhausted_at.expect("the rebuild was put off for good");
        // Bounds are loose on purpose: the hold may be pinned from the media heard just before
        // the 5 ms sleep, and a loaded scheduler can oversleep either sleep. What matters is that
        // continued media did not stretch it towards `hold * 3`.
        assert!(exhausted_at >= hold - Duration::from_millis(100));
        assert!(exhausted_at < hold * 2);
        assert_eq!(exhaustions(&output), vec![1]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// TEST-ONLY hold, review of #123: a deferred exhaustion that comes due inside a
    /// `takeover_rate_limited` window takes no decision of its own, as the engine's other
    /// rebuild paths do not while held; policy's retry after the window reports it.
    #[cfg(feature = "test-hold-rebuild")]
    #[test]
    fn a_deferred_exhaustion_waits_out_a_takeover_window() {
        let hold = Duration::from_millis(200);
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 1,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.hold_rebuilds_for(hold);
        pipeline.recovery.media_heard();
        assert!(report_failed(&pipeline));
        assert_eq!(restart_frames(&mut signal_rx), 1);
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty(), "deferred");

        // `takeover_rate_limited` arrives; the hold then runs out inside the window.
        pipeline.hold_restarts(Duration::from_secs(60));
        std::thread::sleep(hold + Duration::from_millis(20));
        pipeline.service().unwrap();
        assert!(
            exhaustions(&output).is_empty(),
            "no rebuild inside the window"
        );
        assert!(!pipeline.recovery.active.load(Ordering::SeqCst));
        pipeline.service().unwrap();
        assert!(exhaustions(&output).is_empty());

        // Policy's retry after the window: the ladder is spent, so the exhaustion is reported.
        pipeline.release_restart_hold();
        assert!(!pipeline.request_restart_ice().unwrap());
        let terminal = pipeline.service().unwrap_err();
        assert!(terminal
            .downcast_ref::<super::super::pipeline::RecoveryExhaustedStop>()
            .is_some());
        assert_eq!(exhaustions(&output), vec![1]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    fn heard_ago(pipeline: &PeerPipeline, ago: Duration) {
        *pipeline.recovery.media_heard_at.lock().unwrap() =
            Some(Instant::now().checked_sub(ago).expect("uptime"));
    }

    /// #64: the cut-off is the outage's length against [`HOST_ICE_LOST_AFTER`], 25 s.
    #[test]
    fn the_hosts_window_is_twenty_five_seconds_of_silence() {
        let (pipeline, _signal_rx, _output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        assert_eq!(pipeline.recovery.host_ice_lost_after, HOST_ICE_LOST_AFTER);
        assert_eq!(HOST_ICE_LOST_AFTER, Duration::from_secs(25));
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        heard_ago(&pipeline, Duration::from_secs(24));
        assert!(!pipeline.recovery.host_ice_lost(), "inside the window");
        heard_ago(&pipeline, Duration::from_secs(26));
        assert!(pipeline.recovery.host_ice_lost(), "past it");
    }

    /// #64 review: a static screen sends no RTP, but its input pongs are media heard on the video
    /// peer connection. After `Failed` then libnice's `Connected` on such a screen, the pongs
    /// clear the `Failed` and nothing is rebuilt.
    #[test]
    fn pongs_on_a_static_screen_are_media_heard() {
        let (mut pipeline, _signal_rx, _output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        pipeline.recovery.host_ice_lost_after = Duration::from_secs(1);
        let mut heard = MediaHeard::default();
        assert!(heard.observe(Some(500), 10, &pipeline.recovery));
        heard_ago(&pipeline, Duration::from_secs(30));
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);

        // RTP still, a pong arrived: heard. The reading is also what the engine reports to
        // policy (`MetricName::VideoPeerHeard`), so a static screen keeps being reported.
        assert!(heard.observe(Some(500), 11, &pipeline.recovery));
        assert!(!pipeline.recovery.ice_failed.load(Ordering::SeqCst));
        assert!(!pipeline.end_recovery_if_host_ice_lost());

        // Neither moves: not heard, and nothing reported.
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        heard_ago(&pipeline, Duration::from_secs(30));
        assert!(!heard.observe(Some(500), 11, &pipeline.recovery));
        assert!(pipeline.recovery.host_ice_lost());
        // RTP alone moving is heard too.
        assert!(heard.observe(Some(501), 11, &pipeline.recovery));
        assert!(heard.reportable(), "pongs were seen");
        assert!(
            heard.may_end_recovery(&pipeline.recovery),
            "pongs were seen"
        );
    }

    /// #64 review: with no pong ever seen and no recovery in flight, silence proves nothing (the
    /// silence watch needs the same proof), so the tick does not end anything.
    #[test]
    fn no_pongs_and_no_recovery_in_flight_ends_nothing() {
        let (pipeline, _signal_rx, _output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        let mut heard = MediaHeard::default();
        assert!(heard.observe(Some(500), 0, &pipeline.recovery), "RTP moved");
        assert!(!heard.may_end_recovery(&pipeline.recovery));
        // Nor is it reported to policy as the peer heard: with no pong ever seen, a static
        // screen on this host would go silent and arm a stall clock over a healthy picture.
        assert!(!heard.reportable());
        pipeline.recovery.active.store(true, Ordering::SeqCst);
        assert!(heard.may_end_recovery(&pipeline.recovery));
    }

    /// #213 review: what the engine reports to policy as the video peer heard. Nothing before
    /// the input channel has answered once, however much RTP moves; then one sample for every
    /// tick on which RTP or a pong moved, and none for a tick on which neither did.
    #[test]
    fn the_video_peer_is_reported_heard_only_once_a_pong_was_seen_and_only_when_heard() {
        let (pipeline, _signal_rx, output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        let telemetry = CandidateTelemetry {
            output: output.clone(),
            runtime: CandidateRuntime {
                surface: crate::media_candidate::NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: crate::media_candidate::CandidateConfig::default(),
            },
            observed: Arc::new(ObservedTotals::default()),
            discarded: Arc::new(AtomicU64::new(0)),
            retired: Arc::new(AtomicBool::new(false)),
            replaced: Arc::new(AtomicBool::new(false)),
            displaced: Arc::new(AtomicBool::new(false)),
        };
        let reported = || {
            output
                .lock()
                .unwrap()
                .metrics
                .iter()
                .filter(|sample| sample.name == MetricName::VideoPeerHeard)
                .count()
        };
        let mut heard = MediaHeard::default();
        // RTP moves, no pong yet: heard, and not reported.
        assert!(heard.observe_and_report(Some(500), 0, &pipeline.recovery, Some(&telemetry)));
        assert!(heard.observe_and_report(Some(900), 0, &pipeline.recovery, Some(&telemetry)));
        assert_eq!(reported(), 0, "reported before the input channel answered");
        // The first pong: reported from here on.
        assert!(heard.observe_and_report(Some(900), 1, &pipeline.recovery, Some(&telemetry)));
        assert_eq!(reported(), 1);
        // A static screen: no RTP, pongs keep coming.
        assert!(heard.observe_and_report(Some(900), 2, &pipeline.recovery, Some(&telemetry)));
        assert_eq!(reported(), 2);
        // RTP alone, now that a pong was seen.
        assert!(heard.observe_and_report(Some(901), 2, &pipeline.recovery, Some(&telemetry)));
        assert_eq!(reported(), 3);
        // Neither moves: not heard, nothing reported.
        assert!(!heard.observe_and_report(Some(901), 2, &pipeline.recovery, Some(&telemetry)));
        assert_eq!(reported(), 3);
        // No telemetry (a run that has none): heard all the same.
        assert!(heard.observe_and_report(Some(902), 2, &pipeline.recovery, None));
        assert_eq!(reported(), 3);
    }

    /// #64 review: once the engine decided on new peer connections, media heard before the
    /// escalating service (the same tick) does not turn it back into a `restart_ice`.
    #[test]
    fn a_decided_rebuild_is_not_undone_by_media_before_the_service() {
        let (mut pipeline, mut signal_rx, output) =
            recovery_fixture(crate::media_candidate::CandidateConfig::default());
        pipeline.recovery.host_ice_lost_after = Duration::ZERO;
        pipeline.recovery.media_heard();
        pipeline.recovery.ice_failed.store(true, Ordering::SeqCst);
        assert!(pipeline.end_recovery_if_host_ice_lost());
        pipeline.recovery.media_heard();
        pipeline.service().unwrap_err();
        assert_eq!(exhaustions(&output), vec![0]);
        assert_eq!(restart_frames(&mut signal_rx), 0);
    }

    /// #49 / quasar#1774: requests made while the path is down queue in the socket and reach the
    /// host together, and the host made a fresh offer for each. So an attempt whose last request
    /// has had no offer sends none; an offer for this peer, or a new socket, lets the next ask.
    #[test]
    fn an_unanswered_restart_is_not_asked_again_on_the_same_socket() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 5,
            ice_restart_timeout: Duration::from_millis(1),
            ice_restart_backoff: Duration::ZERO,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);

        assert!(pipeline.request_restart_ice().unwrap());
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        assert_eq!(
            restart_frames(&mut signal_rx),
            1,
            "the second attempt waits for an offer"
        );

        // The host answers with an offer: the next attempt may ask again.
        pipeline.recovery.offer_received();
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        assert_eq!(
            restart_frames(&mut signal_rx),
            1,
            "asked again after the offer"
        );

        // The socket is replaced: a request on the old one died with it.
        std::thread::sleep(Duration::from_millis(5));
        pipeline.service().unwrap();
        assert_eq!(restart_frames(&mut signal_rx), 0, "still unanswered");
        pipeline.suspend_signaling();
        pipeline.resume_signaling();
        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 1, "a new socket asks again");

        // A recovery that completes clears it too: a request the host absorbed must not keep the
        // next outage from asking at all.
        pipeline
            .recovery
            .restart_unanswered
            .store(true, Ordering::SeqCst);
        complete_recovery(
            PeerConnectionId::Audio,
            &pipeline.observer,
            pipeline.telemetry.as_ref(),
            &pipeline.recovery,
        );
        assert!(!pipeline.recovery.restart_unanswered.load(Ordering::SeqCst));

        // Every attempt is still counted and reported, so the ladder runs out on time.
        let attempts = output
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(event, CandidateEvent::RecoveryAttempt { .. }))
            .count();
        assert_eq!(attempts, 5, "four on the first socket and one on the next");
    }

    /// A recovery that succeeds returns the whole budget once the peer has stayed up, so a later,
    /// unrelated outage gets a full allowance rather than inheriting the last one's.
    #[test]
    fn completing_recovery_returns_the_budget_once_the_peer_stays_up() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (mut pipeline, mut signal_rx, output) = recovery_fixture(config);
        pipeline.recovery.budget_restored_after = Duration::ZERO;

        assert!(pipeline.request_restart_ice().unwrap());
        assert!(complete_recovery(
            PeerConnectionId::Audio,
            &pipeline.observer,
            pipeline.telemetry.as_ref(),
            &pipeline.recovery,
        ));
        assert_eq!(
            pipeline.recovery.attempts.load(Ordering::SeqCst),
            1,
            "owed until the peer has stayed up"
        );
        // The host answered the restart (#49: otherwise the next attempt would not ask again).
        pipeline.recovery.offer_received();

        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(restart_frames(&mut signal_rx), 2);
        let attempts: Vec<u32> = std::mem::take(&mut output.lock().unwrap().events)
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::RecoveryAttempt { attempt, .. } => Some(*attempt),
                _ => None,
            })
            .collect();
        assert_eq!(attempts, vec![1, 1], "a full allowance again");
    }

    /// A completion on the engine's ticker can land while an attempt is being armed on a
    /// GStreamer thread, and the arm then sets a deadline after the completion cleared it. A
    /// deadline with nothing in flight is stale: servicing drops it rather than escalate a
    /// recovery that is already over.
    #[test]
    fn a_deadline_left_by_a_raced_completion_is_dropped_not_escalated() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (pipeline, mut signal_rx, _output) = recovery_fixture(config);
        *pipeline.recovery.deadline.lock().unwrap() = Some(Instant::now());
        pipeline.service().unwrap();
        assert!(pipeline.recovery.deadline.lock().unwrap().is_none());
        assert_eq!(restart_frames(&mut signal_rx), 0, "nothing escalated");
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 0);
    }

    /// #36 follow-up: a link that flaps `Failed` → `Connected` → `Failed` inside the window a
    /// recovery's attempts are owed for spends one budget, then reports `RecoveryExhausted`
    /// instead of re-arming for ever.
    #[test]
    fn a_link_that_keeps_flapping_runs_out_of_attempts() {
        let config = crate::media_candidate::CandidateConfig {
            ice_restart_attempts: 2,
            ..Default::default()
        };
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);
        let reconnect = || {
            // Each restart was answered with an offer, so the next drop may ask again (#49).
            pipeline.recovery.offer_received();
            assert!(peer_connected(
                PeerConnectionId::Video,
                &pipeline.observer,
                pipeline.telemetry.as_ref(),
                &pipeline.recovery,
            ));
        };

        assert!(pipeline.request_restart_ice().unwrap());
        reconnect();
        assert!(pipeline.request_restart_ice().unwrap());
        reconnect();
        assert!(
            !pipeline.request_restart_ice().unwrap(),
            "the third drop inside the window has nothing left to spend"
        );
        assert_eq!(restart_frames(&mut signal_rx), 2, "exactly the budget");
        let terminal = pipeline.service().unwrap_err();
        assert!(terminal.to_string().contains("2 attempts"), "{terminal}");
        assert!(
            output.lock().unwrap().events.iter().any(|event| matches!(
                event,
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Video,
                    attempts: 2
                }
            )),
            "policy hears it ran out"
        );
    }

    /// #34: a `Connected` while a recovery attempt is out completes it (budget returned, the
    /// peer reported restored); outside a recovery it is the plain first connect.
    #[test]
    fn a_peer_that_reconnects_during_an_attempt_completes_the_recovery() {
        let config = crate::media_candidate::CandidateConfig::default();
        let (pipeline, mut signal_rx, output) = recovery_fixture(config);

        assert!(!peer_connected(
            PeerConnectionId::Audio,
            &pipeline.observer,
            pipeline.telemetry.as_ref(),
            &pipeline.recovery,
        ));

        assert!(pipeline.request_restart_ice().unwrap());
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 1);
        assert!(peer_connected(
            PeerConnectionId::Audio,
            &pipeline.observer,
            pipeline.telemetry.as_ref(),
            &pipeline.recovery,
        ));
        assert!(!pipeline.recovery.active.load(Ordering::SeqCst));
        // Spent until the peer has stayed up for a while (#36 follow-up).
        assert_eq!(pipeline.recovery.attempts.load(Ordering::SeqCst), 1);
        assert!(pipeline.recovery.restored_at.lock().unwrap().is_some());
        assert!(pipeline.recovery.deadline.lock().unwrap().is_none());
        let events = output.lock().unwrap().events.clone();
        assert!(
            events.iter().any(|event| matches!(
                event,
                CandidateEvent::Recovered {
                    peer: crate::media_candidate::PeerConnection::Audio
                }
            )),
            "policy hears the peer recovered: {events:?}"
        );
        assert_eq!(restart_frames(&mut signal_rx), 1);
    }

    /// A TLS server on loopback with a fresh self-signed certificate, returning the port and the
    /// certificate's DER so a test can pin it.
    ///
    /// It answers one connection and drops it. That is enough: every assertion here is about
    /// whether the *handshake* is accepted, which is settled before a WebSocket upgrade would be
    /// written — and deliberately so, since the upgrade request carries the session token.
    async fn self_signed_tls_server() -> (u16, Vec<u8>) {
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(vec!["localhost".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let der = certificate.der().to_vec();

        let config = tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(der.clone())],
                rustls_pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                // A rejected handshake is the expected outcome in half these tests; it is the
                // client's verdict that is being asserted, so the server just drops it.
                tokio::spawn(async move {
                    let _ = acceptor.accept(stream).await;
                });
            }
        });
        (port, der)
    }

    /// #102: unencrypted signaling is a per-server acknowledgement, and the engine enforces it
    /// itself rather than trusting the shell to have asked. Refused *before* a socket is opened,
    /// so the token in the URL never leaves the process.
    #[test]
    fn ws_without_the_lan_acknowledgement_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(connect_signaling(
                "ws://127.0.0.1:1/v1/signal?token=secret",
                trust(None, false),
            ))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("LAN acknowledgement"),
            "the refusal must say what is missing: {error}"
        );
        assert!(
            !error.contains("secret"),
            "the signaling token must never reach an error message: {error}"
        );
    }

    /// And is allowed once the player has acknowledged it for that server. Asserted by the
    /// failure *changing*: with the acknowledgement the engine gets as far as trying to connect,
    /// which against a closed port is a transport error rather than a policy refusal.
    #[test]
    fn ws_with_the_lan_acknowledgement_is_attempted() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(connect_signaling(
                "ws://127.0.0.1:1/v1/signal",
                trust(None, true),
            ))
            .unwrap_err()
            .to_string();
        assert!(
            !error.contains("LAN acknowledgement"),
            "the acknowledgement must let the connection be attempted: {error}"
        );
    }

    /// The self-hosted case #102 exists for: a decade-long self-signed certificate no public root
    /// vouches for, accepted because it is byte-for-byte the one the player pinned.
    #[test]
    fn wss_with_the_matching_pin_completes_the_handshake() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (port, der) = self_signed_tls_server().await;
            let outcome = connect_signaling(
                &format!("wss://localhost:{port}/v1/signal"),
                trust(Some(&der), false),
            )
            .await;
            // The TLS handshake is what is under test; the server answers no WebSocket upgrade,
            // so the *only* acceptable failure is one that happened after TLS succeeded.
            match outcome {
                Ok(_) => {}
                Err(error) => {
                    let error = error.to_string();
                    assert!(
                        !error.contains("certificate") && !error.contains("CertificateUnknown"),
                        "the pinned certificate must be trusted: {error}"
                    );
                }
            }
        });
    }

    /// The direction that matters. A verifier that accepted anything would pass the test above
    /// unchanged.
    #[test]
    fn wss_with_a_mismatched_pin_is_refused() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (port, der) = self_signed_tls_server().await;
            let mut wrong = der.clone();
            wrong[20] ^= 0x01;
            let error = connect_signaling(
                &format!("wss://localhost:{port}/v1/signal"),
                trust(Some(&wrong), false),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                error.to_lowercase().contains("certificate"),
                "a mismatched pin must fail the handshake: {error}"
            );
        });
    }

    /// And no pin at all is not "trust anything": a self-signed certificate the public roots do
    /// not vouch for is refused, which is the shipped behaviour for an unreviewed server.
    #[test]
    fn wss_without_a_pin_still_requires_a_publicly_trusted_certificate() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (port, _) = self_signed_tls_server().await;
            let error = connect_signaling(
                &format!("wss://localhost:{port}/v1/signal"),
                trust(None, false),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                error.to_lowercase().contains("certificate"),
                "an unpinned self-signed certificate must be refused: {error}"
            );
        });
    }

    #[test]
    fn answer_commit_fences_replacement_through_native_effect_and_bookkeeping() {
        let mut initial = SignalingDriver::for_pc(PeerConnectionId::Video);
        initial.on_frame(SignalingFrame::Offer {
            sdp: "offer".into(),
            pc: None,
        });
        let epoch = initial.offer_epoch();
        let driver = Arc::new(Mutex::new(initial));
        let sent = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = std_mpsc::sync_channel(1);
        let (release_tx, release_rx) = std_mpsc::sync_channel(1);
        let commit_driver = driver.clone();
        let commit_sent = sent.clone();
        let commit = std::thread::spawn(move || {
            complete_answer_for_epoch(
                &commit_driver,
                &commit_sent,
                epoch,
                |driver| {
                    // Force the exact pre-SLD interleaving from review: the answer is admitted,
                    // then another thread attempts to retire the socket before native mutation.
                    let actions = driver.on_local_event(LocalEvent::AnswerCreated {
                        sdp: "answer".into(),
                        epoch,
                    });
                    assert!(!actions.is_empty());
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    Ok(true) // production performs native SLD and queues the answer at this point
                },
                |error| panic!("unexpected failure: {error}"),
            );
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            matches!(driver.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
            "replacement must be excluded while native SLD is about to execute"
        );
        let replacement_driver = driver.clone();
        let replacement_sent = sent.clone();
        let replacement = std::thread::spawn(move || {
            let mut driver = replacement_driver.lock().unwrap();
            // This is the same fenced epoch/bookkeeping transition used by resume_signaling.
            *driver = SignalingDriver::for_pc_continuing(
                PeerConnectionId::Video,
                driver.offer_epoch() + 1,
            );
            replacement_sent.store(false, Ordering::SeqCst);
        });
        release_tx.send(()).unwrap();
        commit.join().unwrap();
        replacement.join().unwrap();
        assert!(
            !sent.load(Ordering::SeqCst),
            "retired completion must not mark replacement answered"
        );
        assert!(driver.lock().unwrap().offer_epoch() > epoch);
    }

    #[test]
    fn retired_answer_failure_is_discarded_before_promise_parsing() {
        let mut driver = SignalingDriver::for_pc(PeerConnectionId::Video);
        driver.on_frame(SignalingFrame::Offer {
            sdp: "old".into(),
            pc: None,
        });
        let retired_epoch = driver.offer_epoch();
        driver = SignalingDriver::for_pc_continuing(PeerConnectionId::Video, retired_epoch + 1);
        driver.on_frame(SignalingFrame::Offer {
            sdp: "replacement".into(),
            pc: None,
        });
        let driver = Mutex::new(driver);
        let parsed = AtomicBool::new(false);
        let failed = AtomicBool::new(false);
        let sent = AtomicBool::new(false);
        complete_answer_for_epoch(
            &driver,
            &sent,
            retired_epoch,
            |_| {
                parsed.store(true, Ordering::SeqCst);
                Err(anyhow::anyhow!("retired GStreamer promise failed"))
            },
            |_| {
                failed.store(true, Ordering::SeqCst);
            },
        );
        assert!(
            !parsed.load(Ordering::SeqCst),
            "stale reply must be fenced before parsing even its error"
        );
        assert!(
            !failed.load(Ordering::SeqCst),
            "stale error must not kill replacement pipelines"
        );
        assert!(!sent.load(Ordering::SeqCst));
    }

    #[test]
    fn retired_remote_description_cannot_consume_replacement_ice_or_mark_ready() {
        let mut current = SignalingDriver::for_pc_continuing(PeerConnectionId::Video, 2);
        current.on_frame(SignalingFrame::Offer {
            sdp: "replacement".into(),
            pc: None,
        });
        let driver = Mutex::new(current);
        let remote_ready = AtomicBool::new(false);
        let microphone_negotiated = AtomicBool::new(false);
        let mut pending = vec!["replacement candidate"];
        let result = with_current_offer_epoch(
            &driver,
            1,
            |_| {
                pending.clear();
                remote_ready.store(true, Ordering::SeqCst);
                microphone_negotiated.store(true, Ordering::SeqCst);
                Ok(())
            },
            |error| panic!("retired SRD error leaked: {error}"),
        );
        assert!(result.is_none());
        assert_eq!(pending, vec!["replacement candidate"]);
        assert!(!remote_ready.load(Ordering::SeqCst));
        assert!(!microphone_negotiated.load(Ordering::SeqCst));
    }
}
