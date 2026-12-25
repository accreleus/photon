//! The browser media engine (#23): core's `MediaCandidate` over the page's WebRTC.
//!
//! Core's player, and so its candidate, runs on a worker thread; `RTCPeerConnection` and the
//! signaling `WebSocket` exist only on the page's thread (`web/media.js`). The candidate is a
//! proxy over one shared bridge:
//!
//! - commands go into the bridge's queue and the page's thread performs them (`media.js` pumps
//!   [`photon_media_pump`] every few milliseconds); input sent from the page's thread itself (the
//!   game input path, through core's `InputSink`) is performed at once;
//! - what happened comes back through [`photon_media_event`] and is drained by the player.
//!
//! Every rule stays core's: what an event means, when to restart ICE, when the stream is revealed.
//! The engine only performs the signaling protocol and reports, as core's GStreamer engine does.

use std::collections::VecDeque;
use std::sync::PoisonError;

use quasar_client_core::ice_recovery::{IceRecoveryAction, IceRecoveryLadder};
use quasar_client_core::media_candidate::{
    CandidateCommand, CandidateEvent, CandidateFailure, CandidateIdentity, CandidateKind,
    CandidateOutput, CandidateRuntime, FailureKind, MeasurementClock, MeasurementSource,
    MediaCandidate, MetricName, MetricSample, PeerConnection, ReattachMode, SdpRole, TrackKind,
};
use quasar_client_core::media_silence::{media_count_advanced, StallRecovery};
use quasar_client_core::player::{IceServerConfig, SignalingCoordinates};
use quasar_client_core::sync::Mutex;
use quasar_client_core::timing::{Duration, Instant};
use quasar_client_core::wire::{normalize_sdp, SignalingErrorCode};
use serde_json::{json, Value};
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = photonMedia, js_name = attach)]
    fn js_attach(json: &str);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = reattach)]
    fn js_reattach(json: &str);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = restartIce)]
    fn js_restart_ice(generation: u32, pc: &str);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = input)]
    fn js_input(generation: u32, text: &str);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = holdAudio)]
    fn js_hold_audio(generation: u32, held: bool);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = watchSwap)]
    fn js_watch_swap(generation: u32);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = stop)]
    fn js_stop(generation: u32);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = place)]
    pub(crate) fn js_place(visible: bool, x: f64, y: f64, width: f64, height: f64);
    #[wasm_bindgen(js_namespace = photonMedia, js_name = lockPointer)]
    pub(crate) fn js_lock_pointer();
    #[wasm_bindgen(js_namespace = photonMedia, js_name = unlockPointer)]
    pub(crate) fn js_unlock_pointer();
    #[wasm_bindgen(js_namespace = photonMedia, js_name = toggleFullscreen)]
    pub(crate) fn js_toggle_fullscreen() -> String;
    #[wasm_bindgen(js_namespace = photonMedia, js_name = gamepads)]
    pub(crate) fn js_gamepads() -> String;
}

/// What the page's thread does for the candidate.
#[derive(Debug)]
enum PageCommand {
    Attach(String),
    Reattach(String),
    RestartIce(u32, &'static str),
    Input(u32, String),
    HoldAudio(u32, bool),
    WatchSwap(u32),
    Stop(u32),
}

impl PageCommand {
    fn perform(self) {
        match self {
            PageCommand::Attach(json) => js_attach(&json),
            PageCommand::Reattach(json) => js_reattach(&json),
            PageCommand::RestartIce(generation, pc) => js_restart_ice(generation, pc),
            PageCommand::Input(generation, text) => js_input(generation, &text),
            PageCommand::HoldAudio(generation, held) => js_hold_audio(generation, held),
            PageCommand::WatchSwap(generation) => js_watch_swap(generation),
            PageCommand::Stop(generation) => js_stop(generation),
        }
    }
}

/// Raw event arriving from `media.js` before [`BrowserCandidate`] runs its ICE recovery ladder.
enum BridgeEvent {
    Candidate(CandidateEvent),
    SignalingOpened,
    Reattached,
    IceConnected(PeerConnection),
    IceDisconnected(PeerConnection),
    IceFailed(PeerConnection),
    IceRecovered(PeerConnection),
    /// The video peer's aggregate connection state reads `failed` while its ICE does not.
    ConnectionFailed(PeerConnection),
    /// The video peer's cumulative media count (RTP packets plus input replies), and whether the
    /// picture is watched (page visible, no app swap under way).
    Media {
        count: u64,
        watched: bool,
    },
    AudioFailed(String),
}

/// The one bridge between the candidate (any thread) and the page's media.
struct Bridge {
    commands: VecDeque<PageCommand>,
    events: VecDeque<(u32, BridgeEvent)>,
    /// Figures from the page's `getStats`: when they arrived, and how long before that each was
    /// observed; stamped on the candidate's clock when drained.
    metrics: VecDeque<(u32, MetricName, f64, Instant, Duration)>,
    generation: u32,
}

static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge {
    commands: VecDeque::new(),
    events: VecDeque::new(),
    metrics: VecDeque::new(),
    generation: 0,
});

