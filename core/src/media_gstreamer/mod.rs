//! The GStreamer media candidate: one engine, one platform adapter per operating system.
//!
//! This is deliberately a deep module: a shell supplies a signaling endpoint, input events, and a
//! native presentation surface; GStreamer owns both WebRTC peer connections, RTP, hardware decode,
//! and audio below this boundary. Decoded frames never cross the shell boundary.
//!
//! ## What is here, and what is in the siblings
//!
//! This module is the engine loop and the candidate: `run_engine`'s `tokio::select!` (WebSocket
//! I/O, command dispatch, 1 Hz stats/playout evaluation, device hot-plug), [`GstreamerCandidate`]
//! and the [`crate::media_candidate::MediaCandidate`] contract it implements, and the process-wide
//! init (`GST_INIT`, [`prepare_runtime_environment`]). Everything else that does not change between
//! operating systems has been lifted into a sibling, each a cluster with its own vocabulary (#218):
//!
//! - `signaling` — the WebSocket connect and its trust policy, admitting and applying offers, and
//!   the bounded ICE-recovery ladder. The wire-level `crate::signaling` answerer driver stays
//!   where it is; this sibling is the engine-side plumbing that drives it against a real
//!   `webrtcbin`.
//! - `pipeline` — `PeerPipeline`, one peer connection's GStreamer pipeline: its bus watch,
//!   receive-transceiver NACK/FEC negotiation, and jitter-buffer/RTX policy.
//! - `audio` — the host -> client audio path: its delay policy, its branch, and the output-device
//!   seam.
//! - `microphone` — the client -> host microphone send branch: device handling, the m-line
//!   lookup, and the sendonly answer.
//! - `video` — codec negotiation, the decode branch, and windowed presentation health (the
//!   playout controller's input).
//! - `telemetry` — `CandidateTelemetry` (the event/metric sink every sibling and platform adapter
//!   publishes through), the input-latency probe, and the `get-stats`/ULPFEC counters.
//!
//! [`platform`] — [`apple`] on macOS, [`linux`] on Linux — owns the answers that genuinely differ:
//! which decoder factory to instantiate and whether it is hardware, what the presentation tail of
//! the video branch looks like, which elements bracket the audio path, and how a packaged build
//! finds its plugins.

// Both `pub`, deliberately matching. The adapter *is* the platform seam, and one of them has to be
// reachable from outside the crate — the GTK shell registers its video-sink observer through
// `linux` — so giving the other a narrower visibility would make the seam look asymmetric for a
// reason that is incidental rather than real. The items inside each are scoped individually.
/// Android: `webrtcbin` up to parsed access units, then NDK `AMediaCodec` on the shell's surface
/// (ADR-0008 §2).
#[cfg(all(target_os = "android", feature = "gstreamer-android"))]
pub mod android;
#[cfg(all(
    any(target_os = "macos", target_os = "ios", target_os = "tvos"),
    feature = "gstreamer-macos"
))]
pub mod apple;
/// Bench mode on the Apple decode path: the marker crop read back from each decoded frame.
#[cfg(all(
    any(target_os = "macos", target_os = "ios", target_os = "tvos"),
    feature = "gstreamer-macos"
))]
mod bench_read;
#[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
pub mod linux;
/// What the Apple present worker shows at each display tick (#330).
#[cfg(all(
    any(target_os = "macos", target_os = "ios", target_os = "tvos"),
    feature = "gstreamer-macos"
))]
mod present_schedule;
/// The GPUI shell's Linux present tail: the decoder's dmabufs on its Wayland subsurface.
#[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
mod wayland_present;

/// Bench mode's tap (`CandidateCommand::SetBenchTap`), read by the decode thread for every frame.
///
/// One slot for the process rather than a field threaded down to the appsink callback: there is
/// one engine at a time, the tap outlives a re-attach (the pipeline is rebuilt under it), and the
/// callback only clones it. On Linux nothing reads it: `gtk4paintablesink` takes the decoded
/// buffers without handing a sample out, so a Linux tap counts no frames.
static BENCH_TAP: std::sync::Mutex<Option<crate::bench::BenchTap>> = std::sync::Mutex::new(None);
/// Whether [`BENCH_TAP`] holds a tap: the decode thread's per-frame check outside bench mode is
/// one relaxed load, never the lock.
static BENCH_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The bench tap set now, if any.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "ios", target_os = "tvos")),
    allow(dead_code)
)]
pub(crate) fn bench_tap() -> Option<crate::bench::BenchTap> {
    if !BENCH_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    BENCH_TAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

// The host -> client audio path. Platform-neutral like the rest of this module, but a cluster
// with its own vocabulary — branch, decoded queue, sink, output device, dropout — so it reads as
// one thing rather than as a seam running through the middle of the engine.
mod audio;

// A device monitor that survives being stopped while it is still starting (#217): under both
// device watches.
mod device_watch;

// Where the audio path's reported latency comes from, element by element (#225).
mod latency_chain;

// Warning-level GStreamer messages at session start, and the decoder stall detector (#329).
mod audio_watch;

// Debug-only, `PHOTON_AUDIO_PROBE=1`: a per-stage trace of the audio branch (#329).
#[cfg(debug_assertions)]
mod audio_trace;

// Session telemetry, input-latency probing, and the stats/FEC poll (#218): the observation
// surface every other cluster and the platform adapters publish through.
mod telemetry;

// The client -> host microphone send branch (#218): device handling, the m-line lookup, and
// attaching it at most once per session.
mod microphone;

// Codec negotiation, the decode branch, and windowed presentation health (#218): the
// playout controller's input.
// Android's adapter keeps its own books (`android/books.rs`) and uses only part of this.
#[cfg_attr(target_os = "android", allow(dead_code))]
mod video;

// A bounded capture of the host's H.265 elementary stream, off unless asked for (#370).
mod stream_capture;

// Offer/answer/ICE application and the bounded ICE-recovery ladder (#218). The
// wire-level `crate::signaling` answerer driver stays where it is; this sibling is the
// engine-side plumbing that drives it against a real `webrtcbin`.
mod signaling;

// One peer connection's GStreamer pipeline (#218): PeerPipeline, its bus watch, and its
// jitter-buffer/RTX policy.
mod pipeline;

// Test-only gate and record on the offer/answer exchange (P06-012).
#[cfg(test)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // half of it is for macOS's tests
mod engine_probe;
#[cfg(all(test, target_os = "macos"))]
mod lost_packet_tests;
// OF2-P: a session's media over WebTransport (PyroWave on Metal, H.264/HEVC and Opus through
// appsrc), with fallback to the WebRTC engine above.
#[cfg(all(target_os = "macos", feature = "webtransport"))]
mod wt_media;
#[cfg(test)]
use engine_probe::EngineProbe;

#[cfg(all(target_os = "android", feature = "gstreamer-android"))]
pub(crate) use android as platform;
#[cfg(all(
    any(target_os = "macos", target_os = "ios", target_os = "tvos"),
    feature = "gstreamer-macos"
))]
pub(crate) use apple as platform;
#[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
pub(crate) use linux as platform;

use crate::timing::{Duration, Instant};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use futures_util::{SinkExt, StreamExt};
use gst::glib;
use gst::prelude::*;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::diagnostics::{LogLevel, LOG_RING_CAPACITY};
use crate::log_text::LogText;
use crate::media::MediaError;
use crate::media_candidate::{
    CandidateCommand, CandidateEvent, CandidateFailure, CandidateIdentity, CandidateKind,
    CandidateOutput, CandidateRuntime, MediaCandidate, MetricName, MetricSample, NativeSurface,
    NativeSurfaceKind, PeerConnection, ReattachMode, SdpRole, TrackKind,
};
use crate::media_shared::latency::{JitterSnapshot, LatencyInstrument};
use crate::media_shared::{ConnEvent, SessionObserver};
use crate::player::MediaSession as CandidateMediaSession;
use crate::playout::{PlayoutController, PlayoutHealthSample};
use crate::signaling::{
    CloseCode, IceCandidate, LocalEvent, PeerConnectionId, SignalingAction, SignalingDriver,
};
use crate::wire::{normalize_sdp, SignalingFrame};

use platform::{
    build_audio_sink, observed_dependency_revision, observed_presentation_path, PresentPacer,
    PresentSink,
};

// The audio path's own items, named here because the engine still drives them: it attaches the
// branch, ticks the diagnostics, and watches the output device.
use audio::{
    attach_audio_branch, audio_device_from, audio_jitter_latency_ms, delay_budget,
    log_audio_diagnostics, AudioDiagnosticsSnapshot, AudioOutputWatch, AudioProbe,
};
pub use audio::{list_audio_devices, AudioDevice, AudioDirection};

// Glob, deliberately: each of these siblings is a cluster of related items that the engine
// loop, the candidate, and every other sibling all reach into, and naming every one
// individually here would just relocate the seam this split exists to remove.
use microphone::*;
use pipeline::*;
use signaling::*;
use telemetry::*;
use video::*;

/// Receive jitter-buffer depth the session opens with. The adaptive controller
/// ([`crate::playout`]) trims it from here; it is never pinned to 0 (MED-01).
const WEBRTC_LATENCY_MS: u32 = crate::playout::DEFAULT_PLAYOUT_MS;
const VIDEO_QUEUE_DEPTH: u32 = 2;
/// Mechanical nudge, not policy: audio can become audible while a video offer/ICE path has
/// stalled, so ask once for a fresh video negotiation rather than sitting behind the launch
/// overlay. It costs one attempt from the same budget everything else spends.
const STARTUP_VIDEO_RESTART_AFTER: Duration = Duration::from_secs(4);
const DECODE_TIMER_CAPACITY: usize = 128;
const CANDIDATE_METRIC_BUFFER_CAPACITY: usize = 32_768;
/// `get-stats` cadence on both peer connections (MED-18).
const STATS_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How many `(pts, capture-wall-clock)` pairs the RTP probe keeps while a frame walks the
/// depayloader → parser → decoder path. At 60 fps this is ~4 s of slack, well beyond any decode
/// reorder window.
const CAPTURE_TIME_CAPACITY: usize = 256;
/// The `abs-capture-time` RTP header extension URI. The node agent stamps every video packet with
/// it (`quasar/node-agent/src/session/pipeline/rtp_ext.rs`); the *id* it is negotiated under is
/// declared in the offer's `a=extmap:` line and must be read from there rather than assumed.
const ABS_CAPTURE_TIME_URI: &str = "http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time";
/// Sentinel for "no `abs-capture-time` extension was negotiated". RFC 5285 reserves id 0, so it can
/// never collide with a real mapping.
const ABS_CAPTURE_TIME_EXT_ABSENT: u32 = 0;

static GST_INIT: OnceLock<Result<(), String>> = OnceLock::new();
/// The required element that [`GST_INIT`] failed on, when it was one: a name from the platform's own
/// list, which the diagnostics may hold where the failure's text may not.
static UNUSABLE_ELEMENT: OnceLock<&'static str> = OnceLock::new();

#[derive(Debug)]
enum Command {
    Input(String),
    RestartIce(PeerConnectionId),
    HoldIceRestarts {
        peer: PeerConnectionId,
        duration: Duration,
    },
    Reattach {
        connect_url: String,
        trust: crate::media_candidate::TrustPolicy,
        /// Which peers' `restart_ice` the new socket sends, `[video, audio]`; see
        /// [`ReattachMode`]. All `false` is an in-place re-attach.
        request_offers: [bool; 2],
        /// Replacement STUN/TURN servers to add to the kept peer connections (for example
        /// fresh ephemeral TURN credentials), or `None` when they did not change.
        ice_servers: Option<Vec<crate::player::IceServerConfig>>,
    },
    SetMicrophone {
        enabled: bool,
        device_id: Option<String>,
    },
    SetAudioOutput {
        device_uid: Option<String>,
    },
    HoldStreamAudio(bool),
    SetPresentPacing(bool),
    PresentTick,
    /// The shell rebound or rescaled its layer: new backing size and surface generation (MED-12).
    ReconfigureSurface {
        width_px: u32,
        height_px: u32,
        generation: u64,
    },
    /// The shell's real presentation surface arrived after an `Attach`/`Reattach` that already
    /// went out headless. See [`CandidateCommand::RebindSurface`].
    RebindSurface(NativeSurface),
    Stop,
    /// Stop because a rebuild is replacing this run, not because the user stopped. The engine
    /// first takes in what its socket has already received ([`drain_before_rebuild`]), so a
    /// takeover the host has already sent reaches policy before the replacement may attach
    /// (#127).
    StopForRebuild,
}

/// The engine's own bounded log ring (NCR-15).
///
/// Global because what it observes is: GStreamer is initialized once per process, its bus watches
/// run on pipeline streaming threads that hold no candidate handle, and exactly one candidate is
/// attached at a time. Threading a sink from [`GstreamerCandidate`] down through pipeline
/// construction into a sync bus handler would add a parameter to a dozen signatures to express a
/// lifetime that is already process-wide.
///
/// Bounded, and emptied into `CandidateEvent::Log` on every drain, so an hour-long session costs
/// the last few hundred lines rather than the hour. A line cannot hold a library's own text
/// ([`LogText`]): that goes to the app's log on stderr.
static ENGINE_LOG: Mutex<VecDeque<(LogLevel, LogText)>> = Mutex::new(VecDeque::new());
/// Lines the ring evicted. Reported alongside them so a truncated log says that it is truncated.
static ENGINE_LOG_DROPPED: AtomicU64 = AtomicU64::new(0);

/// Record one engine log line. Never blocks the caller for long and never fails: a poisoned ring
/// costs the line, not the pipeline.
pub(crate) fn engine_log(level: LogLevel, line: LogText) {
    let Ok(mut ring) = ENGINE_LOG.lock() else {
        return;
    };
    if ring.len() == LOG_RING_CAPACITY {
        ring.pop_front();
        ENGINE_LOG_DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    ring.push_back((level, line));
}

/// Empty the ring, with the number of lines it had to throw away since the last call.
fn take_engine_log() -> (Vec<(LogLevel, LogText)>, u64) {
    let lines = ENGINE_LOG
        .lock()
        .map(|mut ring| ring.drain(..).collect())
        .unwrap_or_default();
    (lines, ENGINE_LOG_DROPPED.swap(0, Ordering::Relaxed))
}

/// Bound on every teardown wait. Nothing waits on the caller's thread for longer than this,
/// and after it the runtime is dropped with the same bound.
const TEARDOWN_WAIT: Duration = Duration::from_secs(2);

/// A lock-free handle onto a running session's command channel (MED-08).
///
/// The hot paths — a 1000 Hz mouse, a 120 Hz display link — must not serialize on the same
/// mutex as session lifecycle. Cloning this once at start gives them a channel send and nothing
/// else. Sending after the engine has exited is a benign no-op.
#[derive(Clone)]
pub struct SessionHandle {
    command_tx: mpsc::UnboundedSender<Command>,
}

impl SessionHandle {
    pub fn send_input_json(&self, json: String) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::Input(json))
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    pub fn set_present_pacing(&self, enabled: bool) {
        let _ = self.command_tx.send(Command::SetPresentPacing(enabled));
    }

    pub fn present_tick(&self) {
        let _ = self.command_tx.send(Command::PresentTick);
    }

    /// Tell the presentation worker its surface changed (MED-12).
    ///
    /// Goes through the hot handle rather than the lifecycle lock because the shell rebinds its
    /// layer on a fullscreen toggle or a display change, which can land while a stop is in flight.
    pub fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        let _ = self.command_tx.send(Command::ReconfigureSurface {
            width_px,
            height_px,
            generation,
        });
    }
}

/// Running shell-facing GStreamer session. Media objects remain owned by the engine task.
pub struct InteractiveSession {
    /// `None` once teardown has moved the runtime to the detached joiner thread.
    runtime: Option<tokio::runtime::Runtime>,
    command_tx: mpsc::UnboundedSender<Command>,
    done_rx: Mutex<Option<std_mpsc::Receiver<()>>>,
    stopping: AtomicBool,
    /// Every pacing request this session was sent, in order. Test use (#330).
    #[cfg(test)]
    pacing_requests: Mutex<Vec<bool>>,
}

impl InteractiveSession {
    /// Start both Quasar peer connections and return immediately.
    ///
    /// `config` carries the caller's trust policy and recovery budget. It is a parameter rather
    /// than a default because the trust policy is the one thing here that must never be guessed:
    /// defaulting it would silently connect on public roots alone to a server the player pinned.
    pub fn start<S>(
        connect_url: String,
        sink: S,
        observer: Arc<dyn SessionObserver>,
        config: crate::media_candidate::CandidateConfig,
        reattach: bool,
        ice_servers: Vec<crate::player::IceServerConfig>,
    ) -> anyhow::Result<Self>
    where
        S: PresentSink + 'static,
    {
        Self::start_instrumented(
            connect_url,
            sink,
            observer,
            None,
            config,
            reattach,
            SessionTerms {
                ice_servers,
                ..SessionTerms::default()
            },
        )
    }

    /// `reattach` says whether `connect_url` carries replacement signaling coordinates minted
    /// for an already-launched session (step 8 of the connect contract) rather than the
    /// coordinates from the original launch response. It is the one thing that tells the engine
    /// whether sending a hint on socket-open is a startup nudge (never — CONNECT-SPEC step 7:
    /// "DO NOT SEND ANYTHING ON OPEN" for a fresh launch) or the documented reattach behaviour
    /// (CONNECT-SPEC step 8: send `restart_ice` for both peers on open of a replacement socket).
    fn start_instrumented<S>(
        connect_url: String,
        sink: S,
        observer: Arc<dyn SessionObserver>,
        telemetry: Option<CandidateTelemetry>,
        config: crate::media_candidate::CandidateConfig,
        reattach: bool,
        terms: SessionTerms,
    ) -> anyhow::Result<Self>
    where
        S: PresentSink + 'static,
    {
        initialize_gstreamer()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .thread_name("photon-gstreamer")
            .enable_all()
            .build()?;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = std_mpsc::sync_channel(1);

        // `run_engine` runs as its own task, not inline in this one: a panic anywhere in pipeline
        // construction (a missing/broken GStreamer element from a corrupt plugin staging, for
        // one — accreleus/photon#205) unwinds past `if let Err(error) = run_engine(...).await`
        // entirely, skipping it, `done_tx.send(())`, and every observer call with it. Tokio
        // isolates a panic to the task it happened in; spawning `run_engine` separately and
        // awaiting its `JoinHandle` here is what turns that into a `JoinError` this task can
        // still see and report, instead of a launch nothing ever hears from again.
        let engine_task = runtime.spawn(run_engine(
            RunEngineParams {
                connect_url,
                observer: observer.clone(),
                telemetry,
                config,
                reattach,
                terms,
                #[cfg(test)]
                probe: engine_probe::of_this_thread(),
            },
            sink,
            command_rx,
        ));
        runtime.spawn(async move {
            let failure = match engine_task.await {
                Ok(result) => engine_end_failure(result),
                Err(join_error) if join_error.is_panic() => Some(format!(
                    "the media engine panicked: {}",
                    panic_message(join_error)
                )),
                Err(join_error) => {
                    Some(format!("the media engine task was cancelled: {join_error}"))
                }
            };
            if let Some(message) = failure {
                crate::log_line!("photon-gstreamer: session ended with error: {message}");
                observer.on_conn_event(ConnEvent::Failed(message));
                observer.on_ended(None);
            }
            let _ = done_tx.send(());
        });

        Ok(Self {
            runtime: Some(runtime),
            command_tx,
            done_rx: Mutex::new(Some(done_rx)),
            stopping: AtomicBool::new(false),
            #[cfg(test)]
            pacing_requests: Mutex::new(Vec::new()),
        })
    }

    /// A hot-path handle that never touches session lifecycle state (MED-08).
    pub fn handle(&self) -> SessionHandle {
        SessionHandle {
            command_tx: self.command_tx.clone(),
        }
    }

    pub fn send_input_json(&self, json: String) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::Input(json))
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    fn set_microphone(&self, enabled: bool, device_id: Option<String>) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::SetMicrophone { enabled, device_id })
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    fn set_audio_output(&self, device_uid: Option<String>) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::SetAudioOutput { device_uid })
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    fn hold_stream_audio(&self, held: bool) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::HoldStreamAudio(held))
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    /// The shell's real presentation surface arrived after this session's `Attach`/`Reattach`
    /// already went out headless. See `PeerPipeline::rebind_presentation_surface`.
    ///
    /// Only reports whether the command was *sent* — the actual rebind is asynchronous, and its
    /// own outcome (success or a platform/decode failure) is reported separately through
    /// `CandidateEvent::Diagnostic` / the engine log, the same as `set_audio_output`'s.
    fn rebind_surface(&self, surface: NativeSurface) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::RebindSurface(surface))
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    fn restart_ice(&self, peer: PeerConnectionId) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::RestartIce(peer))
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    /// See [`CandidateCommand::HoldIceRestarts`].
    fn hold_ice_restarts(
        &self,
        peer: PeerConnectionId,
        duration: Duration,
    ) -> Result<(), MediaError> {
        self.command_tx
            .send(Command::HoldIceRestarts { peer, duration })
            .map_err(|_| MediaError::Transport("GStreamer session is no longer running".into()))
    }

    /// Enable display-synchronized presentation once the native shell has a live display link.
    ///
    /// A request sent before the engine has built its video pipeline waits in the command queue,
    /// which the engine reads only once the pipeline (and its pacer) exists.
    pub fn set_present_pacing(&self, enabled: bool) {
        #[cfg(test)]
        if let Ok(mut requests) = self.pacing_requests.lock() {
            requests.push(enabled);
        }
        let _ = self.command_tx.send(Command::SetPresentPacing(enabled));
    }

    /// Deliver one native display refresh to the presentation worker. Ticks are coalesced and the
    /// worker presents at most the newest decoded frame for each tick.
    pub fn present_tick(&self) {
        let _ = self.command_tx.send(Command::PresentTick);
    }

    /// Tell the presentation worker its surface changed (MED-12).
    ///
    /// A rebound `CAMetalLayer` invalidates the texture cache and any cached layer configuration,
    /// so the worker rebuilds them on the next frame rather than rendering into a stale binding.
    pub fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        let _ = self.command_tx.send(Command::ReconfigureSurface {
            width_px,
            height_px,
            generation,
        });
    }

    /// Ask the engine to tear down. Returns immediately; never blocks the caller.
    ///
    /// Callers on the Swift main actor use this and let [`Drop`] do the waiting on a detached
    /// thread (MED-08).
    pub fn signal_stop(&self) {
        self.signal_stop_with(Command::Stop);
    }

    fn signal_stop_with(&self, command: Command) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.command_tx.send(command);
    }

    /// Cooperative, bounded teardown that waits for the engine to finish. Safe to call more than
    /// once. Only for callers that must observe teardown before continuing — the harness, and
    /// reattach, which must not leave two sockets on the same session.
    pub fn stop(&self) {
        self.stop_with(Command::Stop);
    }

    /// [`Self::stop`] for a rebuild ([`Command::StopForRebuild`]): the same bounded wait.
    fn stop_for_rebuild(&self) {
        self.stop_with(Command::StopForRebuild);
    }

    fn stop_with(&self, command: Command) {
        self.signal_stop_with(command);
        let done = self
            .done_rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(done) = done {
            let _ = done.recv_timeout(TEARDOWN_WAIT);
        }
    }
}

