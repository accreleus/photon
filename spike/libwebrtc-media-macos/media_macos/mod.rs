//! macOS media path (P9-05) — libwebrtc transport + VideoToolbox decode + Metal present.
//!
//! This module implements the [`crate::media`] seams for macOS using the LiveKit prebuilt
//! libwebrtc (m137), proven feasible in P9-03 (`spike/native-client/`). It is double-gated
//! (`#[cfg(all(target_os = "macos", feature = "media-macos"))]`) so neither libwebrtc nor any of
//! this code enters the default cross-platform build.
//!
//! ## How the pure state machine and the live engine compose
//!
//! [`crate::signaling::SignalingDriver`] is the **pure** `signaling.md` answerer FSM — no I/O, no
//! libwebrtc. [`LibWebRtcTransport`] is the **impure** half: it owns the real `PeerConnection`
//! and the WebSocket, and it *executes* the [`SignalingAction`]s the driver emits while
//! *reporting back* the engine's [`LocalEvent`]s (answer created, local ICE) and the inbound
//! [`SignalingFrame`]s (offer, remote ICE, bye) so the driver can advance. The wiring is:
//!
//! ```text
//!   WebSocket ──inbound──▶ Transport::poll_inbound ─▶ driver.on_frame ───┐
//!   PeerConnection ─event▶ Transport::poll_local_event ▶ driver.on_local_event ─┤
//!                                                                                ▼
//!                                                              Vec<SignalingAction>
//!                                                                                │
//!                                            Transport::apply(action) ◀──────────┘
//! ```
//!
//! The [`run_session_loop`] helper closes that loop against a live signaling URL, so a caller
//! (the playback binary, later the SwiftUI shell) only supplies the URL + a [`Present`] sink.
//!
//! ## The async↔sync bridge
//!
//! The [`Transport`] trait is synchronous (`apply` / `poll_*`), but libwebrtc is async. So the
//! transport spawns an **engine actor** on a Tokio runtime that owns the `PeerConnection` and the
//! WS, and communicates with it over channels: `apply` *sends* an action; `poll_local_event` /
//! `poll_inbound` *drain* events the actor produced. This keeps the trait object-safe and sync
//! while the real work runs on the runtime.
//!
//! ## Decode seam: why libwebrtc owns it (and the FFmpeg seam stays a stub)
//!
//! libwebrtc owns H.264 decode via its **built-in VideoToolbox factory** — the transport simply
//! attaches a `NativeVideoStream` to the inbound track and receives already-decoded
//! [`BoxVideoFrame`]s, which it forwards to the [`Present`] seam. We deliberately do **not** route
//! this through the [`crate::media::Decoder`]/[`crate::media::DecoderFactory`] traits: those model
//! a *future* FFmpeg-/HEVC-/AV1- path that taps encoded access units, which libwebrtc 0.3.37 does
//! not expose (P9-03 GATE-RESULT Axis 3 — no `VideoDecoderFactory` injection). Forcing the
//! libwebrtc path through our `Decoder` trait would require re-encoding or intercepting RTP that
//! the binding hides. So the `Decoder` traits remain the documented seam for the FFmpeg-later
//! work, and this transport owns decode end-to-end. See [`sdp`] for the H.264 profile
//! reconciliation that makes VideoToolbox decode the server's High bitstream.

pub mod audio;
pub mod sdp;

pub use crate::media_shared::{latency, metal_render, present, ConnEvent, SessionObserver};

use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::peer_connection::TrackEvent;
use libwebrtc::prelude::{
    AnswerOptions, ContinualGatheringPolicy, IceCandidate as RtcIceCandidate, IceTransportsType,
    MediaStreamTrack, PeerConnectionFactory, PeerConnectionState, RtcConfiguration, SdpType,
    SessionDescription,
};
use libwebrtc::video_stream::native::NativeVideoStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::media::{MediaError, Present};
use crate::signaling::{
    peer_connection_of, CloseCode, IceCandidate, LocalEvent, PeerConnectionId, SignalingAction,
    SignalingDriver,
};
use crate::wire::SignalingFrame;

use audio::{AudioSink, NullAudioSink, PcmChunk};
use latency::{LatencyInstrument, LatencyReport};
use present::{MetalPresent, NullMetalSink};

/// Commands the sync [`Transport`] front-end sends to the async engine actor.
enum EngineCommand {
    /// Apply one signaling action against the live peer connection / socket.
    Apply(SignalingAction),
    /// Send one already-serialized `input.md` JSON message over the `input` DataChannel.
    ///
    /// The host (offerer) creates the `input` channel; as the answerer we receive it via
    /// `on_data_channel` and buffer any input that arrives before it opens (see [`engine_actor`]).
    SendInput(String),
}

/// **Seam 1 — WebRTC transport (answerer).** Owns a libwebrtc `PeerConnection` driven from the
/// [`SignalingDriver`]'s [`SignalingAction`]s, applying H.264 profile reconciliation on the
/// inbound offer so the server's High bitstream routes to VideoToolbox.
///
/// The heavy lifting runs on the supplied Tokio runtime (an engine actor task). This front-end
/// is the sync [`crate::media::Transport`] the core expects; it bridges via channels.
pub struct LibWebRtcTransport {
    /// Outbound commands to the engine actor.
    cmd_tx: mpsc::UnboundedSender<EngineCommand>,
    /// Engine-originated local events (answer created, local ICE), drained by `poll_local_event`.
    ///
    /// Behind a `Mutex` so the transport can be polled through a shared `&self` (the interactive
    /// session holds it in an `Arc` while the shell concurrently pushes input). The headless
    /// `&mut self` [`crate::media::Transport`] impl simply locks it too.
    local_rx: std::sync::Mutex<std_mpsc::Receiver<LocalEvent>>,
    /// Inbound signaling messages from the WS, drained by `poll_inbound`.
    inbound_rx: std::sync::Mutex<std_mpsc::Receiver<SignalingFrame>>,
    /// Handle to the present worker's mailbox for display-synced pacing (B1). Lets the shell flip
    /// paced mode on and drive one present per vsync tick without touching the signaling channels.
    pacer: PresentPacer,
}

impl LibWebRtcTransport {
    /// Spawn the engine actor onto `handle` and return the sync transport front-end.
    ///
    /// `connect_url` is the full authenticated `signaling.md` WebSocket URL
    /// (`ws://…/v1/signal?token=…`). `present` receives every decoded frame (use
    /// [`present::NullMetalSink`] headless, a real `CAMetalLayer` sink in the shell). The shared
    /// `latency` and `frames` handles let the caller read instrumentation after the run.
    ///
    /// `trust` is the per-server policy the signaling socket is opened under, exactly as on the
    /// `media_gstreamer` path: both go through [`crate::tls_pin::client_config`], so a leaf pin
    /// and a CA pin mean the same thing on both engines and neither can drift from #102's single
    /// entry point.
    pub fn spawn<P>(
        handle: &tokio::runtime::Handle,
        connect_url: String,
        present: P,
        audio: Box<dyn AudioSink>,
        latency: std::sync::Arc<std::sync::Mutex<LatencyInstrument>>,
        trust: crate::media_candidate::TrustPolicy,
    ) -> Self
    where
        P: Present<Frame = libwebrtc::prelude::BoxVideoFrame> + 'static,
    {
        Self::spawn_with_observer(handle, connect_url, present, audio, latency, None, trust)
    }

    /// Like [`LibWebRtcTransport::spawn`] but additionally forwards engine connection-state
    /// transitions to an optional [`SessionObserver`]. Used by the shell path
    /// ([`run_session_loop_with_controls`]); the headless path passes `None`.
    pub fn spawn_with_observer<P>(
        handle: &tokio::runtime::Handle,
        connect_url: String,
        present: P,
        audio: Box<dyn AudioSink>,
        latency: std::sync::Arc<std::sync::Mutex<LatencyInstrument>>,
        observer: Option<std::sync::Arc<dyn SessionObserver>>,
        trust: crate::media_candidate::TrustPolicy,
    ) -> Self
    where
        P: Present<Frame = libwebrtc::prelude::BoxVideoFrame> + 'static,
    {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (local_tx, local_rx) = std_mpsc::channel();
        let (inbound_tx, inbound_rx) = std_mpsc::channel();
        // Create the present mailbox here (rather than inside the actor) so this front-end can hold
        // a handle for display-synced pacing (B1) while the actor owns the frame/stop side of it.
        let pacer = PresentPacer::new();

        handle.spawn({
            let pacer = pacer.clone();
            async move {
                if let Err(e) = engine_actor(
                    connect_url,
                    cmd_rx,
                    local_tx,
                    inbound_tx,
                    present,
                    audio,
                    latency,
                    observer,
                    pacer,
                    trust,
                )
                .await
                {
                    eprintln!("media_macos engine actor ended: {e}");
                }
            }
        });

        LibWebRtcTransport {
            cmd_tx,
            local_rx: std::sync::Mutex::new(local_rx),
            inbound_rx: std::sync::Mutex::new(inbound_rx),
            pacer,
        }
    }