/// The receiver's figures `media.js` measured over its last interval (`seconds`, about half a
/// second), each with how long before the report it was observed.
fn metrics_of(stats: &Value) -> Vec<(MetricName, f64, Duration)> {
    quasar_client_core::stream_health::browser_stats_metrics(stats)
}

fn on_page_thread() -> bool {
    web_sys::window().is_some()
}

fn queue(command: PageCommand) {
    if on_page_thread() {
        // Everything queued before it first, in order.
        photon_media_pump();
        command.perform();
    } else {
        BRIDGE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .commands
            .push_back(command);
    }
}

/// Perform what the candidate queued. Called by `media.js` on the page's thread.
#[wasm_bindgen]
pub fn photon_media_pump() {
    loop {
        let next = BRIDGE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .commands
            .pop_front();
        match next {
            Some(command) => command.perform(),
            None => return,
        }
    }
}

fn peer(name: &str) -> PeerConnection {
    if name == "audio" {
        PeerConnection::Audio
    } else {
        PeerConnection::Video
    }
}

/// The event `media.js` reported (`[generation, kind, ...fields]`), before the ladder runs.
fn event_of(kind: &str, fields: &[Value]) -> Option<BridgeEvent> {
    let text = |index: usize| {
        fields
            .get(index)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    Some(match kind {
        "opened" => BridgeEvent::SignalingOpened,
        // The replacement socket a reattach opened is up and video was kept in place.
        "reattached" => BridgeEvent::Reattached,
        "sdp" => {
            let role = if text(1) == "host_offer" {
                SdpRole::HostOffer
            } else {
                SdpRole::ClientAnswer
            };
            BridgeEvent::Candidate(match normalize_sdp(text(2)) {
                Ok(signature) => CandidateEvent::SdpObserved {
                    peer: peer(text(0)),
                    role,
                    signature,
                },
                Err(error) => CandidateEvent::Diagnostic {
                    message: format!("an SDP could not be read: {error}"),
                },
            })
        }
        "trickle" => BridgeEvent::Candidate(CandidateEvent::TrickleIce {
            peer: peer(text(0)),
        }),
        "connected" => BridgeEvent::IceConnected(peer(text(0))),
        "interrupted" => BridgeEvent::IceDisconnected(peer(text(0))),
        "ice-failed" => BridgeEvent::IceFailed(peer(text(0))),
        "recovered" => BridgeEvent::IceRecovered(peer(text(0))),
        "conn-failed" => BridgeEvent::ConnectionFailed(peer(text(0))),
        "media" => BridgeEvent::Media {
            count: fields.first().and_then(Value::as_u64).unwrap_or(0),
            watched: fields.get(1).and_then(Value::as_bool).unwrap_or(true),
        },
        "track" => BridgeEvent::Candidate(CandidateEvent::TrackReady {
            track: if text(0) == "audio" {
                TrackKind::Audio
            } else {
                TrackKind::Video
            },
        }),
        "frame" => BridgeEvent::Candidate(CandidateEvent::FirstFrame),
        "channel" => BridgeEvent::Candidate(CandidateEvent::InputChannelReady {
            ordered: fields.first().and_then(Value::as_bool).unwrap_or(true),
            reliable: fields.get(1).and_then(Value::as_bool).unwrap_or(true),
        }),
        "close" => BridgeEvent::Candidate(CandidateEvent::CloseObserved {
            code: fields
                .first()
                .and_then(Value::as_u64)
                .and_then(|code| u16::try_from(code).ok())
                .unwrap_or(1006),
        }),
        "error" => BridgeEvent::Candidate(CandidateEvent::SignalingError {
            peer: peer(text(0)),
            code: fields
                .get(1)
                .and_then(Value::as_str)
                .map(|code| SignalingErrorCode::from(code.to_owned())),
            message: text(2).to_owned(),
        }),
        // The verdict on an announced app swap (MED-24): frames kept coming and nothing
        // renegotiated, or why not. Core ends the swap on either; the diagnostic must start
        // with "app swap".
        "swap" if text(0) == "continuous" => BridgeEvent::Candidate(CandidateEvent::SwapContinuous),
        "swap" => BridgeEvent::Candidate(CandidateEvent::Diagnostic {
            message: format!("app swap {}", text(1)),
        }),
        "bye" => BridgeEvent::Candidate(CandidateEvent::Diagnostic {
            message: "the host said bye".into(),
        }),
        // WebTransport closed with a reason to fall back (`web/wt.js`); the page attaches the
        // session's signaling next, or waits for fresh signaling (`needs_signaling`).
        "wt-fallback" => BridgeEvent::Candidate(CandidateEvent::TransportFallback {
            reason: text(0).to_owned(),
            cause: text(1).to_owned(),
            needs_signaling: fields.get(2).and_then(Value::as_bool).unwrap_or(false),
        }),
        "audio-failed" => BridgeEvent::AudioFailed(text(0).to_owned()),
        "failed" => BridgeEvent::Candidate(CandidateEvent::Failed {
            kind: if text(0) == "transport" {
                FailureKind::Transport
            } else {
                FailureKind::Pipeline
            },
            message: text(1).to_owned(),
        }),
        _ => return None,
    })
}

/// One event from `media.js`. Events of an earlier session are dropped.
#[wasm_bindgen]
pub fn photon_media_event(json: &str) {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else {
        return;
    };
    let Some(generation) = items
        .first()
        .and_then(Value::as_u64)
        .and_then(|g| u32::try_from(g).ok())
    else {
        return;
    };
    let Some(kind) = items.get(1).and_then(Value::as_str) else {
        return;
    };
    if kind == "rtt" {
        let Some(ms) = items
            .get(2)
            .and_then(Value::as_f64)
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
        else {
            return;
        };
        let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
        if generation == bridge.generation {
            bridge.metrics.push_back((
                generation,
                MetricName::InputRttMs,
                ms,
                Instant::now(),
                Duration::ZERO,
            ));
        }
        return;
    }
    if kind == "stats" {
        let Some(stats) = items.get(2) else {
            return;
        };
        let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
        if generation == bridge.generation {
            let now = Instant::now();
            for (name, value, before) in metrics_of(stats) {
                bridge
                    .metrics
                    .push_back((generation, name, value, now, before));
            }
        }
        return;
    }
    let Some(event) = event_of(kind, &items[2..]) else {
        return;
    };
    let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
    if generation == bridge.generation {
        bridge.events.push_back((generation, event));
    }
}

fn ice_servers(servers: &[IceServerConfig]) -> Value {
    Value::Array(
        servers
            .iter()
            .map(|server| {
                let mut entry = json!({ "urls": server.urls });
                if let Some(username) = &server.username {
                    entry["username"] = json!(username);
                }
                if let Some(credential) = &server.credential {
                    entry["credential"] = json!(credential);
                }
                entry
            })
            .collect(),
    )
}

fn socket_url(signaling: &SignalingCoordinates) -> Result<String, CandidateFailure> {
    quasar_client_core::signaling::authenticated_websocket_url(&signaling.url, &signaling.token)
        .map_err(CandidateFailure::Contract)
}

fn peer_name(peer: PeerConnection) -> &'static str {
    match peer {
        PeerConnection::Video => "video",
        PeerConnection::Audio => "audio",
    }
}