impl Drop for InteractiveSession {
    /// Teardown never blocks the dropping thread (MED-08): the wait and the runtime shutdown —
    /// either of which can take up to `TEARDOWN_WAIT` — move to a detached thread. Dropping a
    /// tokio runtime inline would also panic if the drop happened on a runtime thread.
    fn drop(&mut self) {
        self.signal_stop();
        let done = self
            .done_rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        let joiner = std::thread::Builder::new()
            .name("photon-gst-teardown".into())
            .spawn(move || {
                if let Some(done) = done {
                    let _ = done.recv_timeout(TEARDOWN_WAIT);
                }
                runtime.shutdown_timeout(TEARDOWN_WAIT);
            });
        if let Err(error) = joiner {
            crate::log_line!(
                "photon-gstreamer: teardown thread unavailable ({error}); \
                       the runtime is released on this thread instead"
            );
        }
    }
}

/// The server URLs of an `ice_servers` list, without the credentials: what decides whether a
/// webrtcbin's server list is stale, as opposed to its TURN credentials having been re-minted.
/// What an engine run that returned says to policy: `None` for a clean end, and for a stop that
/// followed a reported `RecoveryExhausted` (#49), whose next rung policy has already started.
fn engine_end_failure(result: anyhow::Result<()>) -> Option<String> {
    match result {
        Ok(()) => None,
        Err(error) => {
            if let Some(stop) = error.downcast_ref::<pipeline::RecoveryExhaustedStop>() {
                crate::log_line!(
                    "photon-gstreamer: engine stopped: {stop}; new peer connections are policy's next rung"
                );
                return None;
            }
            Some(error.to_string())
        }
    }
}

fn ice_server_urls(servers: &[crate::player::IceServerConfig]) -> Vec<&str> {
    servers
        .iter()
        .flat_map(|server| server.urls.iter().map(String::as_str))
        .collect()
}

/// The panic payload out of a `JoinError`, in the shapes `panic!`/`.expect()`/`.unwrap()` actually
/// produce (`&'static str` and `String`). Anything else — a panic with a non-string payload,
/// vanishingly rare in practice — falls back to a name that is still true and still actionable,
/// rather than a bare `Any` debug dump.
fn panic_message(join_error: tokio::task::JoinError) -> String {
    match join_error.into_panic().downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => (*message).to_owned(),
            Err(_) => "no panic message (non-string payload)".to_owned(),
        },
    }
}

/// One [`platform::REQUIRED_ELEMENTS`] entry: exists in the registry and carries plugin metadata,
/// or a named, actionable reason it does not — "no decoder" and "'rtprtxsend' is unavailable" are
/// different faults, and a client that only ever said the first could not tell a staging defect
/// (a plugin present but broken, exactly what `libgstrsrtp.dylib`'s missing `libgstvideo`
/// dependency produced — accreleus/photon#205) from an engine genuinely never built for this
/// platform. Free function, not inlined in the `GST_INIT` closure's loop, so a test can drive it
/// against a name that is guaranteed absent from every registry without needing an actually
/// broken GStreamer install to reproduce one.
fn check_required_element(name: &str) -> Result<(), String> {
    let factory = gst::ElementFactory::find(name)
        .ok_or_else(|| format!("required GStreamer element '{name}' is unavailable"))?;
    let plugin = factory
        .plugin()
        .ok_or_else(|| format!("GStreamer element '{name}' has no plugin metadata"))?;
    crate::log_line!(
        "photon-gstreamer: element={name} plugin={} version={} license={}",
        plugin.plugin_name(),
        plugin.version(),
        plugin.license(),
    );
    Ok(())
}

/// Whether this process has initialized GStreamer (the first session, or the capability probe,
/// does it once). For a shell to prove that deciding what to show does not.
pub fn engine_initialized() -> bool {
    GST_INIT.get().is_some()
}

/// The version of the libnice this process loaded, or `None` when it cannot be told.
///
/// libnice has no version call. Its GStreamer plugin is built from the same source tree and
/// carries that tree's version, so it is read from the plugin that registered `nicesrc`: the
/// staged bundle's or Homebrew's on macOS, the statically linked one on iOS and tvOS, the
/// Flatpak runtime's on Linux. That describes what is running, which a version baked in at build
/// time would not where the runtime is updated separately.
fn loaded_libnice() -> Option<[u32; 3]> {
    let plugin = gst::ElementFactory::find("nicesrc")?.plugin()?;
    crate::relay::libnice_version(&plugin.version())
}

/// [`loaded_libnice`] for a log line: `0.1.24`, or `unknown`.
pub(crate) fn libnice_label() -> String {
    loaded_libnice().map_or_else(
        || "unknown".to_owned(),
        |[major, minor, patch]| format!("{major}.{minor}.{patch}"),
    )
}

fn initialize_gstreamer() -> anyhow::Result<()> {
    let result = GST_INIT.get_or_init(|| {
        prepare_runtime_environment();
        gst::init().map_err(|error| error.to_string())?;
        #[cfg(any(target_os = "ios", target_os = "tvos"))]
        apple::register_static_plugins();
        for required in platform::REQUIRED_ELEMENTS.iter().copied() {
            if let Err(error) = check_required_element(required) {
                let _ = UNUSABLE_ELEMENT.set(required);
                return Err(error);
            }
        }
        // Build and log the delay budget here, once, so its answer (and the `PHOTON_AUDIO_*`
        // overrides behind it) lands in every session's log regardless of which peer connection
        // happens to attach the audio branch first.
        let depths = delay_budget().initial();
        crate::log_line!(
            "photon-gstreamer: runtime={} libnice={} webrtc_latency_ms={} decoded_video_queue_buffers={} decoded_video_queue_bytes=0 decoded_video_queue_time_ns=0 decoded_video_queue_leaky=downstream audio_queue_buffers=0 audio_queue_bytes=0 audio_queue_time_ns={} audio_queue_leaky={} {}",
            gst::version_string(),
            libnice_label(),
            WEBRTC_LATENCY_MS,
            VIDEO_QUEUE_DEPTH,
            depths.queue_max_size_time_ns,
            depths.queue_leaky.as_gst_nick(),
            platform::runtime_summary(),
        );
        crate::log_line!(
            "photon-gstreamer: revision={} full_frame_cpu_map=enabled (instrumented NCR-05 fallback)",
            crate::CONTRACT_VERSION,
        );
        // A codec whose elements are absent is a *capability* fact, not a reason to refuse to
        // start: the capability report says unsupported, the server does not offer it, and the
        // launch ladder never reaches it. Named here so a log says which elements were missing —
        // "AV1 is unsupported on this machine" is not actionable, "rtpav1depay, av1parse are not
        // installed" is.
        for (codec, missing) in platform::unsupported_codec_report() {
            crate::log_line!(
                "photon-gstreamer: codec={} status=unsupported missing=[{}] \
                 (reported through the device-capability report; playback of other codecs is \
                 unaffected)",
                codec.label(),
                missing.join(", "),
            );
        }
        Ok(())
    });
    result.clone().map_err(anyhow::Error::msg)
}

/// What the diagnostics log gets of an engine that cannot be used here, with the name of the
/// element that is missing or broken when it is that.
fn unusable_engine(element: Option<&'static str>) -> LogText {
    match element {
        Some(element) => LogText::of(&[
            &"the media engine cannot start, a part is missing or broken: ",
            &element,
        ]),
        None => LogText::from("the media engine cannot start: GStreamer did not initialize"),
    }
}

/// Configure the GStreamer environment before any other thread exists. Idempotent; safe to call
/// more than once. See the platform adapter's `configure_plugin_environment` for why ordering
/// matters.
pub fn prepare_runtime_environment() {
    static PREPARED: OnceLock<()> = OnceLock::new();
    PREPARED.get_or_init(platform::configure_plugin_environment);
}

/// Everything [`run_engine`] needs beyond the generic sink and the command channel, bundled so
/// the function stays under clippy's argument-count lint. `reattach` carries the
/// CONNECT-SPEC step 7/8 distinction documented on [`InteractiveSession::start_instrumented`];
/// the rest are the connection target, observation and trust plumbing every attach needs.
struct RunEngineParams {
    connect_url: String,
    observer: Arc<dyn SessionObserver>,
    telemetry: Option<CandidateTelemetry>,
    config: crate::media_candidate::CandidateConfig,
    reattach: bool,
    terms: SessionTerms,
    #[cfg(test)]
    probe: Option<Arc<EngineProbe>>,
}

/// What one session brings to the peer connections, beyond the candidate's own configuration:
/// facts of the attach, the same for both peers and for every offer of the session.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionTerms {
    pub(crate) ice_servers: Vec<crate::player::IceServerConfig>,
    /// The video codecs this client offered to decode for the session.
    pub(crate) advertised_codecs: crate::advertised_codecs::AdvertisedCodecs,
    /// The person turned relays over TCP off.
    pub(crate) udp_relays_only: bool,
}

impl SessionTerms {
    fn of(session: &CandidateMediaSession) -> Self {
        Self {
            ice_servers: session.signaling.ice_servers.clone(),
            advertised_codecs: session.advertised_codecs,
            udp_relays_only: session.udp_relays_only,
        }
    }
}

/// The most frames a rebuild's stop takes in from the old socket ([`drain_before_rebuild`]).
const MAX_REBUILD_DRAIN_FRAMES: usize = 64;
/// How long a rebuild's stop gives the old socket ([`drain_before_rebuild`]). Not a wait for the
/// host: bytes already in the socket buffer become readable only once the runtime's I/O driver
/// has seen them, which takes a turn of the runtime, not a round trip.
const REBUILD_DRAIN_WINDOW: Duration = Duration::from_millis(20);

/// A rebuild is stopping this run: take in what its socket has already received, without
/// waiting, before the replacement may attach (#127). The engine's select favours commands, so a
/// takeover (`taken_over` and `4410`, amendment 54), a `bye` or a `4404` the host sent before the
/// stop could otherwise sit unread as the run exits. Reported here, it reaches telemetry while
/// the run is not yet displaced, so `clear_for_replacement` refuses the rebuild and policy ends
/// the session. Only frames that end signaling are acted on: an offer or candidate for peer
/// connections about to be torn down is skipped, and nothing is sent.
///
/// Bounded: at most [`MAX_REBUILD_DRAIN_FRAMES`] frames within [`REBUILD_DRAIN_WINDOW`], so a
/// frame still on its way is not waited for. What arrives after this is indistinguishable from
/// the replacement displacing this socket, since a `4410` names no winner.
///
/// `driver_close_queued`: the run already read a frame that ended signaling (a `bye`, an
/// `error`) and the driver's close waits on `signal_rx`, unsent because the stop won the select.
/// That close is reported first, with the code the outbound arm would have reported; the socket
/// is not read, since the host need not close its side within the window (or at all).
async fn drain_before_rebuild(
    websocket: &mut Option<SignalingSocket>,
    video: &mut PeerPipeline,
    audio: &PeerPipeline,
    signal_rx: &mut mpsc::UnboundedReceiver<OutgoingSignal>,
    observer: &Arc<dyn SessionObserver>,
    telemetry: &Option<CandidateTelemetry>,
    driver_close_queued: bool,
) {
    if driver_close_queued {
        if let Some(code) = queued_driver_close(signal_rx) {
            crate::log_line!("photon-gstreamer: signaling closed before the rebuild: code={code}");
            report_socket_loss(video, audio, observer, telemetry, code);
            return;
        }
    }
    let Some(socket) = websocket.as_mut() else {
        return;
    };
    let deadline = tokio::time::Instant::now() + REBUILD_DRAIN_WINDOW;
    for _ in 0..MAX_REBUILD_DRAIN_FRAMES {
        let Ok(inbound) = tokio::time::timeout_at(deadline, socket.next()).await else {
            return;
        };
        let code = match inbound {
            Some(Ok(Message::Close(frame))) => frame
                .as_ref()
                .map(|frame| u16::from(frame.code))
                .unwrap_or(1000),
            Some(Ok(Message::Text(text))) => {
                let Ok(crate::wire::InboundFrame::Known(frame)) =
                    crate::wire::decode_inbound(&text)
                else {
                    continue;
                };
                if !matches!(frame, SignalingFrame::Error { .. } | SignalingFrame::Bye) {
                    continue;
                }
                // The driver reports the error and, for a frame that ends signaling, queues its
                // close with the code policy should hear (`taken_over`: `4410`).
                match handle_signal(frame, video, audio) {
                    Ok(true) => continue,
                    Ok(false) => queued_driver_close(signal_rx).unwrap_or(1000),
                    Err(_) => return,
                }
            }
            Some(Ok(_)) => continue,
            // A dropped socket says nothing about the session: no takeover to report.
            Some(Err(_)) | None => return,
        };
        crate::log_line!("photon-gstreamer: signaling closed before the rebuild: code={code}");
        report_socket_loss(video, audio, observer, telemetry, code);
        return;
    }
}

/// Tell policy whether the attach just taken is served on new peer connections
/// ([`CandidateEvent::AttachServed`]).
fn report_attach_served(telemetry: &CandidateTelemetry, new_peer_connections: bool) {
    telemetry.event(CandidateEvent::AttachServed {
        new_peer_connections,
    });
}

/// The code the outbound arm would report for the driver's queued close, taking everything
/// queued; `None` when no close is queued.
fn queued_driver_close(signal_rx: &mut mpsc::UnboundedReceiver<OutgoingSignal>) -> Option<u16> {
    let mut reported = None;
    while let Ok(outbound) = signal_rx.try_recv() {
        if let Message::Close(frame) = &outbound.message {
            reported = Some(outbound.close_reported_as.unwrap_or_else(|| {
                frame
                    .as_ref()
                    .map(|frame| u16::from(frame.code))
                    .unwrap_or(1000)
            }));
        }
    }
    reported
}