    /// Enable/disable display-synced present pacing (B1). The shell calls this with `true` once its
    /// `CADisplayLink` is live and `false` on teardown / when no display link is available.
    pub fn set_present_pacing(&self, enabled: bool) {
        self.pacer.set_paced(enabled);
    }

    /// Signal one vsync tick to the paced present worker (B1). No-op unless pacing is enabled.
    pub fn present_tick(&self) {
        self.pacer.tick();
    }

    /// Send an already-serialized `input.md` JSON message over the input DataChannel.
    pub fn send_input(&self, json: String) -> Result<(), MediaError> {
        self.cmd_tx
            .send(EngineCommand::SendInput(json))
            .map_err(|_| MediaError::Transport("engine actor gone".into()))
    }

    // --- shared-reference helpers (used by the interactive session via an `Arc`) -----------

    /// Apply one [`SignalingAction`] through a shared reference (mirrors the `&mut self`
    /// [`crate::media::Transport::apply`]).
    pub fn apply_action(&self, action: SignalingAction) -> Result<(), MediaError> {
        self.cmd_tx
            .send(EngineCommand::Apply(action))
            .map_err(|_| MediaError::Transport("engine actor gone".into()))
    }

    /// Ask the engine to close the WebSocket (normal close).
    pub fn send_close(&self) -> Result<(), MediaError> {
        self.apply_action(SignalingAction::Close {
            code: CloseCode::Normal,
        })
    }

    /// Drain the next engine local event through a shared reference.
    pub fn poll_local_event(&self) -> Option<LocalEvent> {
        self.local_rx.lock().ok().and_then(|rx| rx.try_recv().ok())
    }

    /// Drain the next inbound signaling message through a shared reference.
    pub fn poll_inbound(&self) -> Option<SignalingFrame> {
        self.inbound_rx
            .lock()
            .ok()
            .and_then(|rx| rx.try_recv().ok())
    }
}

impl crate::media::Transport for LibWebRtcTransport {
    fn apply(&mut self, action: SignalingAction) -> Result<(), MediaError> {
        LibWebRtcTransport::apply_action(self, action)
    }

    fn poll_local_event(&mut self) -> Option<LocalEvent> {
        LibWebRtcTransport::poll_local_event(self)
    }

    fn poll_inbound(&mut self) -> Option<SignalingFrame> {
        LibWebRtcTransport::poll_inbound(self)
    }
}

/// Latest-wins handoff slot between the decode-stream consumer and the present worker thread.
///
/// The consumer drops the previous (unpresented) frame if present hasn't drained it yet, so a slow
/// present can never back-pressure `NativeVideoStream` (which would make libwebrtc drop frames and
/// raise latency). Always presenting the newest decoded frame keeps glass-to-glass latency minimal.
#[derive(Default)]
struct PresentSlot {
    /// Frames awaiting present, oldest-first. Bounded to a shallow cap (see `QUASAR_PRESENT_QUEUE`):
    /// a cap of 1 is the old strict newest-wins behavior; a cap of 2–3 absorbs libwebrtc's *bursty*
    /// frame delivery (two decoded frames arriving inside one present interval) so the burst's older
    /// frame is presented on the next tick instead of being dropped — the ~10% drop rate that caused
    /// the ProMotion judder. Over-cap frames are dropped oldest-first to bound added latency.
    frames: std::collections::VecDeque<libwebrtc::prelude::BoxVideoFrame>,
    stop: bool,
    /// Display-synced pacing active (B1). Off by default (free-run: present a frame as soon as one
    /// is queued). Flipped on by the shell once its `CADisplayLink` is live, after which the worker
    /// presents exactly one frame per `pending_ticks` vsync instead of racing ahead — the fix for
    /// ProMotion rate-hunting. The headless/latency path never sets this, so it free-runs unchanged.
    paced: bool,
    /// Outstanding vsync ticks the paced worker has yet to service. Incremented by
    /// [`PresentPacer::tick`] (one per `CADisplayLink` callback), decremented one-per-present.
    /// Capped (see [`PRESENT_PENDING_TICK_CAP`]) so a briefly-stalled worker cannot bank a backlog
    /// that later burst-drains and defeats the pacing.
    pending_ticks: u32,
}

/// Upper bound on banked [`PresentSlot::pending_ticks`]. If the paced worker falls more than this
/// many vsyncs behind (e.g. a long present), the surplus ticks are dropped rather than queued, so
/// recovery is a smooth one-per-tick catch-up instead of a burst that reintroduces judder.
const PRESENT_PENDING_TICK_CAP: u32 = 3;

/// What the paced/free-running present worker should do next, decided purely from the queue + tick
/// state. Extracted from the worker loop so the tick-driven drain policy is unit-testable without a
/// live `BoxVideoFrame`/Metal layer. See [`decide_drain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainAction {
    /// Present the front (oldest) queued frame. `paced` marks a drain triggered by a vsync tick
    /// (as opposed to a free-run or stop-flush drain) so the worker records the pacing metric.
    PresentFront { paced: bool },
    /// A vsync tick fired but the queue was empty — nothing to show this interval (idle tick).
    IdleTick,
    /// Nothing to do right now: block on the condvar until a frame, a tick, or stop arrives.
    Wait,
    /// Stop requested and the queue is fully drained — exit the worker.
    Exit,
}

/// Pure tick-driven drain policy for the present worker (B1).
///
/// * On **stop**, flush any remaining frames (oldest-first) then [`DrainAction::Exit`] — teardown
///   never strands queued frames and never blocks on a tick.
/// * When **paced**, a frame is presented only against an outstanding vsync tick (one-per-tick); a
///   tick with an empty queue is an [`DrainAction::IdleTick`]; with no tick pending the worker
///   [`DrainAction::Wait`]s (frames sit in the shallow bounded queue until the next vsync).
/// * When **not paced** (free-run / display link unavailable), present as soon as a frame is queued
///   — the pre-B1 behavior, so the fallback path is a plain drain.
fn decide_drain(stop: bool, paced: bool, pending_ticks: u32, queue_len: usize) -> DrainAction {
    if stop {
        return if queue_len > 0 {
            DrainAction::PresentFront { paced: false }
        } else {
            DrainAction::Exit
        };
    }
    if paced {
        if pending_ticks == 0 {
            DrainAction::Wait
        } else if queue_len > 0 {
            DrainAction::PresentFront { paced: true }
        } else {
            DrainAction::IdleTick
        }
    } else if queue_len > 0 {
        DrainAction::PresentFront { paced: false }
    } else {
        DrainAction::Wait
    }
}

/// Shared handle to the present worker's mailbox. Created before the engine actor spawns and held
/// by [`LibWebRtcTransport`] so the shell can drive display-synced pacing (B1) after `start`: the
/// `CADisplayLink` calls [`PresentPacer::set_paced`]`(true)` once it is live and [`PresentPacer::tick`]
/// once per vsync. The decode pump and worker share the same inner mailbox for frame handoff + stop.
#[derive(Clone)]
struct PresentPacer {
    mailbox: std::sync::Arc<(std::sync::Mutex<PresentSlot>, std::sync::Condvar)>,
}

impl PresentPacer {
    fn new() -> Self {
        PresentPacer {
            mailbox: std::sync::Arc::new((
                std::sync::Mutex::new(PresentSlot::default()),
                std::sync::Condvar::new(),
            )),
        }
    }

    /// Enable/disable display-synced pacing. Disabling clears any banked ticks so the worker falls
    /// straight back to free-run drain (used on teardown / when the display link is unavailable).
    fn set_paced(&self, on: bool) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            slot.paced = on;
            if !on {
                slot.pending_ticks = 0;
            }
            cv.notify_one();
        }
    }

    /// Signal one vsync tick (called from the shell's `CADisplayLink` callback). Cheap and
    /// non-blocking so it is safe on the main thread; the worker does the actual present off-thread.
    fn tick(&self) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            slot.pending_ticks = (slot.pending_ticks + 1).min(PRESENT_PENDING_TICK_CAP);
            cv.notify_one();
        }
    }
}