/// Core's candidate in the browser build.
#[derive(Default)]
pub struct BrowserCandidate {
    /// The session this candidate attached, by the bridge's generation; `None` before an attach.
    attached: Option<u32>,
    /// The clock the player measures by (`configure`), for the page's figures.
    clock: Option<std::sync::Arc<dyn MeasurementClock>>,
    /// Shared sans-IO bounded ICE recovery ladder.
    ladder: IceRecoveryLadder,
    /// The video peer's media-silence watch, feeding the ladder (amendment 110).
    stall: StallRecovery,
    /// The page's last word on whether the picture is watched.
    watched: bool,
    /// The page's last cumulative media count for the video peer, for the `VideoPeerHeard`
    /// sample policy's `Playing` stall watchdog reads.
    media_count: Option<u64>,
    /// An attach policy has not been told about yet (`CandidateEvent::AttachServed`): whether
    /// it is served on new peer connections.
    served: Option<bool>,
    /// The page left WebTransport and waits for fresh signaling
    /// (`TransportFallback { needs_signaling: true }`): the `Reattach` that brings it starts
    /// WebRTC on new peer connections, whatever its mode says.
    fallback_awaiting_signaling: bool,
    /// The interval the page's latest stats report covered: how far before its stamp a frame
    /// it describes may lie (`MediaCandidate::frame_sample_span_ns`).
    frame_sample_span: Duration,
}