async fn run_engine<S>(
    params: RunEngineParams,
    sink: S,
    mut command_rx: mpsc::UnboundedReceiver<Command>,
) -> anyhow::Result<()>
where
    S: PresentSink + 'static,
{
    let RunEngineParams {
        connect_url,
        observer,
        telemetry,
        config,
        reattach,
        terms,
        #[cfg(test)]
        probe,
    } = params;
    let udp_relays_only = terms.udp_relays_only;
    let latency = Arc::new(Mutex::new(LatencyInstrument::new()));
    let first_frame = Arc::new(AtomicBool::new(false));
    let cpu_maps = Arc::new(AtomicU64::new(0));
    // MED-01: the receive buffer starts at the tier's playout0 and is adapted from observed
    // presentation health, rather than pinned to a constant at either extreme.
    let mut playout = PlayoutController::new(WEBRTC_LATENCY_MS);
    let present_health = PresentHealth::default();
    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<OutgoingSignal>();
    let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel::<FatalReason>();
    let input_channel = Arc::new(Mutex::new(None::<gst_webrtc::WebRTCDataChannel>));
    let input_probe = InputLatencyProbe::default();

    let video = PeerPipeline::video(
        signal_tx.clone(),
        sink,
        latency.clone(),
        first_frame.clone(),
        cpu_maps.clone(),
        observer.clone(),
        input_channel.clone(),
        input_probe.clone(),
        fatal_tx.clone(),
        telemetry.clone(),
        present_health.clone(),
        config.clone(),
        &terms,
    )?;
    let (audio_fatal_tx, mut audio_fatal_rx) = mpsc::unbounded_channel::<FatalReason>();
    let mut audio_failed_reported = false;
    let audio = PeerPipeline::audio(
        signal_tx,
        audio_fatal_tx,
        observer.clone(),
        telemetry.clone(),
        config.clone(),
        &terms,
    )?;
    #[cfg(test)]
    let (video, audio) = (
        video.with_probe(probe.clone()),
        audio.with_probe(probe.clone()),
    );
    let mut video = video;
    // TEST-ONLY: `PHOTON_TEST_HOLD_CLIENT_REBUILD_S` holds the engine's own rebuild of its peer
    // connections (lab tests). Read only in a build with the `test-hold-rebuild` feature; the
    // audio peer's recovery is never held.
    if let Some(hold) = signaling::rebuild_hold_from_env() {
        crate::log_line!(
            "photon-gstreamer: TEST-ONLY: client rebuild held for {} s after video media stops",
            hold.as_secs()
        );
        video.recovery.hold_rebuilds_for(hold);
    }

    // One clock and one running-time origin across both peer connections, so the clocked audio
    // sink and the display-paced video path cannot drift without bound (review item 5).
    let clock = gst::SystemClock::obtain();
    let base_time = clock.time();
    video.share_clock(&clock, base_time);
    audio.share_clock(&clock, base_time);
    crate::log_line!(
        "photon-gstreamer: video and audio pipelines share {} base_time_ns={}",
        clock.name(),
        base_time.nseconds(),
    );

    video.play()?;
    audio.play()?;

    let mut websocket: Option<SignalingSocket> = None;
    let mut connecting = Some(connect_socket(connect_url, config.trust));
    // Two questions, kept apart (P06-013). `reattach`: is this socket a replacement for one this
    // engine run already had, so the pipelines' signaling state must be resumed on open?
    // `request_offers`: which peers should the new socket ask the host offers for, `[video,
    // audio]`? A cold attach to replacement coordinates has new peer connections and asks for
    // both; an in-place re-attach keeps its peer connections and media and asks for none, or only
    // for a peer whose ICE recovery was in flight (`signaling.md`, "Signaling loss with the media
    // path intact").
    let mut request_offers = [reattach, reattach];
    let mut reattach = reattach;
    let started = Instant::now();
    let mut offer_seen = [false, false];
    let mut early_ice_buffered = [0_u64, 0_u64];
    let mut post_offer_ice_seen = [0_u64, 0_u64];
    let mut open_restart_hints_sent = false;
    let mut open_restart_timer = Box::pin(tokio::time::sleep(Duration::from_millis(500)));
    let mut startup_video_restart_checked = false;
    // How many times each nudge has stood down waiting for the video answer. Bounded; see
    // [`may_request_restart`].
    let mut startup_restart_deferrals = 0_u32;
    let mut first_frame_deferrals = 0_u32;
    let mut startup_video_restart_timer = Box::pin(tokio::time::sleep(STARTUP_VIDEO_RESTART_AFTER));
    let mut first_frame_settled = false;
    let mut video_watch = telemetry::VideoWatch::default();
    let mut keyframe_requests = 0_u64;
    let mut recovery_seen_in_flight = false;
    let mut first_frame_timeout = Box::pin(tokio::time::sleep(config.first_frame_timeout));
    // #168: per-second audio-path tracing, off unless asked for. A line per second per session
    // is diagnosis, not telemetry, and it belongs in a log an operator turned on deliberately.
    let audio_trace = std::env::var_os("QUASAR_AUDIO_TRACE").is_some_and(|value| value != "0");
    let mut ticker = tokio::time::interval(STATS_POLL_INTERVAL);
    // What the ticks have seen of the video peer's media (#64).
    let mut video_heard = signaling::MediaHeard::default();
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next_playout_eval = crate::playout::EVAL_INTERVAL;
    // NEEDS CORE #3: the last (elapsed, cumulative bytes) reading webrtcbin's `get-stats` reported
    // for the video peer, so the tick that follows can turn the monotonic byte counter into a live
    // kbit/s figure. `None` until the first reading lands, and reset whenever a reading goes
    // backwards (a peer-connection restart resets the counter) rather than publishing a bogus
    // negative rate.
    let mut last_bitrate_sample: Option<(Duration, u64)> = None;
    // NCR-14 story 30: notice the selected output device being unplugged, so the session falls
    // back to the default instead of rendering into a device that no longer exists.
    let audio_output_watch = AudioOutputWatch::start();
    // NCR-14 mic removal / review #163: the engine-side half of `crate::player::
    // microphone_still_present` -- notice the selected microphone device being unplugged
    // mid-session, and notice a device becoming available again on replug. `known_input_uids` is
    // the running, delta-maintained device list that pure function is actually called against
    // (routing an existing policy-layer decision into the engine, rather than the poll block
    // re-deciding presence itself with ad-hoc delta matching -- review #163's "route the dead
    // policy fn" ask). Seeded once from a real enumeration so the first tick already has an
    // honest list to check against, not an empty one that would read as "nothing present" before
    // any bus message has arrived.
    let microphone_input_watch = MicrophoneInputWatch::start();
    let mut known_input_uids: Vec<String> = list_audio_devices(AudioDirection::Input)
        .map(|devices| devices.into_iter().map(|device| device.uid).collect())
        .unwrap_or_default();
    // Guards `CandidateEvent::MicrophoneDeviceRemoved` from firing on every tick while the
    // device stays gone, and gates the matching `MicrophoneDeviceAvailable` -- set true the tick
    // removal is first noticed, cleared the tick a device reappears.
    let mut microphone_marked_unavailable = false;
    let mut reported_present_series = PresentSeries::None;
    let mut requested_stop = false;
    let mut close_observed = false;
    // The signaling driver closed this socket (`bye`, an `error`, a protocol violation) and its
    // close frame is queued. Frames queued behind or before it are not sent: one of them failing
    // would report the socket as a `1006` drop and start a recovery the driver's close rules out.
    let mut driver_close_queued = false;
    // Cumulative-counter baselines the `photon-audio:` line diffs against, so the log reads "in
    // the last second" rather than "since the session started" (#audio-jitter-diagnostics).
    let mut audio_diag_previous = AudioDiagnosticsSnapshot::default();

    while !requested_stop {
        tokio::select! {
            biased;
            command = command_rx.recv() => match command {
                Some(Command::Input(json)) => send_input(&input_channel, &json),
                Some(Command::Reattach { connect_url, trust, request_offers: ask, ice_servers }) => {
                    // Drop only the transport. Outstanding connect futures are cancelled here.
                    websocket = None;
                    video.suspend_signaling();
                    audio.suspend_signaling();
                    while signal_rx.try_recv().is_ok() {}
                    // The kept peer connections take the new servers (fresh TURN credentials,
                    // typically) for any later gather. `add-turn-server` adds; the running ICE
                    // session keeps the pair it already has.
                    if let Some(servers) = ice_servers {
                        let plan = plan_ice_servers(&servers, udp_relays_only);
                        log_ice_plan(&plan);
                        video.add_ice_servers(plan.clone());
                        audio.add_ice_servers(plan);
                    }
                    connecting = Some(connect_socket(connect_url, trust));
                    reattach = true;
                    request_offers = ask;
                    close_observed = false;
                    driver_close_queued = false;
                }
                Some(Command::RestartIce(peer)) => {
                    let pipeline = if peer == PeerConnectionId::Audio { &audio } else { &video };
                    // Policy asking is what a hold waits for; see `HoldIceRestarts`. For an audio
                    // peer that disarmed after exhausting its local ladder, re-arm its budget so
                    // policy's delayed retry can issue a fresh restart (still bounded by one
                    // unanswered restart per socket).
                    pipeline.release_restart_hold();
                    if peer == PeerConnectionId::Audio {
                        pipeline.rearm_if_disarmed();
                    }
                    if websocket.is_none() { continue; }
                    pipeline.request_restart_ice()?;
                }
                Some(Command::HoldIceRestarts { peer, duration }) => {
                    let pipeline = if peer == PeerConnectionId::Audio { &audio } else { &video };
                    pipeline.hold_restarts(duration);
                }
                Some(Command::SetMicrophone { enabled, device_id }) => {
                    audio.set_microphone(enabled, device_id);
                }
                Some(Command::SetAudioOutput { device_uid }) => {
                    audio.set_audio_output(device_uid);
                }
                Some(Command::HoldStreamAudio(held)) => audio.hold_stream_audio(held),
                Some(Command::SetPresentPacing(enabled)) => {
                    video.set_present_pacing(enabled);
                }
                Some(Command::PresentTick) => video.present_tick(),
                Some(Command::ReconfigureSurface { width_px, height_px, generation }) => {
                    video.reconfigure_surface(width_px, height_px, generation);
                }
                Some(Command::RebindSurface(surface)) => {
                    video.rebind_presentation_surface(surface);
                }
                Some(Command::StopForRebuild) => {
                    if !close_observed {
                        drain_before_rebuild(
                            &mut websocket,
                            &mut video,
                            &audio,
                            &mut signal_rx,
                            &observer,
                            &telemetry,
                            driver_close_queued,
                        )
                        .await;
                    }
                    // Nothing this run reads after the drain can be told apart from the
                    // replacement's own displacement: the socket goes with the run.
                    websocket = None;
                    requested_stop = true;
                }
                Some(Command::Stop) | None => requested_stop = true,
            },
            connected = async { connecting.as_mut().unwrap().await }, if connecting.is_some() => {
                connecting = None;
                match connected {
                    Ok(socket) => {
                        // No queued answer/ICE from the retired socket may reach its replacement.
                        while signal_rx.try_recv().is_ok() {}
                        // An in-place re-attach that kept the video peer's media (P06-013): its
                        // frames never stopped, so there is no first frame to wait for and no
                        // stall to nudge. Resetting `first_frame` and re-arming the startup and
                        // first-frame nudges here sent `restart_ice` on a static screen, which
                        // the contract forbids on this attach.
                        //
                        // A peer whose ICE dropped while the socket was down (or whose restart
                        // went down with the socket) is owed a `restart_ice`, which policy may
                        // not know about: the drop never reached it. Taken here, sent below once
                        // the socket is in place, unless the open hint already asks for it.
                        let owed = [video.take_deferred_recovery(), audio.take_deferred_recovery()];
                        let video_kept = reattach
                            && !request_offers[VIDEO_SIGNAL_INDEX]
                            && !owed[VIDEO_SIGNAL_INDEX];
                        if reattach {
                            video.resume_signaling();
                            audio.resume_signaling();
                            audio_failed_reported = false;
                            crate::log_line!("photon-gstreamer: signaling reattached; media pipelines preserved");
                        }
                        if reattach && !video_kept {
                            first_frame.store(false, Ordering::SeqCst);
                            first_frame_settled = false;
                            video_watch.reset();
                            recovery_seen_in_flight = false;
                        }
                        websocket = Some(socket);
                        close_observed = false;
                        offer_seen = [false, false];
                        early_ice_buffered = [0, 0];
                        post_offer_ice_seen = [0, 0];
                        open_restart_hints_sent = false;
                        open_restart_timer = Box::pin(tokio::time::sleep(Duration::from_millis(500)));
                        if video_kept {
                            // The policy re-attaches in place only a session that has played, so
                            // the launch-time nudges are done with; disarm any still pending.
                            startup_video_restart_checked = true;
                            first_frame_settled = true;
                        } else {
                            startup_video_restart_checked = false;
                            startup_restart_deferrals = 0;
                            first_frame_deferrals = 0;
                            startup_video_restart_timer = Box::pin(tokio::time::sleep(STARTUP_VIDEO_RESTART_AFTER));
                            first_frame_timeout = Box::pin(tokio::time::sleep(config.first_frame_timeout));
                        }
                        if let Some(telemetry) = &telemetry {
                            telemetry.event(CandidateEvent::SignalingOpened);
                            // Nothing else will say the re-attach landed: no new first frame is
                            // coming, by design.
                            if video_kept {
                                telemetry.event(CandidateEvent::Reattached);
                            }
                        }
                        // The owed restarts, through the ordinary ladder: it sends `restart_ice`
                        // on this socket and reports `RecoveryAttempt`, which tells policy the
                        // peer is recovering.
                        if reattach {
                            for (index, pipeline) in [&video, &audio].into_iter().enumerate() {
                                if owed[index] && !request_offers[index] {
                                    pipeline.request_restart_ice()?;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        // Never include an authenticated URL in a connect-error diagnostic.
                        crate::log_line!("photon-gstreamer: signaling connect failed");
                        requested_stop = report_socket_loss(&video, &audio, &observer, &telemetry, 1006);
                        close_observed = true;
                    }
                }
            }
            Some(outbound) = signal_rx.recv() => {
                #[cfg(test)]
                let answer_epoch = outbound.answer_epoch;
                if let Some((peer, epoch)) = outbound.answer_epoch {
                    let pipeline = if peer == PeerConnectionId::Audio { &audio } else { &video };
                    if !pipeline.driver.lock().is_ok_and(|driver| !driver.is_closed() && driver.offer_epoch() == epoch) {
                        continue;
                    }
                }
                let close_reported_as = outbound.close_reported_as;
                let outbound = outbound.message;
                if driver_close_queued && !matches!(outbound, Message::Close(_)) {
                    continue;
                }
                let Some(socket) = websocket.as_mut() else { continue; };
                let closing = if let Message::Close(frame) = &outbound {
                    close_reported_as.or_else(|| {
                        Some(frame.as_ref().map(|frame| u16::from(frame.code)).unwrap_or(1000))
                    })
                } else { None };
                let sent = tokio::time::timeout(Duration::from_secs(2), socket.send(outbound)).await;
                #[cfg(test)]
                if let (Some(probe), Some((peer, epoch)), Ok(Ok(()))) = (&probe, answer_epoch, &sent) {
                    probe.answer_written(peer, epoch);
                }
                if !matches!(sent, Ok(Ok(()))) || closing.is_some() {
                    let code = closing.unwrap_or(1006);
                    websocket = None;
                    requested_stop = report_socket_loss(&video, &audio, &observer, &telemetry, code);
                    close_observed = true;
                }
            }
            inbound = async { websocket.as_mut().unwrap().next().await }, if websocket.is_some() => match inbound {
                Some(Ok(Message::Text(text))) => {
                    let frame = match crate::wire::decode_inbound(&text)? {
                        crate::wire::InboundFrame::Known(frame) => frame,
                        crate::wire::InboundFrame::Unknown(kind) => {
                            crate::log_line!(
                                "photon-gstreamer: ignored a signaling {kind:?} frame (a type this build does not know)"
                            );
                            continue;
                        }
                    };
                    // `error` is attributed by its `pc` too (amendment 42; absent means video).
                    let peer = frame.peer();
                    let index = usize::from(peer == PeerConnectionId::Audio);
                    match &frame {
                        SignalingFrame::Offer { sdp, .. } => {
                            offer_seen[index] = true;
                            if peer == PeerConnectionId::Audio { &audio } else { &video }
                                .recovery
                                .offer_received();
                            crate::log_line!(
                                "photon-gstreamer: inbound {} offer early_ice_buffered={} {}",
                                peer.as_str(),
                                early_ice_buffered[index],
                                signaling::sdp_brief(sdp),
                            );
                        }
                        SignalingFrame::Ice { .. } if !offer_seen[index] => {
                            // Candidate frames can arrive before their offer. Queue them until
                            // GStreamer has applied the corresponding remote description.
                            early_ice_buffered[index] += 1;
                        }
                        SignalingFrame::Ice { .. } => {
                            post_offer_ice_seen[index] += 1;
                            if post_offer_ice_seen[index] == 1 {
                                crate::log_line!(
                                    "photon-gstreamer: first inbound {} ICE after offer",
                                    peer.as_str()
                                );
                            }
                        }
                        SignalingFrame::Error { message, code, .. } => {
                            crate::log_line!(
                                "photon-gstreamer: signaling error for {} code={}: {}",
                                peer.as_str(),
                                code.as_ref().map_or("none", |code| code.as_str()),
                                message
                            );
                            // The host answered this peer, if not with an offer: a later attempt
                            // may ask again (#49 review).
                            if peer == PeerConnectionId::Audio { &audio } else { &video }
                                .recovery
                                .offer_received();
                        }
                        SignalingFrame::Bye => {
                            crate::log_line!("photon-gstreamer: signaling bye");
                        }
                        _ => {}
                    }
                    // `false` means the driver closed signaling (`bye`, an `error` frame, a
                    // protocol violation) and queued the close with its code. The engine does
                    // not stop here: the outbound arm sends that close and reports it through
                    // `report_socket_loss` like any other, so policy sees the driver's code
                    // (`1000` for `bye` and `taken_over`, `1011` for a host abort) and the
                    // engine stops only for a terminal one. Stopping here instead dropped the
                    // queued close, sent a code-less one, and left policy with no close to act
                    // on. Nothing else queued goes out ahead of that close.
                    if !handle_signal(frame, &mut video, &audio)? {
                        driver_close_queued = true;
                        #[cfg(test)]
                        if let Some(probe) = &probe {
                            probe.driver_close_queued();
                        }
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    let code = frame.as_ref().map(|frame| u16::from(frame.code)).unwrap_or(1000);
                    crate::log_line!("photon-gstreamer: signaling closed: code={code}");
                    websocket = None;
                    if !close_observed {
                        requested_stop = report_socket_loss(&video, &audio, &observer, &telemetry, code);
                        close_observed = true;
                    }
                }
                Some(Ok(_)) => {} // tungstenite automatically sends protocol Pong on next read.
                Some(Err(_)) | None => {
                    websocket = None;
                    if !close_observed {
                        requested_stop = report_socket_loss(&video, &audio, &observer, &telemetry, 1006);
                        close_observed = true;
                    }
                }
            },
            Some(reason) = audio_fatal_rx.recv() => {
                // Only the video peer decides: an audio peer-connection or pipeline failure is
                // recorded and surfaced as a non-fatal "continuing without sound" problem without
                // tearing down healthy video.
                crate::log_line!(
                    "photon-gstreamer: audio pipeline failed (non-fatal, continuing without sound): {}",
                    reason.message()
                );
                if let Some(telemetry) = &telemetry {
                    telemetry.event(CandidateEvent::Diagnostic {
                        message: format!("audio peer failed: {}", reason.message()),
                    });
                    if !audio_failed_reported {
                        audio_failed_reported = true;
                        telemetry.event(CandidateEvent::RecoveryExhausted {
                            peer: PeerConnection::Audio,
                            attempts: 0,
                        });
                    }
                }
            },
            Some(reason) = fatal_rx.recv() => {
                // Reported as a real `Failed`, with its kind, before the error unwinds. Until
                // now a fatal left only a `Diagnostic("media pipeline failed")` behind, so
                // policy could not tell an unplayable codec from a dropped socket and a harness
                // run that had refused the stream still finished as a pass.
                if let Some(telemetry) = &telemetry {
                    telemetry.event(CandidateEvent::Failed {
                        message: reason.message().to_owned(),
                        kind: reason.kind(),
                    });
                }
                return Err(anyhow::anyhow!(reason.message().to_owned()));
            },
            _ = &mut open_restart_timer, if !open_restart_hints_sent && request_offers.contains(&true) && websocket.is_some() => {
                // CONNECT-SPEC step 7 is explicit: a fresh launch's socket MUST NOT see any
                // client frame before the first offer — the host already has the outstanding
                // offer buffered and sends it unprompted the moment it learns the client
                // attached. A fresh launch must therefore never send this restart hint.
                //
                // A reconnect to an already-running session (step 8, replacement coordinates
                // from `POST /v1/sessions/{id}/signaling-token`) calls for it only when the media
                // path needs offers: new peer connections, or a media recovery whose requests
                // were lost with the old socket. An in-place re-attach keeps peer connections
                // that never stopped carrying media and MUST NOT send it (`signaling.md`,
                // "Signaling loss with the media path intact"; P06-013). `request_offers`
                // carries that decision; this arm is skipped by the `if` guard above otherwise.
                let mut requested = Vec::new();
                for (index, peer) in [PeerConnectionId::Video, PeerConnectionId::Audio]
                    .into_iter()
                    .enumerate()
                {
                    let pipeline = if peer == PeerConnectionId::Audio {
                        &audio
                    } else {
                        &video
                    };
                    if send_open_restart_hint(
                        peer,
                        pipeline,
                        &video.signal_tx,
                        request_offers[index],
                        offer_seen[index],
                    )? {
                        requested.push(peer.as_str());
                    }
                }
                if !requested.is_empty() {
                    crate::log_line!(
                        "photon-gstreamer: signaling open restart hints sent for {} (reattach)",
                        requested.join(" and ")
                    );
                }
                open_restart_hints_sent = true;
            }
            _ = &mut startup_video_restart_timer, if !startup_video_restart_checked && websocket.is_some() => {
                if first_frame.load(Ordering::SeqCst) {
                    startup_video_restart_checked = true;
                } else if !may_request_restart(
                    offer_seen[VIDEO_SIGNAL_INDEX],
                    video.answer_sent(),
                    startup_restart_deferrals,
                ) {
                    // An offer arrived and has not been answered, so there is no negotiation to
                    // restart — and asking anyway is actively harmful: the host re-offers, that
                    // re-offer lands inside the outstanding `create-answer`, and webrtcbin
                    // abandons the promise. Wait another interval; this nudge exists for a
                    // *stalled* negotiation, not for one still in progress.
                    startup_restart_deferrals += 1;
                    crate::log_line!(
                        "photon-gstreamer: no first video frame after {} ms, but the video answer \
                         is still outstanding; deferring the startup ICE restart ({}/{})",
                        STARTUP_VIDEO_RESTART_AFTER.as_millis(),
                        startup_restart_deferrals,
                        MAX_ANSWER_WAIT_DEFERRALS,
                    );
                    startup_video_restart_timer =
                        Box::pin(tokio::time::sleep(STARTUP_VIDEO_RESTART_AFTER));
                } else {
                    startup_video_restart_checked = true;
                    // Audio can become audible while a video offer/ICE path has stalled. Request
                    // a fresh video negotiation once instead of leaving the player indefinitely
                    // behind its launch overlay.
                    crate::log_line!(
                        "photon-gstreamer: no first video frame after {} ms; requesting video ICE restart",
                        STARTUP_VIDEO_RESTART_AFTER.as_millis()
                    );
                    let _ = video.request_restart_ice()?;
                }
            }
            _ = &mut first_frame_timeout, if !first_frame_settled && websocket.is_some() => {
                if first_frame.load(Ordering::SeqCst) {
                    first_frame_settled = true;
                } else if !may_request_restart(
                    offer_seen[VIDEO_SIGNAL_INDEX],
                    video.answer_sent(),
                    first_frame_deferrals,
                ) {
                    // Same reason as the startup nudge: restarting ICE before the offer has been
                    // answered makes the host re-offer into the outstanding `create-answer`, and
                    // the answer that would have unblocked this is the one that gets abandoned.
                    // Re-arm without spending an attempt.
                    first_frame_deferrals += 1;
                    crate::log_line!(
                        "photon-gstreamer: no first video frame after {} ms, but the video answer \
                         is still outstanding; re-arming without a restart ({}/{})",
                        config.first_frame_timeout.as_millis(),
                        first_frame_deferrals,
                        MAX_ANSWER_WAIT_DEFERRALS,
                    );
                    first_frame_timeout =
                        Box::pin(tokio::time::sleep(config.first_frame_timeout));
                } else {
                    // MED-10 + review items 7/8: a slow start asks for one more negotiation and
                    // re-arms. It keeps no budget of its own — the ICE ladder owns the bound, and
                    // reports `RecoveryExhausted` when it is spent. A restart already in flight
                    // returns `false` here, so waiting on it costs nothing.
                    let issued = video.request_restart_ice()?;
                    crate::log_line!(
                        "photon-gstreamer: no first video frame after {} ms; restart_issued={issued}",
                        config.first_frame_timeout.as_millis(),
                    );
                    first_frame_timeout =
                        Box::pin(tokio::time::sleep(config.first_frame_timeout));
                }
            }
            _ = ticker.tick() => {
                // One ping per tick, and only while the channel is open — pinging a closed
                // channel would queue send failures rather than measure anything.
                if input_channel.lock().is_ok_and(|slot| slot.is_some()) {
                    if let Some(ping) = input_probe.next_ping(started.elapsed()) {
                        send_input(&input_channel, &ping);
                    }
                }
                // #64: media on the video peer (RTP or input pongs), socket or no socket, so an
                // outage's length survives an in-place re-attach. A peer that reported `Failed`
                // and has heard nothing for longer than the host's ICE lasts goes to new peer
                // connections now, in this tick's `service`, rather than through `restart_ice`
                // attempts that cannot work.
                //
                // The same reading goes to policy's `Playing` stall watchdog, which cannot time
                // decoded frames (a static screen sends none): not before the input channel
                // has answered once (`MediaHeard::observe_and_report`).
                video_heard.observe_and_report(
                    video.video_flow().map(|flow| flow.rtp_packets),
                    input_probe.answered(),
                    &video.recovery,
                    telemetry.as_ref(),
                );
                if video_heard.may_end_recovery(&video.recovery)
                    && video.end_recovery_if_host_ice_lost()
                {
                    crate::log_line!(
                        "photon-gstreamer: video ICE failed and nothing heard for {} s; new peer connections",
                        video.recovery.host_ice_lost_after.as_secs(),
                    );
                }
                video.service()?;
                // Android's decoder thread cannot say itself that it hangs
                // (`media_android::decode_loop`).
                #[cfg(all(target_os = "android", feature = "gstreamer-android"))]
                if let Some(pacer) = &video.present_pacer {
                    pacer.watch();
                }
                if let Err(error) = audio.service() {
                    crate::log_line!(
                        "photon-gstreamer: audio service failed (non-fatal, continuing without sound): {error:#}"
                    );
                }
                // MED-18: both peer connections are instrumented, so a bake-off is never
                // measured on one side only.
                video.poll_stats();
                audio.poll_stats();
                // #42: the two ways a playing video stops while its peer still reads connected.
                // Only once it has played: before that the first-frame watchdogs own recovery.
                if websocket.is_some() && first_frame.load(Ordering::SeqCst) {
                    let flow = video.video_flow();
                    let action = video_watch.observe(flow, input_probe.answered(), started.elapsed());
                    // Frames decoded from packets that arrived since the last tick prove the path
                    // recovered. A restart the watch asked for while ICE kept reading `Connected`
                    // raises no `connection-state` change and, on macOS, no selected-pair change,
                    // so without this its ladder timed out over healthy video and ended the
                    // session (#42 retest).
                    // Only once the attempt has been seen in flight for a whole tick, so the
                    // frames counted are ones that arrived after it was armed, not the last of
                    // the stream before the drop.
                    let in_flight = video.recovery.active.load(Ordering::SeqCst);
                    let armed_a_tick_ago = in_flight && recovery_seen_in_flight;
                    recovery_seen_in_flight = in_flight;
                    if action.flowing
                        && armed_a_tick_ago
                        && signaling::complete_recovery(
                            PeerConnectionId::Video,
                            &video.observer,
                            video.telemetry.as_ref(),
                            &video.recovery,
                        )
                    {
                        crate::log_line!("photon-gstreamer: video recovery completed by decoded frames");
                    }
                    if action.keyframe {
                        let handled = video.request_keyframe();
                        keyframe_requests += 1;
                        // The first of a stall, then one line in ten: it repeats each second.
                        if keyframe_requests % 10 == 1 {
                            crate::log_line!(
                                "photon-gstreamer: video packets arrive but the decoder makes no frame; keyframe requested handled={handled} requests={keyframe_requests} pli_sent={:?} flow={flow:?}",
                                video.stats().pli_count,
                            );
                        }
                    }
                    if action.keyframe_ignored {
                        // The ladder's next rung (#49): keyframe, ICE restart, new peer
                        // connections (policy's, on `RecoveryExhausted`), fail.
                        let issued = video.request_restart_ice()?;
                        crate::log_line!(
                            "photon-gstreamer: keyframe requests unanswered for {} ms; restart_issued={issued}",
                            telemetry::KEYFRAME_IGNORED_AFTER.as_millis(),
                        );
                    }
                    if action.restart {
                        let issued = video.request_restart_ice()?;
                        crate::log_line!(
                            "photon-gstreamer: no video packets or input pongs for {} ms while connected; restart_issued={issued}",
                            telemetry::VIDEO_SILENT_RESTART_AFTER.as_millis(),
                        );
                    }
                } else {
                    // Skipped ticks see nothing of an attempt; the next one must start over.
                    recovery_seen_in_flight = false;
                }
                // `drain` decides what the controller may see; see `PresentHealth::drain`.
                playout.sample(present_health.drain());
                let series = present_health.series();
                if series != reported_present_series {
                    reported_present_series = series;
                    crate::log_line!(
                        "photon-gstreamer: playout controller adapting on {} cadence",
                        series.label()
                    );
                    if let Some(telemetry) = &telemetry {
                        telemetry.event(CandidateEvent::Diagnostic {
                            message: format!(
                                "playout health series = {} ({})",
                                series.label(),
                                match series {
                                    PresentSeries::Scanout => platform::scanout_series_source(),
                                    PresentSeries::SubmitFallback =>
                                        "no display present; present-worker submit cadence",
                                    PresentSeries::None => "no frames presented yet",
                                }
                            ),
                        });
                    }
                }
                let elapsed = started.elapsed();
                if elapsed >= next_playout_eval {
                    next_playout_eval = elapsed + crate::playout::EVAL_INTERVAL;
                    if let Some(change) = playout.evaluate(elapsed) {
                        // Video only: audio holds the delay budget's depth for the session.
                        video.apply_playout_target(change.to_ms);
                        let stats = video.stats();
                        let series = present_health.series();
                        crate::log_line!(
                            "photon-gstreamer: playout {} -> {} ms ({:?}) series={} held_ms={:?} loss={:?} rtt_ms={:?} nack={:?}",
                            change.from_ms,
                            change.to_ms,
                            change.reason,
                            series.label(),
                            video.held_depth_ms(),
                            stats.packets_lost,
                            stats.rtt_ms,
                            stats.nack_count,
                        );
                        if let Some(telemetry) = &telemetry {
                            // The series is part of the claim, not a footnote: a target that
                            // descended on submit cadence was adapted without a screen, and the
                            // evidence has to say so wherever the trajectory is read.
                            telemetry.event(CandidateEvent::Diagnostic {
                                message: format!(
                                    "playout target {} -> {} ms ({:?}, series={})",
                                    change.from_ms,
                                    change.to_ms,
                                    change.reason,
                                    series.label(),
                                ),
                            });
                        }
                    }
                }

                // #168: advance the underrun detector *before* the metrics are published, not
                // after. The detector is the underrun metric's source, so polling second published
                // the previous tick's count -- an off-by-one-second lag that would have shown up
                // as a dropout landing a tick late in every trace it was compared against.
                // Unconditional, because the metric cannot depend on whether tracing is on.
                if let Some(trace) = audio.audio_probe.poll() {
                    if audio_trace {
                        crate::log_line!("photon-gstreamer: audio-trace {trace}");
                    }
                }

                if let Some(telemetry) = &telemetry {
                    if let Some(depth_ms) = audio.audio_probe.depth_ms() {
                        telemetry.metric(
                            MetricName::AudioQueueDepthMs,
                            crate::media_candidate::MeasurementSource::AudioAdapter,
                            depth_ms,
                        );
                    }
                    telemetry.metric(
                        MetricName::AudioUnderruns,
                        crate::media_candidate::MeasurementSource::AudioAdapter,
                        audio.audio_probe.underruns() as f64,
                    );
                    // Published alongside, never instead of: the two series answering "was audio
                    // lost" and "did the queue oscillate" is the whole point of #168, and a run
                    // reporting only one of them cannot distinguish the two again.
                    telemetry.metric(
                        MetricName::AudioQueueUnderruns,
                        crate::media_candidate::MeasurementSource::AudioAdapter,
                        audio.audio_probe.queue_empties() as f64,
                    );
                    // How much was lost, alongside how many times it broke. One permanent stall
                    // and forty separate glitches have the same shape in a count and completely
                    // different shapes here.
                    telemetry.metric(
                        MetricName::AudioStalledMs,
                        crate::media_candidate::MeasurementSource::AudioAdapter,
                        audio.audio_probe.stalled_ms(),
                    );
                }
                audio_diag_previous =
                    log_audio_diagnostics(&audio, audio_diag_previous, playout.target_ms());
                // #329: the decoder stall, once per session, where a run's telemetry can see it.
                if let Some(report) = audio.audio_probe.take_stall_report() {
                    if let Some(telemetry) = &telemetry {
                        telemetry.event(CandidateEvent::Diagnostic { message: report });
                    }
                }

                if let Some(watch) = &audio_output_watch {
                    let removed = watch.removed_uids();
                    if let Some(selected) = audio.audio_probe.selected_output() {
                        if removed.iter().any(|uid| uid == &selected) {
                            crate::log_line!(
                                "photon-gstreamer: audio output device {selected} was removed; \
                                 falling back to the system default"
                            );
                            audio.set_audio_output(None);
                        }
                    }
                }

                // NCR-14 mic removal / review #163: the engine-side half of `crate::player::
                // microphone_still_present` -- mirrors the audio-output-watch block immediately
                // above, filtered to the selected *input* device instead, but the "is it still
                // present" decision itself is the real policy-layer pure function (not a
                // re-implementation of it), called against `known_input_uids` -- this block's own
                // job is draining the bus, keeping that list current, and acting on the verdict.
                // Gated on `has_microphone_branch()`: a session with no mic branch at all has a
                // legitimately empty `known_input_uids` derived from nothing, and
                // `microphone_still_present` now correctly reads an empty list as "not present"
                // (review #163) -- without this gate that would fire a spurious removal for a mic
                // that was never negotiated.
                if let Some(watch) = &microphone_input_watch {
                    if audio.has_microphone_branch() {
                        let (removed, added) = watch.removed_and_added_uids();
                        for uid in &removed {
                            known_input_uids.retain(|known| known != uid);
                        }
                        for uid in &added {
                            if !known_input_uids.contains(uid) {
                                known_input_uids.push(uid.clone());
                            }
                        }

                        let selected = audio.selected_microphone_device();
                        if !microphone_marked_unavailable {
                            if !crate::player::microphone_still_present(
                                selected.as_deref(),
                                &known_input_uids,
                            ) {
                                crate::log_line!(
                                    "photon-gstreamer: microphone device {selected:?} was                                      removed (known inputs now {known_input_uids:?}); stopping                                      the microphone branch"
                                );
                                audio.microphone_device_removed();
                                microphone_marked_unavailable = true;
                            }
                        } else if !added.is_empty() {
                            crate::log_line!(
                                "photon-gstreamer: a microphone input device is available again                                  ({added:?}); re-arming (capture stays off until explicitly enabled)"
                            );
                            audio.microphone_device_available();
                            microphone_marked_unavailable = false;
                        }
                    } else {
                        // No branch, nothing to watch -- drain the bus anyway so it does not
                        // accumulate unread messages for the lifetime of a mic-less session, and
                        // keep `known_input_uids` current in case a mic negotiates in later (it
                        // never does mid-session today, but draining is free either way).
                        let (removed, added) = watch.removed_and_added_uids();
                        for uid in &removed {
                            known_input_uids.retain(|known| known != uid);
                        }
                        for uid in &added {
                            if !known_input_uids.contains(uid) {
                                known_input_uids.push(uid.clone());
                            }
                        }
                    }
                }

                let (freeze_count, total_freeze_ms) = present_health.totals();
                let held_ms = video.held_depth_ms();
                if let Some(telemetry) = &telemetry {
                    // The receive-side facts a HUD needs to tell a shallow buffer from a host
                    // encode spike. They were already being read here for the playout controller
                    // and the latency report; publishing them as samples is what lets policy
                    // aggregate them without a second stats path.
                    let internal = crate::media_candidate::MeasurementSource::CandidateInternal;
                    if let Some(freeze_count) = freeze_count {
                        telemetry.metric(MetricName::FreezeCount, internal, f64::from(freeze_count));
                    }
                    telemetry.metric(
                        MetricName::JitterTargetMs,
                        internal,
                        f64::from(playout.target_ms()),
                    );
                    // Absent until the buffer has emitted a packet: no sample rather than a zero.
                    if let Some(held_ms) = held_ms {
                        telemetry.metric(MetricName::JitterHeldMs, internal, held_ms);
                    }
                    let stats = video.stats();
                    if let Some(packets_lost) = stats.packets_lost {
                        telemetry.metric(MetricName::PacketsLost, internal, packets_lost as f64);
                    }
                    if let Some(nack_count) = stats.nack_count {
                        telemetry.metric(MetricName::NackCount, internal, nack_count as f64);
                    }
                    // NEEDS CORE #3: webrtcbin has no dedicated bitrate stat, so the live receive
                    // rate is derived the same way the browser's `getStats()`-based readout is —
                    // differencing the cumulative `bytes-received` counter against the wall-clock
                    // interval between two polls. The first reading after (re)start, and any
                    // reading where the counter went backwards (a restarted peer connection),
                    // publishes nothing rather than a fabricated or negative rate.
                    if let Some(bytes_received) = stats.bytes_received {
                        let now = started.elapsed();
                        if let Some((last_at, last_bytes)) = last_bitrate_sample {
                            let elapsed_secs = now.saturating_sub(last_at).as_secs_f64();
                            if bytes_received >= last_bytes && elapsed_secs > 0.0 {
                                let delta_bits = (bytes_received - last_bytes) as f64 * 8.0;
                                let kbps = delta_bits / elapsed_secs / 1000.0;
                                telemetry.metric(MetricName::ReceivedBitrateKbps, internal, kbps);
                            }
                        }
                        last_bitrate_sample = Some((now, bytes_received));
                    }
                    // PR #177 review: video only, and deliberately.
                    //
                    // Audio negotiates ULPFEC too, so the first cut published both peers under
                    // the same two series names. That is unreadable: a metric series is a
                    // sequence of `(t, value)` samples with no peer dimension, and the harness
                    // reduces each one by `max` over the window. With two monotonic counters
                    // interleaved under one name the reported figure is
                    // `max(video_total, audio_total)` -- neither peer's number, and not their
                    // sum. A reader could not tell which peer recovered anything, or whether the
                    // series had simply been overwritten.
                    //
                    // The alternative -- `FecRecoveredAudio`/`FecUnrecoveredAudio` -- doubles the
                    // metric surface for the peer whose loss nobody is diagnosing: #160 exists to
                    // explain video loss (the 1080p60 stream is what saturates the link and what
                    // a player sees break up), and audio is a ~50 kbit/s trickle whose recovery
                    // has never been the question. If it becomes one, that is two more names in
                    // `MetricName` and no change to anything here.
                    if let Some(fec) = video.fec_counters() {
                        telemetry.metric(MetricName::FecRecovered, internal, fec.recovered as f64);
                        telemetry.metric(
                            MetricName::FecUnrecovered,
                            internal,
                            fec.unrecovered as f64,
                        );
                    }
                }
                let snapshot = latency.lock().ok().and_then(|mut instrument| {
                    instrument.set_jitter(JitterSnapshot {
                        buffer_ms: held_ms,
                        target_ms: Some(f64::from(playout.target_ms())),
                        minimum_ms: Some(f64::from(crate::playout::PLAYOUT_FLOOR_MS)),
                        freeze_count,
                        total_freeze_ms,
                    });
                    (instrument.frames() > 0).then(|| instrument.snapshot())
                });
                if let Some(instrument) = snapshot {
                    observer.on_latency(instrument.summarize(elapsed));
                }
            }
        }
    }

    drop(connecting);
    if let Some(mut socket) = websocket {
        let _ = tokio::time::timeout(
            Duration::from_millis(200),
            socket.send(Message::Close(None)),
        )
        .await;
    }
    video.shutdown();
    audio.shutdown();
    let report = latency
        .lock()
        .ok()
        .map(|instrument| instrument.snapshot())
        .map(|instrument| instrument.summarize(started.elapsed()));
    let software_frames = cpu_maps.load(Ordering::Relaxed);
    crate::log_line!(
        "photon-gstreamer: teardown complete software_fallback_frames={software_frames}"
    );
    if let Some(telemetry) = &telemetry {
        // `FullFrameCpuCopies` is emitted per frame by the present worker with the copy count that
        // frame actually cost; this event records how many frames took the software path at all,
        // so a run that was entirely zero-copy says so unambiguously.
        telemetry.event(CandidateEvent::Diagnostic {
            message: format!(
                "presentation path: {software_frames} frame(s) took the software CPU-copy fallback \
                 (0 means every presented frame took {} with no full-frame CPU map, readback or \
                 upload)",
                platform::zero_copy_path()
            ),
        });
    }
    observer.on_ended(report);
    Ok(())
}

fn send_input(channel: &Arc<Mutex<Option<gst_webrtc::WebRTCDataChannel>>>, json: &str) {
    let sent = channel
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|dc| dc.send_string_full(Some(json))))
        .is_some_and(|result| result.is_ok());
    if !sent && std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
        crate::log_line!("photon-gstreamer: input channel not open; event dropped");
    }
}

struct CandidateObserver {
    telemetry: CandidateTelemetry,
    reattaching: AtomicBool,
    first_metric_emitted: AtomicBool,
}

impl CandidateObserver {
    fn new(telemetry: CandidateTelemetry) -> Self {
        Self {
            telemetry,
            reattaching: AtomicBool::new(false),
            first_metric_emitted: AtomicBool::new(false),
        }
    }
}

impl CandidateObserver {
    /// Publish the time-to-first-frame exactly once, from whichever caller gets there first.
    ///
    /// Two do: the engine, at the moment the frame exists, and the next latency report a second
    /// later. The engine's call is the one that matters for a short session -- the report cadence
    /// is once a second, so a session that ends soon after its first frame used to decode one and
    /// publish no measurement of it (#153). The latency path stays because it is the only source
    /// for an engine that does not call the hook, and because a redundant publisher of a value
    /// this cheap costs nothing.
    ///
    /// Which clock produced the number is part of the number. A first frame timed at
    /// `CAMetalDrawable.presentedTime` is the presentation adapter's measurement; the submit-side
    /// fallback, used when nothing has been scanned out, is the candidate's own. Reporting both
    /// under one source would let a displayless run present a submit time as a time-to-glass.
    fn emit_first_frame(
        &self,
        first_frame_ms: u64,
        clock: crate::media_shared::latency::FirstFrameClock,
    ) {
        if self
            .first_metric_emitted
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.telemetry.metric(
            MetricName::FirstFrameMs,
            clock.source(),
            first_frame_ms as f64,
        );
    }
}

impl SessionObserver for CandidateObserver {
    fn on_conn_event(&self, event: ConnEvent) {
        match event {
            ConnEvent::FirstFrame if self.reattaching.swap(false, Ordering::SeqCst) => {
                self.telemetry.event(CandidateEvent::Reattached);
            }
            ConnEvent::FullDrop => self.telemetry.event(CandidateEvent::Diagnostic {
                message: "media transport dropped".into(),
            }),
            ConnEvent::TakenOver => self.telemetry.event(CandidateEvent::Diagnostic {
                message: "session taken over by another client".into(),
            }),
            // A terminal event, not a diagnostic (accreleus/photon#205): this is the engine's own
            // task ending with nothing built — init, a required element, or pipeline construction
            // failed, or the task panicked doing it. Reported as `Diagnostic` here, this reached
            // the log and nowhere else; the policy never learned the launch could not proceed, and
            // waited on peer connections an engine that no longer existed was never going to
            // report. `Failed` reaches `apply_media_event`, which routes `Pipeline` through
            // `fail_media_stage` — a `LaunchStage::Engine` failure during a launch, an ordinary
            // mid-session drop once one has played.
            ConnEvent::Failed(message) => self.telemetry.event(CandidateEvent::Failed {
                message,
                kind: crate::media_candidate::FailureKind::Pipeline,
            }),
            _ => {}
        }
    }

    fn on_ended(&self, _report: Option<crate::media_shared::latency::LatencyReport>) {}

    fn on_latency(&self, report: crate::media_shared::latency::LatencyReport) {
        if let Some(value) = report.first_frame_ms {
            // The report carries the label; the instrument is the one that knows the clock, and
            // it is the same value either way.
            self.emit_first_frame(value, report.first_frame_clock);
        }
    }

    fn on_first_frame_measured(
        &self,
        first_frame_ms: u64,
        clock: crate::media_shared::latency::FirstFrameClock,
    ) {
        self.emit_first_frame(first_frame_ms, clock);
    }
}

/// NCR-04 adapter around the exact GStreamer engine used by the macOS shell.
pub struct GstreamerCandidate {
    runtime: Option<CandidateRuntime>,
    session: Option<InteractiveSession>,
    attached: Option<CandidateMediaSession>,
    output: Arc<Mutex<CandidateOutput>>,
    observed: Arc<ObservedTotals>,
    observer: Option<Arc<CandidateObserver>>,
    /// Identity read off the runtime that actually loaded, at `configure` time (MED-23).
    identity: Option<CandidateIdentity>,
    /// An app swap awaiting proof of continuity (MED-24).
    swap_watch: Option<SwapWatch>,
    /// Metric samples the bounded telemetry ring has evicted (MED-21). Reported as a
    /// `Diagnostic` event on every drain so a truncated distribution is visible in the evidence.
    metrics_discarded: Arc<AtomicU64>,
    /// The present pacing the shell last asked for, applied to every session this candidate
    /// attaches (#330). A shell arms pacing at the first display tick after its layer attaches,
    /// which is usually before the engine has a session: dropping that request left the first
    /// frames presenting unpaced until the next re-arm at `Playing`.
    present_paced: Option<bool>,
    /// The session's media while it runs over WebTransport (OF2-P). `session` is `None` then;
    /// a fallback replaces this with a WebRTC `session` for the same `attached`.
    #[cfg(all(target_os = "macos", feature = "webtransport"))]
    wt: Option<wt_media::WtMedia>,
}

/// What was true at the instant of an app swap, so continuity can be *observed* rather than
/// asserted (MED-24).
///
/// `swap` is defined by `signaling.md` as producing no new offer, answer, ICE, or DataChannel:
/// only the pixels entering the encoder change. Continuity therefore means frames kept arriving
/// and nothing renegotiated.
#[derive(Debug, Clone, Copy)]
struct SwapWatch {
    frames_at_swap: u64,
    negotiations_at_swap: u64,
    observed_at: Instant,
}

/// How long a swap has to produce a frame before it is reported as a stall rather than silently
/// waited on forever.
const SWAP_CONTINUITY_DEADLINE: Duration = Duration::from_secs(3);

/// How long after a WebTransport attach the launch's signaling token is still used for a
/// fallback. The token's TTL is 60 s from its mint (`signaling.md`), which came just before the
/// attach; the margin covers that gap and the socket's own connect.
#[cfg(all(target_os = "macos", feature = "webtransport"))]
const LAUNCH_SIGNALING_FRESH: Duration = Duration::from_secs(45);
/// Presented frames after the swap that count as "the stream kept running".
const SWAP_CONTINUITY_FRAMES: u64 = 2;

impl Default for GstreamerCandidate {
    fn default() -> Self {
        Self {
            runtime: None,
            session: None,
            attached: None,
            output: Arc::new(Mutex::new(CandidateOutput::default())),
            observed: Arc::new(ObservedTotals::default()),
            observer: None,
            identity: None,
            swap_watch: None,
            metrics_discarded: Arc::new(AtomicU64::new(0)),
            present_paced: None,
            #[cfg(all(target_os = "macos", feature = "webtransport"))]
            wt: None,
        }
    }
}

impl GstreamerCandidate {
    pub fn new() -> Self {
        Self::default()
    }

    /// A lock-free hot-path handle onto the running session, if there is one (MED-08).
    pub fn handle(&self) -> Option<SessionHandle> {
        self.session.as_ref().map(InteractiveSession::handle)
    }

    /// Begin teardown without waiting for it.
    pub fn signal_stop(&self) {
        if let Some(session) = &self.session {
            session.signal_stop();
        }
    }

    /// Decide whether a pending app swap has been proven continuous (MED-24).
    ///
    /// Returns `Some` exactly once per swap: `SwapContinuous` when frames kept arriving and
    /// nothing renegotiated, or a `Diagnostic` naming which of the two failed. `None` while the
    /// swap window is still open.
    fn swap_verdict(&mut self) -> Option<CandidateEvent> {
        let watch = self.swap_watch?;
        let frames = self.observed.presented_frames.load(Ordering::SeqCst);
        let negotiations = self.observed.negotiations.load(Ordering::SeqCst);
        if negotiations > watch.negotiations_at_swap {
            self.swap_watch = None;
            return Some(CandidateEvent::Diagnostic {
                message: format!(
                    "app swap renegotiated: {} signaling event(s) crossed the swap window",
                    negotiations - watch.negotiations_at_swap
                ),
            });
        }
        if frames >= watch.frames_at_swap + SWAP_CONTINUITY_FRAMES {
            self.swap_watch = None;
            return Some(CandidateEvent::SwapContinuous);
        }
        if watch.observed_at.elapsed() >= SWAP_CONTINUITY_DEADLINE {
            self.swap_watch = None;
            return Some(CandidateEvent::Diagnostic {
                message: format!(
                    "app swap presented {} frame(s) in {} ms; continuity unproven",
                    frames - watch.frames_at_swap,
                    SWAP_CONTINUITY_DEADLINE.as_millis(),
                ),
            });
        }
        None
    }

    /// A rebuild is replacing the current run: fence what it reports ([`CandidateTelemetry::retire`])
    /// and restart the swap watch's frame count, so frames the old run presented after the watch
    /// opened never count toward the replacement's continuity. The count is read after `retire`,
    /// which holds the output lock while it stops the old run counting.
    fn retire_run(&mut self) {
        if let Some(observer) = &self.observer {
            observer.telemetry.retire();
        }
        if let Some(watch) = self.swap_watch.as_mut() {
            watch.frames_at_swap = self.observed.presented_frames.load(Ordering::SeqCst);
        }
    }

    fn telemetry(&self, runtime: &CandidateRuntime) -> CandidateTelemetry {
        CandidateTelemetry {
            output: self.output.clone(),
            runtime: runtime.clone(),
            observed: self.observed.clone(),
            discarded: self.metrics_discarded.clone(),
            retired: Arc::new(AtomicBool::new(false)),
            replaced: Arc::new(AtomicBool::new(false)),
            displaced: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Starts the session's media over WebTransport (OF2-P). The WebRTC `signaling` in
    /// `attached` stays for the fallback.
    #[cfg(all(target_os = "macos", feature = "webtransport"))]
    fn start_webtransport(
        &mut self,
        attached: CandidateMediaSession,
    ) -> Result<(), CandidateFailure> {
        let runtime = self
            .runtime
            .clone()
            .ok_or_else(|| CandidateFailure::Contract("candidate was not configured".into()))?;
        let telemetry = self.telemetry(&runtime);
        let observer = Arc::new(CandidateObserver::new(telemetry.clone()));
        let shell_observer: Arc<dyn SessionObserver> = observer.clone();
        let media = wt_media::WtMedia::start(
            &attached,
            runtime.surface,
            shell_observer,
            telemetry,
            runtime.config,
        )?;
        if let Some(paced) = self.present_paced {
            media.set_present_pacing(paced);
        }
        self.wt = Some(media);
        self.attached = Some(attached);
        self.observer = Some(observer);
        Ok(())
    }

    /// Leaves WebTransport for WebRTC (OF2-P §9). Inside the launch token's TTL the engine
    /// attaches the launch's signaling itself; past it, that token is dead, so the event asks
    /// policy for a fresh one (`needs_signaling`) and the session waits for its `Reattach`.
    #[cfg(all(target_os = "macos", feature = "webtransport"))]
    fn fall_back_to_webrtc(
        &mut self,
        reason: &'static str,
        cause: String,
        token_fresh: bool,
        events: &mut Vec<CandidateEvent>,
    ) {
        crate::log_line!(
            "photon-webtransport: falling back to WebRTC ({reason}{}): {cause}",
            if token_fresh {
                ""
            } else {
                ", minting signaling"
            }
        );
        events.push(CandidateEvent::TransportFallback {
            reason: reason.to_owned(),
            cause,
            needs_signaling: !token_fresh,
        });
        let Some(attached) = self.attached.as_mut() else {
            return;
        };
        attached.webtransport = None;
        if !token_fresh {
            // Kept for the `Reattach` that brings the new token.
            return;
        }
        let Some(attached) = self.attached.take() else {
            return;
        };
        let reattach = attached.reattach;
        if let Err(error) = self.start_attached(attached, reattach) {
            events.push(CandidateEvent::Failed {
                message: format!("WebRTC fallback failed: {error}"),
                kind: crate::media_candidate::FailureKind::Transport,
            });
        }
    }

    /// A WebTransport session that ended: fall back to WebRTC, or report the end (OF2-P §9).
    #[cfg(all(target_os = "macos", feature = "webtransport"))]
    fn poll_webtransport(&mut self, events: &mut Vec<CandidateEvent>) {
        let Some(outcome) = self.wt.as_ref().and_then(wt_media::WtMedia::outcome) else {
            return;
        };
        let mut token_fresh = true;
        if let Some(media) = self.wt.take() {
            token_fresh = media.age() < LAUNCH_SIGNALING_FRESH;
            media.stop();
        }
        match outcome {
            wt_media::WtOutcome::Fallback { reason, cause } => {
                self.fall_back_to_webrtc(reason, cause, token_fresh, events);
            }
            wt_media::WtOutcome::Ended(close) => {
                use crate::webtransport::session::WtClose;
                // Policy owns what a takeover or an ended session means, as for the signaling
                // socket's close codes (POL-26).
                let code = match &close {
                    WtClose::Bye { reason } if reason == "taken_over" => Some(4410),
                    WtClose::Refused { code, .. } if code == "taken_over" => Some(4410),
                    WtClose::Bye { .. } | WtClose::Refused { .. } => Some(4404),
                    _ => None,
                };
                if let Some(code) = code {
                    events.push(CandidateEvent::CloseObserved { code });
                }
            }
        }
    }

    /// `reattach` is the CONNECT-SPEC step 7/8 distinction: `false` for the original launch
    /// attach (fresh coordinates, no client frame before the offer), `true` for a reconnect to
    /// replacement coordinates minted for an already-launched session (send `restart_ice` for
    /// both peers on socket-open, since the host has no offer buffered for the new socket).
    fn start_attached(
        &mut self,
        attached: CandidateMediaSession,
        reattach: bool,
    ) -> Result<(), CandidateFailure> {
        let runtime = self
            .runtime
            .clone()
            .ok_or_else(|| CandidateFailure::Contract("candidate was not configured".into()))?;
        let connect_url = crate::signaling::authenticated_websocket_url(
            &attached.signaling.url,
            &attached.signaling.token,
        )
        .map_err(CandidateFailure::Contract)?;
        let telemetry = self.telemetry(&runtime);
        let observer = Arc::new(CandidateObserver::new(telemetry.clone()));
        observer.reattaching.store(reattach, Ordering::SeqCst);
        let shell_observer: Arc<dyn SessionObserver> = observer.clone();
        // A new run: new peer connections. Said first, before anything this run reports, so
        // policy stops taking what the replaced run still reports as evidence about this one.
        report_attach_served(&telemetry, true);
        // Put the descriptor the engine is actually starting against into the record. It used to
        // be `1x1`/generation 1 placeholders (MED-12); an attach that follows a surface change
        // carries the updated size and generation, and the evidence should show which.
        telemetry.event(CandidateEvent::Diagnostic {
            message: format!(
                "presentation surface: {:?} {}x{} generation {}",
                runtime.surface.kind,
                runtime.surface.width_px,
                runtime.surface.height_px,
                runtime.surface.generation
            ),
        });
        // Which surface kinds this build can attach to, and what sink each one becomes, is the
        // platform's business: a `CAMetalLayer` on Apple, a GTK paintable on Linux. Everything
        // after this line is the same engine either way.
        let session = platform::start_session(
            connect_url,
            runtime.surface,
            shell_observer,
            telemetry,
            runtime.config,
            reattach,
            SessionTerms::of(&attached),
        )?;
        // Pacing the shell asked for before this session existed (#330).
        if let Some(paced) = self.present_paced {
            session.set_present_pacing(paced);
        }
        self.session = Some(session);
        self.attached = Some(attached);
        self.observer = Some(observer);
        Ok(())
    }
}

impl MediaCandidate for GstreamerCandidate {
    /// MED-23: both strings are read from the runtime that actually loaded, at `configure`
    /// time. Before `configure` there is no loaded runtime to describe, so the identity says so
    /// rather than inventing a revision the evidence record would then attest.
    fn identity(&self) -> CandidateIdentity {
        self.identity
            .clone()
            .unwrap_or_else(|| CandidateIdentity::Live {
                kind: CandidateKind::Gstreamer,
                dependency_revision: "unconfigured".into(),
                presentation_path: "unconfigured".into(),
            })
    }

    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        runtime.surface.validate()?;
        if self.session.is_some() {
            return Err(CandidateFailure::Contract(
                "cannot reconfigure a running candidate".into(),
            ));
        }
        // `Unavailable`, not `Media`: `initialize_gstreamer` is cached in a `OnceLock`, so once it
        // has failed once in this process — `gst::init()` itself, or a `REQUIRED_ELEMENTS` element
        // permanently missing from a broken plugin install — it returns the identical failure on
        // every later call. `is_recoverable()` on `Media` is `true`, which used to leave
        // `ensure_media_configured` retrying this exact same failure every heartbeat forever
        // (accreleus/photon#205) instead of ending the launch with a reason a shell can show.
        initialize_gstreamer().map_err(|error| {
            engine_log(
                LogLevel::Error,
                unusable_engine(UNUSABLE_ELEMENT.get().copied()),
            );
            CandidateFailure::Unavailable(error.to_string())
        })?;
        self.identity = Some(CandidateIdentity::Live {
            kind: CandidateKind::Gstreamer,
            dependency_revision: observed_dependency_revision(),
            presentation_path: observed_presentation_path(runtime.surface.kind),
        });
        self.runtime = Some(runtime);
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        match command {
            CandidateCommand::Attach(session) => {
                if self.session.is_some() {
                    return Err(CandidateFailure::Contract(
                        "candidate already has an attached session".into(),
                    ));
                }
                // `session.reattach` is the coordinates' own provenance (CONNECT-SPEC step 7 vs
                // 8), not "has this candidate attached before" — a cold-process resume takes this
                // `Attach` arm (the candidate has never attached) but still carries replacement
                // coordinates from `mint_signaling` and must still nudge the host on socket open.
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if self.wt.is_some() {
                    return Err(CandidateFailure::Contract(
                        "candidate already has an attached session".into(),
                    ));
                }
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if session.webtransport.is_some() {
                    let fallback = session.clone();
                    return match self.start_webtransport(session) {
                        Ok(()) => Ok(()),
                        Err(error) => {
                            // Could not even start: WebRTC now, as for any connect failure.
                            crate::log_line!(
                                "photon-webtransport: not started ({error}); using WebRTC"
                            );
                            if let Ok(mut output) = self.output.lock() {
                                output.events.push(CandidateEvent::TransportFallback {
                                    reason: "internal".into(),
                                    cause: error.to_string(),
                                    needs_signaling: false,
                                });
                            }
                            let mut session = fallback;
                            session.webtransport = None;
                            let reattach = session.reattach;
                            self.start_attached(session, reattach)
                        }
                    };
                }
                let reattach = session.reattach;
                self.start_attached(session, reattach)
            }
            CandidateCommand::SendInput(payload) => {
                let json = String::from_utf8(payload)
                    .map_err(|error| CandidateFailure::Contract(error.to_string()))?;
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.as_ref() {
                    return media
                        .send_input_json(&json)
                        .map_err(CandidateFailure::Media);
                }
                self.session
                    .as_ref()
                    .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                    .send_input_json(json)
                    .map_err(|error| CandidateFailure::Media(error.to_string()))
            }
            // Over WebTransport the audio has no connection of its own to restart: what is wrong with
            // it (its codec) a restart would not change.
            #[cfg(all(target_os = "macos", feature = "webtransport"))]
            CandidateCommand::RestartIce(PeerConnection::Audio) if self.wt.is_some() => Ok(()),
            CandidateCommand::RestartIce(peer) => {
                let peer_id = match peer {
                    PeerConnection::Video => PeerConnectionId::Video,
                    PeerConnection::Audio => PeerConnectionId::Audio,
                };
                self.session
                    .as_ref()
                    .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                    .restart_ice(peer_id)
                    .map_err(|error| CandidateFailure::Media(error.to_string()))
            }
            CandidateCommand::HoldIceRestarts { peer, duration_ms } => {
                let peer_id = match peer {
                    PeerConnection::Video => PeerConnectionId::Video,
                    PeerConnection::Audio => PeerConnectionId::Audio,
                };
                self.session
                    .as_ref()
                    .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                    .hold_ice_restarts(peer_id, Duration::from_millis(duration_ms))
                    .map_err(|error| CandidateFailure::Media(error.to_string()))
            }
            CandidateCommand::Reattach { signaling, mode } => {
                // A re-attach while WebTransport is live means policy is replacing it: WebRTC.
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.take() {
                    media.stop();
                    let mut attached = self.attached.take().ok_or_else(|| {
                        CandidateFailure::Contract("candidate is not attached".into())
                    })?;
                    attached.signaling = signaling;
                    attached.webtransport = None;
                    // The WebTransport run is replaced like any other: what it still reports is
                    // not the WebRTC run's.
                    self.retire_run();
                    return self.start_attached(attached, true);
                }
                let mut attached = self.attached.clone().ok_or_else(|| {
                    CandidateFailure::Contract("candidate is not attached".into())
                })?;
                let runtime = self.runtime.as_ref().ok_or_else(|| {
                    CandidateFailure::Contract("candidate was not configured".into())
                })?;
                let connect_url =
                    crate::signaling::authenticated_websocket_url(&signaling.url, &signaling.token)
                        .map_err(CandidateFailure::Contract)?;
                // Set before enqueue: a presented frame may race the asynchronous command. Only
                // when the video peer asks for an offer: an in-place re-attach that keeps video
                // reports `Reattached` on socket open, and a flag left set here would swallow a
                // later, unrelated first frame.
                if mode.requests(PeerConnection::Video) {
                    if let Some(observer) = &self.observer {
                        observer.reattaching.store(true, Ordering::SeqCst);
                    }
                }
                let servers_changed = attached.signaling.ice_servers != signaling.ice_servers;
                // Only new server *URLs* justify new peer connections, and only when the media
                // path is gone anyway. The control plane re-mints `ice_servers` with every token,
                // and deployments are told to issue ephemeral TURN credentials, so comparing the
                // credentials too rebuilt the peer connections on every re-attach. On an in-place
                // re-attach that ends the session the re-attach was meant to save (`signaling.md`).
                let rebuild_for_servers =
                    matches!(mode, ReattachMode::REQUEST_ALL | ReattachMode::Rebuild)
                        && ice_server_urls(&attached.signaling.ice_servers)
                            != ice_server_urls(&signaling.ice_servers);
                // #49: the in-place ladder ran out, so these peer connections cannot be repaired;
                // `signaling.md` "PeerConnection loss" replaces them.
                let rebuild_lost = mode == ReattachMode::Rebuild;
                let replaced = !rebuild_for_servers
                    && !rebuild_lost
                    && self.session.as_ref().is_some_and(|session| {
                        session
                            .command_tx
                            .send(Command::Reattach {
                                connect_url,
                                trust: runtime.config.trust.clone(),
                                request_offers: [
                                    mode.requests(PeerConnection::Video),
                                    mode.requests(PeerConnection::Audio),
                                ],
                                ice_servers: servers_changed.then(|| signaling.ice_servers.clone()),
                            })
                            .is_ok()
                    });
                attached.signaling = signaling;
                if replaced {
                    self.attached = Some(attached);
                    // The same run on a replacement socket: the peer connections are kept.
                    if let Some(observer) = &self.observer {
                        report_attach_served(&observer.telemetry, false);
                    }
                    return Ok(());
                }
                // A dead engine cannot receive commands. Changed server URLs on a path that needs
                // new offers anyway get a new webrtcbin: add-turn-server has no clear-all
                // operation for retired servers.
                crate::log_line!(
                    "photon-gstreamer: rebuilding media for {}",
                    if rebuild_for_servers {
                        "changed ICE server URLs"
                    } else if rebuild_lost {
                        "lost peer connections (new peer connections and restart_ice for each)"
                    } else {
                        "ended engine"
                    }
                );
                // The old run's worker can still report while it tears down, into the queue the
                // rebuilt run shares: none of its progress may reach policy as the new run's, and
                // none of its failures, losses or closes may end the new run (#118).
                self.retire_run();
                if let Some(session) = self.session.take() {
                    session.stop_for_rebuild();
                }
                // Another client took the session over, or it ended, before the old run stopped
                // (#125 review). Policy ends the session on the signal it is about to drain; the
                // replacement's token would only displace the client that won.
                if self
                    .observer
                    .as_ref()
                    .is_some_and(|observer| !observer.telemetry.clear_for_replacement())
                {
                    crate::log_line!(
                        "photon-gstreamer: rebuild abandoned; the session was taken over or ended"
                    );
                    return Ok(());
                }
                // New peer connections are the `signaling.md` "PeerConnection loss" path: they
                // need offers whatever `mode` said, so the rebuilt engine asks on open.
                self.start_attached(attached, true)?;
                Ok(())
            }
            CandidateCommand::SetMicrophone { enabled, device_id } => self
                .session
                .as_ref()
                .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                .set_microphone(enabled, device_id)
                .map_err(|error| CandidateFailure::Media(error.to_string())),
            // Pacing commands are advisory and arrive at display rate: a tick landing after
            // teardown (the display link stops asynchronously) is normal, so an unattached
            // candidate drops them rather than reporting a failure the policy would surface as a
            // visible problem.
            CandidateCommand::SetPresentPacing(enabled) => {
                // Remembered, so a session attached after the request starts paced (#330).
                self.present_paced = Some(enabled);
                if let Some(session) = self.session.as_ref() {
                    session.set_present_pacing(enabled);
                }
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.as_ref() {
                    media.set_present_pacing(enabled);
                }
                Ok(())
            }
            CandidateCommand::PresentTick => {
                if let Some(session) = self.session.as_ref() {
                    session.present_tick();
                }
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.as_ref() {
                    media.present_tick();
                }
                Ok(())
            }
            CandidateCommand::ReconfigureSurface {
                width_px,
                height_px,
                generation,
            } => {
                if let Some(session) = self.session.as_ref() {
                    session.reconfigure_surface(width_px, height_px, generation);
                }
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.as_ref() {
                    media.reconfigure_surface(width_px, height_px, generation);
                }
                Ok(())
            }
            CandidateCommand::SetAudioOutput { device_uid } => self
                .session
                .as_ref()
                .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                .set_audio_output(device_uid)
                .map_err(|error| CandidateFailure::Media(error.to_string())),
            #[cfg(all(target_os = "macos", feature = "webtransport"))]
            CandidateCommand::RebindSurface(surface) if self.wt.is_some() => {
                self.wt.as_ref().expect("checked").rebind_surface(&surface)
            }
            #[cfg(all(target_os = "macos", feature = "webtransport"))]
            CandidateCommand::HoldStreamAudio(held) if self.wt.is_some() => {
                self.wt.as_ref().expect("checked").hold_stream_audio(held);
                Ok(())
            }
            CandidateCommand::HoldStreamAudio(held) => self
                .session
                .as_ref()
                .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                .hold_stream_audio(held)
                .map_err(|error| CandidateFailure::Media(error.to_string())),
            CandidateCommand::RebindSurface(surface) => self
                .session
                .as_ref()
                .ok_or_else(|| CandidateFailure::Contract("candidate is not attached".into()))?
                .rebind_surface(surface)
                .map_err(|error| CandidateFailure::Media(error.to_string())),
            CandidateCommand::SourceSwapped { .. } => {
                // MED-24: record what was true at the swap. `SwapContinuous` is emitted by
                // `drain` only once the stream is observed to have carried on across it.
                self.swap_watch = Some(SwapWatch {
                    frames_at_swap: self.observed.presented_frames.load(Ordering::SeqCst),
                    negotiations_at_swap: self.observed.negotiations.load(Ordering::SeqCst),
                    observed_at: Instant::now(),
                });
                Ok(())
            }
            CandidateCommand::SetBenchTap(tap) => {
                let mut slot = BENCH_TAP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                BENCH_ON.store(tap.is_some(), std::sync::atomic::Ordering::Relaxed);
                *slot = tap;
                Ok(())
            }
            CandidateCommand::Stop => {
                if let Some(session) = self.session.take() {
                    session.stop();
                }
                #[cfg(all(target_os = "macos", feature = "webtransport"))]
                if let Some(media) = self.wt.take() {
                    media.stop();
                }
                // The next session's shell arms pacing again at its first tick (`PacingArm`
                // re-arms on a new session key); a request from this one must not outlive it.
                self.present_paced = None;
                self.attached = None;
                self.observer = None;
                if let Ok(mut output) = self.output.lock() {
                    output.events.push(CandidateEvent::Stopped);
                }
                Ok(())
            }
        }
    }

    fn drain(&mut self) -> CandidateOutput {
        let verdict = self.swap_verdict();
        let mut output: CandidateOutput = self
            .output
            .lock()
            .map(|mut output| std::mem::take(&mut *output))
            .unwrap_or_default();
        if let Some(event) = verdict {
            output.events.push(event);
        }
        #[cfg(all(target_os = "macos", feature = "webtransport"))]
        self.poll_webtransport(&mut output.events);
        // MED-21: percentiles computed over a ring that quietly evicted its oldest quarter are
        // tail-biased. Say so in the evidence rather than letting the number look complete.
        let discarded = self.metrics_discarded.swap(0, Ordering::Relaxed);
        if discarded > 0 {
            output.events.push(CandidateEvent::Diagnostic {
                message: format!(
                    "telemetry ring discarded {discarded} metric samples \
                     (capacity {CANDIDATE_METRIC_BUFFER_CAPACITY}); \
                     distributions in this drain are truncated at the head"
                ),
            });
        }
        let (lines, dropped) = take_engine_log();
        if dropped > 0 {
            output.events.push(CandidateEvent::Log {
                level: LogLevel::Warning,
                line: LogText::of(&[
                    &"engine log ring dropped ",
                    &dropped,
                    &" lines (capacity ",
                    &LOG_RING_CAPACITY,
                    &"); the lines below are the most recent, not all of them",
                ]),
            });
        }
        output.events.extend(
            lines
                .into_iter()
                .map(|(level, line)| CandidateEvent::Log { level, line }),
        );
        output
    }
}

impl Drop for GstreamerCandidate {
    /// Dropping the session signals teardown and detaches the wait; nothing blocks here.
    fn drop(&mut self) {
        drop(self.session.take());
    }
}

/// Why the session is ending, in a form policy can classify.
///
/// The fatal channel used to carry a `String`, so every ending — a socket that dropped, a branch
/// that failed to build, a codec this machine cannot decode — arrived as the same untyped prose
/// and was reported as "media pipeline failed". That is the right answer for two of the three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FatalReason {
    /// The pipeline gave up. Another attempt may well work.
    Pipeline(String),
    /// The negotiated codec cannot be decoded here, so no attempt will.
    DecodeUnsupported { codec: String, reason: String },
    /// The video decoder failed.
    DecoderFailed(String),
    /// An answer webrtcbin produced has no usable `a=fingerprint` (amendments 29, 30, 43). It was
    /// not sent: the host would have kept video and audio but dropped the input DataChannel,
    /// microphone and RTCP feedback with nothing to say so.
    AnswerFingerprint {
        error: crate::wire::AnswerFingerprintError,
        message: String,
    },
    /// An offer, or the pad it produced, named no codec this client offered to decode. Nothing
    /// was answered or built for it.
    OfferRefused(String),
}

impl FatalReason {
    fn message(&self) -> &str {
        match self {
            FatalReason::Pipeline(message) | FatalReason::DecoderFailed(message) => message,
            FatalReason::DecodeUnsupported { reason, .. } => reason,
            FatalReason::AnswerFingerprint { message, .. } => message,
            FatalReason::OfferRefused(message) => message,
        }
    }

    fn kind(&self) -> crate::media_candidate::FailureKind {
        match self {
            FatalReason::Pipeline(_) | FatalReason::AnswerFingerprint { .. } => {
                crate::media_candidate::FailureKind::Pipeline
            }
            FatalReason::DecodeUnsupported { codec, .. } => {
                crate::media_candidate::FailureKind::DecodeUnsupported {
                    codec: codec.clone(),
                }
            }
            FatalReason::DecoderFailed(_) => crate::media_candidate::FailureKind::DecoderFailed,
            FatalReason::OfferRefused(_) => crate::media_candidate::FailureKind::OfferRefused,
        }
    }

    /// The reason a failed offer or branch ends the peer with: the refusal itself when `error`
    /// is one, so policy hears a refused offer as that and not as a pipeline fault, and
    /// otherwise a pipeline error under `context`.
    pub(super) fn from_branch_error(context: &str, error: &anyhow::Error) -> Self {
        match error.downcast_ref::<crate::advertised_codecs::OfferRefused>() {
            Some(refused) => FatalReason::OfferRefused(refused.to_string()),
            None => FatalReason::Pipeline(format!("{context}: {error:#}")),
        }
    }
}

impl std::fmt::Display for FatalReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

// The engine's own tests, and they run wherever the engine does (#140).
//
// They used to be gated on macOS alone, because a handful of them reached into the Apple adapter
// for the present scheduler's decision table, the software plane repack and the `CVPixelBuffer`
// hand-off. That gate was doing two jobs at once: keeping the Apple-only tests off Linux, and —
// as a side effect nobody wanted — keeping the other fifty-six off it too. Signaling, the playout
// controller, NACK/FEC negotiation, the microphone branch, the recovery ladder, the stats poll and
// the transport-trust checks are all platform-neutral engine behaviour, and the Linux build had no
// coverage of any of it.
//
// The Apple-only tests now live beside the adapter they exercise, in `apple.rs`. What remains here
// needs GStreamer core, `webrtcbin` and the RTP elements, which both platforms have.
//
// `hardware_decode_available` is the one platform call left in this module, and it is deliberate:
// it exists on both adapters, and the tests that consult it are asking "can this machine decode in
// hardware", which is a question with an answer on either platform.
/// Send the open-restart hint for `peer` on the current socket at most once while a `restart_ice`
/// is unanswered (#49). Atomically checks and sets `restart_unanswered` so the open-restart timer
/// cannot race a `restart_ice` already sent on the same socket.
fn send_open_restart_hint(
    peer: PeerConnectionId,
    pipeline: &PeerPipeline,
    signal_tx: &mpsc::UnboundedSender<OutgoingSignal>,
    request_offer: bool,
    offer_seen: bool,
) -> anyhow::Result<bool> {
    if !request_offer
        || pipeline.recovery.held()
        || offer_seen
        || !may_request_restart(offer_seen, pipeline.answer_sent(), 0)
    {
        return Ok(false);
    }
    // Check-and-set before sending: if another path already sent an unanswered `restart_ice` on
    // this socket, do not queue a second one behind it.
    if pipeline
        .recovery
        .restart_unanswered
        .swap(true, Ordering::SeqCst)
    {
        return Ok(false);
    }
    let payload = serde_json::to_string(&SignalingFrame::RestartIce { pc: Some(peer) })?;
    if let Err(error) = signal_tx.send(Message::Text(payload).into()) {
        pipeline
            .recovery
            .restart_unanswered
            .store(false, Ordering::SeqCst);
        return Err(error.into());
    }
    Ok(true)
}

#[cfg(all(
    test,
    any(
        any(target_os = "macos", target_os = "ios", target_os = "tvos"),
        target_os = "linux",
        target_os = "android"
    ),
    any(
        feature = "gstreamer-macos",
        feature = "gstreamer-linux",
        feature = "gstreamer-android"
    )
))]
pub(crate) mod tests {

