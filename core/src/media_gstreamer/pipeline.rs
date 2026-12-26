//! [`PeerPipeline`]: one peer connection's GStreamer pipeline, its jitter-buffer/RTX policy, and
//! its STUN/TURN configuration.
//!
//! Lifted out of [`super`] so the engine module holds the engine loop and signaling, and this
//! sibling holds the pipeline itself: `webrtcbin` construction and its bus watch, the receive
//! transceiver's NACK/FEC negotiation, jitter-buffer and retransmission policy (#178), and the
//! shared-clock plumbing two peer connections need to stay bounded apart.

use super::microphone::*;
use super::signaling::*;
use super::telemetry::*;
use super::video::*;
use super::*;

pub(super) struct PeerPipeline {
    #[cfg(test)]
    pub(super) probe: Option<Arc<EngineProbe>>,
    pub(super) peer: PeerConnectionId,
    pub(super) pipeline: gst::Pipeline,
    pub(super) webrtc: gst::Element,
    pub(super) signal_tx: mpsc::UnboundedSender<OutgoingSignal>,
    pub(super) driver: Arc<Mutex<SignalingDriver>>,
    pub(super) remote_description_set: Arc<AtomicBool>,
    pub(super) pending_remote_ice: Arc<Mutex<Vec<IceCandidate>>>,
    pub(super) fatal_tx: mpsc::UnboundedSender<FatalReason>,
    /// The video codecs this client offered to decode for the session.
    pub(super) advertised: crate::advertised_codecs::AdvertisedCodecs,
    pub(super) recovery: RecoveryState,
    /// Jitter buffers inside webrtcbin, adopted from `deep-element-added` as it builds them.
    /// The playout controller retargets these directly; webrtcbin's own `latency` property only
    /// seeds buffers created after it is set.
    pub(super) jitter_buffers: Arc<Mutex<Vec<gst::Element>>>,
    /// ULPFEC decoders inside webrtcbin, adopted the same way. Their `recovered`/`unrecovered`
    /// counters are the only place the receiver's FEC outcome is visible: `get-stats` does not
    /// carry it (#160).
    pub(super) fec_decoders: Arc<Mutex<Vec<gst::Element>>>,
    /// Latest `get-stats` reading, refreshed asynchronously at [`STATS_POLL_INTERVAL`].
    pub(super) stats: Arc<Mutex<PeerStats>>,
    /// Whether the raw stats structure has already been dumped for diagnosis.
    pub(super) stats_dumped: Arc<AtomicBool>,
    /// Debug-only ICE candidate-pair logging state (`QUASAR_MEDIA_DEBUG`).
    pub(super) ice_pair_log: Arc<Mutex<IcePairLogState>>,
    /// The kind of path last reported to policy, so only a change is reported.
    pub(super) ice_path: Arc<Mutex<Option<crate::relay::IcePath>>>,
    /// The microphone send branch, once a host offer has asked for one (MED-06).
    pub(super) microphone: Arc<Mutex<Option<MicrophoneBranch>>>,
    /// A `SetMicrophone` that arrived before the audio offer did.
    pub(super) microphone_pending: Arc<Mutex<Option<MicrophoneRequest>>>,
    /// The host's audio offer has been applied, so the absence of a mic branch is now a fact
    /// about the session rather than a race.
    pub(super) microphone_negotiated: Arc<AtomicBool>,
    /// Set when the first offer has tried to build the microphone branch, whatever the outcome.
    pub(super) microphone_attempted: Arc<AtomicBool>,
    /// Host -> client audio observation points, populated when the audio branch is attached.
    pub(super) audio_probe: AudioProbe,
    /// Set by the bus watch when GStreamer asks for a latency renegotiation. Serviced from the
    /// engine tick because `recalculate_latency` must not run inside a sync bus handler.
    pub(super) latency_dirty: Arc<AtomicBool>,
    /// Set by the bus watch on `CLOCK_LOST`. Serviced from the engine tick for the same reason:
    /// the recovery is a state change, which must never be made from inside a sync bus handler.
    pub(super) clock_lost: Arc<AtomicBool>,
    /// Set by the bus watch when the microphone branch posts an error (#69). Serviced from the
    /// engine tick: the branch is stopped and policy told the microphone is gone, as for an
    /// unplug, rather than the session ending.
    pub(super) microphone_failed: Arc<AtomicBool>,
    pub(super) observer: Arc<dyn SessionObserver>,
    pub(super) telemetry: Option<CandidateTelemetry>,
    pub(super) present_pacer: Option<PresentPacer>,
    pub(super) present_worker: Option<JoinHandle<()>>,
    /// The RTP header-extension id `abs-capture-time` was negotiated under, read from the remote
    /// offer's `a=extmap:` line. [`ABS_CAPTURE_TIME_EXT_ABSENT`] until an offer is accepted, and
    /// permanently so when the sender did not offer the extension — in which case no
    /// glass-to-glass number is produced at all, rather than one derived from whatever extension
    /// happens to occupy id 6.
    pub(super) abs_capture_time_ext_id: Arc<AtomicU32>,
    /// The video branch's counts and keyframe pad once it has attached (#42). Always `None` on
    /// the audio peer.
    pub(super) video_flow: Arc<Mutex<Option<VideoFlow>>>,
    /// The pipeline did not go to `Null` when it was stopped ([`PeerPipeline::stop_pipeline`]).
    pub(super) refused_to_stop: bool,
    /// A `set-remote-description` -> `create-answer` exchange is running on this peer connection.
    /// See [`PeerPipeline::accept_offer`] for what starting a second one concurrently does.
    pub(super) offer_in_flight: Arc<AtomicBool>,
    /// The newest offer that arrived while one was in flight, with its epoch, applied when that
    /// one finishes.
    pub(super) queued_offer: Arc<Mutex<Option<(String, u64)>>>,
    /// This peer connection has answered the offer it is applying. `false` inside the exchange —
    /// the window in which asking the host to restart ICE makes it re-offer into an outstanding
    /// `create-answer`.
    pub(super) answer_sent: Arc<AtomicBool>,
    /// Every local candidate this peer gathered, for a restart answer to send again (#61).
    pub(super) local_candidates: Arc<Mutex<Vec<IceCandidate>>>,
    /// Answers sent on this peer connection: the first one's candidates are trickled as they
    /// are gathered, every later one's are sent again from `local_candidates` (#61).
    pub(super) answers_sent: Arc<AtomicU64>,
}

/// Give a `webrtcbin` the STUN server and the relays of `plan` (CONNECT-SPEC step 7: "both use
/// `ice_servers ?? []`", `signaling.md` #509). An empty plan (the LAN default, and what an older
/// control plane that predates #509 sends) leaves the element untouched, so ICE gathers host
/// candidates only.
///
/// What a served URL becomes is [`crate::relay`]'s decision. A relay is reached over UDP or over
/// TCP and never over TLS: `add-turn-server` takes a `turns://` URI, but the ICE library behind
/// `webrtcbin` then speaks plain TURN over TCP. The media is DTLS-SRTP on every path.
///
/// `webrtcbin` takes one `stun-server` and any number of relays. A relay it refuses (one without a
/// login, say) leaves the plan and its counts.
pub(super) fn configure_ice_servers(webrtc: &gst::Element, plan: &mut crate::relay::IcePlan) {
    if let Some(stun) = &plan.stun {
        webrtc.set_property("stun-server", stun);
    }
    plan.keep_relays(|relay| {
        let accepted = webrtc.emit_by_name::<bool>("add-turn-server", &[&relay.uri]);
        if !accepted {
            crate::log_line!(
                "photon-gstreamer: the media stack refused a {:?} relay",
                relay.transport
            );
        }
        accepted
    });
}

/// The plan for the served `servers` on the runtime that loaded, under the person's setting.
pub(super) fn plan_ice_servers(
    servers: &[crate::player::IceServerConfig],
    udp_relays_only: bool,
) -> crate::relay::IcePlan {
    crate::relay::IcePlan::new(
        servers,
        crate::relay::TcpRelays {
            libnice: loaded_libnice(),
            allowed: !udp_relays_only,
        },
    )
}

/// Tell policy which relays the session was given, for its connection details.
pub(super) fn report_relays(telemetry: Option<&CandidateTelemetry>, plan: &crate::relay::IcePlan) {
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::RelaysConfigured {
            relays: plan.summary,
        });
    }
}

/// Log what was decided for each served URL: its class, never its host or its credentials.
pub(super) fn log_ice_plan(plan: &crate::relay::IcePlan) {
    for line in &plan.log {
        crate::log_line!("photon-gstreamer: {line}");
    }
}