/// The page reads `getStats` this often (`media.js`, `setInterval(..., 500)`): the least a
/// report's figures span.
const STATS_INTERVAL: Duration = Duration::from_millis(500);

impl BrowserCandidate {
    pub fn new() -> Self {
        Self::default()
    }

    fn generation(&self) -> Option<u32> {
        self.attached
    }

    fn apply_ladder_actions(
        &mut self,
        actions: Vec<IceRecoveryAction>,
        events: &mut Vec<CandidateEvent>,
    ) {
        // Amendment 110 holds a silence-only exhaustion back, whichever path armed the ladder.
        let actions = self.stall.filter(actions);
        for action in actions {
            match action {
                IceRecoveryAction::SendRestartIce(peer) => {
                    if let Some(generation) = self.attached {
                        queue(PageCommand::RestartIce(generation, peer_name(peer)));
                    }
                }
                IceRecoveryAction::Event(event) => events.push(event),
            }
        }
    }
}

impl MediaCandidate for BrowserCandidate {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Live {
            kind: CandidateKind::Gstreamer,
            dependency_revision: "browser-webrtc".into(),
            presentation_path: "video-element".into(),
        }
    }

    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        self.clock = Some(runtime.clock);
        self.ladder.set_config(runtime.config);
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        match command {
            CandidateCommand::Attach(session) => {
                let url = socket_url(&session.signaling)?;
                let generation = {
                    let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
                    bridge.generation = bridge.generation.wrapping_add(1);
                    bridge.events.clear();
                    bridge.metrics.clear();
                    bridge.generation
                };
                self.attached = Some(generation);
                self.ladder.reset();
                self.stall.reset();
                self.media_count = None;
                self.served = Some(true);
                self.fallback_awaiting_signaling = false;
                self.frame_sample_span = Duration::ZERO;
                let attach = json!({
                    "gen": generation,
                    "url": url,
                    "iceServers": ice_servers(&session.signaling.ice_servers),
                    "playout0Ms": session.stream.playout0_ms,
                    // Coordinates minted for a session already launched: ask for offers on open
                    // (CONNECT-SPEC step 8), as the web client does.
                    "offers": if session.reattach {
                        json!({ "video": true, "audio": true })
                    } else {
                        Value::Null
                    },
                    // Planned onto WebTransport (and claimed by this browser): the page connects
                    // there first and falls back to the signaling above on its own (`web/wt.js`).
                    "wt": session.webtransport.as_ref().map(|wt| json!({
                        "url": wt.url,
                        "token": wt.token,
                        "sessionId": session.session_id.to_string(),
                        "certHashes": wt.cert_hashes.iter().map(|(algorithm, value)| json!({
                            "algorithm": algorithm,
                            "value": value,
                        })).collect::<Vec<_>>(),
                    })),
                });
                queue(PageCommand::Attach(attach.to_string()));
            }
            CandidateCommand::Reattach { signaling, mode } => {
                let Some(generation) = self.generation() else {
                    return Err(CandidateFailure::Contract("reattach before attach".into()));
                };
                let rebuild = mode == ReattachMode::Rebuild;
                let video_offer = mode.requests(PeerConnection::Video);
                let audio_offer = mode.requests(PeerConnection::Audio);
                self.ladder
                    .on_reattach_started(rebuild, [video_offer, audio_offer]);
                self.stall
                    .reattach_started(rebuild, video_offer, Instant::now());
                // The page replaces its peer connections when told to rebuild, and when this
                // re-attach brings the signaling a WebTransport fallback was waiting for: that
                // one starts WebRTC, on peer connections the session never had.
                let new_peer_connections =
                    rebuild || std::mem::take(&mut self.fallback_awaiting_signaling);
                if new_peer_connections {
                    // New peer connections count from zero: the old peer's count is not theirs.
                    self.media_count = None;
                }
                self.served = Some(new_peer_connections);
                let reattach = json!({
                    "gen": generation,
                    "url": socket_url(&signaling)?,
                    "iceServers": ice_servers(&signaling.ice_servers),
                    "rebuild": rebuild,
                    // Only the peers core names (`signaling.md`: a peer whose media never stopped
                    // is not asked again); `Reattached` comes only when video stays in place.
                    "offers": {
                        "video": video_offer,
                        "audio": audio_offer,
                    },
                });
                queue(PageCommand::Reattach(reattach.to_string()));
            }
            CandidateCommand::SendInput(payload) => {
                if let (Some(generation), Ok(text)) =
                    (self.generation(), String::from_utf8(payload))
                {
                    queue(PageCommand::Input(generation, text));
                }
            }
            CandidateCommand::RestartIce(peer) => {
                if let Some(generation) = self.generation() {
                    self.ladder.on_policy_restart(peer);
                    queue(PageCommand::RestartIce(generation, peer_name(peer)));
                }
            }
            CandidateCommand::HoldIceRestarts { peer, duration_ms } => {
                if self.generation().is_some() {
                    self.ladder
                        .hold(peer, Instant::now() + Duration::from_millis(duration_ms));
                }
            }
            CandidateCommand::HoldStreamAudio(held) => {
                if let Some(generation) = self.generation() {
                    queue(PageCommand::HoldAudio(generation, held));
                }
            }
            CandidateCommand::SetMicrophone { enabled, .. } => {
                if let Some(generation) = self.generation() {
                    let error = enabled.then(|| "the browser build has no microphone yet".into());
                    BRIDGE
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .events
                        .push_back((
                            generation,
                            BridgeEvent::Candidate(CandidateEvent::MicrophoneChanged {
                                enabled: false,
                                error,
                            }),
                        ));
                }
            }
            CandidateCommand::SetAudioOutput { .. } => {
                if let Some(generation) = self.generation() {
                    BRIDGE
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .events
                        .push_back((
                            generation,
                            BridgeEvent::Candidate(CandidateEvent::AudioOutputChanged {
                                device: None,
                                error: None,
                            }),
                        ));
                }
            }
            CandidateCommand::SourceSwapped { .. } => {
                // A swap keeps the peer connections and sends no offer (P2-02): the picture just
                // changes. Core stays in its swap until the engine proves the stream carried on
                // (MED-24), so the page watches the next frames and answers "swap".
                if let Some(generation) = self.attached {
                    queue(PageCommand::WatchSwap(generation));
                }
            }
            CandidateCommand::Stop => {
                if let Some(generation) = self.attached.take() {
                    self.ladder.reset();
                    self.stall.reset();
                    self.media_count = None;
                    self.fallback_awaiting_signaling = false;
                    queue(PageCommand::Stop(generation));
                    // A new generation, so nothing the stopped session still reports (a late
                    // negotiation failure, a last stats sample) reaches the player after this.
                    let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
                    bridge.generation = bridge.generation.wrapping_add(1);
                    let next = bridge.generation;
                    bridge.events.clear();
                    bridge.metrics.clear();
                    bridge
                        .events
                        .push_back((next, BridgeEvent::Candidate(CandidateEvent::Stopped)));
                }
            }
            // The browser presents and paces the picture itself.
            CandidateCommand::SetPresentPacing(_)
            | CandidateCommand::PresentTick
            | CandidateCommand::ReconfigureSurface { .. }
            | CandidateCommand::RebindSurface(_)
            | CandidateCommand::SetBenchTap(_) => {}
        }
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        let (raw_events, raw_metrics, current) = {
            let mut bridge = BRIDGE.lock().unwrap_or_else(PoisonError::into_inner);
            let current = bridge.generation;
            let raw_events: Vec<BridgeEvent> = bridge
                .events
                .drain(..)
                .filter(|(generation, _)| *generation == current)
                .map(|(_, event)| event)
                .collect();
            let raw_metrics: Vec<_> = bridge
                .metrics
                .drain(..)
                .filter(|(generation, ..)| *generation == current)
                .collect();
            (raw_events, raw_metrics, current)
        };
        let now = Instant::now();
        let mut events = Vec::with_capacity(raw_events.len() + 1);
        // First, ahead of anything the page reported for it.
        if let Some(new_peer_connections) = self.served.take() {
            events.push(CandidateEvent::AttachServed {
                new_peer_connections,
            });
        }
        let mut heard = false;
        for raw in raw_events {
            match raw {
                BridgeEvent::Candidate(event) => {
                    if matches!(event, CandidateEvent::CloseObserved { .. }) {
                        self.ladder.on_signaling_closed();
                    }
                    // The page left WebTransport: what replaces it is WebRTC on peer
                    // connections the session never had, now (the page attaches the launch's
                    // signaling itself) or at the `Reattach` that brings fresh signaling.
                    if let CandidateEvent::TransportFallback {
                        needs_signaling, ..
                    } = &event
                    {
                        self.media_count = None;
                        self.fallback_awaiting_signaling = *needs_signaling;
                        if !*needs_signaling {
                            self.served = Some(true);
                        }
                    }
                    events.push(event);
                }
                BridgeEvent::SignalingOpened => {
                    events.push(CandidateEvent::SignalingOpened);
                    let actions = self.ladder.on_signaling_opened(now);
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::Reattached => {
                    if !self.ladder.is_recovering(PeerConnection::Video) {
                        events.push(CandidateEvent::Reattached);
                    }
                }
                BridgeEvent::IceConnected(peer) => {
                    if peer == PeerConnection::Video {
                        self.stall.connected(now);
                    }
                    let actions = self.ladder.on_ice_connected(peer);
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::IceDisconnected(peer) => {
                    if peer == PeerConnection::Video {
                        self.stall.ice_disconnected();
                    }
                    let actions = self.ladder.on_ice_disconnected(peer, now);
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::IceFailed(peer) => {
                    let actions = if peer == PeerConnection::Video {
                        self.stall.ice_failed(&mut self.ladder)
                    } else {
                        self.ladder.on_ice_failed(peer)
                    };
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::IceRecovered(peer) => {
                    if peer == PeerConnection::Video {
                        self.stall.connected(now);
                    }
                    let actions = self.ladder.on_ice_recovered(peer, now);
                    self.apply_ladder_actions(actions, &mut events);
                }
                // Amendment 110: an early `failed` keeps restart_ice; the watch rebuilds once
                // no media has arrived for its bound.
                BridgeEvent::ConnectionFailed(peer) => {
                    let actions = if peer == PeerConnection::Video {
                        self.stall.connection_failed(&mut self.ladder, now)
                    } else {
                        self.ladder.on_ice_failed(peer)
                    };
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::Media { count, watched } => {
                    self.watched = watched;
                    // The same count, reported to policy: RTP, the host's RTCP sender reports
                    // and input replies. Hidden or not: the count moves either way.
                    heard |= media_count_advanced(self.media_count, count);
                    self.media_count = Some(count);
                    let actions = self.stall.media(&mut self.ladder, count, now);
                    self.apply_ladder_actions(actions, &mut events);
                }
                BridgeEvent::AudioFailed(message) => {
                    events.push(CandidateEvent::Diagnostic { message });
                    let actions = self.ladder.on_ice_failed(PeerConnection::Audio);
                    self.apply_ladder_actions(actions, &mut events);
                }
            }
        }
        if self.attached == Some(current) {
            let ticked = self.ladder.tick(now);
            let actions = self.stall.tick(&mut self.ladder, ticked, now, self.watched);
            self.apply_ladder_actions(actions, &mut events);
        }
        // A report's per-frame samples are spread over the interval it covers, the oldest a
        // whole interval before it: that is the report's span. The latest report's, not the
        // longest ever seen: kept as a maximum, one ten-second gap between two reports (a
        // throttled tab) made every later stop discard ten seconds of frames.
        if let Some(span) = raw_metrics
            .iter()
            .map(|(.., before)| *before)
            .max()
            .filter(|span| !span.is_zero())
        {
            self.frame_sample_span = span;
        }
        let at = self.clock.as_ref().map_or(0, |clock| clock.now_ns());
        let mut metrics: Vec<MetricSample> = raw_metrics
            .into_iter()
            .map(|(_, name, value, arrived, before)| {
                let age = now.saturating_duration_since(arrived) + before;
                MetricSample {
                    name,
                    source: MeasurementSource::CandidateInternal,
                    observed_at_ns: at.saturating_sub(u64::try_from(age.as_nanos()).unwrap_or(0)),
                    value,
                }
            })
            .collect();
        if heard {
            metrics.push(MetricSample {
                name: MetricName::VideoPeerHeard,
                source: MeasurementSource::CandidateInternal,
                observed_at_ns: at,
                value: 1.0,
            });
        }
        CandidateOutput { events, metrics }
    }

    /// `DecodeMs` and the present interval are figures over a whole stats interval, stamped
    /// when the report arrived: the frames behind them can be that much older.
    fn frame_sample_span_ns(&self) -> u64 {
        let span = self.frame_sample_span.max(STATS_INTERVAL);
        u64::try_from(span.as_nanos()).unwrap_or(u64::MAX)
    }
}