    use super::*;
    use crate::signaling::peer_connection_of;

    include!("signaling_lifecycle_tests.rs");

    /// #49: an engine that stopped after reporting `RecoveryExhausted` is not a failed session.
    /// Its `Failed` used to reach policy right behind the exhaustion and end the session that
    /// policy was about to rebuild; every other error still ends it.
    #[test]
    fn an_engine_stopped_by_an_exhausted_ladder_reports_no_failure() {
        let stop = pipeline::RecoveryExhaustedStop {
            peer: PeerConnectionId::Video,
            attempts: 3,
            timeout_ms: 8_000,
        };
        assert_eq!(
            stop.to_string(),
            "video ICE recovery failed after 3 attempts of 8000 ms each"
        );
        assert_eq!(engine_end_failure(Err(anyhow::Error::new(stop))), None);
        assert_eq!(engine_end_failure(Ok(())), None);
        assert_eq!(
            engine_end_failure(Err(anyhow::anyhow!("pipeline went away"))).as_deref(),
            Some("pipeline went away")
        );
    }

    #[test]
    fn pacing_asked_for_before_a_session_is_kept_for_its_attach() {
        // #330: the shell arms pacing at the first display tick after its layer attaches, usually
        // before the engine has a session. The request is still advisory (Ok, no failure), but it
        // is kept so the session starts paced rather than waiting for the re-arm at Playing.
        let mut candidate = GstreamerCandidate::default();
        assert_eq!(candidate.present_paced, None);
        candidate
            .execute(CandidateCommand::SetPresentPacing(true))
            .expect("advisory with no session");
        assert_eq!(candidate.present_paced, Some(true));
        candidate
            .execute(CandidateCommand::SetPresentPacing(false))
            .expect("advisory with no session");
        assert_eq!(
            candidate.present_paced,
            Some(false),
            "the shell's disarm is kept too"
        );
    }