/// Open the signaling WebSocket under the caller's [`TrustPolicy`] (#166).
///
/// Before #166 this path hardcoded `TrustPolicy::system_roots_only()`: a player who had pinned a
/// self-signed leaf or a private CA got a working control plane (the Swift evaluator has had both
/// since SH-06) and a signaling socket that refused to connect -- the exact split between the two
/// halves of one connection that #102 set out to close, reopened on the second engine. The policy
/// is now threaded down from [`LibWebRtcTransport::spawn`] /
/// [`LibWebRtcTransport::spawn_with_observer`] and converted by [`crate::tls_pin::client_config`],
/// the same single entry point `media_gstreamer::connect_signaling` uses, so a leaf pin, a CA pin
/// and "public roots only" mean byte-for-byte the same thing on both engines and neither can drift.
///
/// `permits_scheme` is checked here rather than trusted to the caller, and it is checked *before*
/// a socket is opened: `connect_url` carries the single-use signaling token in its query string,
/// so a policy refusal must not put it on the wire.
async fn connect_signaling(
    connect_url: &str,
    trust: crate::media_candidate::TrustPolicy,
) -> anyhow::Result<(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::handshake::client::Response,
)> {
    let url = url::Url::parse(connect_url)
        .map_err(|error| anyhow::anyhow!("invalid signaling URL: {error}"))?;
    trust
        .permits_scheme(url.scheme())
        // Never logs the URL: it carries the single-use signaling token in its query string.
        .map_err(|error| anyhow::anyhow!("signaling transport refused: {error}"))?;

    let connector = if url.scheme() == "wss" {
        let config = crate::tls_pin::client_config(&trust)
            .map_err(|error| anyhow::anyhow!("signaling TLS setup failed: {error}"))?;
        // Which trust path was available, on every run. The pin is a fingerprint of a public
        // certificate rather than a secret, but it identifies the server, so the full value stays
        // behind the debug flag. Every pin kind gets its own line: `leaf_sha256()` is `None` for a
        // CA pin too, so matching on it would report a pinned CA as "public roots only".
        match &trust.pin {
            crate::media_candidate::ServerPin::Leaf { sha256 }
                if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() =>
            {
                eprintln!(
                    "media_macos: signaling trust = public roots + pinned leaf {}",
                    crate::tls_pin::hex_lower(sha256)
                )
            }
            crate::media_candidate::ServerPin::Leaf { .. } => {
                eprintln!("media_macos: signaling trust = public roots + pinned leaf")
            }
            crate::media_candidate::ServerPin::Ca { .. } => {
                eprintln!("media_macos: signaling trust = public roots + pinned CA")
            }
            crate::media_candidate::ServerPin::None => {
                eprintln!("media_macos: signaling trust = public roots only")
            }
        }
        Some(tokio_tungstenite::Connector::Rustls(std::sync::Arc::new(
            config,
        )))
    } else {
        None
    };

    // The transport error is carried through rather than flattened: a pin mismatch surfaces here
    // as a certificate error, and that is the difference the tests (and an operator diagnosing a
    // self-hosted server) need to see.
    tokio_tungstenite::connect_async_tls_with_config(connect_url, None, false, connector)
        .await
        .map_err(|error| anyhow::anyhow!("signaling WebSocket connection failed: {error}"))
}