impl PeerPipeline {
    pub(super) fn base(
        peer: PeerConnectionId,
        signal_tx: mpsc::UnboundedSender<OutgoingSignal>,
        fatal_tx: mpsc::UnboundedSender<FatalReason>,
        observer: Arc<dyn SessionObserver>,
        telemetry: Option<CandidateTelemetry>,
        config: crate::media_candidate::CandidateConfig,
        terms: &SessionTerms,
    ) -> anyhow::Result<Self> {
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .name(format!("{}-webrtc", peer.as_str()))
            // webrtcbin seeds every jitter buffer it builds from this, so it has to carry the
            // per-peer depth too. `configure_jitter_buffer` sets the same value on the element
            // itself; agreeing here means the two cannot race to a different answer.
            .property("latency", opening_latency_ms(peer))
            .property_from_str("bundle-policy", "max-bundle")
            .build()?;
        pipeline.add(&webrtc)?;
        // Both peer connections use the same STUN/TURN config (signaling.md #509); ICE gathering
        // runs in parallel for both, each against its own `webrtcbin`.
        let mut plan = plan_ice_servers(&terms.ice_servers, terms.udp_relays_only);
        if peer == PeerConnectionId::Video {
            log_ice_plan(&plan);
        }
        configure_ice_servers(&webrtc, &mut plan);
        if peer == PeerConnectionId::Video {
            report_relays(telemetry.as_ref(), &plan);
        }

        // MED-07: errors and EOS reach the engine on the posting thread, not up to a second
        // later on a poll. The sync handler must stay allocation-light and must never call back
        // into the pipeline, so a latency renegotiation is deferred to the periodic tick.
        let latency_dirty = Arc::new(AtomicBool::new(false));
        let clock_lost = Arc::new(AtomicBool::new(false));
        let microphone_failed = Arc::new(AtomicBool::new(false));
        attach_bus_watch(
            &pipeline,
            peer,
            fatal_tx.clone(),
            latency_dirty.clone(),
            clock_lost.clone(),
            microphone_failed.clone(),
        )?;
        let jitter_buffers: Arc<Mutex<Vec<gst::Element>>> = Arc::new(Mutex::new(Vec::new()));
        let fec_decoders: Arc<Mutex<Vec<gst::Element>>> = Arc::new(Mutex::new(Vec::new()));

        // MED-05: the sender negotiates NACK/RTX (`rtx-time=125`) and ULPFEC/RED and expects a
        // receiver that answers them. webrtcbin creates the receive transceivers while applying
        // the remote offer, so this is the only hook that fires before the answer is built.
        let transceiver_peer = peer;
        webrtc.connect_closure(
            "on-new-transceiver",
            false,
            glib::closure!(
                move |_webrtc: &gst::Element, transceiver: gst_webrtc::WebRTCRTPTransceiver| {
                    configure_receive_transceiver(transceiver_peer, &transceiver);
                }
            ),
        );

        // Item 13: webrtcbin tells us when it builds an element, so there is no reason to walk
        // its whole element tree once a second looking for one. This also catches a jitter buffer
        // created after an ICE restart, which a "found more than last time" poll would miss.
        let adopted = jitter_buffers.clone();
        let adopted_fec = fec_decoders.clone();
        if let Some(bin) = webrtc.downcast_ref::<gst::Bin>() {
            bin.connect_deep_element_added(move |_bin, _sub_bin, element| {
                let Some(factory) = element.factory().map(|factory| factory.name()) else {
                    return;
                };
                match factory.as_str() {
                    "rtpjitterbuffer" => {
                        configure_jitter_buffer(peer, element);
                        let mut adopted = adopted
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        adopted.push(element.clone());
                    }
                    // Evidence for MED-05: webrtcbin inserts the RED/ULPFEC/RTX receive
                    // elements itself once the transceiver negotiated them, so report what
                    // actually landed rather than assuming it did.
                    "rtpulpfecdec" => {
                        crate::log_line!(
                            "photon-gstreamer: {} loss recovery element added: {factory}",
                            peer.as_str()
                        );
                        // Adopted, not just announced: its `recovered`/`unrecovered` counters are
                        // the only place the FEC outcome is visible (#160).
                        let mut adopted = adopted_fec
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        adopt_fec_decoder(&mut adopted, element);
                    }
                    "rtpreddec" | "rtprtxreceive" => crate::log_line!(
                        "photon-gstreamer: {} loss recovery element added: {factory}",
                        peer.as_str()
                    ),
                    _ => {}
                }
            });
            // PR #177 review: webrtcbin does not only build elements, it tears them down --
            // renegotiation and ICE restart both rebuild the receive chain. Without this the
            // adopted vector keeps every decoder webrtcbin ever made: the totals would then
            // double-count a peer that renegotiated (each generation's counter summed alongside
            // the live one), and the vector would grow for the life of the session holding a
            // strong reference to elements the pipeline has finished with.
            let released_fec = fec_decoders.clone();
            bin.connect_deep_element_removed(move |_bin, _sub_bin, element| {
                if element.factory().map(|factory| factory.name()).as_deref()
                    != Some("rtpulpfecdec")
                {
                    return;
                }
                let mut adopted = released_fec
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                release_fec_decoder(&mut adopted, element);
            });
        }

        let driver = Arc::new(Mutex::new(SignalingDriver::for_pc(peer)));
        let remote_description_set = Arc::new(AtomicBool::new(false));
        let pending_remote_ice = Arc::new(Mutex::new(Vec::new()));
        let recovery = RecoveryState::new(config);
        let local_candidates: Arc<Mutex<Vec<IceCandidate>>> = Arc::new(Mutex::new(Vec::new()));
        let ice_cache = local_candidates.clone();
        let ice_tx = signal_tx.clone();
        let ice_driver = driver.clone();
        let ice_fatal = fatal_tx.clone();
        let ice_telemetry = telemetry.clone();
        webrtc.connect_closure(
            "on-ice-candidate",
            false,
            glib::closure!(move |_webrtc: &gst::Element, index: u32, candidate: &str| {
                let result = run_gstreamer_callback(|| {
                    // MED-11: `signaling.md` documents `sdpMid` alongside `sdpMLineIndex` on
                    // every candidate, and webrtcbin's mids are not the bare index.
                    let candidate = IceCandidate {
                        candidate: candidate.to_owned(),
                        sdp_mid: mid_for_mline(_webrtc, "local-description", index),
                        sdp_mline_index: Some(index),
                    };
                    if let Ok(mut cache) = ice_cache.lock() {
                        // A restart that does gather can report a candidate again: keep one.
                        if !cache.iter().any(|known| {
                            known.candidate == candidate.candidate
                                && known.sdp_mline_index == candidate.sdp_mline_index
                        }) {
                            cache.push(candidate.clone());
                        }
                    }
                    let actions = ice_driver
                        .lock()
                        .map_err(|_| anyhow::anyhow!("signaling driver lock poisoned"))?
                        .on_local_event(LocalEvent::LocalIce { candidate });
                    send_local_actions(peer, &ice_tx, actions)?;
                    if let Some(telemetry) = &ice_telemetry {
                        telemetry.event(CandidateEvent::TrickleIce {
                            peer: candidate_peer(peer),
                        });
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    let _ = ice_fatal.send(FatalReason::Pipeline(format!(
                        "{} local ICE callback failed: {error:#}",
                        peer.as_str()
                    )));
                }
            }),
        );

        let state_driver = driver.clone();
        let state_signal = signal_tx.clone();
        let state_fatal = fatal_tx.clone();
        let state_recovery = recovery.clone();
        let state_remote_description_set = remote_description_set.clone();
        let state_pending_remote_ice = pending_remote_ice.clone();
        let state_telemetry = telemetry.clone();
        let state_observer = observer.clone();
        webrtc.connect_notify(Some("connection-state"), move |element, _| {
            let result = run_gstreamer_callback(|| {
                let state =
                    element.property::<gst_webrtc::WebRTCPeerConnectionState>("connection-state");
                crate::log_line!(
                    "photon-gstreamer: {} peer connection state={state:?}",
                    peer.as_str()
                );
                match state {
                    gst_webrtc::WebRTCPeerConnectionState::Connected => {
                        peer_connected(
                            peer,
                            &state_observer,
                            state_telemetry.as_ref(),
                            &state_recovery,
                        );
                        if let Some(telemetry) = &state_telemetry {
                            telemetry.event(CandidateEvent::PeerConnected {
                                peer: candidate_peer(peer),
                            });
                        }
                    }
                    gst_webrtc::WebRTCPeerConnectionState::Disconnected
                    | gst_webrtc::WebRTCPeerConnectionState::Failed => {
                        if state == gst_webrtc::WebRTCPeerConnectionState::Failed {
                            // #64: whether a `restart_ice` can still help is the outage's length
                            // (`RecoveryState::host_ice_lost`), decided where the ladder arms.
                            state_recovery.ice_failed.store(true, Ordering::SeqCst);
                        }
                        if !state_recovery.active.swap(true, Ordering::SeqCst) {
                            arm_recovery_attempt(
                                peer,
                                &state_recovery,
                                &state_signal,
                                &state_driver,
                                &state_remote_description_set,
                                &state_pending_remote_ice,
                                Some(&state_observer),
                                state_telemetry.as_ref(),
                            )?;
                        }
                    }
                    gst_webrtc::WebRTCPeerConnectionState::Closed => {
                        return Err(anyhow::anyhow!("{} peer connection closed", peer.as_str()));
                    }
                    _ => {}
                }
                Ok(())
            });
            if let Err(error) = result {
                let _ = state_fatal.send(FatalReason::Pipeline(error.to_string()));
            }
        });

        let ice_pair_log = Arc::new(Mutex::new(IcePairLogState::for_relays(plan.summary)));
        let notify_ice_pair_log = ice_pair_log.clone();
        webrtc.connect_notify(Some("ice-connection-state"), move |element, _| {
            let state =
                element.property::<gst_webrtc::WebRTCICEConnectionState>("ice-connection-state");
            crate::log_line!(
                "photon-gstreamer: {} ICE connection state={state:?}",
                peer.as_str()
            );
            if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
                let _ = run_gstreamer_callback(|| {
                    if let Ok(mut tracker) = notify_ice_pair_log.lock() {
                        tracker.note_ice_state(state);
                    }
                    // Drop the lock before emitting `get-stats`: if `webrtcbin` is already closed,
                    // it replies to the promise synchronously on this thread.
                    let promise_tracker = notify_ice_pair_log.clone();
                    let promise = gst::Promise::with_change_func(move |reply| {
                        let _ = run_gstreamer_callback(|| {
                            if let Ok(Some(stats)) = reply {
                                log_ice_candidate_pair(
                                    peer,
                                    stats,
                                    IcePairLogTrigger::IceStateChange,
                                    Some(state),
                                    &promise_tracker,
                                );
                            }
                            Ok(())
                        });
                    });
                    element.emit_by_name::<()>("get-stats", &[&None::<gst::Pad>, &promise]);
                    Ok(())
                });
            }
        });

        Ok(Self {
            #[cfg(test)]
            probe: None,
            offer_in_flight: Arc::new(AtomicBool::new(false)),
            queued_offer: Arc::new(Mutex::new(None)),
            answer_sent: Arc::new(AtomicBool::new(false)),
            local_candidates,
            answers_sent: Arc::new(AtomicU64::new(0)),
            peer,
            pipeline,
            webrtc,
            signal_tx,
            driver,
            remote_description_set,
            pending_remote_ice,
            fatal_tx,
            advertised: terms.advertised_codecs,
            recovery,
            jitter_buffers,
            fec_decoders,
            stats: Arc::new(Mutex::new(PeerStats::default())),
            stats_dumped: Arc::new(AtomicBool::new(false)),
            ice_pair_log,
            ice_path: Arc::new(Mutex::new(None)),
            microphone: Arc::new(Mutex::new(None)),
            microphone_pending: Arc::new(Mutex::new(None)),
            microphone_negotiated: Arc::new(AtomicBool::new(false)),
            microphone_attempted: Arc::new(AtomicBool::new(false)),
            audio_probe: AudioProbe::default(),
            latency_dirty,
            clock_lost,
            microphone_failed,
            observer,
            telemetry,
            present_pacer: None,
            present_worker: None,
            abs_capture_time_ext_id: Arc::new(AtomicU32::new(ABS_CAPTURE_TIME_EXT_ABSENT)),
            video_flow: Arc::new(Mutex::new(None)),
            refused_to_stop: false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn video<S>(
        signal_tx: mpsc::UnboundedSender<OutgoingSignal>,
        sink: S,
        latency: Arc<Mutex<LatencyInstrument>>,
        first_frame: Arc<AtomicBool>,
        cpu_maps: Arc<AtomicU64>,
        observer: Arc<dyn SessionObserver>,
        input_channel: Arc<Mutex<Option<gst_webrtc::WebRTCDataChannel>>>,
        input_probe: InputLatencyProbe,
        fatal_tx: mpsc::UnboundedSender<FatalReason>,
        telemetry: Option<CandidateTelemetry>,
        present_health: PresentHealth,
        config: crate::media_candidate::CandidateConfig,
        terms: &SessionTerms,
    ) -> anyhow::Result<Self>
    where
        S: PresentSink + 'static,
    {
        let mut this = Self::base(
            PeerConnectionId::Video,
            signal_tx,
            fatal_tx.clone(),
            observer.clone(),
            telemetry.clone(),
            config,
            terms,
        )?;
        let branch_attached = Arc::new(AtomicBool::new(false));
        // The present path is the platform's: on Apple it is a Metal render thread fed by a
        // latest-wins pacer, and the sink answers whether it can bind the decoder's own surface.
        let present = platform::spawn_present_path(platform::PresentPathArgs {
            sink,
            latency: latency.clone(),
            first_frame,
            observer: observer.clone(),
            telemetry: telemetry.clone(),
            fatal_tx: fatal_tx.clone(),
            recovery: this.recovery.clone(),
            present_health: present_health.clone(),
        })?;
        let present_pacer = present.pacer.clone();
        let native_surface_supported = present.native_surface_supported;
        let present_worker = present.worker;

        // Weak: the callback belongs to an element of this pipeline.
        let pipeline = this.pipeline.downgrade();
        let attached = branch_attached.clone();
        let video_fatal = fatal_tx.clone();
        let video_telemetry = this.telemetry.clone();
        let video_recovery = this.recovery.clone();
        let video_observer = this.observer.clone();
        let video_pacer = present_pacer.clone();
        let video_capture_ext_id = this.abs_capture_time_ext_id.clone();
        let video_flow = this.video_flow.clone();
        let video_advertised = this.advertised;
        this.webrtc.connect_pad_added(move |_webrtc, pad| {
            let Some(pipeline) = pipeline.upgrade() else {
                return;
            };
            #[cfg(debug_assertions)]
            super::audio_trace::note(&pipeline, "video", pad);
            if let Err(error) = run_gstreamer_callback(|| {
                if pad.direction() != gst::PadDirection::Src {
                    return Ok(());
                }
                if attached.swap(true, Ordering::SeqCst) {
                    // The branch stays on the first pad. Say so: media that moved to another pad
                    // would stop reaching the decoder, and this line is the only trace of it.
                    crate::log_line!(
                        "photon-gstreamer: video src pad {} added after the branch attached; not linked",
                        pad.name()
                    );
                    return Ok(());
                }
                observe_selected_pair_changes(
                    pad,
                    PeerConnectionId::Video,
                    video_recovery.clone(),
                    video_observer.clone(),
                    video_telemetry.clone(),
                )?;
                // MED-17: the instrument was constructed before the signaling connect, so without
                // this the reported "time from track attach to first frame" would also contain the
                // WebSocket connect, offer/answer, ICE and DTLS. Move the origin here — the moment
                // the video track actually attached — and keep the earlier span as
                // `time_to_track_ms`.
                if let Ok(mut instrument) = latency.lock() {
                    instrument.reset_origin();
                }
                let (codec, flow) = attach_negotiated_video_branch(
                    &pipeline,
                    pad,
                    video_advertised,
                    video_pacer.clone(),
                    VideoBranchInstrumentation {
                        latency: latency.clone(),
                        cpu_maps: cpu_maps.clone(),
                        telemetry: video_telemetry.clone(),
                        native_surface_supported,
                        abs_capture_time_ext_id: video_capture_ext_id.clone(),
                    },
                    video_fatal.clone(),
                )?;
                if let Ok(mut slot) = video_flow.lock() {
                    *slot = Some(flow);
                }
                if let Some(telemetry) = &video_telemetry {
                    telemetry.event(CandidateEvent::TrackReady {
                        track: TrackKind::Video,
                    });
                    telemetry.event(CandidateEvent::DecoderObserved {
                        factory: platform::video_decoder_name(codec).into(),
                        // The platform adapter refuses to build a software decoder for a
                        // certified profile, so a branch that attached at all attached on
                        // hardware.
                        hardware: true,
                    });
                }
                Ok(())
            }) {
                let _ = video_fatal.send(FatalReason::from_branch_error(
                    "video branch failed",
                    &error,
                ));
            }
        });

        let input_telemetry = this.telemetry.clone();
        this.webrtc.connect_closure(
            "on-data-channel",
            false,
            glib::closure!(
                move |_webrtc: &gst::Element, channel: gst_webrtc::WebRTCDataChannel| {
                    if channel.label().as_deref() != Some("input") {
                        return;
                    }
                    crate::log_line!(
                        "photon-gstreamer: input data channel ordered={} max_retransmits={} id={}",
                        channel.is_ordered(),
                        channel.max_retransmits(),
                        channel.id(),
                    );
                    if !channel.is_ordered() || channel.max_retransmits() >= 0 {
                        crate::log_line!(
                            "photon-gstreamer: rejecting non-reliable/non-ordered input channel"
                        );
                        channel.close();
                        return;
                    }
                    // Watch for pongs. The host replies on the same channel, so the round
                    // trip is read here rather than being inferred anywhere upstream.
                    let pong_probe = input_probe.clone();
                    let pong_telemetry = input_telemetry.clone();
                    let pong_clock = std::sync::Arc::new(std::sync::Mutex::new(
                        crate::clock_offset::ClockOffsetWindow::new(),
                    ));
                    channel.connect("on-message-string", false, move |values| {
                        // `GstWebRTCDataChannel`'s `WeakRef` is not `Send`, so the channel is
                        // never captured here — only the message is read off `values[1]`.
                        let message = values.get(1).and_then(|value| value.get::<String>().ok());
                        if let Some(message) = message {
                            if let Some(sample) = pong_sample(&pong_probe, &message) {
                                let rtt_ms = sample.rtt.as_secs_f64() * 1000.0;
                                // The only place the input channel's own round trip is visible
                                // from a device console; the metric below reaches telemetry
                                // sinks, not stderr.
                                if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
                                    crate::log_line!("photon-gstreamer: input channel rtt_ms={rtt_ms:.1}");
                                }
                                if let Some(telemetry) = &pong_telemetry {
                                    telemetry.metric(
                                        MetricName::InputRttMs,
                                        crate::media_candidate::MeasurementSource::CandidateInternal,
                                        rtt_ms,
                                    );
                                    // The clock estimate rides the same pong: a min-RTT window
                                    // over recent exchanges, published as a pair so a consumer
                                    // never sees an offset without its uncertainty.
                                    if let Some(offset_ms) = sample.offset_ms {
                                        if let Ok(mut window) = pong_clock.lock() {
                                            window.record_stamped(rtt_ms, offset_ms, sample.wall_minus_mono_ms);
                                            if let Some(estimate) = window.estimate() {
                                                let source = crate::media_candidate::MeasurementSource::CandidateInternal;
                                                telemetry.metric(
                                                    MetricName::ClockOffsetMs,
                                                    source,
                                                    estimate.offset_ms,
                                                );
                                                telemetry.metric(
                                                    MetricName::ClockOffsetUncertaintyMs,
                                                    source,
                                                    estimate.uncertainty_ms,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        None
                    });
                    if let Ok(mut slot) = input_channel.lock() {
                        *slot = Some(channel);
                    }
                    if let Some(telemetry) = &input_telemetry {
                        telemetry.event(CandidateEvent::InputChannelReady {
                            ordered: true,
                            reliable: true,
                        });
                    }
                }
            ),
        );

        this.present_pacer = Some(present_pacer);
        this.present_worker = present_worker;
        Ok(this)
    }

    pub(super) fn audio(
        signal_tx: mpsc::UnboundedSender<OutgoingSignal>,
        fatal_tx: mpsc::UnboundedSender<FatalReason>,
        observer: Arc<dyn SessionObserver>,
        telemetry: Option<CandidateTelemetry>,
        config: crate::media_candidate::CandidateConfig,
        terms: &SessionTerms,
    ) -> anyhow::Result<Self> {
        let this = Self::base(
            PeerConnectionId::Audio,
            signal_tx,
            fatal_tx.clone(),
            observer,
            telemetry,
            config,
            terms,
        )?;
        // Weak, as for video.
        let pipeline = this.pipeline.downgrade();
        let attached = Arc::new(AtomicBool::new(false));
        let audio_telemetry = this.telemetry.clone();
        let audio_recovery = this.recovery.clone();
        let audio_observer = this.observer.clone();
        let audio_probe = this.audio_probe.clone();
        this.webrtc.connect_pad_added(move |_webrtc, pad| {
            let Some(pipeline) = pipeline.upgrade() else {
                return;
            };
            #[cfg(debug_assertions)]
            super::audio_trace::note(&pipeline, "audio", pad);
            if let Err(error) = run_gstreamer_callback(|| {
                if pad.direction() != gst::PadDirection::Src
                    || attached.swap(true, Ordering::SeqCst)
                {
                    return Ok(());
                }
                observe_selected_pair_changes(
                    pad,
                    PeerConnectionId::Audio,
                    audio_recovery.clone(),
                    audio_observer.clone(),
                    audio_telemetry.clone(),
                )?;
                attach_audio_branch(&pipeline, pad, &audio_probe)?;
                if let Some(telemetry) = &audio_telemetry {
                    telemetry.event(CandidateEvent::TrackReady {
                        track: TrackKind::Audio,
                    });
                }
                Ok(())
            }) {
                let _ = fatal_tx.send(FatalReason::Pipeline(format!(
                    "audio branch failed: {error:#}"
                )));
            }
        });
        Ok(this)
    }

    /// Put this pipeline on a clock and a running-time origin shared with its sibling.
    ///
    /// Video and audio are deliberately separate `GstPipeline`s (separate peer connections —
    /// `signaling.md` splits them so the browser cannot A/V-clock-couple video playout to the
    /// audio jitter buffer). Separate pipelines normally means separate clocks *and* separate
    /// base times, and once `osxaudiosink` is clocked (`sync=true`, MED-04) while video is
    /// presented on the display link, two independent time bases put no bound on how far apart
    /// they drift over a session.
    ///
    /// The fix is the minimum that bounds it: one `GstSystemClock` for both, one explicit base
    /// time, and `start-time = NONE` so neither pipeline re-derives its own base time on the
    /// next state change. A buffer's running time then means the same thing on both sides, so
    /// the offset between them is fixed at whatever the negotiated buffer depths differ by
    /// rather than accumulating.
    ///
    /// What this deliberately does **not** do is couple the two: no shared jitter buffer, no
    /// RTCP-SR-driven A/V sync pulling video playout toward audio. The spec rejects that, and it
    /// is the latency Quasar split the peer connections to escape.
    pub(super) fn share_clock(&self, clock: &gst::Clock, base_time: gst::ClockTime) {
        share_pipeline_clock(&self.pipeline, clock, base_time);
    }

    pub(super) fn play(&self) -> anyhow::Result<()> {
        #[cfg(debug_assertions)]
        super::audio_trace::note_play(&self.pipeline, self.peer.as_str());
        self.pipeline
            .set_state(gst::State::Playing)
            .map(|_| ())
            .map_err(|error| {
                anyhow::anyhow!("{} pipeline failed to play: {error:?}", self.peer.as_str())
            })
    }

    pub(super) fn set_present_pacing(&self, enabled: bool) {
        if let Some(pacer) = &self.present_pacer {
            pacer.set_paced(enabled);
        }
    }

    pub(super) fn present_tick(&self) {
        if let Some(pacer) = &self.present_pacer {
            pacer.tick();
        }
    }

    pub(super) fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        if let Some(pacer) = &self.present_pacer {
            pacer.reconfigure_surface(width_px, height_px, generation);
        }
    }

    /// The shell's real presentation surface arrived after this peer's `Attach`/`Reattach` already
    /// went out headless (`Player::attach_surface`'s "rebind" case, `CandidateCommand::
    /// RebindSurface`): ask the platform to build a fresh sink from `surface` and hand it to the
    /// present worker to swap in, in place, on its next wake-up.
    ///
    /// Best-effort and non-fatal, like `set_audio_output`/`set_microphone` above: a platform with
    /// nothing to rebind (no present worker for this peer at all, or a platform that does not
    /// implement a live surface swap) is reported through `diagnose` rather than torn down over a
    /// presentation-only failure — the session keeps running on whatever it already had.
    pub(super) fn rebind_presentation_surface(
        &self,
        surface: crate::media_candidate::NativeSurface,
    ) {
        let Some(pacer) = &self.present_pacer else {
            self.diagnose(
                "cannot rebind the presentation surface: no present worker for this session".into(),
            );
            return;
        };
        match platform::rebind_presentation_surface(pacer, &surface) {
            Ok(()) => {
                if let Some(telemetry) = &self.telemetry {
                    telemetry.event(CandidateEvent::Diagnostic {
                        message: "presentation surface rebind requested".into(),
                    });
                }
            }
            Err(error) => self.diagnose(format!("presentation surface rebind failed: {error}")),
        }
    }

    /// Apply a host offer, or defer it when one is already being applied.
    ///
    /// `set-remote-description` and the `create-answer` that follows it are both asynchronous:
    /// each returns immediately and completes on a GStreamer thread. A second offer arriving in
    /// that window used to start a *second* exchange on the same `webrtcbin`, with the first still
    /// outstanding. webrtcbin does not serialise them: one promise is abandoned, `create-answer`
    /// is never reached, and the client never answers the offer at all — the session then sits in
    /// `Signaling` until the recovery ladder gives up.
    ///
    /// Deferral is latest-wins. An offer superseded before it was ever applied describes a session
    /// state that no longer exists, so keeping it would answer a question nobody is still asking.
    /// Attach the test probe; it records this build and watches this pipeline's exchanges.
    #[cfg(test)]
    pub(super) fn with_probe(mut self, probe: Option<Arc<EngineProbe>>) -> Self {
        if let Some(probe) = &probe {
            probe.pipeline_built(
                self.peer,
                self.offer_in_flight.clone(),
                self.queued_offer.clone(),
                &self.pipeline,
                &self.webrtc,
            );
        }
        self.probe = probe;
        self
    }

    pub(super) fn accept_offer(&self, sdp: &str, epoch: u64) -> anyhow::Result<()> {
        #[cfg(test)]
        if let Some(probe) = &self.probe {
            probe.offer_admitted(self.peer, epoch);
        }
        match admit_offer(&self.offer_in_flight, &self.queued_offer, sdp, epoch)? {
            OfferAdmission::ApplyNow => self.offer_applier().apply(sdp, epoch),
            OfferAdmission::Defer { superseded } => {
                crate::log_line!(
                    "photon-gstreamer: {} re-offer deferred until the offer in flight completes{}",
                    self.peer.as_str(),
                    if superseded {
                        " (superseding an earlier deferred offer)"
                    } else {
                        ""
                    }
                );
                Ok(())
            }
        }
    }

    /// Whether this peer connection has answered the offer it is currently applying.
    ///
    /// `false` between an offer arriving and its answer going out — the window in which asking the
    /// host for a fresh negotiation makes it re-offer into an outstanding `create-answer`.
    pub(super) fn answer_sent(&self) -> bool {
        self.answer_sent.load(Ordering::SeqCst)
    }

    /// The clonable handle the asynchronous offer/answer exchange runs on.
    pub(super) fn offer_applier(&self) -> OfferApplier {
        OfferApplier {
            #[cfg(test)]
            probe: self.probe.clone(),
            peer: self.peer,
            pipeline: self.pipeline.clone(),
            webrtc: self.webrtc.clone(),
            signal_tx: self.signal_tx.clone(),
            driver: self.driver.clone(),
            fatal_tx: self.fatal_tx.clone(),
            advertised: self.advertised,
            telemetry: self.telemetry.clone(),
            abs_capture_time_ext_id: self.abs_capture_time_ext_id.clone(),
            remote_description_set: self.remote_description_set.clone(),
            pending_remote_ice: self.pending_remote_ice.clone(),
            microphone: self.microphone.clone(),
            microphone_pending: self.microphone_pending.clone(),
            microphone_negotiated: self.microphone_negotiated.clone(),
            microphone_attempted: self.microphone_attempted.clone(),
            offer_in_flight: self.offer_in_flight.clone(),
            queued_offer: self.queued_offer.clone(),
            answer_sent: self.answer_sent.clone(),
            local_candidates: self.local_candidates.clone(),
            answers_sent: self.answers_sent.clone(),
        }
    }

    pub(super) fn add_ice(&self, candidate: IceCandidate) -> anyhow::Result<()> {
        let mut pending = self
            .pending_remote_ice
            .lock()
            .map_err(|_| anyhow::anyhow!("pending remote ICE lock poisoned"))?;
        if self.remote_description_set.load(Ordering::SeqCst) {
            let index = inbound_mline_index(&self.webrtc, &candidate);
            self.webrtc
                .emit_by_name::<()>("add-ice-candidate", &[&index, &candidate.candidate]);
        } else {
            pending.push(candidate);
        }
        Ok(())
    }

    pub(super) fn apply_inbound(&self, frame: SignalingFrame) -> anyhow::Result<bool> {
        if let SignalingFrame::Offer { sdp, .. } = &frame {
            if let Some(telemetry) = &self.telemetry {
                telemetry.event(CandidateEvent::SdpObserved {
                    peer: candidate_peer(self.peer),
                    role: SdpRole::HostOffer,
                    signature: normalize_sdp(sdp)?,
                });
            }
        }
        let actions = self
            .driver
            .lock()
            .map_err(|_| anyhow::anyhow!("signaling driver lock poisoned"))?
            .on_frame(frame);
        if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
            crate::log_line!(
                "photon-gstreamer: {} driver actions = [{}]",
                self.peer.as_str(),
                actions
                    .iter()
                    .map(|action| match action {
                        SignalingAction::SetRemoteDescription { .. } => {
                            "SetRemoteDescription".to_string()
                        }
                        // The epoch is the interesting part: it is what says whether the answer
                        // this asks for will still be the current one when it arrives.
                        SignalingAction::CreateAnswer { epoch } => format!("CreateAnswer({epoch})"),
                        SignalingAction::AddRemoteIce { .. } => "AddRemoteIce".to_string(),
                        SignalingAction::Close { .. } => "Close".to_string(),
                        other => format!("{other:?}"),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let mut keep_running = true;
        let mut offer = None;
        let mut create_answer = None;
        for action in actions {
            match action {
                SignalingAction::SetRemoteDescription { sdp } => offer = Some(sdp),
                SignalingAction::CreateAnswer { epoch } => create_answer = Some(epoch),
                SignalingAction::AddRemoteIce { candidate } => self.add_ice(candidate)?,
                SignalingAction::Close { code } => {
                    let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
                        code: code.client_wire_code().into(),
                        reason: "signaling driver closed".into(),
                    };
                    let _ = self.signal_tx.send(OutgoingSignal {
                        message: Message::Close(Some(frame)),
                        answer_epoch: None,
                        // Policy hears the driver's code, not the wire's (`taken_over`: `4410`,
                        // sent as `1000`).
                        close_reported_as: Some(code.as_u16()),
                    });
                    keep_running = false;
                }
                // Policy decides what the error means (amendments 42 and 54). This used to fall
                // into the arm below, so any `error` frame from the host failed the engine with
                // "unexpected inbound signaling action" before its close could even be sent.
                SignalingAction::ReportError { message, code, pc } => {
                    if let Some(telemetry) = &self.telemetry {
                        telemetry.event(CandidateEvent::SignalingError {
                            peer: candidate_peer(pc),
                            code,
                            message,
                        });
                    }
                }
                other => {
                    return Err(anyhow::anyhow!(
                        "unexpected inbound signaling action: {other:?}"
                    ));
                }
            }
        }
        match (offer, create_answer) {
            (Some(sdp), Some(epoch)) => self.accept_offer(&sdp, epoch)?,
            (None, None) => {}
            _ => {
                return Err(anyhow::anyhow!(
                    "signaling driver emitted an incomplete offer"
                ))
            }
        }
        Ok(keep_running)
    }

    /// Apply a `SetMicrophone` command (MED-06).
    ///
    /// Never renegotiates: if the branch exists this is a valve (and possibly a source-device)
    /// change; if the audio offer has not arrived yet the request is held and applied on attach;
    /// if the offer arrived *without* a mic m-line the session was launched without microphone
    /// permission and the request is refused with a diagnostic rather than silently dropped.
    pub(super) fn set_microphone(&self, enabled: bool, device_id: Option<String>) {
        let mut slot = match self.microphone.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        let outcome = match slot.as_mut() {
            Some(branch) => match branch.apply(enabled, device_id) {
                Ok(()) => (enabled, None),
                // A device that will not open leaves the branch intact and muted; the user can
                // pick another one. Reported, never fatal (review item 6).
                Err(error) => (false, Some(format!("{error:#}"))),
            },
            None if self.microphone_attempted.load(Ordering::SeqCst) => (
                false,
                Some(
                    "no microphone was available when the session started; relaunch the session \
                     to use one"
                        .into(),
                ),
            ),
            None if self.microphone_negotiated.load(Ordering::SeqCst) => (
                false,
                Some("this session was not launched with microphone access".into()),
            ),
            // The audio offer has not arrived yet; hold the request and apply it on attach.
            None => {
                if let Ok(mut pending) = self.microphone_pending.lock() {
                    *pending = Some((enabled, device_id));
                }
                return;
            }
        };
        if let Some(error) = &outcome.1 {
            crate::log_line!(
                "photon-gstreamer: {} microphone request refused: {error}",
                self.peer.as_str()
            );
        }
        if let Some(telemetry) = &self.telemetry {
            telemetry.event(CandidateEvent::MicrophoneChanged {
                enabled: outcome.0,
                error: outcome.1,
            });
        }
    }

    /// UID of the currently selected microphone device, or `None` when no mic branch exists yet
    /// or the branch has never actually opened the device (see `MicrophoneBranch::
    /// resolved_device_uid` -- review #163 Critical: this used to read `device_id`, which stayed
    /// `None` for the whole session whenever nothing explicitly picked a device). The select
    /// loop's removal-watch poll reads this each tick to know what to compare against.
    pub(super) fn selected_microphone_device(&self) -> Option<String> {
        let slot = match self.microphone.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.as_ref()
            .and_then(|branch| branch.resolved_device_uid.clone())
    }

    /// Whether a microphone branch exists for this session at all -- i.e. the host's audio offer
    /// asked for one (`microphone_mline` was `Some`), regardless of whether it is currently
    /// enabled/muted. Gates the removal-watch poll: without this, a session launched *without* a
    /// microphone (no branch, `selected_microphone_device()` legitimately `None` forever) would
    /// still poll an empty device list every tick and -- now that `microphone_still_present`
    /// correctly treats an empty list as "not present" (review #163) -- could spuriously fire a
    /// removal event for a mic that was never there to begin with. Deliberately checks branch
    /// presence, not the (unconditionally-set-after-any-audio-offer) `microphone_negotiated`
    /// flag those other call sites read -- that flag only means "the offer has been processed",
    /// not "it asked for a microphone".
    pub(super) fn has_microphone_branch(&self) -> bool {
        let slot = match self.microphone.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.is_some()
    }

    /// The selected microphone device vanished mid-session (NCR-14 mic removal, engine side).
    ///
    /// Stops the branch the same way an explicit disable does -- valve shut, device closed, no
    /// half-configured capture left running against a device that is gone -- but deliberately
    /// does not go through [`Self::set_microphone`]/`CandidateEvent::MicrophoneChanged`: that
    /// event means "the user's request was applied, possibly with an error", and this is neither;
    /// it is the engine noticing an unplug on its own, which is `CandidateEvent::
    /// MicrophoneDeviceRemoved`, the event policy already has a dedicated, non-error handler for
    /// (see `Player::apply_candidate_event`). The branch's `device_id` is left untouched --
    /// [`MicrophoneBranch::apply`] only replaces it when a *new* device id is given, so replugging
    /// the same physical device and re-enabling later reopens the same one.
    pub(super) fn microphone_device_removed(&self) {
        let mut slot = match self.microphone.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(branch) = slot.as_mut() {
            if let Err(error) = branch.apply(false, None) {
                crate::log_line!(
                    "photon-gstreamer: {} microphone branch would not stop cleanly on device removal: {error:#}",
                    self.peer.as_str()
                );
            }
        }
        drop(slot);
        if let Some(telemetry) = &self.telemetry {
            telemetry.event(CandidateEvent::MicrophoneDeviceRemoved);
        }
    }

    /// A microphone device is available again after [`Self::microphone_device_removed`] --
    /// replug of the same device, or any input device appearing where none was. Only re-arms the
    /// picker (`CandidateEvent::MicrophoneDeviceAvailable`); never resumes capture on its own, so
    /// this needs no branch access at all.
    pub(super) fn microphone_device_available(&self) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.event(CandidateEvent::MicrophoneDeviceAvailable);
        }
    }

    /// Apply a `HoldStreamAudio`: the host's sound silent (`true`) or playing.
    pub(super) fn hold_stream_audio(&self, held: bool) {
        self.audio_probe.hold(held);
    }

    /// Apply a `SetAudioOutput` (NCR-14 story 30).
    ///
    /// Reports the outcome either way. A device that will not open leaves the session playing on
    /// the device it already had — an output device is not worth a stream.
    pub(super) fn set_audio_output(&self, device_uid: Option<String>) {
        let requested = device_uid.clone();
        let previous = self.audio_probe.selected_output();
        let outcome = match self.audio_probe.set_output_device(device_uid) {
            Ok(()) => (requested, None),
            Err(error) => {
                // `replace_output_sink` opens the device before it unplumbs anything, and puts
                // the old sink back if the swap itself fails — so the previous device is still
                // rendering. Reasserting a *different* one here would replace a working sink to
                // no purpose; the state is corrected instead, and the failure reported.
                if let Ok(mut selected) = self.audio_probe.selected_output.lock() {
                    selected.clone_from(&previous);
                }
                (previous, Some(format!("{error:#}")))
            }
        };
        if let Some(error) = &outcome.1 {
            crate::log_line!(
                "photon-gstreamer: {} audio output request refused: {error}",
                self.peer.as_str()
            );
        }
        if let Some(telemetry) = &self.telemetry {
            telemetry.event(CandidateEvent::AudioOutputChanged {
                device: outcome.0,
                error: outcome.1,
            });
        }
    }

    pub(super) fn diagnose(&self, message: String) {
        crate::log_line!("photon-gstreamer: {} {message}", self.peer.as_str());
        if let Some(telemetry) = &self.telemetry {
            telemetry.event(CandidateEvent::Diagnostic { message });
        }
    }

    /// Retarget this peer connection's receive jitter buffers.
    ///
    /// **Video only.** The controller reads video present-interval sigma, so applying its target
    /// to the audio buffer would be steering one stream by another stream's health signal; audio
    /// keeps the fixed depth [`configure_jitter_buffer`] gave it. Calling this on the audio PC is
    /// a no-op rather than an error, so the engine tick can stay uniform.
    pub(super) fn apply_playout_target(&self, target_ms: u32) {
        if self.peer != PeerConnectionId::Video {
            return;
        }
        // Buffers webrtcbin creates later start from the same place.
        self.webrtc.set_property("latency", target_ms);
        let buffers = match self.jitter_buffers.lock() {
            Ok(buffers) => buffers,
            Err(poisoned) => poisoned.into_inner(),
        };
        for buffer in buffers.iter() {
            buffer.set_property("latency", target_ms);
        }
    }

    /// Cumulative ULPFEC recovery for this peer, or `None` when no decoder was ever inserted.
    ///
    /// A session that never negotiated ULPFEC has no decoder and therefore no counter; reporting
    /// zero there would claim FEC recovered nothing when it was never in the pipeline at all.
    pub(super) fn fec_counters(&self) -> Option<FecCounters> {
        let decoders = match self.fec_decoders.lock() {
            Ok(decoders) => decoders,
            Err(poisoned) => poisoned.into_inner(),
        };
        total_fec_counters(&decoders)
    }

    /// Held receive-buffer depth in milliseconds, averaged over the adopted jitter buffers.
    ///
    /// `rtpjitterbuffer` reports fill as a percentage of its configured latency, so depth is
    /// `percent × latency`. That is the number the spec's story-45 check ("adaptation does not
    /// hide a growing buffer") needs alongside the target.
    pub(super) fn held_depth_ms(&self) -> Option<f64> {
        let buffers = self.jitter_buffers.lock().ok()?;
        if buffers.is_empty() {
            return None;
        }
        let total: f64 = buffers
            .iter()
            .map(|buffer| {
                let latency = f64::from(buffer.property::<u32>("latency"));
                let percent = f64::from(buffer.property::<i32>("percent").clamp(0, 100));
                latency * percent / 100.0
            })
            .sum();
        Some(total / buffers.len() as f64)
    }

    /// `rtpjitterbuffer`'s own `stats` structure, summed across whatever buffers this peer
    /// connection has adopted. There is normally exactly one (#audio-jitter-diagnostics reads
    /// this for the audio PC), but summing rather than picking the first is honest if webrtcbin
    /// ever builds more than one for a bundled connection.
    pub(super) fn jitter_buffer_stats(&self) -> Option<JitterBufferStats> {
        let buffers = self.jitter_buffers.lock().ok()?;
        if buffers.is_empty() {
            return None;
        }
        let mut total = JitterBufferStats::default();
        for buffer in buffers.iter() {
            let stats = buffer.property::<gst::Structure>("stats");
            total.num_pushed += stats.get::<u64>("num-pushed").unwrap_or(0);
            total.num_lost += stats.get::<u64>("num-lost").unwrap_or(0);
            total.num_late += stats.get::<u64>("num-late").unwrap_or(0);
            total.num_duplicates += stats.get::<u64>("num-duplicates").unwrap_or(0);
        }
        Some(total)
    }

    /// Ask webrtcbin for a stats snapshot (MED-18). Non-blocking: the reply lands in
    /// [`Self::stats`] on a GStreamer thread and the next tick reads it.
    pub(super) fn poll_stats(&self) {
        let slot = self.stats.clone();
        let peer = self.peer;
        let dumped = self.stats_dumped.clone();
        let ice_pair_log = self.ice_pair_log.clone();
        let ice_path = self.ice_path.clone();
        let telemetry = self.telemetry.clone();
        let promise = gst::Promise::with_change_func(move |reply| {
            let _ = run_gstreamer_callback(|| {
                let Ok(Some(stats)) = reply else {
                    return Ok(());
                };
                let parsed = PeerStats::from_structure(stats);
                if let (Some(telemetry), Some(path)) = (
                    telemetry.as_ref(),
                    selected_ice_path(&parse_selected_ice_pair(stats)),
                ) {
                    if is_new_path(&ice_path, path) {
                        telemetry.event(CandidateEvent::IcePathObserved {
                            peer: candidate_peer(peer),
                            path,
                        });
                    }
                }
                if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
                    crate::log_line!("photon-gstreamer: {} stats {parsed:?}", peer.as_str());
                    log_ice_candidate_pair(
                        peer,
                        stats,
                        IcePairLogTrigger::StatsPoll,
                        None,
                        &ice_pair_log,
                    );
                    // If nothing parsed, say what was actually there — once. A silent all-`None`
                    // reading looks exactly like a healthy idle link, which is how the first live
                    // run reported no loss on a connection that was failing.
                    let has_inbound = stats.iter().any(|(_, value)| {
                        value
                            .get::<gst::Structure>()
                            .is_ok_and(|entry| stats_section(&entry).contains("inbound"))
                    });
                    if has_inbound
                        && parsed == PeerStats::default()
                        && !dumped.swap(true, Ordering::SeqCst)
                    {
                        crate::log_line!(
                            "photon-gstreamer: {} get-stats sections (no field parsed): {}",
                            peer.as_str(),
                            stats_shape(stats)
                        );
                    }
                }
                if let Ok(mut slot) = slot.lock() {
                    *slot = parsed;
                }
                Ok(())
            });
        });
        self.webrtc
            .emit_by_name::<()>("get-stats", &[&None::<gst::Pad>, &promise]);
    }

    /// Add the servers of `plan` to a running peer connection, for any later gather. They are only
    /// ever added, so the ones already there still count in what the video peer reports.
    pub(super) fn add_ice_servers(&self, mut plan: crate::relay::IcePlan) {
        configure_ice_servers(&self.webrtc, &mut plan);
        if self.peer != PeerConnectionId::Video {
            return;
        }
        {
            let mut tracker = self
                .ice_pair_log
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            tracker.relays = tracker.relays.with(plan.summary);
            plan.summary = tracker.relays;
        }
        report_relays(self.telemetry.as_ref(), &plan);
    }

    /// The video branch's counts, once it has attached (#42).
    pub(super) fn video_flow(&self) -> Option<FlowReading> {
        self.video_flow
            .lock()
            .ok()?
            .as_ref()
            .map(VideoFlow::reading)
    }

    /// Ask the sender for a keyframe through RTCP (PLI/FIR). `false` before the video branch has
    /// attached, or if nothing upstream handled the request.
    pub(super) fn request_keyframe(&self) -> bool {
        let flow = self.video_flow.lock().ok().and_then(|slot| slot.clone());
        flow.is_some_and(|flow| flow.request_keyframe())
    }

    pub(super) fn stats(&self) -> PeerStats {
        self.stats
            .lock()
            .map(|stats| *stats)
            .unwrap_or_else(|poisoned| *poisoned.into_inner())
    }

    /// Ask the host for a fresh negotiation on this peer connection.
    ///
    /// Returns whether an attempt was actually issued. A restart already in flight is not one:
    /// the caller must not count it against any budget of its own, or a first-frame timer that
    /// happens to fire during an ICE outage would burn the whole allowance without a single
    /// restart reaching the host (review item 7). The in-flight attempt has its own deadline and
    /// escalates on its own.
    pub(super) fn request_restart_ice(&self) -> anyhow::Result<bool> {
        // Held after `takeover_rate_limited`: not issued, and not in flight either.
        if self.recovery.held() {
            return Ok(false);
        }
        if self.recovery.active.swap(true, Ordering::SeqCst) {
            return Ok(false);
        }
        // With the budget spent this sends nothing and leaves `active` set with a deadline due
        // now, so the service tick reports exhaustion exactly once.
        arm_recovery_attempt(
            self.peer,
            &self.recovery,
            &self.signal_tx,
            &self.driver,
            &self.remote_description_set,
            &self.pending_remote_ice,
            Some(&self.observer),
            self.telemetry.as_ref(),
        )
    }

    /// #64: if this peer connection reported `Failed` and has heard no media for longer than the
    /// host's ICE outlives an outage ([`RecoveryState::host_ice_lost`]), end its recovery now
    /// instead of waiting out the `restart_ice` attempts still left: the deadline is made due, so
    /// the next [`Self::service`] reports `RecoveryExhausted` and policy rebuilds the peer
    /// connections. Covers an attempt already in flight, and a `Connected` from libnice that
    /// completed one with nothing arriving. Not while signaling is being replaced (the
    /// re-attach's open resumes it, and the next tick decides) or while a `takeover_rate_limited`
    /// window is held. Returns whether it decided so now (once per decision).
    pub(super) fn end_recovery_if_host_ice_lost(&self) -> bool {
        if !self.recovery.signaling_available.load(Ordering::SeqCst)
            || self.recovery.held()
            || !self.recovery.host_ice_lost()
        {
            self.recovery.note_rebuild_hold_expired(self.peer);
            return false;
        }
        // TEST-ONLY (`test-hold-rebuild`): the engine's own rebuild is held; the ladder runs on.
        if self.recovery.defer_rebuild(self.peer, "host ICE lost") {
            return false;
        }
        let newly = !self.recovery.rebuild_due.swap(true, Ordering::SeqCst);
        self.recovery.active.store(true, Ordering::SeqCst);
        if let Ok(mut deadline) = self.recovery.deadline.lock() {
            *deadline = Some(Instant::now());
        }
        newly
    }

    /// Send no `restart_ice` of this peer's own accord for `duration` (ACC-40). See
    /// [`crate::media_candidate::CandidateCommand::HoldIceRestarts`].
    pub(super) fn hold_restarts(&self, duration: Duration) {
        if let Ok(mut until) = self.recovery.held_until.lock() {
            *until = Some(Instant::now() + duration);
        }
    }

    /// End a hold: policy is asking for the restart itself.
    pub(super) fn release_restart_hold(&self) {
        if let Ok(mut until) = self.recovery.held_until.lock() {
            *until = None;
        }
    }

    /// Re-arm an idle (previously exhausted) audio peer when policy schedules a delayed audio
    /// retry. Never clears `restart_unanswered`, so one unanswered `restart_ice` per connection
    /// per socket is still enforced.
    pub(super) fn rearm_if_disarmed(&self) {
        if !self.recovery.active.load(Ordering::SeqCst) {
            self.recovery.attempts.store(0, Ordering::SeqCst);
            self.recovery.rebuild_due.store(false, Ordering::SeqCst);
            self.recovery.ice_failed.store(false, Ordering::SeqCst);
        }
    }

    /// One recovery attempt ran out of time (MED-10).
    ///
    /// The candidate's job ends at the edge of its budget: retry the mechanical restart while
    /// attempts remain, and otherwise report [`CandidateEvent::RecoveryExhausted`] and stop.
    /// Whether to re-mint a token and reattach is the policy layer's decision, taken from that
    /// event and from the terminal error this returns (review item 8).
    pub(super) fn escalate_recovery(&self) -> anyhow::Result<()> {
        let spent = self.recovery.attempts.load(Ordering::SeqCst) as u32;
        // TEST-ONLY (`test-hold-rebuild`, never in a shipped build): while the engine's own
        // rebuild is held, the host-ICE-lost rule does not end the ladder, and a spent ladder
        // waits for the hold's end before it reports `RecoveryExhausted`.
        let rebuild_held = self.recovery.rebuild_held();
        if !rebuild_held {
            self.recovery.note_rebuild_hold_expired(self.peer);
        }
        // #64: once the host's ICE has failed too, the attempts left cannot help either. The
        // latch carries a decision the engine already took, whatever was heard since.
        let host_ice_lost = !rebuild_held
            && (self.recovery.rebuild_due.load(Ordering::SeqCst) || self.recovery.host_ice_lost());
        if host_ice_lost || spent >= self.recovery.config.ice_restart_attempts {
            if let Some(until) = self.recovery.defer_exhaustion(self.peer) {
                // Still in flight, due again when the hold ends.
                if let Ok(mut deadline) = self.recovery.deadline.lock() {
                    *deadline = Some(until);
                }
                return Ok(());
            }
            if self.recovery.exhaustion_was_deferred() && self.recovery.held() {
                // TEST-ONLY: the deferred exhaustion came due inside a `takeover_rate_limited`
                // window. The engine takes no decision of its own there (as `arm_recovery_attempt`
                // and `end_recovery_if_host_ice_lost` do not): nothing in flight, nothing reported.
                // Policy's own `restart_ice` after the window finds the ladder spent and reports
                // `RecoveryExhausted` then.
                self.recovery.active.store(false, Ordering::SeqCst);
                if let Ok(mut deadline) = self.recovery.deadline.lock() {
                    *deadline = None;
                }
                crate::log_line!(
                    "photon-gstreamer: TEST-ONLY: {} rebuild hold expired inside the host's takeover window; policy's retry decides",
                    self.peer.as_str()
                );
                return Ok(());
            }
            self.recovery.clear_exhausted_hold();
            if let Some(telemetry) = &self.telemetry {
                telemetry.event(CandidateEvent::RecoveryExhausted {
                    peer: candidate_peer(self.peer),
                    attempts: spent,
                });
            }
            if self.peer == PeerConnectionId::Audio {
                // Only the video peer decides session recovery: an exhausted audio peer never
                // tears down healthy video. Disarm recovery so this reports once; policy surfaces
                // the non-fatal "continuing without sound" problem.
                self.recovery.active.store(false, Ordering::SeqCst);
                if let Ok(mut deadline) = self.recovery.deadline.lock() {
                    *deadline = None;
                }
                self.diagnose(format!(
                    "audio ICE recovery exhausted after {spent} attempts; continuing without sound"
                ));
                return Ok(());
            }
            self.diagnose(if host_ice_lost {
                format!(
                    "ICE failed with no media for {} s after {spent} attempts; the host cannot restart ICE, so new peer connections are a policy decision",
                    self.recovery.host_ice_lost_after.as_secs()
                )
            } else {
                format!("ICE recovery exhausted after {spent} attempts; reattach is a policy decision")
            });
            return Err(anyhow::Error::new(RecoveryExhaustedStop {
                peer: self.peer,
                attempts: spent,
                timeout_ms: self.recovery.config.ice_restart_timeout.as_millis(),
            }));
        }
        arm_recovery_attempt(
            self.peer,
            &self.recovery,
            &self.signal_tx,
            &self.driver,
            &self.remote_description_set,
            &self.pending_remote_ice,
            None,
            self.telemetry.as_ref(),
        )
        .map(|_| ())
    }

    /// Retire signaling state without altering the native PeerConnection or presentation.
    pub(super) fn suspend_signaling(&self) {
        self.recovery
            .signaling_available
            .store(false, Ordering::SeqCst);
        // A request on the old socket dies with it: the next socket may ask again.
        self.recovery.offer_received();
        // An attempt in flight loses its request with the socket; it is owed again on the next.
        if self.recovery.active.swap(false, Ordering::SeqCst) {
            self.recovery.deferred.store(true, Ordering::SeqCst);
        }
        if let Ok(mut deadline) = self.recovery.deadline.lock() {
            *deadline = None;
        }
        if let Ok(mut queued) = self.queued_offer.lock() {
            *queued = None;
        }
        if let Ok(mut driver) = self.driver.lock() {
            driver.on_ws_close(1006);
            self.answer_sent.store(false, Ordering::SeqCst);
        }
    }

    pub(super) fn resume_signaling(&self) {
        // Continuing the epoch prevents an old create-answer promise from matching the next
        // socket's first offer. Keep offer_in_flight claimed until its old promise completes.
        if let Ok(mut driver) = self.driver.lock() {
            *driver = SignalingDriver::for_pc_continuing(
                self.peer,
                driver.offer_epoch().saturating_add(1),
            );
            self.answer_sent.store(false, Ordering::SeqCst);
        }
        self.remote_description_set.store(false, Ordering::SeqCst);
        if let Ok(mut pending) = self.pending_remote_ice.lock() {
            pending.clear();
        }
        self.recovery.active.store(false, Ordering::SeqCst);
        self.recovery.offer_received();
        self.recovery.rebuild_due.store(false, Ordering::SeqCst);
        self.recovery.clear_exhausted_hold();
        self.recovery.attempts.store(0, Ordering::SeqCst);
        if let Ok(mut restored_at) = self.recovery.restored_at.lock() {
            *restored_at = None;
        }
        if let Ok(mut deadline) = self.recovery.deadline.lock() {
            *deadline = None;
        }
        if let Ok(mut started) = self.recovery.started.lock() {
            *started = None;
        }
        self.recovery
            .signaling_available
            .store(true, Ordering::SeqCst);
    }

    /// Whether this peer connection's ICE dropped, or had a restart in flight, while signaling was
    /// down, so a `restart_ice` is owed on the new socket. Clears the record.
    pub(super) fn take_deferred_recovery(&self) -> bool {
        self.recovery.deferred.swap(false, Ordering::SeqCst)
    }

    pub(super) fn observe_ws_close(&self, code: u16) -> CloseCode {
        if let Ok(mut driver) = self.driver.lock() {
            driver.on_ws_close(code)
        } else {
            CloseCode::from_u16(code)
        }
    }

    /// Periodic pipeline service. Fatal messages no longer wait for this tick — the bus watch
    /// installed in [`Self::base`] forwards them the instant they are posted (MED-07). What is
    /// left here is work that must not run inside a sync bus handler.
    pub(super) fn service(&self) -> anyhow::Result<()> {
        if self.latency_dirty.swap(false, Ordering::SeqCst) {
            let _ = self.pipeline.recalculate_latency();
        }
        if self.microphone_failed.swap(false, Ordering::SeqCst) {
            // #69: a microphone that failed after it was attached is a microphone gone. One that
            // never attached was already reported unavailable when it would not stage.
            let attached = self
                .microphone
                .lock()
                .map(|slot| slot.is_some())
                .unwrap_or(false);
            if attached {
                self.microphone_device_removed();
            }
        }
        if self.clock_lost.swap(false, Ordering::SeqCst) {
            // The documented recovery: only a PAUSED -> PLAYING transition re-selects a clock.
            restore_clock(&self.pipeline, self.peer);
        }
        // The bus watch passes on everything it did not consume, so something has to keep the
        // queue bounded. Nothing here reads those messages — they are on the bus so that a
        // future consumer or `gst-debug` tooling can — but an unpopped bus grows without limit.
        if let Some(bus) = self.pipeline.bus() {
            while bus.timed_pop(gst::ClockTime::ZERO).is_some() {}
        }
        if self.recovery.signaling_available.load(Ordering::SeqCst)
            && self
                .recovery
                .deadline
                .lock()
                .ok()
                .and_then(|deadline| *deadline)
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            if self.recovery.active.load(Ordering::SeqCst) {
                self.escalate_recovery()?;
            } else if let Ok(mut deadline) = self.recovery.deadline.lock() {
                // A completion (the ticker's decoded frames, or a `Connected`) landed while an
                // attempt was being armed on another thread, and the arm set its deadline after
                // the completion cleared it. Nothing is in flight: the deadline is stale.
                *deadline = None;
            }
        }
        Ok(())
    }

    pub(super) fn shutdown(mut self) {
        self.stop_pipeline();
    }

    pub(super) fn stop_pipeline(&mut self) {
        // Android's decoder thread may need long to stop. Its time begins now, beside the pipeline's.
        #[cfg(all(target_os = "android", feature = "gstreamer-android"))]
        if let Some(pacer) = &self.present_pacer {
            pacer.begin_stop();
        }
        if self.pipeline.set_state(gst::State::Null).is_err() && !self.refused_to_stop {
            // An element refused, so others may not have been stopped, webrtcbin's thread among them.
            // Nothing may be freed under a running thread: this pipeline stays for good.
            self.refused_to_stop = true;
            std::mem::forget(self.pipeline.clone());
            let state: &'static str = self.pipeline.current_state().name().as_str();
            engine_log(
                LogLevel::Error,
                LogText::of(&[
                    &self.peer.as_str(),
                    &" pipeline did not stop, and is kept in state ",
                    &state,
                ]),
            );
        }
        if self.peer == PeerConnectionId::Audio {
            // #329's start window: its raised thresholds go with the pipeline.
            super::audio_watch::StartWarnings::close();
        }
        if let Some(pacer) = self.present_pacer.take() {
            pacer.stop();
        }
        if let Some(worker) = self.present_worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for PeerPipeline {
    fn drop(&mut self) {
        self.stop_pipeline();
    }
}

/// Whether a bus message's source path is in the microphone branch, whose elements all carry the
/// `microphone-` prefix (`microphone-source*`, `microphone-valve`, `microphone-convert`,
/// `microphone-resample`, `microphone-encoder`, `microphone-payloader`, `microphone-capsfilter`,
/// and any child elements beneath them) (#69).
pub(super) fn is_microphone_branch(path: &str) -> bool {
    path.split('/').any(|segment| {
        segment
            .split_once(':')
            .is_some_and(|(_, name)| name.starts_with("microphone-"))
    })
}

/// What the diagnostics log gets of a bus message: the error's domain and code, and the kind of
/// element that posted it. Its sentence can name a server, a device or a path, and is in the
/// app's log on stderr alone.
fn bus_report(
    peer: PeerConnectionId,
    what: &'static str,
    error: &gst::glib::Error,
    source: Option<&gst::Object>,
) -> LogText {
    // Both names are ones a library registered once for the life of the process.
    let domain: &'static str = error.domain().as_str().as_str();
    let element: &'static str = source.map_or("no element", |source| source.type_().name());
    LogText::of(&[
        &peer.as_str(),
        &what,
        &domain,
        &" ",
        &error.code(),
        &" from ",
        &element,
    ])
}

/// Whether an error that `source` posted is a video decoder's own failure. At the end of a stream it
/// got no whole picture of, a decoder posts one too, and that says nothing about the decoder.
fn is_decoder_failure(source: &gst::Object) -> bool {
    source
        .downcast_ref::<gst::Element>()
        .filter(|element| is_video_decoder(element))
        .is_some_and(|decoder| {
            let upstream = decoder.static_pad("sink").and_then(|pad| pad.peer());
            let ended =
                upstream.is_some_and(|pad| pad.sticky_event::<gst::event::Eos>(0).is_some());
            !ended
        })
}

/// Its factory's class says so (`Codec/Decoder/Video/Hardware`). An element that only hands
/// compressed video on, as a parser or a depayloader does, is none.
fn is_video_decoder(element: &gst::Element) -> bool {
    element
        .factory()
        .and_then(|factory| {
            factory
                .metadata(gst::ELEMENT_METADATA_KLASS)
                .map(str::to_owned)
        })
        .is_some_and(|class| names_a_video_decoder(&class))
}

fn names_a_video_decoder(class: &str) -> bool {
    let has = |word| class.split('/').any(|part| part == word);
    has("Decoder") && has("Video")
}

/// Forward pipeline errors and EOS the moment GStreamer posts them (MED-07).
///
/// A sync handler runs on the posting streaming thread, so it must not block or re-enter the
/// pipeline. Sending on an unbounded channel and flipping an atomic satisfy that; the
/// `recalculate_latency` a `Latency` message asks for is deferred to [`PeerPipeline::service`].
///
/// Only the messages this handler has genuinely consumed are dropped (review item 13). Everything
/// else is passed on to the bus queue: `NeedContext`/`HaveContext` in particular must reach
/// whoever asked for the context, and dropping `StateChanged`, `StreamStatus` or `Application`
/// wholesale would silently disable any future bus consumer, including `gst-debug` tooling.
pub(super) fn attach_bus_watch(
    pipeline: &gst::Pipeline,
    peer: PeerConnectionId,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
    latency_dirty: Arc<AtomicBool>,
    clock_lost: Arc<AtomicBool>,
    microphone_failed: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let bus = pipeline
        .bus()
        .ok_or_else(|| anyhow::anyhow!("{} pipeline has no bus", peer.as_str()))?;
    bus.set_sync_handler(move |_bus, message| {
        use gst::MessageView;
        match message.view() {
            MessageView::Error(error)
                if is_microphone_branch(
                    &error.src().map(|src| src.path_string()).unwrap_or_default(),
                ) =>
            {
                // #69: the microphone is optional. A capture device that will not open (a Mac
                // with no input device, one unplugged) posts its error here, but the branch has
                // already reported the microphone unavailable and the stream must outlive it.
                let line = format!(
                    "{} microphone error from {} (not fatal): {} ({:?})",
                    peer.as_str(),
                    error.src().map(|src| src.path_string()).unwrap_or_default(),
                    error.error(),
                    error.debug(),
                );
                crate::log_line!("photon-gstreamer: {line}");
                engine_log(
                    LogLevel::Warning,
                    bus_report(
                        peer,
                        " microphone error (not fatal): ",
                        &error.error(),
                        error.src(),
                    ),
                );
                microphone_failed.store(true, Ordering::SeqCst);
            }
            MessageView::Error(error) => {
                engine_log(
                    LogLevel::Error,
                    bus_report(peer, " pipeline error: ", &error.error(), error.src()),
                );
                let message = format!(
                    "{} pipeline error from {}: {} ({:?})",
                    peer.as_str(),
                    error.src().map(|src| src.path_string()).unwrap_or_default(),
                    error.error(),
                    error.debug(),
                );
                let _ = fatal_tx.send(if error.src().is_some_and(is_decoder_failure) {
                    FatalReason::DecoderFailed(message)
                } else {
                    FatalReason::Pipeline(message)
                });
            }
            MessageView::Eos(_) => {
                engine_log(
                    LogLevel::Error,
                    LogText::of(&[&peer.as_str(), &" pipeline reached EOS"]),
                );
                let _ = fatal_tx.send(FatalReason::Pipeline(format!(
                    "{} pipeline reached EOS",
                    peer.as_str()
                )));
            }
            // A warning used to go to stderr and nowhere else, which put it out of reach of the
            // one person who can report the fault. It goes to both now (NCR-15), and only stderr
            // gets its sentence.
            MessageView::Warning(warning) => {
                let line = format!(
                    "{} warning: {} ({:?})",
                    peer.as_str(),
                    warning.error(),
                    warning.debug(),
                );
                crate::log_line!("photon-gstreamer: {line}");
                engine_log(
                    LogLevel::Warning,
                    bus_report(peer, " warning: ", &warning.error(), warning.src()),
                );
            }
            MessageView::Latency(_) => latency_dirty.store(true, Ordering::SeqCst),
            // A clock provider went away. With `use_clock` forcing the shared GstSystemClock this
            // should not happen — belt and braces for the case where it does, since the only way
            // back from a lost clock is a PAUSED -> PLAYING cycle to re-select one, and a
            // pipeline that never does it runs on without a clock and skews silently.
            MessageView::ClockLost(_) => {
                crate::log_line!("photon-gstreamer: {} clock lost", peer.as_str());
                engine_log(
                    LogLevel::Error,
                    LogText::of(&[&peer.as_str(), &" clock lost"]),
                );
                clock_lost.store(true, Ordering::SeqCst);
            }
            _ => return gst::BusSyncReply::Pass,
        }
        // Error/Eos/Warning/Latency/ClockLost are fully handled above; anything else stays on
        // the bus.
        gst::BusSyncReply::Drop
    });
    Ok(())
}

/// Answer the sender's loss-recovery offer instead of ignoring it (MED-05).
///
/// Quasar negotiates NACK-driven RTX (`rtx-time=125`) and ULPFEC/RED on its video transceiver
/// (`node-agent/src/session/pipeline/webrtc.rs`). Without `do-nack` the client never emits the
/// NACKs that RTX exists to answer, and without `fec-type` webrtcbin has no reason to keep the
/// `red`/`ulpfec` payload types in the answer or to insert `rtpulpfecdec` on the receive path.
///
/// Fails open, like the sender's twin: a transceiver without these properties logs and continues
/// rather than killing an otherwise healthy session.
pub(super) fn configure_receive_transceiver(
    peer: PeerConnectionId,
    transceiver: &gst_webrtc::WebRTCRTPTransceiver,
) {
    if transceiver.property::<gst_webrtc::WebRTCKind>("kind") == gst_webrtc::WebRTCKind::Audio {
        // Opus carries its own in-band FEC and PLC; RTX/ULPFEC belong to the video branch only.
        return;
    }
    let mut enabled: Vec<&str> = Vec::new();
    if transceiver.find_property("do-nack").is_some() {
        transceiver.set_property("do-nack", true);
        enabled.push("do-nack");
    }
    if transceiver.find_property("fec-type").is_some() {
        // Enum property: `set_property_from_str`, matching the sender's own workaround for the
        // feature-gated `WebRTCFECType` binding.
        transceiver.set_property_from_str("fec-type", "ulp-red");
        enabled.push("fec-type=ulp-red");
    }
    if enabled.is_empty() {
        crate::log_line!(
            "photon-gstreamer: {} transceiver exposes neither do-nack nor fec-type; the sender's RTX/ULPFEC cannot be answered",
            peer.as_str()
        );
    } else {
        crate::log_line!(
            "photon-gstreamer: {} receive transceiver loss recovery: {}",
            peer.as_str(),
            enabled.join(" ")
        );
    }
}

/// Pin one pipeline to a caller-chosen clock and running-time origin.
///
/// `set_start_time(NONE)` is the load-bearing part: without it the pipeline recomputes its own
/// base time on the next PAUSED -> PLAYING transition and silently discards the shared origin.
pub(super) fn share_pipeline_clock(
    pipeline: &gst::Pipeline,
    clock: &gst::Clock,
    base_time: gst::ClockTime,
) {
    pipeline.use_clock(Some(clock));
    pipeline.set_base_time(base_time);
    pipeline.set_start_time(gst::ClockTime::NONE);
}

/// Receive-buffer depth this peer connection opens at.
///
/// Video starts where the adaptive controller starts and moves from there; audio holds this for
/// the session (review item 1).
pub(super) fn opening_latency_ms(peer: PeerConnectionId) -> u32 {
    match peer {
        PeerConnectionId::Video => WEBRTC_LATENCY_MS,
        PeerConnectionId::Audio => audio_jitter_latency_ms(),
    }
}

/// Put one freshly built `rtpjitterbuffer` under this seam's policy.
///
/// The two peer connections get deliberately different treatment (review item 1):
///
/// - **Video** opens at the controller's start depth and drops on latency. Without
///   `drop-on-latency` the buffer grows past its configured latency under sustained late
///   arrival and the "target" stops bounding displayed latency at all — the whole point of the
///   controller. A discarded video frame is a stutter the controller then sees as sigma and
///   answers by re-inflating.
/// - **Audio** gets the [`crate::delay_budget`]'s jitter depth and explicitly does **not** drop
///   on latency. The controller's floor is 50 ms; dropping audio at 50 ms produces audible
///   clicks, and the controller has no audio health signal to notice it with. Late audio is
///   played late.
pub(super) fn configure_jitter_buffer(peer: PeerConnectionId, buffer: &gst::Element) {
    let latency_ms = opening_latency_ms(peer);
    let drop_on_latency = peer == PeerConnectionId::Video;
    buffer.set_property("latency", latency_ms);
    if buffer.find_property("drop-on-latency").is_some() {
        buffer.set_property("drop-on-latency", drop_on_latency);
    }
    configure_retransmission(buffer);
    crate::log_line!(
        "photon-gstreamer: {} jitter buffer adopted latency_ms={latency_ms} drop_on_latency={drop_on_latency} do_retransmission={} adaptive={} {}",
        peer.as_str(),
        buffer
            .find_property("do-retransmission")
            .is_some_and(|_| buffer.property::<bool>("do-retransmission")),
        peer == PeerConnectionId::Video,
        retransmission_summary(buffer),
    );
}

/// How much reordering counts as loss (#178).
///
/// `rtpjitterbuffer` defaults this to 3: three later sequence numbers arriving before a gap is
/// filled declares that gap lost and sends a NACK. Zero disables the rule outright, and the
/// remaining loss detection — the arrival-time estimate for each expected seqnum — is the one
/// that is actually about loss rather than about ordering.
///
/// Zero rather than a larger number because the delivery path in front of this buffer is not one
/// where reordering means much: a WebRTC sender emits a frame's packets in order over one
/// SRTP stream, and what arrives out of order on a LAN is a network-stack artefact that the very
/// next microseconds correct. Waiting "more" reordering before nacking would still nack it,
/// just later and with the buffer deeper.
pub(super) const RTX_DELAY_REORDER: i32 = 0;

/// Speculative retransmission requests (#178).
///
/// `rtx-next-seqnum` (default **true**) estimates when the next sequence number ought to arrive
/// and schedules an RTX request for it *before it is late*. That estimate assumes evenly spaced
/// packets. A 1080p60 video stream is the opposite: a burst of packets per frame, then ~16 ms of
/// nothing, so the first packet of every frame is "overdue" against an even-spacing model and
/// draws a request the frame itself then satisfies. This is the mechanism behind the 1312 NACKs
/// against 1 lost packet in #178, and it is off.
pub(super) const RTX_NEXT_SEQNUM: bool = false;

/// How many times one sequence number may be re-requested (#178).
///
/// `-1` (the default) is unlimited: the buffer keeps re-asking for the same packet until its
/// retry period expires, so a genuinely lost packet costs several NACKs and several host RTX
/// transmissions rather than one. Three bounds that without giving up early — at the 50–150 ms
/// depth this buffer runs at and a LAN RTT of a few ms, a packet not recovered by the third
/// request is past its playout deadline and the frame is gone either way.
pub(super) const RTX_MAX_RETRIES: i32 = 3;

/// Set this seam's retransmission policy on one `rtpjitterbuffer` (#178).
///
/// Every write is guarded on `find_property`: these are `rtpjitterbuffer`'s ABI, and a client
/// that must run against whatever GStreamer the host has installed configures what is there
/// rather than aborting on what is not.
///
/// Deliberately *not* set: `rtx-retry-timeout`, `rtx-retry-period` and `rtx-deadline` are left at
/// `-1` (automatic), which derives them from the buffer's own measured RTT and jitter. #178
/// suggested tuning the timeout to the measured RTT; automatic already is that, and a number
/// hardcoded here would be a worse estimate of a LAN RTT than the one the buffer measures.
pub(super) fn configure_retransmission(buffer: &gst::Element) {
    if buffer.find_property("rtx-delay-reorder").is_some() {
        buffer.set_property("rtx-delay-reorder", RTX_DELAY_REORDER);
    }
    if buffer.find_property("rtx-next-seqnum").is_some() {
        buffer.set_property("rtx-next-seqnum", RTX_NEXT_SEQNUM);
    }
    if buffer.find_property("rtx-max-retries").is_some() {
        buffer.set_property("rtx-max-retries", RTX_MAX_RETRIES);
    }
}

/// The effective retransmission policy, for the adoption line.
///
/// Read back off the element rather than printed from the constants: the point of the line is to
/// name the policy the run actually had, which on a GStreamer without one of these properties is
/// not the policy this file asked for.
pub(super) fn retransmission_summary(buffer: &gst::Element) -> String {
    fn int_property(buffer: &gst::Element, name: &str) -> String {
        match buffer.find_property(name) {
            Some(_) => buffer
                .property_value(name)
                .get::<i32>()
                .map(|value| value.to_string())
                .unwrap_or_else(|_| "?".to_owned()),
            None => "absent".to_owned(),
        }
    }
    let next_seqnum = match buffer.find_property("rtx-next-seqnum") {
        Some(_) => buffer
            .property_value("rtx-next-seqnum")
            .get::<bool>()
            .map(|value| value.to_string())
            .unwrap_or_else(|_| "?".to_owned()),
        None => "absent".to_owned(),
    };
    format!(
        "rtx_delay_reorder={} rtx_next_seqnum={next_seqnum} rtx_max_retries={} \
         rtx_retry_timeout={} rtx_retry_period={}",
        int_property(buffer, "rtx-delay-reorder"),
        int_property(buffer, "rtx-max-retries"),
        int_property(buffer, "rtx-retry-timeout"),
        int_property(buffer, "rtx-retry-period"),
    )
}

/// GStreamer invokes dynamic-pad handlers through a C ABI. A Rust panic must never cross that
/// boundary because the binding correctly aborts the process when unwinding would be undefined.
pub(super) fn run_gstreamer_callback(
    operation: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)).map_err(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic payload");
        anyhow::anyhow!("panic contained at GStreamer callback boundary: {detail}")
    })?
}

/// Parse and log the selected ICE candidate pair from a `get-stats` reply under
/// `QUASAR_MEDIA_DEBUG`.
///
/// Ignores `application/x-gst-promise` error replies (emitted synchronously when `webrtcbin` is
/// closed) and releases the tracker lock before logging.
fn log_ice_candidate_pair(
    peer: PeerConnectionId,
    stats: &gst::StructureRef,
    trigger: IcePairLogTrigger,
    override_ice_state: Option<gst_webrtc::WebRTCICEConnectionState>,
    tracker: &Mutex<IcePairLogState>,
) {
    if stats.name() == "application/x-gst-promise" && stats.has_field("error") {
        return;
    }
    let lookup = parse_selected_ice_pair(stats);
    let line = tracker
        .lock()
        .ok()
        .and_then(|mut state| state.decide(peer, trigger, override_ice_state, lookup));
    if let Some(line) = line {
        crate::log_line!("{line}");
    }
}

/// Re-select a pipeline clock after `CLOCK_LOST`.
///
/// GStreamer only re-runs clock selection on a PAUSED to PLAYING transition, so a pipeline that
/// merely keeps running after losing its clock has no clock at all and drifts silently. Cheap,
/// and a no-op on a pipeline that was not playing.
pub(super) fn restore_clock(pipeline: &gst::Pipeline, peer: PeerConnectionId) {
    if pipeline.current_state() != gst::State::Playing {
        return;
    }
    if pipeline.set_state(gst::State::Paused).is_err()
        || pipeline.set_state(gst::State::Playing).is_err()
    {
        crate::log_line!(
            "photon-gstreamer: {} could not re-select a clock after CLOCK_LOST",
            peer.as_str()
        );
        return;
    }
    crate::log_line!(
        "photon-gstreamer: {} clock re-selected: {:?}",
        peer.as_str(),
        pipeline.clock().map(|clock| clock.name())
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_microphone_branch_error_is_told_apart_from_the_streams() {
        for mic_path in [
            "/GstPipeline:pipeline1/GstOsxAudioSrc:microphone-source",
            "/GstPipeline:pipeline1/GstOsxAudioSrc:microphone-source/GstOsxAudioRingBuffer:ringbuffer0",
            "/GstPipeline:pipeline1/GstValve:microphone-valve",
            "/GstPipeline:pipeline1/GstAudioConvert:microphone-convert",
            "/GstPipeline:pipeline1/GstAudioResample:microphone-resample",
            "/GstPipeline:pipeline1/GstOpusEnc:microphone-encoder",
            "/GstPipeline:pipeline1/GstRtpOpusPay:microphone-payloader",
            "/GstPipeline:pipeline1/GstCapsFilter:microphone-capsfilter",
        ] {
            assert!(
                is_microphone_branch(mic_path),
                "expected microphone branch match for {mic_path}"
            );
        }
        assert!(!is_microphone_branch(
            "/GstPipeline:pipeline1/GstWebRTCBin:webrtcbin0"
        ));
        assert!(!is_microphone_branch(
            "/GstPipeline:pipeline1/GstOsxAudioSink:audio-sink"
        ));
        assert!(!is_microphone_branch(
            "/GstPipeline:pipeline1/GstAudioConvert:audioconvert0"
        ));
        assert!(!is_microphone_branch(""));
    }

    use super::*;
    use crate::media_gstreamer::tests::skip_without_element;

    #[test]
    fn only_a_video_decoder_is_named_as_one() {
        for class in [
            "Codec/Decoder/Video",
            "Codec/Decoder/Video/Hardware",
            "Decoder/Video",
        ] {
            assert!(names_a_video_decoder(class), "{class}");
        }
        for class in [
            "Codec/Decoder/Audio",
            "Codec/Encoder/Video",
            "Codec/Parser/Converter/Video",
            "Codec/Depayloader/Network/RTP",
            "Sink/Video",
            "Filter/Network/WebRTC",
            "",
        ] {
            assert!(!names_a_video_decoder(class), "{class}");
        }
    }

    /// Any video decoder there is, for H.264. macOS always has one; elsewhere a machine may not.
    fn any_h264_decoder() -> Option<gst::Element> {
        let decoders = gst::ElementFactory::factories_with_type(
            gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
            gst::Rank::NONE,
        );
        let h264 = gst::Caps::builder("video/x-h264").build();
        let decoder = decoders
            .iter()
            .filter(|factory| factory.can_sink_any_caps(&h264))
            .find_map(|factory| factory.create().name("some-name").build().ok());
        assert!(
            decoder.is_some() || !cfg!(target_os = "macos"),
            "no H.264 decoder"
        );
        if decoder.is_none() {
            crate::log_line!("SKIP: no H.264 decoder is installed");
        }
        decoder
    }

    /// The kinds a session's end gets for the errors that `sources` post in a watched pipeline.
    fn kinds_of_errors_from(
        pipeline: &gst::Pipeline,
        sources: &[&gst::Element],
    ) -> Vec<crate::media_candidate::FailureKind> {
        let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel();
        attach_bus_watch(
            pipeline,
            PeerConnectionId::Video,
            fatal_tx,
            Arc::default(),
            Arc::default(),
            Arc::default(),
        )
        .unwrap();
        // As in a pipeline that runs.
        pipeline.bus().unwrap().set_flushing(false);
        for source in sources {
            gst::element_error!(source, gst::StreamError::Decode, ("an error"));
        }
        std::iter::from_fn(|| fatal_rx.try_recv().ok())
            .map(|reason| reason.kind())
            .collect()
    }

    /// From the bus to the kind: a decoder is found by its factory whatever it is called here, and
    /// what stands beside it keeps the kind for the pipeline.
    #[test]
    fn an_error_on_the_bus_is_the_decoders_only_if_the_decoder_posted_it() {
        use crate::media_candidate::FailureKind;
        initialize_gstreamer().unwrap();
        let Some(decoder) = any_h264_decoder() else {
            return;
        };
        let sink = gst::ElementFactory::make("fakesink").build().unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&decoder, &sink]).unwrap();
        let kinds = kinds_of_errors_from(&pipeline, &[&sink, &decoder, pipeline.upcast_ref()]);
        assert_eq!(
            kinds,
            [
                FailureKind::Pipeline,
                FailureKind::DecoderFailed,
                FailureKind::Pipeline
            ]
        );
    }

    /// A decoder whose stream ended before a whole picture is not to blame for having none.
    #[test]
    fn a_decoder_is_not_blamed_for_the_end_of_its_stream() {
        use crate::media_candidate::FailureKind;
        initialize_gstreamer().unwrap();
        for (ended, expected) in [
            (false, FailureKind::DecoderFailed),
            (true, FailureKind::Pipeline),
        ] {
            let Some(decoder) = any_h264_decoder() else {
                return;
            };
            let pipeline = gst::Pipeline::new();
            pipeline.add(&decoder).unwrap();
            let upstream = gst::Pad::builder(gst::PadDirection::Src).build();
            upstream.link(&decoder.static_pad("sink").unwrap()).unwrap();
            upstream.set_active(true).unwrap();
            let start = gst::event::StreamStart::new("video");
            for event in std::iter::once(start).chain(ended.then(gst::event::Eos::new)) {
                upstream.store_sticky_event(&event).unwrap();
            }
            assert_eq!(kinds_of_errors_from(&pipeline, &[&decoder]), [expected]);
        }
    }

    /// The names a bus message can carry, in its sentence and as its element's own name, stay out.
    #[test]
    fn a_bus_message_reaches_the_diagnostics_log_as_codes_alone() {
        initialize_gstreamer().unwrap();
        let error = gst::glib::Error::new(gst::ResourceError::NotFound, "no route to nas.example");
        let source = gst::Pipeline::with_name("nas.example");
        assert_eq!(
            bus_report(
                PeerConnectionId::Video,
                " pipeline error: ",
                &error,
                Some(source.upcast_ref()),
            )
            .as_str(),
            "video pipeline error: gst-resource-error-quark 3 from GstPipeline"
        );
        assert_eq!(
            bus_report(PeerConnectionId::Audio, " warning: ", &error, None).as_str(),
            "audio warning: gst-resource-error-quark 3 from no element"
        );
    }

    /// MED-01 + review item 1: the two peer connections get different receive-buffer policy,
    /// and only video follows the controller.
    ///
    /// Asserted against real `rtpjitterbuffer` elements through the same functions the engine
    /// uses, so a property rename or a policy inversion fails here rather than in the field.
    #[test]
    fn video_buffers_follow_the_controller_and_audio_buffers_do_not() {
        skip_without_element!(
            "video_buffers_follow_the_controller_and_audio_buffers_do_not",
            "rtpjitterbuffer",
            "webrtcbin",
        );
        initialize_gstreamer().unwrap();
        let video = gst::ElementFactory::make("rtpjitterbuffer")
            .build()
            .unwrap();
        let audio = gst::ElementFactory::make("rtpjitterbuffer")
            .build()
            .unwrap();
        configure_jitter_buffer(PeerConnectionId::Video, &video);
        configure_jitter_buffer(PeerConnectionId::Audio, &audio);

        // webrtcbin seeds the buffers it builds from its own `latency`, so that property has to
        // agree with the policy or the two race to different answers.
        for peer in [PeerConnectionId::Video, PeerConnectionId::Audio] {
            let webrtc = gst::ElementFactory::make("webrtcbin")
                .property("latency", opening_latency_ms(peer))
                .build()
                .unwrap();
            assert_eq!(webrtc.property::<u32>("latency"), opening_latency_ms(peer));
        }
        assert_ne!(
            opening_latency_ms(PeerConnectionId::Video),
            opening_latency_ms(PeerConnectionId::Audio)
        );

        assert_eq!(
            video.property::<u32>("latency"),
            crate::playout::DEFAULT_PLAYOUT_MS,
            "video opens at the tier playout0, never at 0 ms"
        );
        assert!(
            video.property::<bool>("drop-on-latency"),
            "an adaptive target that the buffer may grow past is not a bound"
        );
        assert_eq!(audio.property::<u32>("latency"), audio_jitter_latency_ms());
        assert!(
            !audio.property::<bool>("drop-on-latency"),
            "dropping audio at the video controller's 50 ms floor is an audible click"
        );

        // Descending the controller to its floor must move video and leave audio alone.
        let mut controller = PlayoutController::new(crate::playout::DEFAULT_PLAYOUT_MS);
        let mut elapsed = Duration::ZERO;
        while controller.target_ms() > crate::playout::PLAYOUT_FLOOR_MS {
            elapsed += crate::playout::EVAL_INTERVAL;
            controller.sample(crate::playout::PlayoutHealthSample {
                present_sigma_ms: Some(3.0),
                freezes: 0,
            });
            controller.evaluate(elapsed);
        }
        video.set_property("latency", controller.target_ms());
        assert_eq!(
            video.property::<u32>("latency"),
            crate::playout::PLAYOUT_FLOOR_MS
        );
        assert_eq!(
            audio.property::<u32>("latency"),
            audio_jitter_latency_ms(),
            "audio depth is fixed for the session; the video sigma signal never steers it"
        );
    }

    /// Review item 5: the two peer connections are separate `GstPipeline`s, so a clocked audio
    /// sink and a display-paced video path would otherwise run on independent time bases and
    /// drift without bound. They must share both the clock and the running-time origin — and
    /// keep them across the state change that would normally re-derive a base time.
    #[test]
    fn video_and_audio_pipelines_share_one_clock_and_base_time() {
        initialize_gstreamer().unwrap();
        let video = gst::Pipeline::new();
        let audio = gst::Pipeline::new();
        let clock = gst::SystemClock::obtain();
        let base_time = gst::ClockTime::from_seconds(7);

        for pipeline in [&video, &audio] {
            share_pipeline_clock(pipeline, &clock, base_time);
        }

        assert_eq!(video.base_time(), Some(base_time));
        assert_eq!(audio.base_time(), video.base_time());
        assert_eq!(
            video.clock().map(|clock| clock.name()),
            audio.clock().map(|clock| clock.name())
        );
        assert!(
            video.start_time().is_none(),
            "a pipeline with a start time re-derives its own base time and drops the shared one"
        );

        // The shared origin must survive going live, which is exactly what start-time=NONE buys.
        for pipeline in [&video, &audio] {
            pipeline.set_state(gst::State::Playing).unwrap();
        }
        assert_eq!(video.base_time(), Some(base_time));
        assert_eq!(audio.base_time(), Some(base_time));
        for pipeline in [&video, &audio] {
            pipeline.set_state(gst::State::Null).unwrap();
        }
    }

    /// The belt-and-braces half: the `CLOCK_LOST` recovery must actually leave a clock behind.
    #[test]
    fn the_clock_lost_recovery_leaves_the_pipeline_playing_and_clocked() {
        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("audiotestsrc")
            .property("is-live", true)
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", true)
            .build()
            .unwrap();
        pipeline.add_many([&source, &sink]).unwrap();
        gst::Element::link_many([&source, &sink]).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        pipeline.state(gst::ClockTime::from_seconds(5)).0.unwrap();

        restore_clock(&pipeline, PeerConnectionId::Audio);

        let (result, state, _) = pipeline.state(gst::ClockTime::from_seconds(5));
        result.expect("the recovery must leave the pipeline playing");
        assert_eq!(state, gst::State::Playing);
        assert!(
            pipeline.clock().is_some(),
            "a pipeline with no clock after recovery would skew silently"
        );

        // A pipeline that is not playing has no clock to re-select, and must be left alone.
        pipeline.set_state(gst::State::Paused).unwrap();
        pipeline.state(gst::ClockTime::from_seconds(5)).0.unwrap();
        restore_clock(&pipeline, PeerConnectionId::Audio);
        assert_eq!(pipeline.current_state(), gst::State::Paused);
        pipeline.set_state(gst::State::Null).unwrap();
    }

    #[test]
    fn gstreamer_callback_panics_are_contained() {
        let error = run_gstreamer_callback(|| panic!("synthetic callback panic")).unwrap_err();
        assert!(error.to_string().contains("synthetic callback panic"));
    }

    fn bare_webrtcbin() -> gst::Element {
        initialize_gstreamer().unwrap();
        gst::ElementFactory::make("webrtcbin").build().unwrap()
    }

    /// signaling.md #509: an empty `ice_servers` list — the LAN default, and what an older
    /// control plane that predates the amendment sends — must leave `webrtcbin` exactly as it
    /// was built: no `stun-server` configured, host candidates only.
    #[test]
    fn empty_ice_servers_leaves_webrtcbin_untouched() {
        let webrtc = bare_webrtcbin();
        configure_ice_servers(&webrtc, &mut plan_ice_servers(&[], false));
        assert_eq!(webrtc.property::<Option<String>>("stun-server"), None);
    }

    /// A `stun:`/`stuns:` URL becomes `webrtcbin`'s `stun-server` property, translated to the
    /// `stun://` scheme GStreamer expects regardless of which the coordinates used.
    #[test]
    fn stun_url_is_applied_to_webrtcbin() {
        let webrtc = bare_webrtcbin();
        let servers = [crate::player::IceServerConfig {
            urls: vec!["stun:stun.example.com:3478".into()],
            username: None,
            credential: None,
        }];
        configure_ice_servers(&webrtc, &mut plan_ice_servers(&servers, false));
        let applied = webrtc
            .property::<Option<String>>("stun-server")
            .expect("a stun: URL must set stun-server");
        assert!(
            applied.starts_with("stun://") && applied.contains("stun.example.com:3478"),
            "unexpected stun-server value: {applied}"
        );
    }

    /// `webrtcbin` allows at most one `stun-server`; a second `stun:` entry must not clobber the
    /// first one silently succeeding, since there is no way to express "try both" here.
    #[test]
    fn a_second_stun_url_does_not_replace_the_first() {
        let webrtc = bare_webrtcbin();
        let servers = [
            crate::player::IceServerConfig {
                urls: vec!["stun:first.example.com:3478".into()],
                username: None,
                credential: None,
            },
            crate::player::IceServerConfig {
                urls: vec!["stun:second.example.com:3478".into()],
                username: None,
                credential: None,
            },
        ];
        configure_ice_servers(&webrtc, &mut plan_ice_servers(&servers, false));
        let applied = webrtc.property::<Option<String>>("stun-server").unwrap();
        assert!(applied.contains("first.example.com"), "got {applied}");
    }

    /// A malformed URL must not take the whole session down with it — the servers that did
    /// parse still apply.
    #[test]
    fn a_malformed_url_is_skipped_without_panicking() {
        let webrtc = bare_webrtcbin();
        let servers = [
            crate::player::IceServerConfig {
                urls: vec!["not a url at all".into()],
                username: None,
                credential: None,
            },
            crate::player::IceServerConfig {
                urls: vec!["stun:stun.example.com:3478".into()],
                username: None,
                credential: None,
            },
        ];
        configure_ice_servers(&webrtc, &mut plan_ice_servers(&servers, false));
        assert!(webrtc
            .property::<Option<String>>("stun-server")
            .unwrap()
            .contains("stun.example.com"));
    }

    /// Every relay a plan names is one `webrtcbin` accepts, credentials and all, for each class of
    /// served URL; and the version the policy rests on can be read from the runtime that loaded.
    #[test]
    fn every_planned_relay_is_accepted_by_webrtcbin() {
        let webrtc = bare_webrtcbin();
        assert!(
            loaded_libnice().is_some(),
            "the nice plugin says its version"
        );
        let servers = [crate::player::IceServerConfig {
            urls: [
                "turn:turn.example.com:3478",
                "turn:[2001:db8::7]?transport=udp",
                "turns:turn.example.com:443?transport=tcp",
            ]
            .map(str::to_owned)
            .into(),
            username: Some("alice".into()),
            credential: Some("s3cret/needs+escaping@odd:chars".into()),
        }];
        let plan = crate::relay::IcePlan::new(
            &servers,
            crate::relay::TcpRelays {
                libnice: Some([0, 1, 24]),
                allowed: true,
            },
        );
        assert_eq!(plan.relays.len(), 4);
        for relay in &plan.relays {
            assert!(
                webrtc.emit_by_name::<bool>("add-turn-server", &[&relay.uri]),
                "{:?} refused",
                relay.transport
            );
        }
    }

    /// A relay `webrtcbin` refuses is not one the session has, and a list it refuses whole is of no
    /// use.
    #[test]
    fn a_relay_webrtcbin_refuses_is_not_counted() {
        use crate::relay::{PlannedRelay, RelayTransport};
        let webrtc = bare_webrtcbin();
        // A transport it does not know, which no served URL can bring here.
        let refused = PlannedRelay {
            uri: "turn://alice:s3cret@turn.example.com?transport=sctp".into(),
            transport: RelayTransport::Udp,
        };
        let servers = [crate::player::IceServerConfig {
            urls: vec!["turn:turn.example.com?transport=udp".into()],
            username: Some("alice".into()),
            credential: Some("s3cret".into()),
        }];
        let mut plan = plan_ice_servers(&servers, false);
        plan.relays.push(refused.clone());
        plan.summary.udp += 1;
        configure_ice_servers(&webrtc, &mut plan);
        assert_eq!(plan.summary.udp, 1, "{plan:?}");
        assert_eq!(plan.summary.unusable, None);

        plan.relays = vec![refused];
        configure_ice_servers(&webrtc, &mut plan);
        assert_eq!(plan.summary.udp, 0, "{plan:?}");
        assert!(plan.relays.is_empty() && plan.summary.unusable.is_some());
    }

    /// The person's setting reaches the plan. Which of the two reasons is given depends on the
    /// runtime that loaded, and with one that uses such relays only the setting leaves them out.
    #[test]
    fn the_setting_reaches_the_plan() {
        initialize_gstreamer().unwrap();
        let servers = [crate::player::IceServerConfig {
            urls: vec!["turns:turn.example.com".into()],
            username: Some("alice".into()),
            credential: Some("s3cret".into()),
        }];
        for (udp_only, allowed) in [(false, true), (true, false)] {
            let expected = crate::relay::TcpRelays {
                libnice: loaded_libnice(),
                allowed,
            }
            .off();
            let summary = plan_ice_servers(&servers, udp_only).summary;
            assert_eq!(summary.skipped, expected, "{udp_only}");
            assert_eq!(summary.tcp, usize::from(expected.is_none()), "{udp_only}");
        }
    }

    /// A peer is built under the person's setting: with it off, a relay the server names as TCP is
    /// left out for that reason (or for the runtime's, where that uses none).
    #[test]
    fn a_peer_is_built_under_the_setting() {
        initialize_gstreamer().unwrap();
        for (udp_relays_only, allowed) in [(true, false), (false, true)] {
            let (observer, output) = crate::media_gstreamer::tests::observer_fixture();
            let (signal_tx, _signal_rx) = mpsc::unbounded_channel();
            let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
            let telemetry = observer.telemetry.clone();
            let pipeline = PeerPipeline::base(
                PeerConnectionId::Video,
                signal_tx,
                fatal_tx,
                observer,
                Some(telemetry),
                crate::media_candidate::CandidateConfig::default(),
                &SessionTerms {
                    ice_servers: vec![crate::player::IceServerConfig {
                        urls: vec!["turn:one.example?transport=tcp".into()],
                        username: Some("alice".into()),
                        credential: Some("s3cret".into()),
                    }],
                    udp_relays_only,
                    ..SessionTerms::default()
                },
            )
            .unwrap();
            let off = crate::relay::TcpRelays {
                libnice: loaded_libnice(),
                allowed,
            }
            .off();
            let relays = crate::relay::RelaySummary {
                tcp: usize::from(off.is_none()),
                skipped: off,
                ..Default::default()
            };
            let events = &output.lock().unwrap().events;
            assert!(
                events.contains(&CandidateEvent::RelaysConfigured { relays }),
                "{udp_relays_only}: {events:?}"
            );
            assert_eq!(pipeline.ice_pair_log.lock().unwrap().relays, relays);
        }
    }

    /// The relays a re-attach brings are added to the ones the peer connection has, and the video
    /// peer reports them all told. The audio peer takes them in and reports nothing.
    #[test]
    fn the_relays_of_a_reattach_are_added_to_the_ones_there() {
        use crate::relay::{RelaySummary, TcpRelaysOff};
        initialize_gstreamer().unwrap();
        let server = |url: &str| crate::player::IceServerConfig {
            urls: vec![url.into()],
            username: Some("alice".into()),
            credential: Some("s3cret".into()),
        };
        let plan = |url: &str, allowed: bool| {
            crate::relay::IcePlan::new(
                &[server(url)],
                crate::relay::TcpRelays {
                    libnice: Some([0, 1, 24]),
                    allowed,
                },
            )
        };
        for peer in [PeerConnectionId::Video, PeerConnectionId::Audio] {
            let (observer, output) = crate::media_gstreamer::tests::observer_fixture();
            let (signal_tx, _signal_rx) = mpsc::unbounded_channel();
            let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
            let telemetry = observer.telemetry.clone();
            let pipeline = PeerPipeline::base(
                peer,
                signal_tx,
                fatal_tx,
                observer,
                Some(telemetry),
                crate::media_candidate::CandidateConfig::default(),
                &SessionTerms {
                    ice_servers: vec![server("turn:one.example?transport=udp")],
                    udp_relays_only: true,
                    ..SessionTerms::default()
                },
            )
            .unwrap();
            pipeline.add_ice_servers(plan("turns:two.example", false));
            pipeline.add_ice_servers(plan("turns:two.example", true));
            pipeline.add_ice_servers(plan("not an address", true));
            // Statistics polls read the same counts.
            assert_eq!(
                pipeline.ice_pair_log.lock().unwrap().relays.udp,
                1,
                "{peer:?}"
            );
            let reported: Vec<_> = output
                .lock()
                .unwrap()
                .events
                .iter()
                .filter_map(|event| match event {
                    CandidateEvent::RelaysConfigured { relays } => Some(*relays),
                    _ => None,
                })
                .collect();
            let one = RelaySummary {
                udp: 1,
                ..Default::default()
            };
            let skipped = RelaySummary {
                skipped: Some(TcpRelaysOff::Setting),
                ..one
            };
            let both = RelaySummary { tcp: 1, ..skipped };
            let expected = match peer {
                PeerConnectionId::Video => vec![one, skipped, both, both],
                PeerConnectionId::Audio => Vec::new(),
            };
            assert_eq!(reported, expected, "{peer:?}");
        }
    }

    // --- #178: the retransmission policy on the video jitter buffer ------------------------
    //
    // These read the properties back off a real `rtpjitterbuffer`, because the defect was
    // entirely about defaults nobody had written down: `configure_jitter_buffer` set latency and
    // drop-on-latency and left every RTX knob wherever the plugin left it.

    fn a_configured_jitter_buffer(peer: PeerConnectionId) -> Option<gst::Element> {
        initialize_gstreamer().unwrap();
        let buffer = gst::ElementFactory::make("rtpjitterbuffer").build().ok()?;
        configure_jitter_buffer(peer, &buffer);
        Some(buffer)
    }

    /// The three knobs #178 named, on the element the session actually runs.
    ///
    /// Asserted against the defaults they replace (`3` / `true` / `-1`), so the test fails on a
    /// build that stopped configuring them rather than passing vacuously.
    #[test]
    fn the_video_jitter_buffer_gets_an_explicit_retransmission_policy() {
        let Some(buffer) = a_configured_jitter_buffer(PeerConnectionId::Video) else {
            crate::log_line!("rtpjitterbuffer unavailable; skipping");
            return;
        };

        assert_eq!(
            buffer.property::<i32>("rtx-delay-reorder"),
            0,
            "reordering must stop declaring loss (the plugin default is 3)"
        );
        assert!(
            !buffer.property::<bool>("rtx-next-seqnum"),
            "speculative requests for a packet that is not yet late must be off (default true)"
        );
        assert_eq!(
            buffer.property::<i32>("rtx-max-retries"),
            3,
            "re-requests must be bounded (the plugin default is -1, unlimited)"
        );
    }

    /// The timing knobs are deliberately left automatic: the buffer derives them from its own
    /// measured RTT and jitter, which is a better estimate of a LAN round trip than any number
    /// this file could hardcode. A build that started pinning them should have to say why.
    #[test]
    fn the_retransmission_timing_is_left_to_the_buffers_own_measurement() {
        let Some(buffer) = a_configured_jitter_buffer(PeerConnectionId::Video) else {
            crate::log_line!("rtpjitterbuffer unavailable; skipping");
            return;
        };
        assert_eq!(buffer.property::<i32>("rtx-retry-timeout"), -1);
        assert_eq!(buffer.property::<i32>("rtx-retry-period"), -1);
        assert_eq!(buffer.property::<i32>("rtx-deadline"), -1);
    }

    /// Audio gets the same policy. It negotiates no RTX today, so this changes nothing there --
    /// but the policy is a property of "how this client treats reordering", not of one peer, and
    /// a future audio RTX must not silently inherit the defaults #178 was filed about.
    #[test]
    fn the_audio_jitter_buffer_gets_the_same_policy() {
        let Some(buffer) = a_configured_jitter_buffer(PeerConnectionId::Audio) else {
            crate::log_line!("rtpjitterbuffer unavailable; skipping");
            return;
        };
        assert_eq!(buffer.property::<i32>("rtx-delay-reorder"), 0);
        assert!(!buffer.property::<bool>("rtx-next-seqnum"));
        assert_eq!(buffer.property::<i32>("rtx-max-retries"), 3);
        // And the settings #178 does not touch are untouched: audio still does not drop late.
        assert!(!buffer.property::<bool>("drop-on-latency"));
        assert_eq!(buffer.property::<u32>("latency"), audio_jitter_latency_ms());
    }

    /// The adoption line names the effective policy, read back off the element rather than
    /// printed from the constants -- so evidence from a run on a GStreamer missing one of these
    /// properties says so instead of claiming the policy this file asked for.
    #[test]
    fn the_adoption_line_reports_the_effective_policy() {
        let Some(buffer) = a_configured_jitter_buffer(PeerConnectionId::Video) else {
            crate::log_line!("rtpjitterbuffer unavailable; skipping");
            return;
        };
        let summary = retransmission_summary(&buffer);
        assert!(
            summary.contains("rtx_delay_reorder=0"),
            "the line must carry the reorder setting: {summary}"
        );
        assert!(
            summary.contains("rtx_next_seqnum=false"),
            "and the speculative-request setting: {summary}"
        );
        assert!(
            summary.contains("rtx_max_retries=3"),
            "and the retry bound: {summary}"
        );
        assert!(
            summary.contains("rtx_retry_timeout=-1") && summary.contains("rtx_retry_period=-1"),
            "and that the timing was automatic: {summary}"
        );
    }

    /// An element with none of these properties is configured for what it has and reported
    /// honestly, not aborted on. `identity` stands in for a plugin whose ABI moved.
    #[test]
    fn an_element_without_the_rtx_properties_is_reported_as_absent() {
        initialize_gstreamer().unwrap();
        let not_a_jitter_buffer = gst::ElementFactory::make("identity").build().unwrap();
        configure_retransmission(&not_a_jitter_buffer);
        let summary = retransmission_summary(&not_a_jitter_buffer);
        assert!(
            summary.contains("rtx_delay_reorder=absent")
                && summary.contains("rtx_next_seqnum=absent"),
            "a missing property is absent, not a fabricated value: {summary}"
        );
    }

    /// Drive a configured `rtpjitterbuffer` with a sequence of RTP packets and collect every
    /// retransmission request it sends upstream.
    ///
    /// `seqnums` are pushed in the order given, one 20 ms apart in RTP time (a 50 fps stream at
    /// 90 kHz) -- the *declared* rate the buffer's own spacing/skew estimate reads off the RTP
    /// timestamps -- but back to back in real time (see the push loop below for why that, not the
    /// declared rate, is what actually has to hold for these tests to mean anything). The returned
    /// vector holds the seqnums the buffer asked to have retransmitted.
    fn rtx_requests_for(seqnums: &[u16], settle: Duration) -> Vec<u32> {
        rtx_requests_under(seqnums, settle, true)
    }

    /// The same, with `policy` deciding whether this seam's retransmission policy is applied or
    /// the plugin's own defaults are left in place. The `false` arm is the control: it is what
    /// these tests would have measured before #178.
    fn rtx_requests_under(seqnums: &[u16], settle: Duration, policy: bool) -> Vec<u32> {
        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("appsrc")
            .property("is-live", true)
            .property("format", gst::Format::Time)
            .property(
                "caps",
                gst::Caps::builder("application/x-rtp")
                    .field("media", "video")
                    .field("clock-rate", 90000i32)
                    .field("encoding-name", "H264")
                    .field("payload", 96i32)
                    .build(),
            )
            .build()
            .unwrap();
        let buffer = gst::ElementFactory::make("rtpjitterbuffer")
            .build()
            .unwrap();
        if policy {
            configure_jitter_buffer(PeerConnectionId::Video, &buffer);
        } else {
            buffer.set_property("latency", opening_latency_ms(PeerConnectionId::Video));
            buffer.set_property("drop-on-latency", true);
        }
        // The engine does not set this -- webrtcbin does, once the transceiver negotiated RTX --
        // so the test does, otherwise there is no request path to observe at all.
        buffer.set_property("do-retransmission", true);
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .build()
            .unwrap();
        pipeline.add_many([&source, &buffer, &sink]).unwrap();
        gst::Element::link_many([&source, &buffer, &sink]).unwrap();

        // RTX requests travel upstream from the jitter buffer as a custom event.
        let requested = Arc::new(Mutex::new(Vec::new()));
        let seen = requested.clone();
        buffer
            .static_pad("sink")
            .unwrap()
            .add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_pad, info| {
                if let Some(gst::PadProbeData::Event(event)) = &info.data {
                    if let gst::EventView::CustomUpstream(custom) = event.view() {
                        if let Some(structure) = custom.structure() {
                            if structure.name() == "GstRTPRetransmissionRequest" {
                                if let Ok(seqnum) = structure.get::<u32>("seqnum") {
                                    seen.lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .push(seqnum);
                                }
                            }
                        }
                    }
                }
                gst::PadProbeReturn::Ok
            })
            .unwrap();

        pipeline.set_state(gst::State::Playing).unwrap();
        let source = source.downcast::<gst_app::AppSrc>().unwrap();
        for (index, seqnum) in seqnums.iter().enumerate() {
            use gst_rtp::prelude::RTPBufferExt;
            let mut rtp = gst::Buffer::new_rtp_with_sizes(16, 0, 0).unwrap();
            {
                let rtp = rtp.get_mut().unwrap();
                // PTS marks *arrival* order (`index`, this loop's send order — the network
                // reordering under test) and is deliberately not seqnum-derived. The RTP header
                // timestamp marks the sender's *original* capture time and must be seqnum-derived
                // instead: it is the field `rtpjitterbuffer`'s own timers read to extrapolate when
                // a missing seqnum "ought" to have arrived, from its neighbors' RTP timestamps at
                // the stream's 90 kHz/50 fps rate (1800 units/packet). Setting it from `index`
                // (this was one of two bugs behind the flakiness) put seqnum 2's timestamp at
                // 1800 -- exactly the slot seqnum 1 should occupy -- so the timestamp domain alone
                // looked perfectly in order with no gap at all, an inconsistency with the seqnum
                // domain (where the gap is real) that fed directly into the arrival estimate the
                // next comment describes.
                rtp.set_pts(gst::ClockTime::from_mseconds(index as u64 * 20));
                let mut writable = gst_rtp::RTPBuffer::from_buffer_writable(rtp).unwrap();
                writable.set_payload_type(96);
                writable.set_seq(*seqnum);
                writable.set_timestamp(u32::from(*seqnum) * 1800);
                writable.set_ssrc(0x1234_5678);
            }
            source.push_buffer(rtp).unwrap();
            // No pause between pushes: the reordered packet's *real* displacement is what has to be
            // small (root-caused with `GST_DEBUG=rtpjitterbuffer:6`; see the doc comment on
            // `a_stream_that_loses_nothing_draws_no_retransmission_requests`).
            //
            // `rtx-delay-reorder=0` genuinely disables its own reorder-triggered path (the whole
            // block is gated on `rtx_delay_reorder > 0` in the gst-plugins-good source), but every
            // missing sequence number still gets a plain "expected" RTX timer the moment a gap is
            // detected. Its first deadline comes from `rtx-delay` (`-1`/automatic, via
            // `configure_retransmission`), which in a fresh buffer has no packet-spacing or RTT
            // samples to derive a margin from: the trace showed it barely 2.5 ms past the missing
            // packet's expected slot. A real reorder is "next microseconds"; packets whole
            // milliseconds apart are indistinguishable from loss to a buffer with no history. Any
            // sleep here spends that margin on the scheduler: 20 ms failed every time, 5 ms was
            // flaky, and 1 ms passed on a desk Mac but overshot on GitHub's macOS VMs (#217).
        }
        std::thread::sleep(settle);
        pipeline.set_state(gst::State::Null).unwrap();

        let requested = requested
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        requested.clone()
    }

    /// #178, the defect itself: a stream that loses nothing must not ask for retransmissions.
    ///
    /// The sequence contains a brief reordering (seqnum 1 arrives after 2, 3 and 4) and no loss
    /// at all. Under this seam's policy the buffer asks for nothing. Under the plugin's own
    /// defaults the same sequence draws requests for seqnum 8 -- a packet the sender never sent,
    /// speculated at by `rtx-next-seqnum` because the next sequence number is "overdue" against
    /// an even-spacing model, and asked for twice because `rtx-max-retries` is unlimited. That is
    /// the mechanism behind the NACK storm in #178: requests generated by the receiver's own
    /// timing model rather than by anything missing.
    ///
    /// Flaky under real jitterbuffer timing until root-caused with `GST_DEBUG=rtpjitterbuffer:6`
    /// (2 of 3 runs saw a spurious request for the reordered seqnum 1 itself, even with this
    /// seam's own `rtx-next-seqnum=false`/`rtx-delay-reorder=0`). The trace showed neither
    /// property at fault -- `rtx-delay-reorder=0` genuinely disables its own path (its whole
    /// handler is gated `if rtx_delay_reorder > 0` in the plugin source) -- but a *plain* missing-
    /// packet "expected" timer, independent of both properties, whose first deadline comes from
    /// `rtx-delay` (left automatic). This early in a fresh buffer that has no packet-spacing/RTT
    /// samples yet, the automatic deadline landed barely 2.5 ms past seqnum 1's expected slot: a
    /// real margin, just one `rtx_requests_under`'s old 5 ms real-time push pacing (plus a second,
    /// independent bug -- its RTP timestamps were assigned by send order instead of by seqnum) put
    /// seqnum 1's actual arrival close enough to that deadline to race it. See the comments in
    /// `rtx_requests_under`'s push loop for the fix (no real pacing, seqnum-derived RTP
    /// timestamps) and why it doesn't weaken this test: a real "next microseconds" LAN reorder,
    /// which is what `RTX_DELAY_REORDER`'s own doc comment says this policy is meant to tolerate,
    /// was always the scenario this test intended -- the old 15/60 ms real displacement was
    /// accidentally simulating something closer to loss, not reordering.
    /// `a_genuinely_lost_packet_is_still_requested` and
    /// `one_lost_packet_is_not_requested_without_bound`, which share this same push loop and rely
    /// on that same deadline to actually catch loss, still pass -- confirming the deadline itself
    /// is untouched and this only changed how far off it real reordering lands.
    #[test]
    fn a_stream_that_loses_nothing_draws_no_retransmission_requests() {
        let reordered = [0u16, 2, 3, 4, 1, 5, 6, 7];
        let requests = rtx_requests_for(&reordered, Duration::from_millis(400));
        assert!(
            requests.is_empty(),
            "nothing was lost; nothing should have been requested: {requests:?}"
        );

        // Non-vacuous against the control: the identical traffic on the plugin's own defaults
        // does request. Without this the assertion above would also pass on a test that simply
        // never drove the buffer hard enough to request anything.
        let unconfigured = rtx_requests_under(&reordered, Duration::from_millis(400), false);
        assert!(
            !unconfigured.is_empty(),
            "the defaults must request something on lossless traffic, or this test proves \
             nothing: {unconfigured:?}"
        );
    }

    /// And the guarantee that makes the fix safe rather than merely quiet: a packet that never
    /// arrives is still requested.
    ///
    /// This is what `rtx-delay-reorder=0` does *not* switch off. Loss is detected by the buffer's
    /// arrival-time estimate for each expected sequence number, so a genuine gap still produces a
    /// request — later than the reorder rule would have, and correctly rather than speculatively.
    #[test]
    fn a_genuinely_lost_packet_is_still_requested() {
        // 3 never arrives. The stream continues past it so the buffer knows the gap is real.
        let requests = rtx_requests_for(&[0, 1, 2, 4, 5, 6, 7, 8], Duration::from_millis(250));
        assert!(
            requests.contains(&3),
            "the missing sequence number must still be asked for: {requests:?}"
        );
    }

    /// Bounded, not unlimited: `rtx-max-retries=3` caps how many times one sequence number can be
    /// re-requested, so a packet that is never coming back costs a few NACKs rather than a stream
    /// of them for the whole retry period.
    #[test]
    fn one_lost_packet_is_not_requested_without_bound() {
        let requests = rtx_requests_for(&[0, 1, 2, 4, 5, 6, 7, 8], Duration::from_millis(600));
        let for_three = requests.iter().filter(|seqnum| **seqnum == 3).count();
        assert!(
            (1..=4).contains(&for_three),
            "one gap should cost a bounded handful of requests, not a stream: {for_three}"
        );
    }
}

/// The engine stopped because a peer's ICE ladder ran out, after it reported
/// [`CandidateEvent::RecoveryExhausted`] (#49).
///
/// That is the in-place rungs' end, not the session's. The next rung, new peer connections on a
/// fresh token (`signaling.md` §Mid-session reconnection, "PeerConnection loss"), is policy's,
/// and policy has already started it from the event. So the engine's end is not reported as a
/// failure: a `Failed` here used to end the session the policy was about to rebuild.
#[derive(Debug)]
pub(super) struct RecoveryExhaustedStop {
    pub(super) peer: PeerConnectionId,
    pub(super) attempts: u32,
    pub(super) timeout_ms: u128,
}

impl std::fmt::Display for RecoveryExhaustedStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ICE recovery failed after {} attempts of {} ms each",
            self.peer.as_str(),
            self.attempts,
            self.timeout_ms,
        )
    }
}

impl std::error::Error for RecoveryExhaustedStop {}