    #[test]
    fn pacing_memory_reaches_the_next_session_and_ends_with_stop() {
        // #330: the request reaches the session the candidate attaches next, and a Stop clears
        // it, so a later session does not start paced on a request from an earlier one.
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        // A listener that never answers: the attach builds its session; nothing connects.
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = |candidate: &GstreamerCandidate| {
            candidate
                .session
                .as_ref()
                .map(|session| session.pacing_requests.lock().unwrap().clone())
        };

        let mut candidate = GstreamerCandidate::new();
        candidate
            .configure(CandidateRuntime {
                surface: NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: crate::media_candidate::CandidateConfig {
                    trust: trust(None, true),
                    ..crate::media_candidate::CandidateConfig::default()
                },
            })
            .unwrap();
        candidate
            .execute(CandidateCommand::SetPresentPacing(true))
            .unwrap();
        candidate.execute(pacing_test_attach(port)).unwrap();
        assert_eq!(
            requests(&candidate),
            Some(vec![true]),
            "the session starts with the pacing asked for before it existed"
        );

        candidate.execute(CandidateCommand::Stop).unwrap();
        assert_eq!(candidate.present_paced, None, "Stop clears the request");
        candidate.execute(pacing_test_attach(port)).unwrap();
        assert_eq!(
            requests(&candidate),
            Some(vec![]),
            "the next session waits for its own shell to arm pacing"
        );
        candidate.execute(CandidateCommand::Stop).unwrap();
        drop(candidate);
        drop(listener);
    }