/// The async engine actor: owns the `PeerConnection` + WS and services the transport's commands.
///
/// It mirrors the spike's `run_answerer` control flow, but instead of *deciding* the handshake
/// it (a) forwards inbound WS messages out as [`SignalingFrame`]s for the driver, (b) forwards
/// engine callbacks out as [`LocalEvent`]s, and (c) *executes* the [`SignalingAction`]s the
/// driver feeds back in. The profile reconciliation lives in [`SignalingAction::SetRemoteDescription`].
#[allow(clippy::too_many_arguments)]
async fn engine_actor<P>(
    connect_url: String,
    mut cmd_rx: mpsc::UnboundedReceiver<EngineCommand>,
    local_tx: std_mpsc::Sender<LocalEvent>,
    inbound_tx: std_mpsc::Sender<SignalingFrame>,
    present: P,
    audio: Box<dyn AudioSink>,
    latency: std::sync::Arc<std::sync::Mutex<LatencyInstrument>>,
    observer: Option<std::sync::Arc<dyn SessionObserver>>,
    pacer: PresentPacer,
    trust: crate::media_candidate::TrustPolicy,
) -> anyhow::Result<()>
where
    P: Present<Frame = libwebrtc::prelude::BoxVideoFrame> + 'static,
{
    use anyhow::Context;

    let (ws, _) = connect_signaling(&connect_url, trust).await?;
    let (mut ws_sink, mut ws_stream) = ws.split();

    let factory = PeerConnectionFactory::default();
    let config = RtcConfiguration {
        ice_servers: vec![],
        continual_gathering_policy: ContinualGatheringPolicy::GatherOnce,
        ice_transport_type: IceTransportsType::All,
    };
    let pc = factory
        .create_peer_connection(config)
        .context("create_peer_connection")?;

    // Engine callback → out channels. local ICE → driver as a LocalEvent.
    {
        let local_tx = local_tx.clone();
        pc.on_ice_candidate(Some(Box::new(move |c: RtcIceCandidate| {
            let cand = IceCandidate {
                candidate: c.candidate(),
                sdp_mid: Some(c.sdp_mid()),
                sdp_mline_index: Some(c.sdp_mline_index() as u32),
            };
            let _ = local_tx.send(LocalEvent::LocalIce { candidate: cand });
        })));
    }

    // Incoming track → start the decode/present pump (video) / audio tally.
    let (track_tx, mut track_rx) = mpsc::unbounded_channel::<MediaStreamTrack>();
    {
        let track_tx = track_tx.clone();
        pc.on_track(Some(Box::new(move |ev: TrackEvent| {
            match &ev.track {
                MediaStreamTrack::Video(_) => {
                    eprintln!("media_macos: on_track VIDEO {}", ev.track.id())
                }
                MediaStreamTrack::Audio(_) => {
                    eprintln!("media_macos: on_track AUDIO {}", ev.track.id())
                }
            }
            let _ = track_tx.send(ev.track);
        })));
    }
    {
        let observer = observer.clone();
        pc.on_connection_state_change(Some(Box::new(move |s: PeerConnectionState| {
            eprintln!("media_macos: pc state {s:?}");
            if let Some(obs) = observer.as_ref() {
                let ev = match s {
                    PeerConnectionState::Connected => {
                        Some(ConnEvent::Connected(PeerConnectionId::Video))
                    }
                    PeerConnectionState::Disconnected => {
                        Some(ConnEvent::IceDrop(PeerConnectionId::Video))
                    }
                    PeerConnectionState::Failed | PeerConnectionState::Closed => {
                        Some(ConnEvent::FullDrop)
                    }
                    // New/Connecting carry no shell-facing transition.
                    PeerConnectionState::New | PeerConnectionState::Connecting => None,
                };
                if let Some(ev) = ev {
                    obs.on_conn_event(ev);
                }
            }
        })));
    }

    // Inbound-RTP stats poll (visual-inspection Bug 1 diagnostic). Every second, log the video
    // `InboundRtp` counters so a mid-session freeze can be *localized*: if bytes_received /
    // frames_received plateau, the stall is upstream of us (ICE consent / DTLS re-key / RTP);
    // if they keep climbing while presented frames stop (see the present heartbeat), the stall is
    // in our decode→present path. `freeze_count` / `frames_dropped` are libwebrtc's own freeze
    // accounting. The task is aborted when the runtime is dropped at session end.
    {
        let pc = pc.clone();
        let poll_latency = latency.clone();
        tokio::spawn(async move {
            let mut prev_bytes: u64 = 0;
            let mut prev_frames: u64 = 0;
            // Previous cumulative jitter-buffer counters, for the per-interval average (the WebRTC
            // stat is cumulative seconds ÷ cumulative emitted-frame count).
            let mut prev_jb_delay: f64 = 0.0;
            let mut prev_jb_target: f64 = 0.0;
            let mut prev_jb_min: f64 = 0.0;
            let mut prev_jb_emitted: u64 = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let stats = match pc.get_stats().await {
                    Ok(s) => s,
                    Err(_) => break, // peer connection gone — stop polling
                };
                for s in &stats {
                    if let libwebrtc::stats::RtcStats::InboundRtp(rtp) = s {
                        let i = &rtp.inbound;
                        // The video inbound report carries frame geometry/counters; skip audio.
                        if i.frame_width == 0 && i.frames_received == 0 {
                            continue;
                        }
                        let d_bytes = i.bytes_received.saturating_sub(prev_bytes);
                        let d_frames = i.frames_received.saturating_sub(prev_frames);
                        prev_bytes = i.bytes_received;
                        prev_frames = i.frames_received;

                        // Per-interval average held/target/min jitter-buffer depth (ms). libwebrtc
                        // reports these as cumulative seconds over a cumulative emitted-frame count,
                        // so the interval average is Δseconds / Δemitted × 1000. When no frames were
                        // emitted this interval (a stall) the average is left `None` — nothing to
                        // average — while the freeze counters still surface the stutter.
                        let d_emitted = i
                            .jitter_buffer_emitted_count
                            .saturating_sub(prev_jb_emitted);
                        let avg_ms = |cum: f64, prev: f64| -> Option<f64> {
                            if d_emitted > 0 {
                                Some((cum - prev) / d_emitted as f64 * 1000.0)
                            } else {
                                None
                            }
                        };
                        let snap = latency::JitterSnapshot {
                            buffer_ms: avg_ms(i.jitter_buffer_delay, prev_jb_delay),
                            target_ms: avg_ms(i.jitter_buffer_target_delay, prev_jb_target),
                            minimum_ms: avg_ms(i.jitter_buffer_minimum_delay, prev_jb_min),
                            freeze_count: Some(i.freeze_count),
                            total_freeze_ms: Some(i.total_freeze_duration * 1000.0),
                        };
                        prev_jb_delay = i.jitter_buffer_delay;
                        prev_jb_target = i.jitter_buffer_target_delay;
                        prev_jb_min = i.jitter_buffer_minimum_delay;
                        prev_jb_emitted = i.jitter_buffer_emitted_count;
                        if let Ok(mut l) = poll_latency.lock() {
                            l.set_jitter(snap);
                        }

                        eprintln!(
                            "media_macos: inbound video Δ1s bytes={d_bytes} frames={d_frames} \
                             (total recv={} decoded={} dropped={} freezes={} freeze_s={:.2} fps={:.1} \
                             jb={:.1}ms)",
                            i.frames_received,
                            i.frames_decoded,
                            i.frames_dropped,
                            i.freeze_count,
                            i.total_freeze_duration,
                            i.frames_per_second,
                            snap.buffer_ms.unwrap_or(f64::NAN),
                        );
                        if d_bytes == 0 {
                            eprintln!(
                                "media_macos: WATCHDOG inbound RTP bytes_received flat for 1s — \
                                 stream stalled upstream of decode (ICE/DTLS/RTP), not in present"
                            );
                        }
                    }
                }
            }
        });
    }

    // The host (offerer) opens the `input` DataChannel (input.md). As the answerer we adopt it via
    // on_data_channel and stash it so SendInput commands can write to it. Input that arrives before
    // the channel is open is buffered and flushed on open.
    let input_dc: std::sync::Arc<std::sync::Mutex<Option<libwebrtc::prelude::DataChannel>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let pending_input: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    {
        let input_dc = input_dc.clone();
        let pending_input = pending_input.clone();
        pc.on_data_channel(Some(Box::new(
            move |dc: libwebrtc::prelude::DataChannel| {
                eprintln!("media_macos: on_data_channel '{}'", dc.label());
                // Only the `input` channel carries client→host input (input.md). Ignore others.
                if dc.label() == "input" {
                    // Flush anything captured before the channel arrived.
                    if let Ok(mut pend) = pending_input.lock() {
                        for json in pend.drain(..) {
                            let _ = dc.send(json.as_bytes(), false);
                        }
                    }
                    if let Ok(mut slot) = input_dc.lock() {
                        *slot = Some(dc);
                    }
                }
            },
        )));
    }

    // Decode→render pump. libwebrtc (VideoToolbox for H.264; the built-in Opus decoder for audio)
    // owns decode; we own present, audio render, and instrumentation. Each inbound track gets its
    // OWN sub-task: a `NativeVideoStream`/`NativeAudioStream` is an endless pump, so a single loop
    // that entered the video stream would never reach the audio track. The video sub-task is a
    // cheap **consumer** only (drain `NativeVideoStream`, hand the newest frame to a latest-wins
    // mailbox); the expensive part — CPU YUV→BGRA convert + the blocking Metal calls
    // (`nextDrawable`/`replaceRegion`/blit) — runs on a **dedicated present thread** so it can never
    // back-pressure `stream.next()` and make libwebrtc drop frames (the 60→15fps failure mode). If
    // present falls behind, intermediate frames are dropped at the mailbox (newest-wins) rather than
    // queued, keeping latency minimal. `audio` is moved into the first audio track's sub-task via
    // `Option::take`; the video mailbox is likewise handed to the first video track only.
    {
        // The mailbox is owned by the pacer handle (created in the transport front-end) so the shell
        // can drive display-synced pacing (B1); the worker + decode pump share it as before.
        let mailbox = pacer.mailbox.clone();
        // Present-queue depth. Default 3 absorbs bursty decode delivery so a burst's older frames
        // present on the next ticks rather than being dropped (the ~10% drop that caused the
        // ProMotion judder); depth 3 measured visibly smoother than 2, and 1 restores strict
        // newest-wins for an A/B. Kept shallow so added latency is ≤ (cap-1) frames (~33ms at
        // 60fps). Upstream, host-side Periodic Intra-Refresh (quasar#227) should reduce the burst
        // at the source — re-evaluate this default once it lands.
        let present_queue_cap: usize = std::env::var("QUASAR_PRESENT_QUEUE")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(3)
            .max(1);
        eprintln!("media_macos: present queue cap = {present_queue_cap} (QUASAR_PRESENT_QUEUE)");

        // Present worker thread: owns the sink, presents the latest frame, and sleeps when idle.
        // It records presentation independently from decode receipt, so the HUD can distinguish a
        // decoder stall from a presentation stall or queue-drop storm.
        let worker_latency = latency.clone();
        let worker_mb = mailbox.clone();
        let worker_observer = observer.clone();
        let worker = std::thread::Builder::new()
            .name("quasar-present".into())
            .spawn(move || {
                let mut present = present;
                let mut presented: u64 = 0;
                let mut first_frame_presented = false;
                // One iteration's outcome, decided under the mailbox lock then acted on with the
                // lock released (so a vsync `tick()` is never blocked by an in-flight present).
                enum Step {
                    Present {
                        frame: libwebrtc::prelude::BoxVideoFrame,
                        paced: bool,
                    },
                    Idle,
                    Exit,
                }
                loop {
                    let step = {
                        let (lock, cv) = &*worker_mb;
                        let mut slot = lock.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            match decide_drain(
                                slot.stop,
                                slot.paced,
                                slot.pending_ticks,
                                slot.frames.len(),
                            ) {
                                DrainAction::Wait => {
                                    slot = cv.wait(slot).unwrap_or_else(|p| p.into_inner());
                                }
                                DrainAction::Exit => break Step::Exit,
                                DrainAction::IdleTick => {
                                    slot.pending_ticks = slot.pending_ticks.saturating_sub(1);
                                    break Step::Idle;
                                }
                                // Present oldest-first (FIFO) so a shallow queue drains in order at
                                // the display cadence; a paced drain also consumes one vsync tick.
                                DrainAction::PresentFront { paced } => {
                                    if paced {
                                        slot.pending_ticks = slot.pending_ticks.saturating_sub(1);
                                    }
                                    let frame = slot
                                        .frames
                                        .pop_front()
                                        .expect("PresentFront implies a non-empty queue");
                                    break Step::Present { frame, paced };
                                }
                            }
                        }
                    };
                    let (frame, paced) = match step {
                        Step::Exit => break, // stop requested and nothing left to present
                        Step::Idle => {
                            // A vsync fired with an empty queue — record the idle tick so pacing
                            // efficacy is measurable, then wait for the next frame/tick.
                            if let Ok(mut l) = worker_latency.lock() {
                                l.on_pacing_tick(false);
                            }
                            continue;
                        }
                        Step::Present { frame, paced } => (frame, paced),
                    };
                    // Measure the CPU-side present cost (YUV→RGB convert + Metal encode/submit).
                    // With the B2 GPU convert the matrix multiply moves off the CPU, so this cost
                    // collapses versus the old CPU convert — recorded into the latency instrument so
                    // the HUD/report surface the improvement (B2). Timed around `present` regardless
                    // of the convert path so the two are directly comparable.
                    let t = Instant::now();
                    let present_result = present.present(frame);
                    let dt = t.elapsed();
                    match present_result {
                        Ok(()) => {
                            // Tick the present-side metrics only on a frame that actually displayed.
                            if let Ok(mut l) = worker_latency.lock() {
                                l.on_presented_frame();
                                if paced {
                                    l.on_pacing_tick(true);
                                }
                                l.on_present_cost(dt.as_secs_f64() * 1000.0);
                            }
                            if !first_frame_presented {
                                first_frame_presented = true;
                                if let Some(observer) = worker_observer.as_ref() {
                                    observer.on_conn_event(ConnEvent::FirstFrame);
                                }
                            }
                            presented += 1;
                        }
                        Err(e) => {
                            if paced {
                                if let Ok(mut l) = worker_latency.lock() {
                                    l.on_pacing_tick(false);
                                }
                            }
                            eprintln!("media_macos: present error: {e}");
                        }
                    }
                    if dt > Duration::from_millis(50) {
                        eprintln!(
                            "media_macos: slow present {dt:?} at presented frame {presented} \
                             (off-thread — decode not back-pressured; stale frames dropped instead)"
                        );
                    }
                    if presented.is_multiple_of(300) {
                        eprintln!("media_macos: presented {presented} frames");
                    }
                }
            });
        let worker = match worker {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!(
                    "media_macos: failed to spawn present thread: {e} (frames will not show)"
                );
                None
            }
        };

        let decode_latency = latency.clone();
        tokio::spawn(async move {
            let mut audio = Some(audio);
            let mut video_mailbox = Some(mailbox.clone());
            while let Some(track) = track_rx.recv().await {
                match track {
                    MediaStreamTrack::Video(vt) => {
                        let Some(mailbox) = video_mailbox.take() else {
                            continue;
                        };
                        let decode_latency = decode_latency.clone();
                        tokio::spawn(async move {
                            let mut stream = NativeVideoStream::new(vt);
                            let mut first_frame_logged = false;
                            let mut frame_count: u64 = 0;
                            let mut dropped: u64 = 0;
                            // Stall watchdog (visual-inspection Bug 1): a frozen video shows up
                            // as `stream.next()` pending forever with no callback and no log. We
                            // bound the wait so a stall is *visible* in the logs and can be told
                            // apart from a present stall. Dropping the timed-out `next()` future
                            // is safe for a Stream — no frame is lost.
                            const STALL_AFTER: Duration = Duration::from_secs(5);
                            loop {
                                let frame =
                                    match tokio::time::timeout(STALL_AFTER, stream.next()).await {
                                        Ok(Some(frame)) => frame,
                                        Ok(None) => {
                                            eprintln!(
                                                "media_macos: video stream ended after \
                                                 {frame_count} frames"
                                            );
                                            break;
                                        }
                                        Err(_) => {
                                            eprintln!(
                                                "media_macos: WATCHDOG no decoded frame in {}s \
                                                 (frames so far={frame_count}); RTP/decode \
                                                 appears stalled — check get_stats \
                                                 bytes_received/freeze_count above",
                                                STALL_AFTER.as_secs()
                                            );
                                            continue;
                                        }
                                    };
                                // Decode arrival and presentation are sampled at their own
                                // boundaries; a queued or dropped decoded frame is never counted as
                                // presented.
                                let (w, h, bt) = {
                                    let buf: &dyn libwebrtc::prelude::VideoBuffer =
                                        frame.buffer.as_ref();
                                    (buf.width(), buf.height(), buf.buffer_type())
                                };
                                if let Ok(mut instrument) = decode_latency.lock() {
                                    instrument.on_decoded_frame(w, h);
                                }
                                // (b) One-time log of the decoded buffer type. `Native` would
                                // mean a VideoToolbox CVPixelBuffer we could feed zero-copy into
                                // a Metal texture cache; any other type means libwebrtc already
                                // downconverted to CPU planes, so the zero-copy GPU fast path is
                                // not reachable from this binding.
                                if !first_frame_logged {
                                    let zero_copy =
                                        matches!(bt, libwebrtc::prelude::VideoBufferType::Native);
                                    eprintln!(
                                        "media_macos: first frame {w}x{h} buffer_type={bt:?} \
                                         zero_copy_cvpixelbuffer_available={zero_copy} \
                                         (false ⇒ libwebrtc handed us CPU planes; CPU convert is \
                                         the path)"
                                    );
                                }
                                // Enqueue for the present worker. A shallow bounded queue absorbs
                                // libwebrtc's bursty delivery; only when it overflows the cap is the
                                // oldest frame dropped (still bounding latency, never back-pressuring
                                // decode).
                                {
                                    let (lock, cv) = &*mailbox;
                                    if let Ok(mut slot) = lock.lock() {
                                        slot.frames.push_back(frame);
                                        while slot.frames.len() > present_queue_cap {
                                            slot.frames.pop_front();
                                            dropped += 1;
                                        }
                                        cv.notify_one();
                                    }
                                }
                                frame_count += 1;
                                if frame_count.is_multiple_of(300) {
                                    eprintln!(
                                        "media_macos: decoded {frame_count} frames \
                                         ({dropped} stale dropped before present to hold latency \
                                         down)"
                                    );
                                }
                                first_frame_logged = true;
                            }
                        });
                    }
                    MediaStreamTrack::Audio(at) => {
                        let Some(mut audio) = audio.take() else {
                            continue;
                        };
                        tokio::spawn(async move {
                            // libwebrtc decodes Opus to interleaved i16; 48 kHz / 2 ch is the
                            // Opus default the host streams.
                            let mut stream = NativeAudioStream::new(at, 48_000, 2);
                            while let Some(frame) = stream.next().await {
                                let chunk = PcmChunk::from_audio_frame(&frame);
                                if let Err(e) = audio.render(&chunk) {
                                    eprintln!("media_macos: audio render error: {e}");
                                }
                            }
                        });
                    }
                }
            }
            // Tear down the present worker: signal stop, wake it, and join so the sink (and the
            // retained CAMetalLayer) is released promptly rather than leaked.
            {
                let (lock, cv) = &*mailbox;
                if let Ok(mut slot) = lock.lock() {
                    slot.stop = true;
                    cv.notify_one();
                }
            }
            if let Some(w) = worker {
                let _ = w.join();
            }
        });
    }

    // Multi-PC: the host runs a SEPARATE PeerConnection per stream, discriminated by a `pc`
    // field on each signaling message (`pc:"video"` — the default — and `pc:"audio"`). The pure
    // [`SignalingDriver`] drives the primary (video) PC + the input DataChannel; the audio PC is
    // handled inline here (lazily created on its first offer, answered with `pc:"audio"`, its track
    // forwarded to the same decode pump). This mirrors the web client's `pcFor("audio")`. Audio is
    // best-effort: a failure on this PC never tears down the video session.
    let mut audio_pc: Option<libwebrtc::prelude::PeerConnection> = None;
    let (audio_ice_tx, mut audio_ice_rx) = mpsc::unbounded_channel::<IceCandidate>();

    // Service loop: WS-in → inbound channel; commands-in → execute against pc/ws.
    loop {
        tokio::select! {
            // Inbound signaling from the host → hand to the driver as a SignalingFrame.
            ws_msg = ws_stream.next() => {
                match ws_msg {
                    None => { eprintln!("media_macos: ws closed"); break; }
                    Some(Err(e)) => { eprintln!("media_macos: ws error: {e}"); break; }
                    Some(Ok(Message::Close(_))) => { eprintln!("media_macos: ws server close"); break; }
                    Some(Ok(Message::Text(txt))) => {
                        if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
                            let preview: String = txt.chars().take(140).collect();
                            eprintln!("media_macos: ws inbound: {preview}");
                        }
                        let v: serde_json::Value =
                            serde_json::from_str(&txt).unwrap_or(serde_json::Value::Null);
                        if peer_connection_of(v.get("pc").and_then(|p| p.as_str()))
                            == PeerConnectionId::Audio
                        {
                            // Route audio-PC signaling to its own handler (NOT the video driver,
                            // which would reject the second offer as a protocol violation). The
                            // routing decision is the tested pure `peer_connection_of` helper;
                            // the audio SDP sequencing below remains inline (a follow-up lifts it
                            // onto a `SignalingDriver::for_pc(Audio)` — see phase1-decisions D4).
                            let mut send_failed = false;
                            for out in handle_audio_signal(
                                &v, &mut audio_pc, &factory, &track_tx, &audio_ice_tx,
                            )
                            .await
                            {
                                if ws_sink.send(Message::Text(out)).await.is_err() {
                                    send_failed = true;
                                    break;
                                }
                            }
                            if send_failed { break; }
                        } else if let Some(m) = parse_inbound(&txt) {
                            if inbound_tx.send(m).is_err() { break; }
                        }
                    }
                    Some(Ok(_)) => {} // ignore binary/ping/pong
                }
            }
            // Local ICE from the audio PC → trickle to the host tagged `pc:"audio"`.
            Some(cand) = audio_ice_rx.recv() => {
                let msg = serde_json::json!({
                    "type": "ice",
                    "pc": "audio",
                    "candidate": {
                        "candidate": cand.candidate,
                        "sdpMid": cand.sdp_mid,
                        "sdpMLineIndex": cand.sdp_mline_index,
                    }
                })
                .to_string();
                if ws_sink.send(Message::Text(msg)).await.is_err() { break; }
            }
            // Driver-issued action → execute it.
            cmd = cmd_rx.recv() => {
                match cmd {
                    None => break, // transport dropped
                    Some(EngineCommand::Apply(action)) => {
                        if execute_action(&pc, &mut ws_sink, &local_tx, action).await.is_break() {
                            break;
                        }
                    }
                    Some(EngineCommand::SendInput(json)) => {
                        // Write to the input channel if it is open; otherwise buffer it for the
                        // on_data_channel open handler to flush.
                        let sent = input_dc
                            .lock()
                            .ok()
                            .and_then(|slot| {
                                slot.as_ref().map(|dc| dc.send(json.as_bytes(), false).is_ok())
                            })
                            .unwrap_or(false);
                        if !sent {
                            if let Ok(mut pend) = pending_input.lock() {
                                pend.push(json);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

/// Handle one inbound `pc:"audio"` signaling message on the dedicated audio PeerConnection.
///
/// Multi-PC: the host runs a separate PeerConnection for audio (see the web client's `pcFor`).
/// The audio PC is created lazily on its first offer, with its own ICE (routed out via
/// `audio_ice_tx`, tagged `pc:"audio"` by the caller) and track (forwarded to the shared decode
/// pump, where the `Audio` arm renders it through the [`AudioSink`]). Returns any WS text frames
/// to send back (the answer). All failures are logged, never fatal — audio is best-effort.
async fn handle_audio_signal(
    v: &serde_json::Value,
    audio_pc: &mut Option<libwebrtc::prelude::PeerConnection>,
    factory: &PeerConnectionFactory,
    track_tx: &mpsc::UnboundedSender<MediaStreamTrack>,
    audio_ice_tx: &mpsc::UnboundedSender<IceCandidate>,
) -> Vec<String> {
    // An offer carries `sdp`; a trickle-ICE message carries `candidate`.
    if let Some(sdp) = v.get("sdp").and_then(|s| s.as_str()) {
        if audio_pc.is_none() {
            let cfg = RtcConfiguration {
                ice_servers: vec![],
                continual_gathering_policy: ContinualGatheringPolicy::GatherOnce,
                ice_transport_type: IceTransportsType::All,
            };
            match factory.create_peer_connection(cfg) {
                Ok(apc) => {
                    {
                        let tx = audio_ice_tx.clone();
                        apc.on_ice_candidate(Some(Box::new(move |c: RtcIceCandidate| {
                            let _ = tx.send(IceCandidate {
                                candidate: c.candidate(),
                                sdp_mid: Some(c.sdp_mid()),
                                sdp_mline_index: Some(c.sdp_mline_index() as u32),
                            });
                        })));
                    }
                    {
                        let tx = track_tx.clone();
                        apc.on_track(Some(Box::new(move |ev: TrackEvent| {
                            eprintln!("media_macos: audio-pc on_track {}", ev.track.id());
                            let _ = tx.send(ev.track);
                        })));
                    }
                    *audio_pc = Some(apc);
                }
                Err(e) => {
                    eprintln!("media_macos: audio pc create failed: {e}");
                    return Vec::new();
                }
            }
        }
        let Some(apc) = audio_pc.as_ref() else {
            return Vec::new();
        };
        match SessionDescription::parse(sdp, SdpType::Offer) {
            Ok(desc) => {
                if let Err(e) = apc.set_remote_description(desc).await {
                    eprintln!("media_macos: audio set_remote_description failed: {e}");
                    return Vec::new();
                }
            }
            Err(e) => {
                eprintln!("media_macos: audio offer parse failed: {e}");
                return Vec::new();
            }
        }
        match apc.create_answer(AnswerOptions::default()).await {
            Ok(answer) => {
                let asdp = answer.to_string();
                match SessionDescription::parse(&asdp, SdpType::Answer) {
                    Ok(adesc) => {
                        if let Err(e) = apc.set_local_description(adesc).await {
                            eprintln!("media_macos: audio set_local_description failed: {e}");
                        }
                    }
                    Err(e) => eprintln!("media_macos: audio answer parse failed: {e}"),
                }
                return vec![
                    serde_json::json!({ "type": "answer", "pc": "audio", "sdp": asdp }).to_string(),
                ];
            }
            Err(e) => eprintln!("media_macos: audio create_answer failed: {e}"),
        }
    } else if let Some(c) = v.get("candidate") {
        if let Some(apc) = audio_pc.as_ref() {
            let cand = c
                .get("candidate")
                .and_then(|x| x.as_str())
                .unwrap_or_default();
            if !cand.is_empty() {
                let mid = c.get("sdpMid").and_then(|x| x.as_str()).unwrap_or("0");
                let idx = c.get("sdpMLineIndex").and_then(|x| x.as_u64()).unwrap_or(0) as i32;
                match RtcIceCandidate::parse(mid, idx, cand) {
                    Ok(ic) => {
                        if let Err(e) = apc.add_ice_candidate(ic).await {
                            eprintln!("media_macos: audio add_ice_candidate failed: {e}");
                        }
                    }
                    Err(e) => eprintln!("media_macos: audio ice parse failed: {e}"),
                }
            }
        }
    }
    Vec::new()
}

/// Outcome of executing one action: whether the loop should stop.
use std::ops::ControlFlow;

/// Execute a single [`SignalingAction`] against the live peer connection / socket.
async fn execute_action<S>(
    pc: &libwebrtc::prelude::PeerConnection,
    ws_sink: &mut S,
    local_tx: &std_mpsc::Sender<LocalEvent>,
    action: SignalingAction,
) -> ControlFlow<()>
where
    S: SinkExt<Message> + Unpin,
{
    match action {
        SignalingAction::SetRemoteDescription { sdp } => {
            // Profile reconciliation (see sdp.rs): route the server's full-High/Main offer onto a
            // VideoToolbox-advertised profile so the unchanged High bitstream decodes in hardware.
            let offered = sdp::describe_h264_profiles(&sdp);
            let (munged, rewrites) = sdp::reconcile_h264_profile(&sdp);
            if !rewrites.is_empty() {
                for (from, to) in &rewrites {
                    eprintln!(
                        "media_macos: reconciled offer profile-level-id {from} -> {to} \
                         (route to VideoToolbox; H.264 bitstream unchanged)"
                    );
                }
            }
            eprintln!("media_macos: offer H.264 profiles = {offered:?}");
            match SessionDescription::parse(&munged, SdpType::Offer) {
                Ok(desc) => {
                    if let Err(e) = pc.set_remote_description(desc).await {
                        eprintln!("media_macos: set_remote_description failed: {e}");
                        return ControlFlow::Break(());
                    }
                }
                Err(e) => {
                    eprintln!("media_macos: offer parse failed: {e}");
                    return ControlFlow::Break(());
                }
            }
        }
        SignalingAction::CreateAnswer { epoch } => {
            match pc.create_answer(AnswerOptions::default()).await {
                Ok(answer) => {
                    let answer_sdp = answer.to_string();
                    // Report the answer back to the driver, quoting the epoch of the offer it was
                    // created for; it will issue SetLocalDescription + SendAnswer in response, or
                    // drop this answer if a re-offer has superseded that offer meanwhile.
                    let _ = local_tx.send(LocalEvent::AnswerCreated {
                        sdp: answer_sdp,
                        epoch,
                    });
                }
                Err(e) => {
                    eprintln!("media_macos: create_answer failed: {e}");
                    return ControlFlow::Break(());
                }
            }
        }
        SignalingAction::SetLocalDescription { sdp } => {
            match SessionDescription::parse(&sdp, SdpType::Answer) {
                Ok(desc) => {
                    if let Err(e) = pc.set_local_description(desc).await {
                        eprintln!("media_macos: set_local_description failed: {e}");
                        return ControlFlow::Break(());
                    }
                }
                Err(e) => {
                    eprintln!("media_macos: answer parse failed: {e}");
                    return ControlFlow::Break(());
                }
            }
        }
        SignalingAction::SendAnswer { sdp, pc: peer } => {
            // `pc` is omitted for the video PC so the wire stays byte-identical to what a
            // pre-#304 host expects; audio must name itself or the server reads it as video.
            let msg = if peer.is_video() {
                serde_json::json!({ "type": "answer", "sdp": sdp })
            } else {
                serde_json::json!({ "type": "answer", "sdp": sdp, "pc": peer.as_str() })
            }
            .to_string();
            if ws_sink.send(Message::Text(msg)).await.is_err() {
                return ControlFlow::Break(());
            }
        }
        SignalingAction::AddRemoteIce { candidate } => {
            let mid = candidate.sdp_mid.as_deref().unwrap_or("0");
            let idx = candidate.sdp_mline_index.unwrap_or(0) as i32;
            match RtcIceCandidate::parse(mid, idx, &candidate.candidate) {
                Ok(ic) => {
                    if let Err(e) = pc.add_ice_candidate(ic).await {
                        eprintln!("media_macos: add_ice_candidate failed: {e}");
                    }
                }
                Err(e) => eprintln!("media_macos: remote ice parse failed: {e}"),
            }
        }
        SignalingAction::SendLocalIce {
            candidate,
            pc: peer,
        } => {
            let mut msg = serde_json::json!({
                "type": "ice",
                "candidate": {
                    "candidate": candidate.candidate,
                    "sdpMid": candidate.sdp_mid,
                    "sdpMLineIndex": candidate.sdp_mline_index,
                }
            });
            if !peer.is_video() {
                msg["pc"] = serde_json::Value::String(peer.as_str().to_string());
            }
            let msg = msg.to_string();
            if ws_sink.send(Message::Text(msg)).await.is_err() {
                return ControlFlow::Break(());
            }
        }
        SignalingAction::SendRestartIce { pc } => {
            let msg = serde_json::json!({ "type": "restart_ice", "pc": pc.as_str() }).to_string();
            if ws_sink.send(Message::Text(msg)).await.is_err() {
                return ControlFlow::Break(());
            }
        }
        SignalingAction::ReportError { message } => {
            // NCR-19/POL-17: the host's in-band diagnostic. This comparator path has no policy to
            // route it to, so it is logged; the Close action that follows ends the session.
            eprintln!("media_macos: host reported a signaling error: {message}");
        }
        SignalingAction::Close { code } => {
            eprintln!("media_macos: driver requested close ({})", code.as_u16());
            let _ = ws_sink.send(Message::Close(None)).await;
            return ControlFlow::Break(());
        }
    }
    ControlFlow::Continue(())
}

/// Parse one inbound `signaling.md` WS text frame into a [`SignalingFrame`] for the driver.
/// Returns `None` for frames the driver does not consume (e.g. unknown types).
fn parse_inbound(txt: &str) -> Option<SignalingFrame> {
    let v: serde_json::Value = serde_json::from_str(txt).ok()?;
    let pc = v["pc"].as_str().map(|pc| peer_connection_of(Some(pc)));
    match v["type"].as_str()? {
        "offer" => Some(SignalingFrame::Offer {
            sdp: v["sdp"].as_str().unwrap_or_default().to_string(),
            pc,
        }),
        "ice" => {
            let c = &v["candidate"];
            let candidate = c["candidate"].as_str().unwrap_or_default().to_string();
            if candidate.is_empty() {
                return None;
            }
            Some(SignalingFrame::Ice {
                candidate: IceCandidate {
                    candidate,
                    sdp_mid: c["sdpMid"].as_str().map(|s| s.to_string()),
                    sdp_mline_index: c["sdpMLineIndex"].as_u64().map(|n| n as u32),
                },
                pc,
            })
        }
        "bye" => Some(SignalingFrame::Bye),
        "error" => Some(SignalingFrame::Error {
            message: v["message"].as_str().unwrap_or_default().to_string(),
        }),
        _ => None,
    }
}

/// Drive a full live `signaling.md` answerer session to completion, composing the pure
/// [`SignalingDriver`] with the live [`LibWebRtcTransport`].
///
/// This is the integration the P9-05 ticket is about: the transport-agnostic FSM and the real
/// libwebrtc engine compose with no leakage of one into the other. It connects, runs the
/// offer→answer→ICE handshake (with profile reconciliation), pumps decoded frames to `present`
/// via a [`NullMetalSink`]-class sink supplied by the caller, runs for `run` seconds after the
/// first frame, and returns the latency report.
///
/// The caller owns session lifecycle (launch/DELETE) — this only drives signaling+media.
pub async fn run_session_loop<P>(
    connect_url: String,
    present: P,
    audio: Box<dyn AudioSink>,
    run: Duration,
    trust: crate::media_candidate::TrustPolicy,
) -> anyhow::Result<LatencyReport>
where
    P: Present<Frame = libwebrtc::prelude::BoxVideoFrame> + 'static,
{
    let latency = std::sync::Arc::new(std::sync::Mutex::new(LatencyInstrument::new()));
    let handle = tokio::runtime::Handle::current();
    let mut transport =
        LibWebRtcTransport::spawn(&handle, connect_url, present, audio, latency.clone(), trust);
    let mut driver = SignalingDriver::new();

    use crate::media::Transport;

    let started = Instant::now();
    let mut first_frame_seen_at: Option<Instant> = None;
    // Overall safety deadline; the post-first-frame `run` window is the real measurement window.
    let hard_deadline = started + Duration::from_secs(45) + run;

    loop {
        if Instant::now() > hard_deadline {
            eprintln!("media_macos: hard deadline reached");
            break;
        }
        if driver.is_closed() {
            eprintln!("media_macos: driver closed");
            break;
        }

        let mut progressed = false;

        // Pump engine local events through the driver, executing whatever it returns.
        while let Some(ev) = transport.poll_local_event() {
            progressed = true;
            for action in driver.on_local_event(ev) {
                transport.apply(action)?;
            }
        }
        // Pump inbound signaling messages through the driver likewise.
        while let Some(msg) = transport.poll_inbound() {
            progressed = true;
            for action in driver.on_frame(msg) {
                transport.apply(action)?;
            }
        }

        // Track the first decoded frame to anchor the measurement window.
        let frames_now = latency.lock().map(|l| l.frames()).unwrap_or(0);
        if first_frame_seen_at.is_none() && frames_now > 0 {
            first_frame_seen_at = Some(Instant::now());
            eprintln!("media_macos: first decoded frame observed");
        }
        if let Some(t0) = first_frame_seen_at {
            if t0.elapsed() >= run {
                eprintln!("media_macos: measurement window elapsed");
                break;
            }
        }

        if !progressed {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    // Settle, then close.
    transport.apply(SignalingAction::Close {
        code: CloseCode::Normal,
    })?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let window = first_frame_seen_at
        .map(|t0| t0.elapsed())
        .unwrap_or_else(|| started.elapsed());
    let snapshot = latency
        .lock()
        .map(|l| l.snapshot())
        .map_err(|_| anyhow::anyhow!("latency mutex poisoned"))?;
    let report = snapshot.summarize(window);
    Ok(report)
}

/// Convenience: run a session with the headless [`NullMetalSink`] present sink. Used by the
/// playback binary (and any headless caller) where there is no display.
pub async fn run_session_headless(
    connect_url: String,
    run: Duration,
    trust: crate::media_candidate::TrustPolicy,
) -> anyhow::Result<LatencyReport> {
    let present = MetalPresent::new(NullMetalSink::default());
    let audio: Box<dyn AudioSink> = Box::new(NullAudioSink::default());
    run_session_loop(connect_url, present, audio, run, trust).await
}

/// A live, interactive answerer session for the SwiftUI shell (P9-06).
///
/// Unlike [`run_session_loop`] (a fixed measurement window for the headless latency binary), this
/// runs until the shell calls [`InteractiveSession::stop`] or the connection drops. It owns the
/// libwebrtc transport so the shell can push input ([`InteractiveSession::send_input_json`]) over
/// the `input` DataChannel, and it forwards connection/first-frame/ended events to the supplied
/// [`SessionObserver`]. The Metal present surface is supplied as the `present` sink (the shell
/// passes a [`metal_render::CaMetalLayerSink`]; a headless caller could pass a `NullMetalSink`).
pub struct InteractiveSession {
    /// The owned runtime the engine + driver loop run on. Dropping it tears everything down.
    runtime: tokio::runtime::Runtime,
    /// Shared transport handle for input + (implicitly) close on drop.
    transport: std::sync::Arc<LibWebRtcTransport>,
    /// Cooperative stop flag for the driver loop.
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl InteractiveSession {
    /// Start an interactive session against `connect_url`, rendering into `present` and reporting
    /// lifecycle to `observer`. Returns immediately; the session runs on its own runtime threads.
    pub fn start<P>(
        connect_url: String,
        present: P,
        audio: Box<dyn AudioSink>,
        observer: std::sync::Arc<dyn SessionObserver>,
        trust: crate::media_candidate::TrustPolicy,
    ) -> anyhow::Result<Self>
    where
        P: Present<Frame = libwebrtc::prelude::BoxVideoFrame> + 'static,
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let latency = std::sync::Arc::new(std::sync::Mutex::new(LatencyInstrument::new()));
        let transport = std::sync::Arc::new(LibWebRtcTransport::spawn_with_observer(
            runtime.handle(),
            connect_url,
            present,
            audio,
            latency.clone(),
            Some(observer.clone()),
            trust,
        ));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        // Live latency emitter (visual-inspection Bug 2): snapshot the instrument ~once a second
        // once frames are flowing and push it to the observer, so the shell HUD shows live
        // frames/fps/cadence instead of waiting for the single end-of-session report. This also
        // doubles as the freeze diagnostic — a stalled stream shows the frame counter stop dead.
        {
            let tick_latency = latency.clone();
            let tick_observer = observer.clone();
            let tick_stop = stop.clone();
            runtime.spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut first_frame_at: Option<Instant> = None;
                loop {
                    ticker.tick().await;
                    if tick_stop.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    // Anchor the fps window at the first decoded frame so the live figure matches
                    // the end-of-session report's "decoded frames ÷ observed window".
                    let snapshot = tick_latency.lock().ok().and_then(|l| {
                        if l.frames() == 0 {
                            return None;
                        }
                        let t0 = *first_frame_at.get_or_insert_with(Instant::now);
                        Some((l.snapshot(), t0.elapsed().max(Duration::from_millis(1))))
                    });
                    if let Some((instrument, window)) = snapshot {
                        tick_observer.on_latency(instrument.summarize(window));
                    }
                }
            });
        }

        // The driver loop: pump the pure FSM against the live transport until stop/drop/close.
        let loop_transport = transport.clone();
        let loop_stop = stop.clone();
        runtime.spawn(async move {
            let report = drive_until_stopped(loop_transport, latency, loop_stop).await;
            observer.on_ended(report);
        });

        Ok(InteractiveSession {
            runtime,
            transport,
            stop,
        })
    }

    /// Push one already-serialized `input.md` JSON message to the host.
    pub fn send_input_json(&self, json: String) -> Result<(), MediaError> {
        self.transport.send_input(json)
    }

    /// Enable/disable display-synced present pacing (B1). The shell enables it once its
    /// `CADisplayLink` is live and disables it on teardown / when no display link is available.
    pub fn set_present_pacing(&self, enabled: bool) {
        self.transport.set_present_pacing(enabled);
    }

    /// Signal one vsync tick from the shell's `CADisplayLink` (B1). No-op unless pacing is enabled.
    pub fn present_tick(&self) {
        self.transport.present_tick();
    }

    /// Request a graceful stop (closes the WebSocket; the loop exits and the observer is notified).
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.transport.send_close();
    }
}

impl Drop for InteractiveSession {
    fn drop(&mut self) {
        // Ensure the loop is asked to stop, then let the runtime drop tear down the engine threads.
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.transport.send_close();
        // Give the close a brief moment to flush before the runtime is dropped.
        std::thread::sleep(Duration::from_millis(50));
        let _ = &self.runtime; // dropped here, joining the runtime threads.
    }
}

/// Drive the pure [`SignalingDriver`] against the live transport until the stop flag is set, the
/// driver closes, or a hard safety deadline elapses. Returns the latency report over the run.
async fn drive_until_stopped(
    transport: std::sync::Arc<LibWebRtcTransport>,
    latency: std::sync::Arc<std::sync::Mutex<LatencyInstrument>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<LatencyReport> {
    let mut driver = SignalingDriver::new();
    let started = Instant::now();
    let mut first_frame_at: Option<Instant> = None;

    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if driver.is_closed() {
            break;
        }

        let mut progressed = false;
        while let Some(ev) = transport.poll_local_event() {
            progressed = true;
            for action in driver.on_local_event(ev) {
                let _ = transport.apply_action(action);
            }
        }
        while let Some(msg) = transport.poll_inbound() {
            progressed = true;
            for action in driver.on_frame(msg) {
                let _ = transport.apply_action(action);
            }
        }

        let frames_now = latency.lock().map(|l| l.frames()).unwrap_or(0);
        if first_frame_at.is_none() && frames_now > 0 {
            first_frame_at = Some(Instant::now());
        }

        if !progressed {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    // Close on the way out.
    let _ = transport.send_close();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let window = first_frame_at
        .map(|t0| t0.elapsed())
        .unwrap_or_else(|| started.elapsed());
    latency
        .lock()
        .ok()
        .map(|l| l.snapshot())
        .map(|snapshot| snapshot.summarize(window))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inbound_offer() {
        let m = parse_inbound(r#"{"type":"offer","sdp":"S"}"#).unwrap();
        assert_eq!(
            m,
            SignalingFrame::Offer {
                sdp: "S".into(),
                pc: None
            }
        );
    }

    #[test]
    fn parse_inbound_ice_and_bye() {
        let m = parse_inbound(
            r#"{"type":"ice","candidate":{"candidate":"c","sdpMid":"0","sdpMLineIndex":0}}"#,
        )
        .unwrap();
        match m {
            SignalingFrame::Ice { candidate, .. } => {
                assert_eq!(candidate.candidate, "c");
                assert_eq!(candidate.sdp_mid.as_deref(), Some("0"));
                assert_eq!(candidate.sdp_mline_index, Some(0));
            }
            _ => panic!("expected ice"),
        }
        assert_eq!(
            parse_inbound(r#"{"type":"bye"}"#).unwrap(),
            SignalingFrame::Bye
        );
    }

    #[test]
    fn parse_inbound_empty_ice_is_none() {
        assert!(parse_inbound(r#"{"type":"ice","candidate":{"candidate":""}}"#).is_none());
        assert!(parse_inbound(r#"{"type":"unknown"}"#).is_none());
    }

    // --- B1 display-synced pacing: tick-driven drain policy -----------------------------------

    #[test]
    fn free_run_presents_whenever_a_frame_is_queued() {
        // Not paced: a queued frame drains immediately (pre-B1 fallback behavior); paced flag false.
        assert_eq!(
            decide_drain(false, false, 0, 2),
            DrainAction::PresentFront { paced: false }
        );
        // Not paced and empty: nothing to do.
        assert_eq!(decide_drain(false, false, 0, 0), DrainAction::Wait);
    }

    #[test]
    fn paced_presents_only_against_a_tick() {
        // Paced with frames but no tick: hold the frames until the next vsync.
        assert_eq!(decide_drain(false, true, 0, 3), DrainAction::Wait);
        // Paced with a tick and frames: present one (marked paced so the worker records the metric).
        assert_eq!(
            decide_drain(false, true, 1, 3),
            DrainAction::PresentFront { paced: true }
        );
    }

    #[test]
    fn paced_tick_with_empty_queue_is_idle() {
        // A vsync fired but nothing decoded yet — an idle tick (recorded for the idle-share metric).
        assert_eq!(decide_drain(false, true, 1, 0), DrainAction::IdleTick);
    }

    #[test]
    fn stop_flushes_then_exits_regardless_of_pacing() {
        // Stop with frames left: flush them (unpaced drain) even while paced and tickless.
        assert_eq!(
            decide_drain(true, true, 0, 1),
            DrainAction::PresentFront { paced: false }
        );
        // Stop with an empty queue: exit — never blocks on a tick at teardown.
        assert_eq!(decide_drain(true, true, 0, 0), DrainAction::Exit);
        assert_eq!(decide_drain(true, false, 0, 0), DrainAction::Exit);
    }

    // --- #166: the signaling socket honours the caller's TrustPolicy ------------------------
    //
    // These mirror `media_gstreamer`'s tests on its own `connect_signaling`, on purpose: the
    // claim under test is that the two engines agree about what "trusted" means, and a claim of
    // agreement is only worth what the *same* assertions run against both paths are worth.

    /// A TLS server on loopback with a fresh self-signed certificate, returning the port and the
    /// certificate's DER so a test can pin it.
    ///
    /// It answers one connection and drops it. That is enough: every assertion here is about
    /// whether the *handshake* is accepted, which is settled before a WebSocket upgrade would be
    /// written -- and deliberately so, since the upgrade request carries the session token.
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

    fn trust(pin: Option<&[u8]>, allow_insecure_http: bool) -> crate::media_candidate::TrustPolicy {
        crate::media_candidate::TrustPolicy {
            pin: match pin.map(crate::tls_pin::fingerprint) {
                Some(sha256) => crate::media_candidate::ServerPin::Leaf { sha256 },
                None => crate::media_candidate::ServerPin::None,
            },
            allow_insecure_http,
        }
    }

    /// #102/SH-01: unencrypted signaling is a per-server acknowledgement, and the engine enforces
    /// it itself rather than trusting the caller to have asked. Refused *before* a socket is
    /// opened, so the token in the URL never leaves the process.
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

    /// The self-hosted case #102 exists for, and the one this path could not serve before #166: a
    /// self-signed certificate no public root vouches for, accepted because it is byte-for-byte
    /// the one the player pinned.
    #[test]
    fn wss_with_the_matching_leaf_pin_completes_the_handshake() {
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
    /// not vouch for is refused, which is the shipped behaviour for an unreviewed server -- and
    /// the *only* behaviour this path had before #166.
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

    /// The CA arrangement (#113), which is the half a leaf-only pin cannot express: a private
    /// authority vouches for a leaf that rotates without the player re-reviewing anything.
    #[test]
    fn wss_under_a_pinned_ca_accepts_the_leaf_that_ca_issued() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let ca_key = rcgen::KeyPair::generate().unwrap();
            let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
            ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            ca_params
                .distinguished_name
                .push(rcgen::DnType::CommonName, "Photon media_macos Test CA");
            let ca = ca_params.self_signed(&ca_key).unwrap();
            let issuer = rcgen::Issuer::new(ca_params, ca_key);

            let leaf_key = rcgen::KeyPair::generate().unwrap();
            let leaf = rcgen::CertificateParams::new(vec!["localhost".to_string()])
                .unwrap()
                .signed_by(&leaf_key, &issuer)
                .unwrap();

            let config = tokio_rustls::rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![
                        rustls_pki_types::CertificateDer::from(leaf.der().to_vec()),
                        rustls_pki_types::CertificateDer::from(ca.der().to_vec()),
                    ],
                    rustls_pki_types::PrivateKeyDer::try_from(leaf_key.serialize_der()).unwrap(),
                )
                .unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let _ = acceptor.accept(stream).await;
                    });
                }
            });

            let policy = crate::media_candidate::TrustPolicy {
                pin: crate::media_candidate::ServerPin::Ca {
                    der: ca.der().to_vec(),
                },
                allow_insecure_http: false,
            };
            match connect_signaling(&format!("wss://localhost:{port}/v1/signal"), policy).await {
                Ok(_) => {}
                Err(error) => {
                    let error = error.to_string();
                    assert!(
                        !error.to_lowercase().contains("certificate"),
                        "a leaf issued by the pinned CA must be trusted: {error}"
                    );
                }
            }
        });
    }

    /// A pin that will not build a verifier is a configuration mistake, and the caller learns
    /// about it as one rather than as an opaque connection failure.
    #[test]
    fn a_malformed_ca_pin_is_a_configuration_error_not_a_connection_failure() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime
            .block_on(connect_signaling(
                "wss://127.0.0.1:1/v1/signal",
                crate::media_candidate::TrustPolicy {
                    pin: crate::media_candidate::ServerPin::Ca {
                        der: vec![0x30, 0x00],
                    },
                    allow_insecure_http: false,
                },
            ))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("TLS setup failed"),
            "a bad pin must be reported at configuration time: {error}"
        );
    }
}