    fn pacing_test_attach(port: u16) -> CandidateCommand {
        CandidateCommand::Attach(CandidateMediaSession {
            session_id: uuid::Uuid::nil(),
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "pacing".into(),
                ice_servers: vec![],
            },
            stream: crate::player::StreamDescription {
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 8000,
                codec: None,
                microphone_granted: false,
                rungs: vec![],
                external_resize_supported: None,
                external_width: None,
                external_height: None,
                external_owner: None,
                render_width: None,
                render_height: None,
                ui_scale: None,
                playout0_ms: None,
            },
            reattach: false,
            webtransport: None,
            advertised_codecs: Default::default(),
            udp_relays_only: false,
        })
    }

    /// What an engine is given of its session, for both peers and every offer, is the session's own.
    #[test]
    fn the_engines_terms_are_the_sessions() {
        let CandidateCommand::Attach(mut session) = pacing_test_attach(0) else {
            unreachable!("an attach");
        };
        session.signaling.ice_servers = vec![crate::player::IceServerConfig {
            urls: vec!["turn:turn.example.com".into()],
            username: None,
            credential: None,
        }];
        for (hevc, udp_relays_only) in [(false, true), (true, false)] {
            session.advertised_codecs.hevc = hevc;
            session.udp_relays_only = udp_relays_only;
            let terms = SessionTerms::of(&session);
            assert_eq!(terms.udp_relays_only, udp_relays_only);
            assert_eq!(terms.advertised_codecs, session.advertised_codecs);
            assert_eq!(terms.ice_servers, session.signaling.ice_servers);
        }
    }

    /// A present sink for tests that are entirely about signaling (offers, answers, ICE,
    /// restart hints) and never about what gets displayed. `PresentSink` itself is a different
    /// type per platform -- Apple's `MetalSink` has real present/rebind/diagnostics methods,
    /// Linux's is a bare marker trait -- so a signaling-only test asks for this instead of
    /// naming a concrete platform sink, and never has to know which platform it is running on.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    fn signaling_test_sink() -> impl PresentSink {
        crate::media_shared::present::NullMetalSink::default()
    }

    /// [`signaling_test_sink`] for Linux and Android: an empty type. `PresentSink` requires nothing
    /// beyond `Send` on Linux, and on Android the surface that this sink does not have.
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "tvos")))]
    fn signaling_test_sink() -> impl PresentSink {
        struct SilentSink;
        impl PresentSink for SilentSink {
            #[cfg(target_os = "android")]
            fn android_target(&self) -> Option<Arc<crate::media_candidate::AndroidSurfaceTarget>> {
                None
            }
        }
        SilentSink
    }

    #[derive(Debug)]
    pub(super) struct FixedClock;

    impl crate::media_candidate::MeasurementClock for FixedClock {
        fn now_ns(&self) -> u64 {
            42
        }
    }

    #[test]
    fn candidate_uses_the_shared_live_interface() {
        let mut candidate = GstreamerCandidate::new();
        assert!(matches!(
            candidate.identity(),
            CandidateIdentity::Live {
                kind: CandidateKind::Gstreamer,
                ..
            }
        ));
        candidate
            .configure(CandidateRuntime {
                surface: crate::media_candidate::NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: crate::media_candidate::CandidateConfig::default(),
            })
            .unwrap();
        candidate.execute(CandidateCommand::Stop).unwrap();
        assert_eq!(candidate.drain().events, vec![CandidateEvent::Stopped]);
    }

    /// A missing required element, driven directly rather than by breaking the test machine's own
    /// GStreamer install (accreleus/photon#205's engine-level half): `check_required_element` is
    /// exactly what `initialize_gstreamer`'s `REQUIRED_ELEMENTS` loop calls per entry, so a name
    /// guaranteed absent from any real registry exercises the identical `ElementFactory::find`
    /// path a genuinely broken plugin staging (`libgstrsrtp.dylib` missing its `libgstvideo`
    /// dependency, in the report this closes) would take.
    #[test]
    fn a_missing_required_element_names_itself_in_the_error() {
        initialize_gstreamer()
            .expect("this test machine's own GStreamer install is not the one under test");
        let error = check_required_element("photon-element-that-does-not-exist-205")
            .expect_err("a nonexistent element name must not resolve");
        assert!(
            error.contains("photon-element-that-does-not-exist-205"),
            "the missing element's name must reach the message so a shell/log can act on it \
             (\"is unavailable\" alone is not actionable): {error}"
        );
    }

    /// The diagnostics log names the element too, and GStreamer's failure has its own line.
    #[test]
    fn an_engine_that_cannot_be_used_says_which_element_is_the_reason() {
        for element in platform::REQUIRED_ELEMENTS.iter().copied() {
            assert_eq!(
                unusable_engine(Some(element)).as_str(),
                format!("the media engine cannot start, a part is missing or broken: {element}")
            );
        }
        assert_eq!(
            unusable_engine(None).as_str(),
            "the media engine cannot start: GStreamer did not initialize"
        );
    }

    /// The failure a missing required element produces is unrecoverable, not a transient one: it
    /// comes from a `OnceLock` (`GST_INIT`) that never re-runs `initialize_gstreamer`'s closure,
    /// so every later attempt in this process would see the identical failure. Retrying it (the
    /// bug this closes) waited forever instead of ending the launch. See `GstreamerCandidate::
    /// configure`'s own comment on why this is `Unavailable`, not `Media`.
    #[test]
    fn an_element_init_failure_is_unrecoverable() {
        let failure = crate::media_candidate::CandidateFailure::Unavailable(
            "required GStreamer element 'rtprtxsend' is unavailable".into(),
        );
        assert!(
            !failure.is_recoverable(),
            "an init failure that will recur identically on every retry must not be treated as \
             worth retrying"
        );
    }

    /// Skip the calling test when a GStreamer element it needs is not installed, printing why.
    ///
    /// A test that builds `webrtcbin` or `rtpjitterbuffer` and calls `.build().unwrap()` does not
    /// fail with "this plugin is missing" — it panics inside GStreamer with nothing naming the
    /// package to install. On a developer Mac every plugin is present, so the difference only
    /// shows up in a container, which is exactly where nobody is watching.
    ///
    /// A runtime skip rather than `#[ignore]`, for the same reason as the hardware gate below: an
    /// ignored test is ignored everywhere, including on the machines where the element *is*
    /// installed and the assertion is the point. `$test` is the caller's own name, so the skip
    /// line says which test stood down and what to install.
    /// `REQUIRE_GST=1` turns every missing-element skip into a failure, so a run that is meant to
    /// exercise the engine cannot pass by skipping it:
    /// `REQUIRE_GST=1 cargo test -p quasar-client-core --features gstreamer-macos --lib media_gstreamer::`
    pub(crate) fn skip_or_fail(reason: std::fmt::Arguments<'_>) {
        if std::env::var_os("REQUIRE_GST").is_some_and(|value| value == "1") {
            panic!("REQUIRE_GST=1 and this test would skip: {reason}");
        }
        crate::log_line!("SKIP {reason}");
    }

    macro_rules! skip_without_element {
        ($test:literal, $($factory:literal),+ $(,)?) => {
            // Initialize first: `ElementFactory::find` panics on an uninitialized GStreamer, and a
            // guard that only works below an init call is one somebody will eventually place above
            // it. `initialize_gstreamer` is a `OnceLock`, so calling it here costs nothing.
            initialize_gstreamer().expect("GStreamer initializes");
            $(
                if gst::ElementFactory::find($factory).is_none() {
                    $crate::media_gstreamer::tests::skip_or_fail(format_args!(
                        "{}: the `{}` element is not installed. It ships in GStreamer's \
                         good/bad plugin sets; without it this test can only panic inside \
                         GStreamer with nothing naming the missing package.",
                        $test, $factory,
                    ));
                    return;
                }
            )+
        };
    }

    // The audio tests moved to the `audio` sibling and this guard did not: an element gate is
    // about the machine the test runs on, not about which module the test lives in.
    pub(crate) use skip_without_element;

    #[cfg(not(target_os = "android"))]
    use platform::hardware_decode_available;

    /// Never on Android, whose decoder is no element of the pipeline: a test that decodes in one has
    /// nothing to run there.
    #[cfg(target_os = "android")]
    fn hardware_decode_available() -> bool {
        false
    }

    /// Skip the calling test when this machine has no hardware video decoder, printing why.
    ///
    /// Returns `true` when the test should stop. Deliberately a runtime skip rather than
    /// `#[ignore]`: an ignored test is ignored *everywhere*, including on the developer machines
    /// and self-hosted runners where these paths are the whole point. This way the test runs and
    /// asserts wherever the hardware exists, and states its absence where it does not.
    pub(crate) fn skip_without_hardware_decode(test: &str) -> bool {
        if hardware_decode_available() {
            return false;
        }
        crate::log_line!(
            "SKIP {test}: no hardware H.264 decode on this machine. The platform decoder still \
             resolves as an element here, but it negotiates no caps and produces no buffers, so a \
             real decode cannot be exercised. Expected on a GitHub-hosted macOS VM and in a \
             container with no GPU; on hardware the test runs and asserts."
        );
        true
    }

    /// Always runs, and reports the hardware gate so a CI log says which side of it this machine
    /// fell on. `platform::hardware_decode_available` prints its verdict on first call.
    #[test]
    fn hardware_gate_status_is_reported() {
        let available = hardware_decode_available();
        crate::log_line!(
            "photon-gstreamer: hardware-gated tests will {} \
             (video_toolbox_output_reaches_the_seam_as_a_zero_copy_surface, \
             video_branches_build_without_panicking)",
            if available { "RUN" } else { "SKIP" }
        );
        // The probe must be stable within a process: a gate that flickers would make the suite
        // non-deterministic in a way no assertion would catch.
        assert_eq!(available, hardware_decode_available());
    }

    /// MED-26: 100 configure → Attach → Stop cycles against the headless surface, with a bounded
    /// shutdown assertion on every one — and a real failure when one hangs.
    ///
    /// Nothing in the repository previously exercised the lifecycle repeatedly, so a leaked tokio
    /// runtime, an unjoined present worker, or a pipeline left in `PLAYING` would only show up as a
    /// slow, memory-hungry app after a long session of reconnects. The signaling endpoint is a
    /// closed local port: the connect fails immediately, which is exactly the shape that exercises
    /// teardown from a half-built session — the case most likely to hang.
    ///
    /// The cycles run on a worker thread that reports progress through a channel, because the two
    /// things most likely to wedge cannot be caught by timing the call afterwards:
    /// `InteractiveSession::stop` discards the result of its 2 s `recv_timeout`, and dropping the
    /// tokio runtime is unbounded. Both would block the loop forever, and a test that measures
    /// elapsed time *after* a call that never returns simply never fails. Waiting on the channel
    /// with a deadline turns a hang into an assertion.
    ///
    /// Fully in-process: no rig, no peer, no display.
    #[test]
    fn attach_stop_cycles_shut_down_within_budget() {
        initialize_gstreamer().unwrap();

        // Generous versus the engine's own 2 s teardown wait, tight enough that a stuck join or a
        // runtime that refuses to drop fails the test rather than merely slowing it.
        const CYCLE_BUDGET: Duration = Duration::from_secs(4);
        const CYCLES: usize = 100;

        let (progress_tx, progress_rx) = std_mpsc::channel::<(usize, Duration)>();
        let worker = std::thread::Builder::new()
            .name("ncr21-cycle-loop".into())
            .spawn(move || run_attach_stop_cycles(CYCLES, &progress_tx))
            .expect("cycle worker spawns");

        let mut worst = Duration::ZERO;
        for cycle in 0..CYCLES {
            // A cycle that never reports back is a hang, and that is the failure this test exists
            // to catch. `recv_timeout` cannot be starved by the worker blocking.
            let (reported, elapsed) = progress_rx.recv_timeout(CYCLE_BUDGET).unwrap_or_else(|_| {
                panic!("cycle {cycle} did not complete within {CYCLE_BUDGET:?}: teardown hung")
            });
            assert_eq!(reported, cycle, "cycles must be reported in order");
            worst = worst.max(elapsed);
            assert!(
                elapsed < CYCLE_BUDGET,
                "cycle {cycle}: shutdown took {elapsed:?}, budget {CYCLE_BUDGET:?}"
            );
        }
        worker.join().expect("cycle worker finishes cleanly");
        crate::log_line!("attach/stop cycles={CYCLES} worst_shutdown={worst:?}");
    }

    /// The body of the 100-cycle loop, run on its own thread so a wedged teardown blocks only that
    /// thread and the test's deadline still fires.
    fn run_attach_stop_cycles(cycles: usize, progress: &std_mpsc::Sender<(usize, Duration)>) {
        for cycle in 0..cycles {
            let mut candidate = GstreamerCandidate::new();
            candidate
                .configure(CandidateRuntime {
                    surface: crate::media_candidate::NativeSurface::headless(1920, 1080),
                    clock: Arc::new(crate::media_candidate::SystemMeasurementClock::new()),
                    config: crate::media_candidate::CandidateConfig::default(),
                })
                .unwrap_or_else(|error| panic!("cycle {cycle}: configure failed: {error}"));

            candidate
                .execute(CandidateCommand::Attach(CandidateMediaSession {
                    session_id: uuid::Uuid::nil(),
                    signaling: crate::player::SignalingCoordinates {
                        // Port 1 refuses immediately, so the engine reaches teardown from a
                        // half-built session rather than from a settled one.
                        url: "ws://127.0.0.1:1/signaling".into(),
                        token: "test-token".into(),
                        ice_servers: Vec::new(),
                    },
                    stream: crate::player::StreamDescription {
                        width: 1920,
                        height: 1080,
                        fps: 60,
                        bitrate_kbps: 20_000,
                        codec: None,
                        microphone_granted: false,
                        rungs: Vec::new(),
                        external_resize_supported: None,
                        external_width: None,
                        external_height: None,
                        external_owner: None,
                        render_width: None,
                        render_height: None,
                        ui_scale: None,
                        playout0_ms: None,
                    },
                    reattach: false,
                    webtransport: None,
                    advertised_codecs: Default::default(),
                    udp_relays_only: false,
                }))
                .unwrap_or_else(|error| panic!("cycle {cycle}: attach failed: {error}"));

            let started = Instant::now();
            candidate
                .execute(CandidateCommand::Stop)
                .unwrap_or_else(|error| panic!("cycle {cycle}: stop failed: {error}"));
            // Dropping the candidate drops the tokio runtime, which is itself unbounded — so it
            // has to happen inside the timed section, on this thread, not after it.
            drop(candidate);
            if progress.send((cycle, started.elapsed())).is_err() {
                // The test thread has already failed and gone away.
                return;
            }
        }
    }

    /// MED-24: `SwapContinuous` must be earned by observation, not emitted on request.
    #[test]
    fn swap_continuity_is_observed_before_it_is_reported() {
        let mut candidate = GstreamerCandidate::new();
        candidate.swap_watch = Some(SwapWatch {
            frames_at_swap: 10,
            negotiations_at_swap: 4,
            observed_at: Instant::now(),
        });

        // Nothing observed yet: no verdict, and in particular no `SwapContinuous`.
        assert!(candidate.drain().events.is_empty());

        candidate
            .observed
            .presented_frames
            .store(10 + SWAP_CONTINUITY_FRAMES, Ordering::SeqCst);
        assert_eq!(
            candidate.drain().events,
            vec![CandidateEvent::SwapContinuous]
        );
        // Exactly once per swap.
        assert!(candidate.drain().events.is_empty());
    }

    #[test]
    fn a_renegotiating_swap_is_reported_as_a_contract_break() {
        let mut candidate = GstreamerCandidate::new();
        candidate.swap_watch = Some(SwapWatch {
            frames_at_swap: 0,
            negotiations_at_swap: 0,
            observed_at: Instant::now(),
        });
        candidate.observed.negotiations.store(1, Ordering::SeqCst);
        candidate
            .observed
            .presented_frames
            .store(SWAP_CONTINUITY_FRAMES, Ordering::SeqCst);
        let events = candidate.drain().events;
        assert!(
            matches!(events.as_slice(), [CandidateEvent::Diagnostic { message }] if message.contains("renegotiated")),
            "unexpected swap verdict: {events:?}"
        );
    }

    /// MED-23: the reported identity comes from the runtime that loaded, not from literals.
    #[test]
    fn identity_is_read_from_the_live_runtime() {
        let mut candidate = GstreamerCandidate::new();
        candidate
            .configure(CandidateRuntime {
                surface: crate::media_candidate::NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: crate::media_candidate::CandidateConfig::default(),
            })
            .unwrap();
        let CandidateIdentity::Live {
            dependency_revision,
            presentation_path,
            ..
        } = candidate.identity()
        else {
            panic!("the GStreamer candidate is a live candidate");
        };
        assert!(
            dependency_revision.contains(&gst::version_string().to_string()),
            "dependency revision must name the loaded runtime: {dependency_revision}"
        );
        // The decoder each platform actually resolves, not a literal: `linux.rs` never returns
        // `vtdec_hw`, so hard-coding it asserted "this is a Mac" in a test about identity
        // reporting.
        let decoder = platform::video_decoder_name(VideoCodec::H264);
        if decoder == "none" {
            // No hardware decoder resolved, so there is no decoder name for the path to carry and
            // it says so in prose instead. The identity is still correct; the assertion below just
            // has nothing to look for. Common in a container with no GPU.
            crate::log_line!(
                "SKIP identity_is_read_from_the_live_runtime decoder assertion: no hardware \
                 decoder resolved, so the presentation path names none. Path: {presentation_path}"
            );
            return;
        }
        assert!(
            presentation_path.contains(decoder),
            "presentation path must name the resolved decoder ({decoder}): {presentation_path}"
        );
    }

    /// Only Android may open a software decoder, and only in a debug build.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_decoder_is_reported_as_hardware_on_every_platform_but_android() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            assert!(platform::video_decoder_is_hardware(codec), "{codec:?}");
        }
    }

    /// Build a negotiable offer from a wire fixture: the fixtures capture Quasar's *semantics*
    /// (codecs, feedback, extensions) and deliberately omit the per-session DTLS/ICE credentials,
    /// which webrtcbin requires before it will answer.
    pub(super) fn negotiable_offer(fixture: &str) -> String {
        let mut lines = Vec::new();
        for line in fixture.lines() {
            lines.push(line.to_string());
            if line.starts_with("m=") {
                continue;
            }
            if line.starts_with("a=mid:") {
                lines.push("a=ice-ufrag:8hhY".into());
                lines.push("a=ice-pwd:asd88fgpdd777uzjYhagZg".into());
                lines.push("a=setup:actpass".into());
                lines.push(
                    "a=fingerprint:sha-256 \
                     14:B7:E6:80:0F:8B:9F:14:3A:AF:9C:1C:F9:F1:A2:F1:\
                     6E:1E:AF:74:99:0D:8A:6A:0A:1E:AA:0E:AA:0E:AA:0E"
                        .into(),
                );
            }
        }
        format!("{}\r\n", lines.join("\r\n"))
    }

    pub(super) struct SilentObserver;

    impl SessionObserver for SilentObserver {
        fn on_conn_event(&self, _event: ConnEvent) {}
        fn on_ended(&self, _report: Option<crate::media_shared::latency::LatencyReport>) {}
    }

    /// A real report from a fresh instrument, for the fields these tests do not care about.
    ///
    /// Built rather than hand-written so a field added to `LatencyReport` cannot silently acquire
    /// a meaningless value here.
    fn latency_report_fixture() -> crate::media_shared::latency::LatencyReport {
        crate::media_shared::latency::LatencyInstrument::new().summarize(Duration::from_secs(1))
    }

    /// A telemetry sink and the output it writes into, with nothing else attached.
    pub(super) fn observer_fixture() -> (Arc<CandidateObserver>, Arc<Mutex<CandidateOutput>>) {
        let output = Arc::new(Mutex::new(CandidateOutput::default()));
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
        (Arc::new(CandidateObserver::new(telemetry)), output)
    }

    fn first_frame_samples(output: &Arc<Mutex<CandidateOutput>>) -> Vec<MetricSample> {
        output
            .lock()
            .unwrap()
            .metrics
            .iter()
            .filter(|sample| sample.name == MetricName::FirstFrameMs)
            .cloned()
            .collect()
    }

    /// The measurement is published when the frame arrives, not when the stats tick comes round.
    ///
    /// This is the whole of #153. The metric used to be emitted only from `on_latency`, which
    /// runs once a second, so a session that ended shortly after its first frame decoded one and
    /// reported no time for it — two cycles in a hundred on a lab-host soak, and four in an earlier
    /// one. Nothing about those sessions was wrong; the instrument simply was not asked.
    #[test]
    fn the_first_frame_is_measured_without_waiting_for_a_latency_report() {
        let (observer, output) = observer_fixture();

        observer.on_first_frame_measured(42, crate::media_shared::latency::FirstFrameClock::Submit);

        let samples = first_frame_samples(&output);
        assert_eq!(
            samples.len(),
            1,
            "exactly one sample, with no latency report"
        );
        assert_eq!(samples[0].value, 42.0);
        assert_eq!(
            samples[0].source,
            crate::media_candidate::MeasurementSource::CandidateInternal,
            "a submit-side time is the candidate's own measurement, not a time to glass"
        );
    }

    /// On an in-place re-attach that asked for a video offer, the video peer's ladder can run
    /// out (attempts spent, or 25 s with no media once the host's ICE failed) and end the run
    /// with `RecoveryExhausted` just before the presentation worker submits a frame: the
    /// restart's ICE landing just past the deadline, or one it had buffered. That first frame
    /// must not report `Reattached`: policy would mark the stopped engine attached and drop the
    /// rebuild it scheduled. An exhausted audio peer does not stop the run, so its re-attach
    /// still lands.
    #[test]
    fn a_run_that_reported_the_video_peer_lost_never_reports_reattached() {
        let reattached = |output: &Arc<Mutex<CandidateOutput>>| {
            output
                .lock()
                .unwrap()
                .events
                .iter()
                .filter(|event| matches!(event, CandidateEvent::Reattached))
                .count()
        };
        let (observer, output) = observer_fixture();
        observer.reattaching.store(true, Ordering::SeqCst);
        observer.telemetry.event(CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        });
        observer.on_conn_event(ConnEvent::FirstFrame);
        assert_eq!(
            reattached(&output),
            0,
            "a late first frame reattached a stopped run"
        );

        let (observer, output) = observer_fixture();
        observer.reattaching.store(true, Ordering::SeqCst);
        observer.telemetry.event(CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Audio,
            attempts: 3,
        });
        observer.on_conn_event(ConnEvent::FirstFrame);
        assert_eq!(reattached(&output), 1);
    }

    fn progress_events() -> Vec<CandidateEvent> {
        vec![
            CandidateEvent::SignalingOpened,
            CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::ClientAnswer,
                signature: crate::wire::SdpSignature {
                    bundle: Vec::new(),
                    media: Vec::new(),
                },
            },
            CandidateEvent::TrickleIce {
                peer: PeerConnection::Video,
            },
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Video,
            },
            CandidateEvent::TrackReady {
                track: TrackKind::Video,
            },
            CandidateEvent::InputChannelReady {
                ordered: true,
                reliable: true,
            },
            CandidateEvent::FirstFrame,
            CandidateEvent::Recovered {
                peer: PeerConnection::Video,
            },
            CandidateEvent::Reattached,
            CandidateEvent::SwapContinuous,
            CandidateEvent::IcePathObserved {
                peer: PeerConnection::Video,
                path: crate::relay::IcePath::Direct,
            },
        ]
    }

    /// The path a replaced run was on is not the replacement's: neither what it had queued when
    /// the rebuild came, nor what a late statistics reply says after it.
    #[test]
    fn a_replaced_run_s_path_never_reaches_policy() {
        let on = |path| CandidateEvent::IcePathObserved {
            peer: PeerConnection::Video,
            path,
        };
        let paths = |output: &Arc<Mutex<CandidateOutput>>| {
            let mut events = output.lock().unwrap().events.clone();
            events.retain(|event| matches!(event, CandidateEvent::IcePathObserved { .. }));
            events
        };
        let (old, output) = observer_fixture();
        old.telemetry.event(on(crate::relay::IcePath::HostRelay));
        assert_eq!(paths(&output).len(), 1, "a run that is up reports its path");
        old.telemetry.retire();
        old.telemetry.event(on(crate::relay::IcePath::Direct));
        assert_eq!(paths(&output), Vec::new());
    }

    fn progress_in(output: &Arc<Mutex<CandidateOutput>>) -> Vec<CandidateEvent> {
        output
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|event| telemetry::is_run_progress(event))
            .cloned()
            .collect()
    }

    /// Once a run has reported its video peer lost it is stopping for a rebuild, and nothing it
    /// reports after that is progress policy may act on: a late answer callback's `SdpObserved`
    /// moved a `Reattaching` session to `Signaling`, where the scheduled rebuild never ran, and a
    /// late `Recovered` cleared the retry. Losses and diagnostics still pass.
    #[test]
    fn a_run_that_reported_the_video_peer_lost_reports_no_further_progress() {
        let (observer, output) = observer_fixture();
        observer.telemetry.event(CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        });
        for event in progress_events() {
            observer.telemetry.event(event);
        }
        assert_eq!(progress_in(&output), Vec::new());
        observer.telemetry.event(CandidateEvent::Disconnected);
        assert!(output
            .lock()
            .unwrap()
            .events
            .contains(&CandidateEvent::Disconnected));

        // An exhausted audio peer does not end the run.
        let (observer, output) = observer_fixture();
        observer.telemetry.event(CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Audio,
            attempts: 3,
        });
        for event in progress_events() {
            observer.telemetry.event(event);
        }
        assert_eq!(progress_in(&output), progress_events());
    }

    /// #213 review, M1: the engine says whether an attach is served on new peer connections.
    /// The report is not run progress, so a run that was just started reports it whatever was
    /// retired before it; and it reaches policy ahead of the samples a replaced run queued.
    #[test]
    fn a_new_run_reports_new_peer_connections_and_a_kept_one_reports_them_kept() {
        let served = |output: &Arc<Mutex<CandidateOutput>>| -> Vec<bool> {
            output
                .lock()
                .unwrap()
                .events
                .iter()
                .filter_map(|event| match event {
                    CandidateEvent::AttachServed {
                        new_peer_connections,
                    } => Some(*new_peer_connections),
                    _ => None,
                })
                .collect()
        };
        let (run, output) = observer_fixture();
        report_attach_served(&run.telemetry, true);
        assert_eq!(served(&output), vec![true]);
        report_attach_served(&run.telemetry, false);
        assert_eq!(served(&output), vec![true, false]);
        assert!(!telemetry::is_run_progress(&CandidateEvent::AttachServed {
            new_peer_connections: true
        }));
        assert!(!telemetry::is_run_scoped(&CandidateEvent::AttachServed {
            new_peer_connections: true
        }));
        // A rebuild: the replaced run is retired, and its report is not fenced away, since the
        // replacement shares the queue and policy must still learn of the new run.
        run.telemetry.retire();
        assert_eq!(served(&output), vec![true, false]);
        report_attach_served(&run.telemetry, true);
        assert_eq!(served(&output), vec![true, false, true]);
    }

    /// #213 review, M1, on the command path: the first attach and every re-attach served on a new
    /// run report new peer connections; a re-attach the running pipeline takes reports them
    /// kept. Policy cannot tell the two `REQUEST_ALL` cases apart from the command it sent.
    #[test]
    fn each_attach_command_reports_whether_it_is_served_on_new_peer_connections() {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        // A listener that never answers: the attach builds its session; nothing connects.
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = |candidate: &mut GstreamerCandidate| -> Vec<bool> {
            candidate
                .drain()
                .events
                .iter()
                .filter_map(|event| match event {
                    CandidateEvent::AttachServed {
                        new_peer_connections,
                    } => Some(*new_peer_connections),
                    _ => None,
                })
                .collect()
        };
        let coordinates = |turn: &str| crate::player::SignalingCoordinates {
            url: format!("ws://127.0.0.1:{port}/signal"),
            token: "pacing".into(),
            ice_servers: vec![crate::player::IceServerConfig {
                urls: vec![turn.to_owned()],
                username: None,
                credential: None,
            }],
        };
        let reattach = |candidate: &mut GstreamerCandidate, turn: &str, mode: ReattachMode| {
            candidate
                .execute(CandidateCommand::Reattach {
                    signaling: coordinates(turn),
                    mode,
                })
                .unwrap();
        };

        let mut candidate = GstreamerCandidate::new();
        candidate
            .configure(CandidateRuntime {
                surface: NativeSurface::headless(1280, 720),
                clock: Arc::new(FixedClock),
                config: crate::media_candidate::CandidateConfig {
                    trust: trust(None, true),
                    ..crate::media_candidate::CandidateConfig::default()
                },
            })
            .unwrap();
        let CandidateCommand::Attach(mut session) = pacing_test_attach(port) else {
            unreachable!()
        };
        session.signaling = coordinates("stun:one.invalid:3478");
        candidate
            .execute(CandidateCommand::Attach(session))
            .unwrap();
        assert_eq!(served(&mut candidate), vec![true], "the first attach");

        reattach(
            &mut candidate,
            "stun:one.invalid:3478",
            ReattachMode::InPlace,
        );
        assert_eq!(
            served(&mut candidate),
            vec![false],
            "a signaling-only re-attach"
        );
        reattach(
            &mut candidate,
            "stun:one.invalid:3478",
            ReattachMode::REQUEST_ALL,
        );
        assert_eq!(
            served(&mut candidate),
            vec![false],
            "both offers asked for on the running pipeline"
        );
        reattach(
            &mut candidate,
            "stun:two.invalid:3478",
            ReattachMode::REQUEST_ALL,
        );
        assert_eq!(
            served(&mut candidate),
            vec![true],
            "the same command with changed ICE server URLs starts a new run"
        );
        reattach(
            &mut candidate,
            "stun:two.invalid:3478",
            ReattachMode::Rebuild,
        );
        assert_eq!(served(&mut candidate), vec![true], "a rebuild");

        candidate.execute(CandidateCommand::Stop).unwrap();
        drop(candidate);
        drop(listener);
    }

    /// #172 review: `VideoPeerHeard` says the peer connection policy holds was heard. A run
    /// that a rebuild replaces shares its queue with the replacement, so what it queued before
    /// and what its worker reports during teardown are both kept from policy: either would
    /// tell the stall clocks the replacement's peer answers before it has.
    #[test]
    fn a_replaced_run_never_reports_its_video_peer_heard() {
        let (old, output) = observer_fixture();
        let heard = || {
            old.telemetry.metric(
                MetricName::VideoPeerHeard,
                crate::media_candidate::MeasurementSource::CandidateInternal,
                1.0,
            )
        };
        let heard_queued = |output: &Arc<Mutex<CandidateOutput>>| {
            output
                .lock()
                .unwrap()
                .metrics
                .iter()
                .filter(|sample| sample.name == MetricName::VideoPeerHeard)
                .count()
        };
        heard();
        assert_eq!(heard_queued(&output), 1, "a live run reports it");
        old.telemetry.retire();
        assert_eq!(
            heard_queued(&output),
            0,
            "queued before the rebuild: dropped"
        );
        heard();
        assert_eq!(heard_queued(&output), 0, "reported after it: not queued");
        // Its other samples stay in the evidence.
        old.telemetry.metric(
            MetricName::FramesDecoded,
            crate::media_candidate::MeasurementSource::CandidateInternal,
            1.0,
        );
        assert_eq!(output.lock().unwrap().metrics.len(), 1);
    }

    /// A rebuild replaces the run while its worker can still report, into the queue the new run
    /// shares. The old run's progress, queued since policy's last drain or reported during
    /// teardown, must not reach policy once it has marked the replacement attached: a stale
    /// `FirstFrame` would mark playback ready before the new run presented anything. The new
    /// run's own progress still arrives.
    #[test]
    fn a_retired_run_s_progress_never_reaches_the_replacement() {
        let (old, output) = observer_fixture();
        old.telemetry.event(CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        });
        old.telemetry.retire();
        old.telemetry.event(CandidateEvent::FirstFrame);
        old.telemetry.event(CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        });
        assert_eq!(progress_in(&output), Vec::new());

        let replacement = CandidateTelemetry {
            retired: Arc::new(AtomicBool::new(false)),
            replaced: Arc::new(AtomicBool::new(false)),
            displaced: Arc::new(AtomicBool::new(false)),
            ..old.telemetry.clone()
        };
        replacement.event(CandidateEvent::FirstFrame);
        assert_eq!(progress_in(&output), vec![CandidateEvent::FirstFrame]);
    }

    /// The events that would end, drop or re-route the session policy is running. From a run a
    /// rebuild replaced they are about a pipeline and a socket that are already gone.
    fn lifecycle_in(output: &Arc<Mutex<CandidateOutput>>) -> Vec<CandidateEvent> {
        output
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|event| {
                !matches!(
                    event,
                    CandidateEvent::Diagnostic { .. } | CandidateEvent::Log { .. }
                )
            })
            .cloned()
            .collect()
    }

    fn pipeline_failure(message: &str) -> CandidateEvent {
        CandidateEvent::Failed {
            message: message.into(),
            kind: crate::media_candidate::FailureKind::Pipeline,
        }
    }

    /// #118: a rebuild for changed ICE server URLs retired the old run, but its `Failed`, queued
    /// since policy's last drain or reported while it tore down, still reached policy, which
    /// ended the replacement and released the session. Nothing from a replaced run may end,
    /// drop or close the session; its failure stays as evidence, a diagnostic. The
    /// replacement's own failure still reaches policy.
    #[test]
    fn a_replaced_run_s_failure_never_ends_the_replacement() {
        let (old, output) = observer_fixture();
        old.telemetry
            .event(pipeline_failure("queued before the rebuild"));
        old.telemetry.retire();
        old.telemetry
            .event(pipeline_failure("reported during teardown"));
        old.telemetry.event(CandidateEvent::Disconnected);
        old.telemetry
            .event(CandidateEvent::CloseObserved { code: 1006 });
        old.telemetry.event(CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        });
        assert_eq!(lifecycle_in(&output), Vec::new());
        let diagnostics = output
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|event| {
                matches!(event, CandidateEvent::Diagnostic { message }
                    if message.contains("replaced") && !message.starts_with("app swap"))
            })
            .count();
        assert_eq!(diagnostics, 5, "each dropped event is kept as evidence");

        let replacement = CandidateTelemetry {
            retired: Arc::new(AtomicBool::new(false)),
            replaced: Arc::new(AtomicBool::new(false)),
            displaced: Arc::new(AtomicBool::new(false)),
            ..old.telemetry.clone()
        };
        replacement.event(pipeline_failure("the replacement's own"));
        assert_eq!(
            lifecycle_in(&output),
            vec![pipeline_failure("the replacement's own")]
        );
    }

    /// The signals that end this client's session whichever run carried them: a takeover by
    /// another client (`taken_over`, `4410`), a session that is gone (`4404`), the host's `bye`
    /// (`1000`).
    fn session_enders() -> Vec<CandidateEvent> {
        vec![
            CandidateEvent::SignalingError {
                peer: PeerConnection::Video,
                code: Some(crate::wire::SignalingErrorCode::TakenOver),
                message: "taken over".into(),
            },
            CandidateEvent::CloseObserved { code: 4410 },
            CandidateEvent::CloseObserved { code: 4404 },
            CandidateEvent::CloseObserved { code: 1000 },
        ]
    }

    /// #125 review: another client took the session over while a rebuild replaced the run. The
    /// old run's `taken_over` and `4410`, queued before the rebuild or reported while it tore
    /// down, are about the session, not the run: they still reach policy, and the replacement
    /// does not attach (its token would displace the client that won). Only once the replacement
    /// is cleared to attach is a `4410` on the old socket its own doing, and fenced.
    #[test]
    fn a_takeover_during_a_rebuild_still_ends_the_session() {
        let (old, output) = observer_fixture();
        let enders = session_enders();
        let (queued, teardown) = enders.split_at(2);
        for event in queued {
            old.telemetry.event(event.clone());
        }
        old.telemetry.retire();
        for event in teardown {
            old.telemetry.event(event.clone());
        }
        assert_eq!(lifecycle_in(&output), enders);
        assert!(
            !old.telemetry.clear_for_replacement(),
            "the replacement must not displace the client that took over"
        );

        let (old, output) = observer_fixture();
        old.telemetry.retire();
        assert!(old.telemetry.clear_for_replacement());
        old.telemetry
            .event(CandidateEvent::CloseObserved { code: 4410 });
        assert_eq!(
            lifecycle_in(&output),
            Vec::new(),
            "the replacement's own attach displaced the old socket"
        );
    }

    /// #125 review: policy records the codec a run decoded; a replaced run's must not stand for
    /// the replacement's.
    #[test]
    fn a_replaced_run_s_decoded_codec_never_reaches_policy() {
        let (old, output) = observer_fixture();
        old.telemetry.event(CandidateEvent::DecodedCodec {
            mime_type: "video/H264".into(),
            h264_profile: None,
        });
        old.telemetry.retire();
        old.telemetry.event(CandidateEvent::DecodedCodec {
            mime_type: "video/H265".into(),
            h264_profile: None,
        });
        assert_eq!(lifecycle_in(&output), Vec::new());
    }

    /// #125 review: frames the old run presented after the swap watch opened, before the rebuild
    /// retired it, must not count toward the replacement's continuity either.
    #[test]
    fn frames_presented_before_retirement_never_satisfy_the_swap_watch() {
        let mut candidate = GstreamerCandidate::new();
        let runtime = observer_fixture().0.telemetry.runtime.clone();
        let old = candidate.telemetry(&runtime);
        candidate.observer = Some(Arc::new(CandidateObserver::new(old.clone())));
        candidate.swap_watch = Some(SwapWatch {
            frames_at_swap: 0,
            negotiations_at_swap: 0,
            observed_at: Instant::now(),
        });
        for _ in 1..SWAP_CONTINUITY_FRAMES {
            old.metric(
                MetricName::PresentIntervalMs,
                crate::media_candidate::MeasurementSource::PresentationAdapter,
                16.7,
            );
        }
        candidate.retire_run();
        let replacement = candidate.telemetry(&runtime);
        replacement.metric(
            MetricName::PresentIntervalMs,
            crate::media_candidate::MeasurementSource::PresentationAdapter,
            16.7,
        );
        assert!(
            !candidate
                .drain()
                .events
                .contains(&CandidateEvent::SwapContinuous),
            "the old run's frames proved the swap"
        );
    }

    /// #118: a run that is finished must not prove an app swap continuous for its replacement.
    /// The swap verdict reads session-wide counters, and a retiring run's late presentation
    /// intervals counted there.
    #[test]
    fn a_retired_run_s_frames_never_satisfy_the_swap_watch() {
        let mut candidate = GstreamerCandidate::new();
        let runtime = observer_fixture().0.telemetry.runtime.clone();
        let old = candidate.telemetry(&runtime);
        candidate.swap_watch = Some(SwapWatch {
            frames_at_swap: 0,
            negotiations_at_swap: 0,
            observed_at: Instant::now(),
        });
        old.retire();
        for _ in 0..SWAP_CONTINUITY_FRAMES {
            old.metric(
                MetricName::PresentIntervalMs,
                crate::media_candidate::MeasurementSource::PresentationAdapter,
                16.7,
            );
        }
        assert!(
            !candidate
                .drain()
                .events
                .contains(&CandidateEvent::SwapContinuous),
            "a retired run's frames proved the swap"
        );

        let replacement = candidate.telemetry(&runtime);
        for _ in 0..SWAP_CONTINUITY_FRAMES {
            replacement.metric(
                MetricName::PresentIntervalMs,
                crate::media_candidate::MeasurementSource::PresentationAdapter,
                16.7,
            );
        }
        assert_eq!(
            candidate.drain().events,
            vec![CandidateEvent::SwapContinuous]
        );
    }

    /// A scanout-timed frame is attributed to the presentation adapter, a submit-timed one is not.
    ///
    /// Which clock produced the number is part of the number: reporting both under one source
    /// would let a headless run present a submit time as a time-to-glass.
    #[test]
    fn the_first_frame_source_says_which_clock_timed_it() {
        let (observer, output) = observer_fixture();

        observer
            .on_first_frame_measured(17, crate::media_shared::latency::FirstFrameClock::Scanout);

        let samples = first_frame_samples(&output);
        assert_eq!(samples.len(), 1);
        assert_eq!(
            samples[0].source,
            crate::media_candidate::MeasurementSource::PresentationAdapter
        );
    }

    /// Both publishers are idempotent between them: the frame is measured once, whoever gets
    /// there first.
    #[test]
    fn the_one_shot_and_the_latency_report_do_not_both_publish() {
        let (observer, output) = observer_fixture();

        observer.on_first_frame_measured(42, crate::media_shared::latency::FirstFrameClock::Submit);
        // The tick that would previously have been the only publisher, carrying a later reading
        // of the same event.
        observer.on_latency(crate::media_shared::latency::LatencyReport {
            first_frame_ms: Some(99),
            first_frame_clock: crate::media_shared::latency::FirstFrameClock::Scanout,
            ..latency_report_fixture()
        });

        let samples = first_frame_samples(&output);
        assert_eq!(samples.len(), 1, "one frame, one measurement");
        assert_eq!(
            samples[0].value, 42.0,
            "and it is the one taken at the frame, not the later re-reading"
        );
    }

    /// An engine that never calls the hook still gets its measurement from the latency report.
    ///
    /// The one-shot is an addition, not a replacement: an engine that has not wired up the hook
    /// still gets measured this way.
    #[test]
    fn an_engine_that_does_not_call_the_hook_is_still_measured() {
        let (observer, output) = observer_fixture();

        observer.on_latency(crate::media_shared::latency::LatencyReport {
            first_frame_ms: Some(64),
            first_frame_clock: crate::media_shared::latency::FirstFrameClock::Submit,
            ..latency_report_fixture()
        });

        let samples = first_frame_samples(&output);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].value, 64.0);
    }

    pub(super) fn trust(
        pin: Option<&[u8]>,
        allow_insecure_http: bool,
    ) -> crate::media_candidate::TrustPolicy {
        crate::media_candidate::TrustPolicy {
            pin: match pin.map(crate::tls_pin::fingerprint) {
                Some(sha256) => crate::media_candidate::ServerPin::Leaf { sha256 },
                None => crate::media_candidate::ServerPin::None,
            },
            allow_insecure_http,
        }
    }

    /// A plaintext WS server that never upgrades to real signaling behaviour: it just records
    /// every text frame the client sends, in order, so a test can assert on what did or did not
    /// cross the wire before some later stimulus (here: nothing at all, ever — the test that owns
    /// this fixture closes before sending an offer).
    async fn spawn_recording_signal_server(
    ) -> (u16, Arc<Mutex<Vec<String>>>, Arc<tokio::sync::Notify>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let recorded = frames.clone();
        let changed = Arc::new(tokio::sync::Notify::new());
        let notify = changed.clone();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await {
                    while let Some(Ok(message)) = socket.next().await {
                        if let Message::Text(text) = message {
                            recorded.lock().unwrap().push(text.to_string());
                            notify.notify_one();
                        }
                    }
                }
            }
        });
        (port, frames, changed)
    }

    /// A plaintext WS server that waits `delay` after accepting the connection, then sends a
    /// single real `offer` frame for the video peer connection, then records every text frame the
    /// client sends after that, in order.
    ///
    /// Recording only starts *after* the sleep+send, but nothing sent by the client earlier is
    /// lost — TCP/tungstenite buffers it — so a client that jumped the gun and sent something
    /// before the offer arrived still shows up, just first in `frames`, which is exactly the
    /// violation the test built on this wants to catch.
    async fn spawn_signal_server_with_delayed_offer(
        delay: Duration,
        offer_sdp: String,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let recorded = frames.clone();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await {
                    tokio::time::sleep(delay).await;
                    let offer = SignalingFrame::Offer {
                        sdp: offer_sdp,
                        pc: None,
                    };
                    let text =
                        serde_json::to_string(&offer).expect("SignalingFrame::Offer serializes");
                    if socket.send(Message::Text(text)).await.is_err() {
                        return;
                    }
                    while let Some(Ok(message)) = socket.next().await {
                        if let Message::Text(text) = message {
                            recorded.lock().unwrap().push(text.to_string());
                        }
                    }
                }
            }
        });
        (port, frames)
    }

    /// #127: a rebuild must not hide a takeover the old socket has already received. Another
    /// device took the session over and its `4410` sits unread on this run's socket when the
    /// rebuild stops the run. The engine's select is biased toward commands, so it handled the stop
    /// and exited without reading the close; policy never heard of the takeover, the telemetry
    /// queue held no session-ending signal, and `clear_for_replacement` let the rebuild attach and
    /// displace the client that won.
    #[test]
    fn a_takeover_already_on_the_socket_when_a_rebuild_stops_the_run_still_ends_the_session() {
        takeover_unread_at_rebuild_stop(vec![Message::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 4410.into(),
                reason: "taken over".into(),
            },
        ))]);
    }

    /// The same, when the host's `error {code: "taken_over"}` frame (amendment 54) is what sits
    /// unread: the driver turns it into `4410` for policy.
    #[test]
    fn a_taken_over_error_unread_when_a_rebuild_stops_the_run_still_ends_the_session() {
        takeover_unread_at_rebuild_stop(vec![Message::Text(
            r#"{"type":"error","code":"taken_over","message":"taken over"}"#.into(),
        )]);
    }

    /// Run an engine, have the host send `frames`, and stop the run for a rebuild before it reads
    /// them; the takeover must still reach policy and refuse the replacement.
    fn takeover_unread_at_rebuild_stop(frames: Vec<Message>) {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let connect_url = format!("ws://127.0.0.1:{port}/v1/signal?token=rebuild-drain-test");
            let (command_tx, command_rx) = mpsc::unbounded_channel();
            let output = Arc::new(Mutex::new(CandidateOutput::default()));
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
            let observer: Arc<dyn SessionObserver> = Arc::new(SilentObserver);
            let config = crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            };
            let engine = tokio::spawn(run_engine(
                RunEngineParams {
                    connect_url,
                    observer,
                    telemetry: Some(telemetry.clone()),
                    config,
                    reattach: false,
                    terms: SessionTerms::default(),
                    probe: None,
                },
                signaling_test_sink(),
                command_rx,
            ));
            let (stream, _) = listener.accept().await.unwrap();
            let mut server = tokio_tungstenite::accept_async(stream).await.unwrap();
            // The engine takes the socket in and goes idle on it.
            tokio::time::sleep(Duration::from_millis(300)).await;

            // The rebuild retires the run and stops it as the takeover's close lands. One thread,
            // and nothing here yields between the two, so the engine's next turn finds both the
            // stop and the close ready.
            telemetry.retire();
            for frame in frames {
                server.send(frame).await.unwrap();
            }
            command_tx.send(Command::StopForRebuild).unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(5), engine)
                .await
                .expect("the engine stops");

            assert!(
                output
                    .lock()
                    .unwrap()
                    .events
                    .contains(&CandidateEvent::CloseObserved { code: 4410 }),
                "the takeover reaches policy"
            );
            assert!(
                !telemetry.clear_for_replacement(),
                "and the replacement does not attach over the client that won"
            );
        });
    }

    /// #129 review: the run already read the host's `bye` and the driver queued its close, but the
    /// rebuild's stop won the biased select before the outbound arm sent it, and the host does not
    /// close its own side. The drain read only the socket, found nothing, and the queued close
    /// went with the run: policy never heard `1000`, and the replacement attached over a session
    /// the host had ended.
    #[test]
    fn a_bye_already_read_when_a_rebuild_stops_the_run_still_ends_the_session() {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let connect_url = format!("ws://127.0.0.1:{port}/v1/signal?token=rebuild-bye-test");
            let (command_tx, command_rx) = mpsc::unbounded_channel();
            let output = Arc::new(Mutex::new(CandidateOutput::default()));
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
            // The rebuild retires the run and stops it the moment the engine has read the `bye`:
            // the stop is then ahead of the driver's queued close on the engine's next turn.
            let probe = EngineProbe::new(false);
            let stopper = telemetry.clone();
            probe.on_driver_close(move || {
                stopper.retire();
                command_tx.send(Command::StopForRebuild).unwrap();
            });
            let observer: Arc<dyn SessionObserver> = Arc::new(SilentObserver);
            let config = crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            };
            let engine = tokio::spawn(run_engine(
                RunEngineParams {
                    connect_url,
                    observer,
                    telemetry: Some(telemetry.clone()),
                    config,
                    reattach: false,
                    terms: SessionTerms::default(),
                    probe: Some(probe),
                },
                signaling_test_sink(),
                command_rx,
            ));
            let (stream, _) = listener.accept().await.unwrap();
            let mut server = tokio_tungstenite::accept_async(stream).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;

            // The host says `bye` and keeps its side open.
            server
                .send(Message::Text(r#"{"type":"bye"}"#.into()))
                .await
                .unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(5), engine)
                .await
                .expect("the engine stops");

            assert!(
                output
                    .lock()
                    .unwrap()
                    .events
                    .contains(&CandidateEvent::CloseObserved { code: 1000 }),
                "the host's bye reaches policy"
            );
            assert!(
                !telemetry.clear_for_replacement(),
                "and the replacement does not attach over a session the host ended"
            );
            drop(server);
        });
    }

    /// A fresh launch (`reattach: false`) is CONNECT-SPEC step 7: "DO NOT SEND ANYTHING ON
    /// OPEN". The regression this guards is real — the engine used to run an unconditional
    /// 500 ms-after-open timer that fired a `restart_ice` hint for any peer connection whose
    /// offer had not yet arrived, indistinguishable from a reattach. Against a server slower
    /// than 500 ms to relay the first offer, that hint was the first frame the client ever sent.
    /// This drives `run_engine` against a server that never sends an offer
    /// at all and asserts the client stays silent well past that former 500 ms window.
    #[test]
    fn fresh_launch_sends_nothing_before_the_first_offer_arrives() {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (port, frames, _changed) = spawn_recording_signal_server().await;
            let connect_url = format!("ws://127.0.0.1:{port}/v1/signal?token=fresh-launch-test");
            let (_command_tx, command_rx) = mpsc::unbounded_channel();
            let observer: Arc<dyn SessionObserver> = Arc::new(SilentObserver);
            let config = crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            };

            let engine = tokio::spawn(run_engine(
                RunEngineParams {
                    connect_url,
                    observer,
                    telemetry: None,
                    config,
                    reattach: false,
                    terms: SessionTerms::default(),
                    probe: None,
                },
                signaling_test_sink(),
                command_rx,
            ));

            // Well past the 500 ms open-restart window the fresh-launch path must never arm.
            tokio::time::sleep(Duration::from_millis(900)).await;
            engine.abort();

            let seen = frames.lock().unwrap().clone();
            assert!(
                seen.is_empty(),
                "a fresh launch must not send any client frame before the first offer arrives: {seen:?}"
            );
        });
    }

    /// The positive half of the same guarantee: once a real offer *does* arrive — deliberately
    /// delayed past the former 500 ms open-restart window, so a regression of the bug above would
    /// have already sent a hint by the time this offer lands — the very first frame the client
    /// sends must be its answer, and nothing must have preceded it.
    #[test]
    fn fresh_launch_answers_a_delayed_offer_as_its_first_and_only_frame() {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let offer_sdp = negotiable_offer(include_str!(
                "../../../fixtures/quasar-wire/git-597b704/sdp/video-h264-abr-fec.sdp"
            ));
            let (port, frames) =
                spawn_signal_server_with_delayed_offer(Duration::from_millis(300), offer_sdp).await;
            let connect_url = format!("ws://127.0.0.1:{port}/v1/signal?token=delayed-offer-test");
            let (_command_tx, command_rx) = mpsc::unbounded_channel();
            let observer: Arc<dyn SessionObserver> = Arc::new(SilentObserver);
            let config = crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            };

            let engine = tokio::spawn(run_engine(
                RunEngineParams {
                    connect_url,
                    observer,
                    telemetry: None,
                    config,
                    reattach: false,
                    terms: SessionTerms::default(),
                    probe: None,
                },
                signaling_test_sink(),
                command_rx,
            ));

            // The offer lands at 300 ms; give the engine well past that, and past the former
            // 500 ms open-restart window, to answer it.
            tokio::time::sleep(Duration::from_millis(1_500)).await;
            engine.abort();

            let seen = frames.lock().unwrap().clone();
            let first = seen.first().unwrap_or_else(|| {
                panic!("the client never sent anything in response to the offer")
            });
            let parsed: SignalingFrame = serde_json::from_str(first).unwrap_or_else(|error| {
                panic!(
                    "the first client frame did not parse as a signaling frame: {error}: {first}"
                )
            });
            assert!(
                matches!(parsed, SignalingFrame::Answer { .. }),
                "the first client frame must be its answer to the offer, not: {seen:?}"
            );
        });
    }

    /// The mirror image, CONNECT-SPEC step 8: a reattach to replacement coordinates has no
    /// buffered offer waiting for it (the host only re-offers once asked), so on socket-open the
    /// engine must send `restart_ice` for the peer(s) it has not heard an offer for yet.
    #[test]
    fn reattach_sends_a_restart_ice_hint_on_open_when_no_offer_has_arrived() {
        initialize_gstreamer().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let (port, frames, changed) = spawn_recording_signal_server().await;
            let connect_url = format!("ws://127.0.0.1:{port}/v1/signal?token=reattach-test");
            let (_command_tx, command_rx) = mpsc::unbounded_channel();
            let observer: Arc<dyn SessionObserver> = Arc::new(SilentObserver);
            let config = crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            };

            let engine = tokio::spawn(run_engine(
                RunEngineParams {
                    connect_url,
                    observer,
                    telemetry: None,
                    config,
                    reattach: true,
                    terms: SessionTerms::default(),
                    probe: None,
                },
                signaling_test_sink(),
                command_rx,
            ));

            let observed = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let hints = frames
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|frame| {
                            matches!(
                                serde_json::from_str::<SignalingFrame>(frame),
                                Ok(SignalingFrame::RestartIce { .. })
                            )
                        })
                        .count();
                    if hints == 2 {
                        break;
                    }
                    changed.notified().await;
                }
            })
            .await;
            engine.abort();
            observed.expect("both restart hints must arrive after the socket opens");

            let seen = frames.lock().unwrap().clone();
            assert!(
                seen.iter().any(|frame| frame.contains("restart_ice")),
                "a reattach with no buffered offer must nudge for one on open: {seen:?}"
            );
        });
    }

    #[test]
    fn open_restart_timer_does_not_send_second_unanswered_restart_ice() {
        initialize_gstreamer().unwrap();
        let (signal_tx, mut signal_rx) = mpsc::unbounded_channel();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let pipeline = PeerPipeline::base(
            PeerConnectionId::Video,
            signal_tx.clone(),
            fatal_tx,
            Arc::new(SilentObserver),
            None,
            crate::media_candidate::CandidateConfig::default(),
            &SessionTerms::default(),
        )
        .unwrap();

        // Simulate a `restart_ice` already sent on this socket and not yet answered.
        pipeline
            .recovery
            .restart_unanswered
            .store(true, Ordering::SeqCst);
        assert!(
            !send_open_restart_hint(PeerConnectionId::Video, &pipeline, &signal_tx, true, false)
                .unwrap(),
            "already-unanswered restart_ice must suppress the open-restart hint"
        );
        assert!(signal_rx.try_recv().is_err(), "no duplicate frame sent");

        // Once the offer clears the unanswered flag, one hint may go out, and a second is blocked.
        pipeline.recovery.offer_received();
        assert!(
            send_open_restart_hint(PeerConnectionId::Video, &pipeline, &signal_tx, true, false)
                .unwrap(),
            "first open-restart hint goes through"
        );
        assert!(pipeline.recovery.restart_unanswered.load(Ordering::SeqCst));
        assert!(signal_rx.try_recv().is_ok());
        assert!(
            !send_open_restart_hint(PeerConnectionId::Video, &pipeline, &signal_tx, true, false)
                .unwrap(),
            "a second open-restart hint on the same socket is suppressed"
        );
        assert!(signal_rx.try_recv().is_err());
    }

    // Last, because it uses the helpers and `skip_without_element!` defined above.
    include!("repeated_offer_tests.rs");
    include!("offered_codec_tests.rs");
    // Linux keeps the last session's video sink for the shell until the next one (`linux::VIDEO_SINK`).
    #[cfg(target_os = "macos")]
    include!("session_release_tests.rs");
}

#[cfg(any(
    any(target_os = "ios", target_os = "tvos"),
    all(test, target_os = "macos")
))]
pub(crate) mod tvos_probe;
