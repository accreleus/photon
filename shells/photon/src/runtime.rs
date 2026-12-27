//! One `Player` per server, driven from a dedicated worker thread.
//!
//! The player is assembled by `core::server_player::build_player` over core's
//! `control_http::ControlTransport`; nothing about trust, credentials, redirects or the heartbeat
//! cadence is decided here. What this file owns is threading:
//!
//! - `Player::dispatch` blocks across control-plane HTTP, so every action runs on one worker
//!   thread, never on the UI thread. The heartbeat (`Synchronize`) is that worker's
//!   `recv_timeout`, at `PlayerState::heartbeat_interval` after the last one (a job in between
//!   does not put it off).
//! - Reads go through a published snapshot behind an `RwLock`, held only for a clone. Each publish
//!   raises the UI's [`Wake`], when it gave one ([`Runtime::set_wake`]), so the UI follows it
//!   at once.
//! - The present path (`PresentSink`) is taken once at construction and used outside the policy
//!   lock, so a display-link tick never waits on an HTTP call.
//! - Shutdown never blocks the caller. `begin_shutdown` trips core's shutdown state (which cancels
//!   a launch in flight and makes the player ignore everything but `Stop`) and queues the
//!   teardown; the worker drops every job still queued and runs core's `Player::teardown`, which
//!   ends and releases any session, bounded. Only process exit waits for it, bounded too
//!   (`wait_finished`).
//!
//! The app model (`crate::model`) drives a runtime through the [`Runtime`] trait, so its tests can
//! stand a scripted one in. [`PlayerRuntime`] is the real one, over core's `ControlTransport` or,
//! for fixtures and the browser build (whose transport is its own, #23), any other
//! [`ControlPlane`] through [`PlayerRuntime::over`].

use quasar_client_core::sync::{Mutex, RwLock};
use quasar_client_core::thread::{self as worker_thread, JoinHandle};
use quasar_client_core::timing::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, PoisonError};

use quasar_client_core::capability::{Capabilities, Measurements};
use quasar_client_core::control::{HttpTransport, TransportBaseUrl};
#[cfg(not(target_family = "wasm"))]
use quasar_client_core::control_http::ControlTransport;
use quasar_client_core::control_http::TransportFailure;
use quasar_client_core::media_candidate::{MediaCandidate, NativeSurface, TrustPolicy};
use quasar_client_core::player::SessionToken;
use quasar_client_core::player::{
    AuthenticationState, CancellationToken, HostHold, InputSink, Player, PlayerAction, PlayerState,
    PresentSink,
};
use quasar_client_core::server_player::{build_player, PlayerSetup};
use quasar_client_core::storage::{Attempt, SignInPort};

use crate::device::{Decoders, DeviceFacts};
use crate::local_jobs::{EndsSession, LocalJobs, Refused};
use crate::model::loader::{steps_signalled, STEP_COUNT};
use crate::wake::Wake;

/// How long quitting waits for the workers' teardowns, in total, after the storage queue
/// (`photon::local_jobs::wind_down`). Longer than core's `TEARDOWN_DEADLINE`, so a teardown that
/// is making progress is not cut off halfway; a request already in flight when shutdown began
/// can still outlast it (`REQUEST_TIMEOUT` is 30 s), and then the session is reported as possibly
/// left running.
pub const EXIT_WAIT: Duration = Duration::from_secs(12);

impl EndsSession for PlayerRuntime {
    fn wait_finished(&self, budget: Duration) -> bool {
        PlayerRuntime::wait_finished(self, budget)
    }
}

impl crate::retiring::Finishes for PlayerRuntime {
    fn is_finished(&self) -> bool {
        PlayerRuntime::is_finished(self)
    }
}

impl EndsSession for dyn Runtime {
    fn wait_finished(&self, budget: Duration) -> bool {
        Runtime::wait_finished(self, budget)
    }
}

impl crate::retiring::Finishes for dyn Runtime {
    fn is_finished(&self) -> bool {
        Runtime::is_finished(self)
    }
}

/// How often a release that failed is re-sent while the app is leaving the foreground (core's
/// backoff decides when a retry is due; this is how often the worker looks).
const RELEASE_POLL: Duration = Duration::from_millis(100);

/// A job for the worker: it gets the player as [`WorkerPlayer`].
pub type WorkerJob = Box<dyn FnOnce(&mut dyn WorkerPlayer) + Send>;

/// What the app model asks of one server's runtime. Every method returns at once; results arrive
/// in the published snapshot, or through what a [`WorkerJob`] sends.
pub trait Runtime {
    /// The normalised server address this runtime talks to.
    fn base_url(&self) -> &str;
    fn snapshot(&self) -> Published;
    /// How many times the worker has published: [`Self::snapshot`]'s count, without the state.
    fn publishes(&self) -> u64 {
        self.snapshot().publishes
    }
    /// How many publishes changed the state ([`Published::changes`]), without the state.
    fn changes(&self) -> u64 {
        self.snapshot().changes
    }
    /// Queue one action.
    fn dispatch(&self, action: PlayerAction);
    /// How many of the actions sent so far start or pick up a session
    /// (`PlayerAction::starts_session`). The worker runs them in order, so the next one's answer
    /// is in the first snapshot whose [`Published::starts_finished`] is more than this.
    fn starts_sent(&self) -> u64;
    /// Queue `job` to run on the worker with the player, in order with every other action. Dropped
    /// unrun once shutdown has begun. A job starts no session: that goes through
    /// [`Self::dispatch`], which counts it.
    fn with_player(&self, job: WorkerJob);
    /// Queue the capability report for `facts`, decoding what `decoders` says, measured on the
    /// worker.
    fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders);
    /// The most recent transport-level failure.
    fn last_transport_failure(&self) -> Option<TransportFailure>;
    /// The input path, handed over once.
    fn take_input_sink(&self) -> Option<InputSink>;
    /// Raise `wake` after every publish from now on, so the UI follows the new snapshot at once
    /// rather than at its next refresh. A runtime that publishes on the caller's thread needs none.
    fn set_wake(&self, wake: Wake) {
        let _ = wake;
    }
    /// A transport for this server's artwork (`GET /v1/artwork/…`, unauthenticated): the same
    /// address and trust as the player's, but its own client, so an artwork request never shares
    /// the player's per-request limit or reports its failures as the player's. `None`: no artwork.
    fn artwork_transport(&self) -> Option<Arc<dyn HttpTransport + Send + Sync>> {
        None
    }
    /// Bind the platform's video surface, of whatever kind it is (`NativeSurfaceKind`).
    fn attach_surface(&self, surface: NativeSurface);
    fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64);
    fn set_present_pacing(&self, enabled: bool) -> Result<(), String>;
    /// One display refresh.
    fn present_tick(&self) -> Result<(), String>;
    /// Cancel a launch that is still waiting on the server, from this thread, without waiting for
    /// the worker (which is blocked in that very call). Whatever the server created is abandoned
    /// and released by the worker when the call returns. With no launch in flight and nothing
    /// held, the token is simply left cancelled: the next launch starts with a fresh one.
    fn cancel_launch(&self);
    /// Start closing; never waits.
    fn begin_shutdown(&self);
    /// The worker has finished. Never blocks.
    fn is_finished(&self) -> bool;
    /// Wait for the worker, at most `budget`. Process exit only.
    fn wait_finished(&self, budget: Duration) -> bool;

    /// Sign out: forget the stored sign-in through `local` (`forget`), and queue the server-side
    /// revoke on this runtime's worker.
    ///
    /// The forgetting does not go through the worker: a worker drops its queued jobs once its
    /// shutdown begins, so Sign out followed quickly by Change server or quit would otherwise
    /// leave the token stored. The revoke may be dropped that way; the local forget is not. If
    /// the storage thread refuses the forget, the revoke is still queued and the refusal is
    /// returned.
    fn sign_out(&self, local: &LocalJobs, forget: Box<dyn FnOnce() + Send>) -> Result<(), Refused> {
        let queued = local.run(forget);
        // Only a player that holds a token is signed out: one whose sign-in core discarded has
        // revoked it already (`SignInPort::revoke`), and a second sign-out would only report
        // "not signed in" as a problem.
        self.with_player(Box::new(|player| {
            if player.session_token().is_some() {
                player.dispatch(PlayerAction::SignOut);
            }
        }));
        queued
    }
}

/// The player as a worker job sees it: core's storage port (`SignInPort`) plus the one direct
/// action the unsaved sign-in needs.
pub trait WorkerPlayer: SignInPort {
    fn dispatch(&mut self, action: PlayerAction);

    /// End and release any session for an app leaving the foreground, carrying the release's
    /// retries to the end within `deadline` (core's `Player::release_within`). Blocks the worker
    /// for about `deadline`: each release request is bounded by the time left in it, so a server
    /// that never answers does not hold the worker past it (a launch still in flight when the job
    /// starts is waited for first, and is not bounded by this).
    fn release_session(&mut self, deadline: Duration) -> SessionRelease;

    /// Whether core's loaded library has `app_id` favourited now (`None`: not in it, or no
    /// library). Read right after a `SetFavourite`, it is the server's answer: core rolls a
    /// refused toggle back before the job ends.
    fn favourite(&self, app_id: uuid::Uuid) -> Option<bool>;

    /// The account's default launch profile as core's preferences hold it now: `None` when the
    /// last read or change failed. Read right after an `UpdateProfilePreferences`, it is the
    /// server's answer: core keeps the last confirmed value when a change is refused.
    fn default_profile(&self) -> Option<Option<String>>;

    /// Core's account state now: read right after an account action, it is the server's answer
    /// (the HUD's presentation and display changes).
    fn account(&self) -> quasar_client_core::player::AccountState {
        quasar_client_core::player::AccountState::default()
    }

    /// The session's phase and the player's problem now: read right after a `SwapApp`, whether
    /// core took the swap (`Swapping`) or refused it.
    fn swap_answer(
        &self,
    ) -> (
        Option<quasar_client_core::player::PlaybackPhase>,
        Option<String>,
    ) {
        (None, None)
    }
}

/// What the worker found, and left, when it ended the session of an app leaving the foreground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRelease {
    /// There was a session (live or ended) when the worker looked; `false`: nothing to end.
    pub had_session: bool,
    /// What the host is left holding.
    pub hold: HostHold,
}

impl WorkerPlayer for Player {
    fn dispatch(&mut self, action: PlayerAction) {
        Player::dispatch(self, action);
    }

    fn release_session(&mut self, deadline: Duration) -> SessionRelease {
        let had_session = self.state().session.is_some();
        let hold = self.release_within(deadline, RELEASE_POLL, |_| {});
        SessionRelease { had_session, hold }
    }

    fn favourite(&self, app_id: uuid::Uuid) -> Option<bool> {
        match &self.state().library {
            quasar_client_core::player::LibraryState::Ready { items, .. } => items
                .iter()
                .find(|item| item.id == app_id)
                .map(|item| item.favourite),
            _ => None,
        }
    }

    fn account(&self) -> quasar_client_core::player::AccountState {
        self.state().account.clone()
    }

    fn swap_answer(
        &self,
    ) -> (
        Option<quasar_client_core::player::PlaybackPhase>,
        Option<String>,
    ) {
        let state = self.state();
        (
            state.session.as_ref().map(|session| session.phase),
            state
                .problem
                .as_ref()
                .map(|problem| problem.message.clone()),
        )
    }

    fn default_profile(&self) -> Option<Option<String>> {
        let preferences = &self.state().account.profile_preferences;
        if preferences.status == quasar_client_core::player::AccountStatus::Failed {
            return None;
        }
        preferences
            .value
            .as_ref()
            .map(|prefs| prefs.default_profile_id.clone())
    }
}

/// A [`WorkerPlayer`] as core's storage calls take it (`&mut impl SignInPort`).
pub struct Port<'a>(pub &'a mut dyn WorkerPlayer);

impl SignInPort for Port<'_> {
    fn server_origin(&self) -> Option<String> {
        self.0.server_origin()
    }
    fn has_device_key(&self) -> bool {
        self.0.has_device_key()
    }
    fn restore(&mut self, token: &SessionToken) -> Attempt {
        self.0.restore(token)
    }
    fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
        self.0.sign_in(email, password)
    }
    fn session_token(&self) -> Option<SessionToken> {
        self.0.session_token()
    }
    fn revoke(&mut self) {
        self.0.revoke();
    }
}

/// The control plane a [`PlayerRuntime`] talks to: core's `ControlTransport`, or a fixture.
pub trait ControlPlane: HttpTransport + TransportBaseUrl + Send + Sync + 'static {
    /// The normalised base URL every request path is resolved against.
    fn base_url(&self) -> String;
    fn last_failure(&self) -> Option<TransportFailure>;
    /// A warm round trip, for the capability report; `None` when unmeasured.
    fn measure_warm_rtt_ms(&self) -> Option<i64>;
}

#[cfg(not(target_family = "wasm"))] // core's blocking transport; the browser build brings its own (#23)
impl ControlPlane for ControlTransport {
    fn base_url(&self) -> String {
        ControlTransport::base_url(self).to_owned()
    }
    fn last_failure(&self) -> Option<TransportFailure> {
        ControlTransport::last_failure(self)
    }
    fn measure_warm_rtt_ms(&self) -> Option<i64> {
        ControlTransport::measure_warm_rtt_ms(self)
    }
}

enum Job {
    Dispatch(Box<PlayerAction>),
    /// Measure what only the network can tell (RTT, through the server's own trust policy), then
    /// post the capability report built by core.
    ReportCapabilities(DeviceFacts, Decoders),
    AttachSurface(NativeSurface),
    /// Run on the worker with the player: the storage policy's sign-in, restore and sign-out,
    /// which dispatch actions and then read or write the vault. The state is published after.
    WithPlayer(Box<dyn FnOnce(&mut Player) + Send>),
    Shutdown,
}

/// The snapshot the UI reads, plus how many times the worker has published it.
#[derive(Debug, Clone)]
pub struct Published {
    /// Shared, not copied: a snapshot is read several times a frame, and the state holds the
    /// whole library (owner review 2026-11-25: cloning it on every read was most of a frame's
    /// cost at 2000 titles).
    pub state: Arc<PlayerState>,
    pub publishes: u64,
    /// How many of those publishes carried a state different from the one before: a heartbeat
    /// that changed nothing leaves it as it was (the view's draw-at-once test).
    pub changes: u64,
    /// How many actions that start or pick up a session the worker had finished by this state
    /// (core's `Player::starts_finished`; [`Runtime::starts_sent`] counts them as they go). Beside
    /// the state, not in it: it is no change to draw.
    pub starts_finished: u64,
    /// When the worker published it.
    pub at: Instant,
    /// For the session's launch, when the publish that first showed each loader step done went
    /// out (as a paint lights them, `loader::steps_signalled`): the signal each step's paint
    /// answers (the automation driver's `signal.*` events). `None`: not done yet.
    pub steps_at: [Option<Instant>; STEP_COUNT],
    /// The hold of the host's sound over the session's launch and what follows it, one entry for each
    /// publish that changed it (the automation driver's `audio_hold` events): a reader that looks
    /// less often than the worker publishes misses none.
    pub audio_holds: AudioHolds,
    /// The codecs the last capability report advertised (the engine's answer: HEVC only with the
    /// patched plugin, #116). `None` until a report has been built.
    pub advertised: Option<quasar_client_core::capability::CodecMap>,
}

/// When each loader step of the session's launch was first published done ([`Published::steps_at`]).
/// A new launch (core's `LaunchProgress::launch`) or no session starts it over.
#[derive(Debug, Default)]
pub struct StepStamps {
    launch: Option<u64>,
    at: [Option<Instant>; STEP_COUNT],
}

impl StepStamps {
    /// Follow `state`, published at `now`; the stamps as of it.
    pub fn follow(&mut self, state: &PlayerState, now: Instant) -> [Option<Instant>; STEP_COUNT] {
        let Some(session) = state.session.as_ref() else {
            *self = StepStamps::default();
            return self.at;
        };
        if self.launch != Some(session.progress.launch) {
            *self = StepStamps {
                launch: Some(session.progress.launch),
                at: [None; STEP_COUNT],
            };
        }
        // The reveal cap is the driver's to stamp (it holds the press's time).
        let done = steps_signalled(&session.progress, session.server_state.as_ref(), None);
        for at in self.at.iter_mut().take(done) {
            at.get_or_insert(now);
        }
        self.at
    }
}

/// One publish that changed whether the host's sound is held, or whether an engine is there to play it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHold {
    pub at: Instant,
    /// Core's `stream_audio_held`.
    pub held: bool,
    /// Core's `Player::engine_attached`. Without one core counts nothing as held, and the next attach
    /// says the hold again.
    pub attached: bool,
}

/// The changes of [`AudioHold`] since a launch began ([`Published::audio_holds`]). A new launch or no
/// session starts them over, as with [`StepStamps`].
#[derive(Debug, Clone, Default)]
pub struct AudioHolds {
    pub launch: Option<u64>,
    pub changes: Vec<AudioHold>,
}

impl AudioHolds {
    /// Follow `state`, published at `at` with or without an engine attached.
    pub fn follow(&mut self, state: &PlayerState, attached: bool, at: Instant) {
        let launch = state
            .session
            .as_ref()
            .map(|session| session.progress.launch);
        if self.launch != launch {
            *self = AudioHolds {
                launch,
                changes: Vec::new(),
            };
        }
        let held = state.stream_audio_held;
        let same = |last: &AudioHold| (last.held, last.attached) == (held, attached);
        if launch.is_some() && !self.changes.last().is_some_and(same) {
            self.changes.push(AudioHold { at, held, attached });
        }
    }
}

/// The media engine every player is built with: core's engine for this platform (GStreamer on
/// macOS).
#[cfg(not(feature = "fake-engine"))]
fn media_candidate() -> Box<dyn MediaCandidate> {
    quasar_client_core::server_player::platform_candidate()
}

/// The media engine every player is built with: feature `fake-engine`, core's fake engine
/// (`media_fake`). Loader steps `PHOTON_FAKE_ENGINE_STEP_MS` apart (default 150), then synthetic
/// frames at 60 fps whose decode time, age and input round trip drift on a slow wave. It opens no socket and draws nothing into the layer.
#[cfg(feature = "fake-engine")]
fn media_candidate() -> Box<dyn MediaCandidate> {
    use quasar_client_core::media_fake::{FakeEngine, FakeEngineConfig};
    let step_ms = std::env::var("PHOTON_FAKE_ENGINE_STEP_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(150);
    // Varying frames: the HUD's live figures move, as they do over a real network.
    let mut config = FakeEngineConfig::shell(Duration::from_millis(step_ms));
    config.frames = quasar_client_core::media_fake::FakeFrames::Varying { fps: 60 };
    Box::new(fake_or_webtransport::Router::new(FakeEngine::with_config(
        config,
    )))
}

/// Offline runs over WebTransport (OF2-P): fake-quasar's WebTransport agent is real, so a session
/// launched onto it attaches core's real engine, which connects, decodes PyroWave on Metal and
/// presents into the layer. Every other session stays on the fake engine.
///
/// When the real engine leaves WebTransport (`TransportFallback`: the handshake failed, the
/// certificate did not match, nothing decoded), its WebRTC is fake-quasar's fake signaling, which
/// only the fake engine plays: the router reports the fallback, lets the real engine go and
/// attaches the session's WebRTC coordinates to the fake engine, so offline runs exercise the
/// fallback the way a real host's WebRTC would carry on.
#[cfg(feature = "fake-engine")]
mod fake_or_webtransport {
    use quasar_client_core::media_candidate::{
        CandidateCommand, CandidateEvent, CandidateFailure, CandidateIdentity, CandidateOutput,
        CandidateRuntime, FailureKind, MediaCandidate,
    };
    use quasar_client_core::media_fake::FakeEngine;
    use quasar_client_core::player::MediaSession;

    pub struct Router {
        fake: FakeEngine,
        real: Option<Box<dyn MediaCandidate>>,
        runtime: Option<CandidateRuntime>,
        /// The WebTransport session the real engine holds, for the fake engine's WebRTC on a
        /// fallback.
        attached: Option<MediaSession>,
    }

    impl Router {
        pub fn new(fake: FakeEngine) -> Self {
            Router {
                fake,
                real: None,
                runtime: None,
                attached: None,
            }
        }
    }

    impl MediaCandidate for Router {
        fn identity(&self) -> CandidateIdentity {
            match &self.real {
                Some(real) => real.identity(),
                None => self.fake.identity(),
            }
        }

        fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
            self.runtime = Some(runtime.clone());
            self.fake.configure(runtime)
        }

        fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
            match command {
                CandidateCommand::Attach(session) if session.webtransport.is_some() => {
                    let runtime = self.runtime.clone().ok_or_else(|| {
                        CandidateFailure::Contract("configure must precede an attach".into())
                    })?;
                    let mut real = quasar_client_core::server_player::platform_candidate();
                    real.configure(runtime)?;
                    self.attached = Some(session.clone());
                    real.execute(CandidateCommand::Attach(session))?;
                    self.real = Some(real);
                    Ok(())
                }
                CandidateCommand::Stop => {
                    self.attached = None;
                    // The fake reports `Stopped`; the real engine closes its connection.
                    if let Some(mut real) = self.real.take() {
                        real.execute(CandidateCommand::Stop)?;
                    }
                    self.fake.execute(CandidateCommand::Stop)
                }
                CandidateCommand::RebindSurface(surface) => {
                    if let Some(runtime) = self.runtime.as_mut() {
                        runtime.surface = surface;
                    }
                    match self.real.as_mut() {
                        Some(real) => real.execute(CandidateCommand::RebindSurface(surface)),
                        None => self.fake.execute(CandidateCommand::RebindSurface(surface)),
                    }
                }
                // The fake's flag is what automation reads as the engine's word on the hold
                // (`media_fake::fake_audio_held`): it follows only a hold the routed engine took.
                CandidateCommand::HoldStreamAudio(held) => match self.real.as_mut() {
                    Some(real) => {
                        real.execute(CandidateCommand::HoldStreamAudio(held))?;
                        self.fake.execute(CandidateCommand::HoldStreamAudio(held))
                    }
                    None => self.fake.execute(CandidateCommand::HoldStreamAudio(held)),
                },
                other => match self.real.as_mut() {
                    Some(real) => real.execute(other),
                    None => self.fake.execute(other),
                },
            }
        }

        fn drain(&mut self) -> CandidateOutput {
            let mut out = self.fake.drain();
            let Some(real) = self.real.as_mut() else {
                return out;
            };
            let mut more = real.drain();
            out.metrics.append(&mut more.metrics);
            let fell_back = more
                .events
                .iter()
                .position(|event| matches!(event, CandidateEvent::TransportFallback { .. }));
            let Some(at) = fell_back else {
                out.events.append(&mut more.events);
                return out;
            };
            // Up to the fallback is the real engine's; what it did after (its own WebRTC
            // attempt) is not this session's any more.
            more.events.truncate(at + 1);
            out.events.append(&mut more.events);
            if let Some(mut real) = self.real.take() {
                let _ = real.execute(CandidateCommand::Stop);
            }
            if let Some(mut session) = self.attached.take() {
                session.webtransport = None;
                if let Err(error) = self.fake.execute(CandidateCommand::Attach(session)) {
                    out.events.push(CandidateEvent::Failed {
                        message: format!("WebRTC fallback failed: {error}"),
                        kind: FailureKind::Transport,
                    });
                }
            }
            out
        }
    }
}

/// Whether the players this shell builds have a media engine: core's platform engine, or the fake
/// one (feature `fake-engine`). One half of whether a session can start (`can_start_sessions`).
pub const fn has_media_engine() -> bool {
    quasar_client_core::server_player::platform_has_media_engine() || cfg!(feature = "fake-engine")
}

pub struct PlayerRuntime {
    base_url: String,
    jobs: mpsc::Sender<Job>,
    published: Arc<RwLock<Published>>,
    transport: Arc<dyn ControlPlane>,
    present: PresentSink,
    input: RefCell<Option<InputSink>>,
    cancel: CancellationToken,
    finished: mpsc::Receiver<()>,
    worker: RefCell<Option<JoinHandle<()>>>,
    artwork: Option<Arc<dyn HttpTransport + Send + Sync>>,
    /// The UI's wake-up, raised by the worker after each publish ([`Runtime::set_wake`]).
    wake: Arc<Mutex<Option<Wake>>>,
    /// [`Runtime::starts_sent`].
    starts_sent: Arc<AtomicU64>,
}

impl PlayerRuntime {
    /// Build the transport and the player for `server_url` under `trust`, and start the worker.
    ///
    /// `device_key` identifies this installation to the server (`core::storage` keeps it in the
    /// Keychain); `None` when the Keychain could not be read, and then core omits it.
    #[cfg(not(target_family = "wasm"))] // the browser build uses `over` with its own transport
    pub fn new(
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Self, String> {
        let transport =
            Arc::new(ControlTransport::new(server_url, &trust).map_err(|error| error.to_string())?);
        // The artwork's own client over the same address and trust (`Runtime::artwork_transport`).
        let artwork =
            Arc::new(ControlTransport::new(server_url, &trust).map_err(|error| error.to_string())?);
        Ok(Self::over(transport, trust, device_key)?.with_artwork(artwork))
    }

    /// Fetch artwork through `transport` (`Runtime::artwork_transport`).
    pub fn with_artwork(mut self, transport: Arc<dyn HttpTransport + Send + Sync>) -> Self {
        self.artwork = Some(transport);
        self
    }

    /// [`PlayerRuntime::new`] over a control plane already built (core's transport, or a fixture's).
    pub fn over(
        transport: Arc<dyn ControlPlane>,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Self, String> {
        Self::over_with(transport, trust, device_key, media_candidate())
    }

    /// [`PlayerRuntime::over`] with the media engine given: a host whose engine is its own (the
    /// browser build's WebRTC, `shells/photon-web`).
    pub fn over_with(
        transport: Arc<dyn ControlPlane>,
        trust: TrustPolicy,
        device_key: Option<String>,
        candidate: Box<dyn MediaCandidate>,
    ) -> Result<Self, String> {
        let base_url = transport.base_url();
        // The declared server is the transport's own normalised base (what `connect_candidates`
        // made of the address the person chose); `build_player` reads the transport's base URL
        // too, so the credential decision is never this shell's to assert.
        let setup = PlayerSetup {
            server_url: base_url.clone(),
            device_key,
            trust,
            // The `CAMetalLayer` is handed over when the session view first lays out.
            expect_shell_surface: true,
        };
        let player = build_player(Arc::clone(&transport), setup, candidate);
        let present = player.present_sink();
        let input = Some(player.input_sink());
        let cancel = player.cancellation();
        let published = Arc::new(RwLock::new(Published {
            state: Arc::new(player.state().clone()),
            publishes: 0,
            changes: 0,
            starts_finished: 0,
            at: Instant::now(),
            steps_at: [None; STEP_COUNT],
            audio_holds: AudioHolds::default(),
            advertised: None,
        }));
        let wake: Arc<Mutex<Option<Wake>>> = Arc::default();

        let (jobs, inbox) = mpsc::channel::<Job>();
        let (finished_tx, finished) = mpsc::channel::<()>();
        let worker_published = Arc::clone(&published);
        let worker_transport = Arc::clone(&transport);
        let worker_wake = Arc::clone(&wake);
        let starts_sent = Arc::<AtomicU64>::default();
        let worker_starts_sent = Arc::clone(&starts_sent);
        let worker = worker_thread::Builder::new()
            .name("photon-player".into())
            .spawn(move || {
                run_worker(
                    player,
                    inbox,
                    worker_published,
                    worker_transport,
                    worker_wake,
                    worker_starts_sent,
                );
                let _ = finished_tx.send(());
            })
            .map_err(|error| format!("could not start the player thread: {error}"))?;

        Ok(PlayerRuntime {
            base_url,
            jobs,
            published,
            transport,
            present,
            input: RefCell::new(input),
            cancel,
            finished,
            worker: RefCell::new(Some(worker)),
            artwork: None,
            wake,
            starts_sent,
        })
    }

    /// The input path (`InputSink`), handed over once: the view's game input owns it. Lock-free
    /// like the present path, so a mouse sample never waits on an HTTP call (P92-1).
    pub fn take_input_sink(&self) -> Option<InputSink> {
        self.input.borrow_mut().take()
    }

    /// The normalised server address this runtime talks to.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Queue one action. Returns immediately; the result arrives in the next snapshot.
    pub fn dispatch(&self, action: PlayerAction) {
        if action.starts_session() {
            self.starts_sent.fetch_add(1, Ordering::Relaxed);
        }
        let _ = self.jobs.send(Job::Dispatch(Box::new(action)));
    }

    /// Queue `job` to run on the worker with the player, in order with every other action. Like
    /// any queued job it is dropped unrun once shutdown has begun.
    pub fn with_player(&self, job: impl FnOnce(&mut Player) + Send + 'static) {
        let _ = self.jobs.send(Job::WithPlayer(Box::new(job)));
    }

    /// Sign out ([`Runtime::sign_out`]): forget locally through `local`, revoke on the worker.
    pub fn sign_out(
        &self,
        local: &LocalJobs,
        forget: impl FnOnce() + Send + 'static,
    ) -> Result<(), Refused> {
        Runtime::sign_out(self, local, Box::new(forget))
    }

    /// Queue the capability report (`ReportCapabilities`), measured on the worker.
    pub fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders) {
        let _ = self.jobs.send(Job::ReportCapabilities(facts, decoders));
    }

    /// Bind the shell-owned surface (on Apple platforms a `CAMetalLayer` by its address,
    /// `NativeSurface::metal_layer`), as `FfiPlayer::attach_metal_layer` does. Through the worker:
    /// `Player::attach_surface` takes `&mut Player`.
    pub fn attach_surface(&self, surface: NativeSurface) {
        let _ = self.jobs.send(Job::AttachSurface(surface));
    }

    /// Lock-free and advisory; a no-op without a session (the engine's refusal is dropped, as
    /// `FfiPlayer::reconfigure_surface` drops it).
    pub fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        let _ = self
            .present
            .reconfigure_surface(width_px, height_px, generation);
    }

    pub fn set_present_pacing(&self, enabled: bool) -> Result<(), String> {
        self.present
            .set_pacing(enabled)
            .map_err(|failure| failure.0)
    }

    /// One display refresh.
    pub fn present_tick(&self) -> Result<(), String> {
        self.present.tick().map_err(|failure| failure.0)
    }

    pub fn snapshot(&self) -> Published {
        self.published
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The most recent transport-level failure: a refused certificate reads differently from a
    /// server that is not answering.
    pub fn last_transport_failure(&self) -> Option<TransportFailure> {
        self.transport.last_failure()
    }

    /// Cancel a launch in flight (`Runtime::cancel_launch`).
    pub fn cancel_launch(&self) {
        self.cancel.cancel();
    }

    /// Start closing this runtime and return at once; never waits for the worker.
    ///
    /// Core's shutdown state is tripped first, from this thread: it cancels a launch the server
    /// is holding open and makes the player ignore every action but `Stop`, so nothing queued
    /// before this call (a launch, a capability report) can run. Then the teardown is queued; the
    /// worker runs it as soon as the request it may be blocked in returns. Idempotent.
    pub fn begin_shutdown(&self) {
        self.cancel.begin_shutdown();
        let _ = self.jobs.send(Job::Shutdown);
    }

    /// Whether the worker has finished: the teardown is over and the player, with its media
    /// engine, has been dropped. Never blocks.
    pub fn is_finished(&self) -> bool {
        let mut worker = self.worker.borrow_mut();
        let Some(handle) = worker.as_ref() else {
            return true;
        };
        match self.finished.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => {}
            Err(TryRecvError::Empty) if handle.is_finished() => {}
            Err(TryRecvError::Empty) => return false,
        }
        if let Some(handle) = worker.take() {
            let _ = handle.join();
        }
        true
    }

    /// Wait for the worker, at most `budget`. For process exit only; the UI thread never waits
    /// on a worker otherwise. Returns whether it finished.
    pub fn wait_finished(&self, budget: Duration) -> bool {
        if self.is_finished() {
            return true;
        }
        match worker_thread::recv_timeout(&self.finished, budget) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                // The worker signals as its last act, so this join is immediate.
                if let Some(handle) = self.worker.borrow_mut().take() {
                    let _ = handle.join();
                }
                true
            }
            Err(RecvTimeoutError::Timeout) => false,
        }
    }
}

impl Runtime for PlayerRuntime {
    fn base_url(&self) -> &str {
        PlayerRuntime::base_url(self)
    }
    fn snapshot(&self) -> Published {
        PlayerRuntime::snapshot(self)
    }
    fn publishes(&self) -> u64 {
        self.published
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .publishes
    }
    fn changes(&self) -> u64 {
        self.published
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .changes
    }
    fn dispatch(&self, action: PlayerAction) {
        PlayerRuntime::dispatch(self, action);
    }
    fn starts_sent(&self) -> u64 {
        self.starts_sent.load(Ordering::Relaxed)
    }
    fn with_player(&self, job: WorkerJob) {
        PlayerRuntime::with_player(self, move |player: &mut Player| job(player));
    }
    fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders) {
        PlayerRuntime::report_capabilities(self, facts, decoders);
    }
    fn last_transport_failure(&self) -> Option<TransportFailure> {
        PlayerRuntime::last_transport_failure(self)
    }
    fn take_input_sink(&self) -> Option<InputSink> {
        PlayerRuntime::take_input_sink(self)
    }
    fn set_wake(&self, wake: Wake) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }
    fn artwork_transport(&self) -> Option<Arc<dyn HttpTransport + Send + Sync>> {
        self.artwork.clone()
    }
    fn attach_surface(&self, surface: NativeSurface) {
        PlayerRuntime::attach_surface(self, surface);
    }
    fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        PlayerRuntime::reconfigure_surface(self, width_px, height_px, generation);
    }
    fn set_present_pacing(&self, enabled: bool) -> Result<(), String> {
        PlayerRuntime::set_present_pacing(self, enabled)
    }
    fn present_tick(&self) -> Result<(), String> {
        PlayerRuntime::present_tick(self)
    }
    fn cancel_launch(&self) {
        PlayerRuntime::cancel_launch(self);
    }
    fn begin_shutdown(&self) {
        PlayerRuntime::begin_shutdown(self);
    }
    fn is_finished(&self) -> bool {
        PlayerRuntime::is_finished(self)
    }
    fn wait_finished(&self, budget: Duration) -> bool {
        PlayerRuntime::wait_finished(self, budget)
    }
}

impl Drop for PlayerRuntime {
    /// Never blocks: the worker goes on with its teardown on its own thread.
    fn drop(&mut self) {
        self.begin_shutdown();
    }
}

/// The capability report handed to core last, to be made again when the device turns out to decode
/// something else (`Decoders::changed_report`).
struct Reported {
    facts: DeviceFacts,
    decoders: Decoders,
    report: Capabilities,
}

/// Whether the worker may take the time to ask the device's decoders again: someone is signed in, no
/// session is there, and none is asked for, not even in the queue. One that has ended stays in the state
/// until the next one or the sign-out, and is none here, as for core (`Player::session_is_live`).
fn at_rest(state: &PlayerState, starts_sent: u64, starts_finished: u64) -> bool {
    matches!(state.authentication, AuthenticationState::SignedIn { .. })
        && state
            .session
            .as_ref()
            .is_none_or(|session| session.phase.is_terminal())
        && starts_sent == starts_finished
}

fn run_worker(
    mut player: Player,
    inbox: mpsc::Receiver<Job>,
    published: Arc<RwLock<Published>>,
    transport: Arc<dyn ControlPlane>,
    wake: Arc<Mutex<Option<Wake>>>,
    starts_sent: Arc<AtomicU64>,
) {
    let started = Instant::now();
    let stamps = RefCell::new(StepStamps::default());
    let publish = |state: PlayerState, starts_finished: u64, attached: bool| {
        {
            let now = Instant::now();
            let steps_at = stamps.borrow_mut().follow(&state, now);
            let mut slot = published.write().unwrap_or_else(PoisonError::into_inner);
            if *slot.state != state {
                slot.changes += 1;
            }
            slot.audio_holds.follow(&state, attached, now);
            slot.state = Arc::new(state);
            slot.publishes += 1;
            slot.starts_finished = starts_finished;
            slot.at = now;
            slot.steps_at = steps_at;
        }
        if let Some(wake) = wake.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            wake.raise();
        }
    };
    let cancel = player.cancellation();
    // No sized endpoint to time throughput against, so downlink stays unmeasured rather than
    // invented (as the macOS shell reports it).
    let measure = || Measurements::new(transport.measure_warm_rtt_ms(), None);
    let advertise = |report: &Capabilities| {
        published
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .advertised = Some(report.codecs());
    };
    let mut reported: Option<Reported> = None;

    // The heartbeat runs on its own clock: a job between two beats does not put the next one off
    // (a steady stream of jobs would otherwise starve it, and with it the engine's events, which
    // core drains on the beat). A shorter interval (a session began) brings it forward.
    let mut beat = Instant::now() + player.state().heartbeat_interval();
    loop {
        beat = beat.min(Instant::now() + player.state().heartbeat_interval());
        let job =
            worker_thread::recv_timeout(&inbox, beat.saturating_duration_since(Instant::now()));
        // Once shutdown has begun, whatever was queued before it is dropped unrun: only the
        // teardown runs. The same when the runtime is gone without one (its `Drop` queues one,
        // but a live session must be sent `Stop` either way).
        if cancel.is_shutting_down() || matches!(job, Err(RecvTimeoutError::Disconnected)) {
            teardown(&mut player, &publish);
            return;
        }
        match job {
            Ok(Job::Dispatch(action)) => {
                let state = player.dispatch(*action);
                publish(state, player.starts_finished(), player.engine_attached());
            }
            Ok(Job::ReportCapabilities(facts, decoders)) => {
                let report = decoders.report(facts.clone(), measure());
                advertise(&report);
                reported = Some(Reported {
                    facts,
                    decoders,
                    report: report.clone(),
                });
                let state = player.dispatch(PlayerAction::ReportCapabilities(Box::new(report)));
                publish(state, player.starts_finished(), player.engine_attached());
            }
            Ok(Job::AttachSurface(surface)) => player.attach_surface(surface),
            Ok(Job::WithPlayer(job)) => {
                job(&mut player);
                publish(
                    player.state().clone(),
                    player.starts_finished(),
                    player.engine_attached(),
                );
            }
            // Only ever sent after `begin_shutdown`, which the check above has seen.
            Ok(Job::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                teardown(&mut player, &publish);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                beat = Instant::now() + player.state().heartbeat_interval();
                let state = player.dispatch(PlayerAction::Synchronize {
                    now_monotonic_ms: u64::try_from(started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    now_unix_ms: unix_ms(),
                });
                publish(state, player.starts_finished(), player.engine_attached());
                let sent = starts_sent.load(Ordering::Relaxed);
                if !at_rest(player.state(), sent, player.starts_finished()) {
                    continue;
                }
                let changed = reported.as_mut().and_then(|last| {
                    let report =
                        last.decoders
                            .changed_report(&last.facts, &last.report, measure)?;
                    last.report = report.clone();
                    Some(report)
                });
                if let Some(report) = changed {
                    advertise(&report);
                    let state = player.dispatch(PlayerAction::UpdateCapabilities(Box::new(report)));
                    publish(state, player.starts_finished(), player.engine_attached());
                }
            }
        }
    }
}

/// End and release any session with core's teardown rule (`Player::teardown`: re-send until
/// released, bounded), publishing each step.
fn teardown(player: &mut Player, publish: &impl Fn(PlayerState, u64, bool)) {
    let starts_finished = player.starts_finished();
    // An engine that still holds the sound is still there; whether another one is, nobody asks now.
    let outcome = player.teardown(|state| {
        publish(state.clone(), starts_finished, state.stream_audio_held);
    });
    if !outcome.settled {
        crate::log_line!(
            "photon: the session could not be ended within {}s and may still be running on the \
             host",
            quasar_client_core::player::TEARDOWN_DEADLINE.as_secs()
        );
    }
}

/// Wall-clock UNIX milliseconds.
pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod audio_hold_tests {
    use super::*;

    /// Every publish that changed the hold keeps its own time, however late somebody looks.
    #[test]
    fn each_change_of_the_hold_keeps_its_publish() {
        let mut holds = AudioHolds::default();
        let mut state = PlayerState::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        holds.follow(&state, false, at(0));
        assert!(holds.changes.is_empty(), "no session, nothing to follow");

        let mut session = crate::model::fixture::active_session(uuid::Uuid::from_u128(1));
        session.progress.launch = 1;
        state.session = Some(session);
        holds.follow(&state, false, at(1));
        holds.follow(&state, true, at(2));
        state.stream_audio_held = true;
        holds.follow(&state, true, at(3));
        holds.follow(&state, true, at(4));
        state.stream_audio_held = false;
        holds.follow(&state, false, at(5));
        let entry = |ms, held, attached| AudioHold {
            at: at(ms),
            held,
            attached,
        };
        let all = [
            entry(1, false, false),
            entry(2, false, true),
            entry(3, true, true),
            entry(5, false, false),
        ];
        assert_eq!(holds.changes, all);

        if let Some(session) = state.session.as_mut() {
            session.progress.launch = 2;
        }
        holds.follow(&state, false, at(6));
        assert_eq!(holds.changes, [entry(6, false, false)], "a new launch");
        state.session = None;
        holds.follow(&state, false, at(7));
        assert!(holds.changes.is_empty());
    }
}

#[cfg(test)]
mod step_stamp_tests {
    use super::*;
    use quasar_client_core::player::ServerSessionState;

    /// Each step keeps the publish that first showed it done; a later publish does not move it,
    /// and a new launch starts over.
    #[test]
    fn each_step_keeps_the_publish_that_first_showed_it_done() {
        let mut stamps = StepStamps::default();
        let mut state = PlayerState::default();
        let mut session = crate::model::fixture::active_session(uuid::Uuid::from_u128(1));
        session.server_state = Some(ServerSessionState::Running);
        session.progress = Default::default();
        session.progress.launch = 1;
        session.progress.signaling_open = true;
        state.session = Some(session);
        let first = Instant::now();
        let at = stamps.follow(&state, first);
        assert_eq!(at, [Some(first), None, None, None]);

        let later = first + Duration::from_millis(500);
        if let Some(session) = state.session.as_mut() {
            session.progress.peer_connected = true;
        }
        let at = stamps.follow(&state, later);
        assert_eq!(at, [Some(first), Some(later), None, None]);

        let again = later + Duration::from_millis(500);
        assert_eq!(stamps.follow(&state, again)[1], Some(later));

        if let Some(session) = state.session.as_mut() {
            session.progress.launch = 2;
        }
        assert_eq!(stamps.follow(&state, again)[0], Some(again), "a new launch");
        state.session = None;
        assert_eq!(stamps.follow(&state, again), [None; STEP_COUNT]);
    }

    /// Every signal in while the server's record still says starting: the handoff reveals the
    /// stream and paints every step done, so every step is signalled at that publish too, and a
    /// paint never comes before its signal (council round 1's negative `signal_to_paint`).
    #[test]
    fn the_publish_that_reveals_the_stream_signals_every_step() {
        let mut stamps = StepStamps::default();
        let mut state = PlayerState::default();
        let mut session = crate::model::fixture::active_session(uuid::Uuid::from_u128(1));
        session.server_state = Some(ServerSessionState::Starting);
        session.progress = Default::default();
        session.progress.launch = 1;
        session.progress.signaling_open = true;
        session.progress.peer_connected = true;
        session.progress.first_frame = true;
        session.progress.input_open = true;
        // Core's reveal signal (it was `running` and not booting at an earlier read).
        session.progress.app_presented = true;
        state.session = Some(session);
        let now = Instant::now();
        assert_eq!(stamps.follow(&state, now), [Some(now); STEP_COUNT]);
    }
}

#[cfg(test)]
mod tests {
    //! The runtime's threading against a real plain-HTTP stand-in on 127.0.0.1 (the server is
    //! added with the LAN acknowledgement, so no TLS is involved).

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;

    use quasar_client_core::capability::OsInfo;
    use quasar_client_core::media_candidate::ServerPin;

    use super::*;

    /// Records `METHOD PATH` of every request; holds `GET /v1/me` for `hold` before answering
    /// `401`, and answers everything else `200 {}` at once.
    fn server(hold: Duration) -> (String, Arc<Mutex<Vec<String>>>) {
        server_answering_me(
            hold,
            "401 Unauthorized",
            r#"{"error":"unauthenticated","message":"no"}"#,
        )
    }

    /// As [`server`], with `GET /v1/me` answered `status` / `me_body`.
    fn server_answering_me(
        hold: Duration,
        me_status: &'static str,
        me_body: &'static str,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let log = Arc::clone(&log);
                std::thread::spawn(move || {
                    let mut head = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(read) => head.extend_from_slice(&chunk[..read]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let line: Vec<&str> = head.lines().next().unwrap_or("").split(' ').collect();
                    let request = format!("{} {}", line[0], line.get(1).unwrap_or(&""));
                    log.lock().unwrap().push(request.clone());
                    let (status, body) = if request == "GET /v1/me" {
                        std::thread::sleep(hold);
                        (me_status, me_body)
                    } else {
                        ("200 OK", "{}")
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        (base, seen)
    }

    fn lan() -> TrustPolicy {
        TrustPolicy {
            pin: ServerPin::None,
            allow_insecure_http: true,
        }
    }

    fn facts() -> DeviceFacts {
        DeviceFacts {
            client_name: "photon-test".into(),
            os: OsInfo {
                name: "macOS".into(),
                version: "27.0.0".into(),
                arch: "arm64".into(),
            },
            display: None,
        }
    }

    /// Wait (bounded) until the stand-in has seen `request`.
    fn until_seen(seen: &Mutex<Vec<String>>, request: &str) {
        let started = Instant::now();
        while !seen.lock().unwrap().iter().any(|seen| seen == request) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{request} never arrived"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn restore(runtime: &PlayerRuntime) {
        runtime.dispatch(PlayerAction::RestoreSession {
            access_token: "test-token".into(),
            expires_at_unix_ms: None,
        });
    }

    /// "At once", on a machine that may be busy (#432): half of the 2 s for which the server holds
    /// the request, so a call that waits for the worker is still told apart.
    const AT_ONCE: Duration = Duration::from_secs(1);

    /// "Change server" and quit begin shutdown on the UI thread while the worker may be blocked
    /// in a request. That call must return at once, not wait for the request or the teardown.
    #[test]
    fn beginning_shutdown_never_waits_for_the_worker() {
        let (base, seen) = server(Duration::from_secs(2));
        let runtime = PlayerRuntime::new(&base, lan(), Some("device-1".into())).unwrap();
        restore(&runtime);
        until_seen(&seen, "GET /v1/me");

        let started = Instant::now();
        runtime.begin_shutdown();
        assert!(
            started.elapsed() < AT_ONCE,
            "begin_shutdown blocked for {:?}",
            started.elapsed()
        );
        assert!(!runtime.is_finished(), "the worker is still in its request");
        assert!(runtime.wait_finished(Duration::from_secs(10)));
        assert!(runtime.is_finished());
    }

    /// What tells a press its answer: every session start sent is counted once by the worker when
    /// it is done, published with the state it left, and nothing else is counted. The count is no
    /// change to draw.
    #[test]
    fn session_starts_are_counted_as_sent_and_as_finished() {
        let runtime =
            PlayerRuntime::new("http://127.0.0.1:9", lan(), Some("device-1".into())).unwrap();
        let until = |done: &dyn Fn(&Published) -> bool| {
            let started = Instant::now();
            loop {
                let published = runtime.snapshot();
                let problem = published.state.problem.as_ref();
                let refused =
                    problem.is_some_and(|problem| problem.message.contains("resume a session"));
                assert!(!refused || published.starts_finished > 0, "with its state");
                if done(&published) {
                    return published;
                }
                assert!(started.elapsed() < Duration::from_secs(5), "not published");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        // Signed out, so each is refused, a resume in the same words every time.
        runtime.dispatch(PlayerAction::DiscoverSessions);
        runtime.with_player(|_| {});
        let before = until(&|published| published.publishes >= 2);
        assert_eq!((runtime.starts_sent(), before.starts_finished), (0, 0));
        let resume = || PlayerAction::ReattachTo(uuid::Uuid::from_u128(1));
        runtime.dispatch(resume());
        let first = until(&|published| published.starts_finished > 0);
        assert_eq!((runtime.starts_sent(), first.starts_finished), (1, 1));
        runtime.dispatch(resume());
        let second = until(&|published| published.starts_finished > 1);
        assert_eq!((runtime.starts_sent(), second.starts_finished), (2, 2));
        assert_eq!(second.state, first.state, "the same refusal");
        assert_eq!(second.changes, first.changes, "nothing to draw");
        // The app's own rejoin is refused without a word, and is done all the same.
        runtime.dispatch(PlayerAction::RejoinTo(uuid::Uuid::from_u128(1)));
        let third = until(&|published| published.starts_finished > 2);
        assert_eq!((runtime.starts_sent(), third.starts_finished), (3, 3));
        assert_eq!(third.changes, first.changes, "nothing of it shows");
    }

    /// Jobs queued before shutdown began are dropped unrun: the capability report queued behind
    /// a blocked request never measures (`HEAD /health`) or posts anything.
    #[test]
    fn a_job_queued_before_shutdown_never_runs() {
        let (base, seen) = server(Duration::from_millis(500));
        let runtime = PlayerRuntime::new(&base, lan(), Some("device-1".into())).unwrap();
        restore(&runtime);
        runtime.report_capabilities(facts(), Decoders::VideoToolbox);
        until_seen(&seen, "GET /v1/me");
        runtime.begin_shutdown();
        assert!(runtime.wait_finished(Duration::from_secs(10)));
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen, ["GET /v1/me"], "nothing after the shutdown: {seen:?}");
    }

    /// Android's decoders answer only the third time they are asked: that goes to the server, once.
    /// (The heartbeat without a session is two seconds.)
    #[test]
    fn a_later_answer_of_the_decoders_reaches_the_server_exactly_once() {
        static ASKED: AtomicU64 = AtomicU64::new(0);
        fn known(facts: DeviceFacts, measured: Measurements) -> Capabilities {
            let hardware = quasar_client_core::capability::HardwareDecode {
                h264: ASKED.load(Ordering::SeqCst) >= 2,
                hevc: false,
                av1: false,
                max_height: 1080,
            };
            let DeviceFacts {
                client_name,
                os,
                display,
            } = facts;
            Capabilities::linux_gstreamer(client_name, os, display, measured, vec![], hardware)
        }
        let decoders = Decoders::MediaCodec(crate::device::MediaCodecReport {
            first: known,
            again: |facts, measured| {
                ASKED.fetch_add(1, Ordering::SeqCst);
                known(facts, measured)
            },
        });
        let (base, seen) = server_answering_me(Duration::ZERO, "200 OK", ME);
        let runtime = PlayerRuntime::new(&base, lan(), Some("device-1".into())).unwrap();
        let until_asked = |times: u64| {
            let started = Instant::now();
            while ASKED.load(Ordering::SeqCst) < times {
                assert!(started.elapsed() < Duration::from_secs(20), "{times}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let posts = || {
            let seen = seen.lock().unwrap();
            let posts = seen.iter().filter(|seen| *seen == "POST /v1/me/devices");
            posts.count()
        };
        restore(&runtime);
        runtime.report_capabilities(facts(), decoders);
        until_asked(1);
        assert_eq!(posts(), 1, "the first report, and none for the same answer");
        assert!(!runtime.snapshot().advertised.unwrap().h264);
        // The second look is told H.264 (and a third call builds the report that is sent). Two looks
        // later there was nothing more to send.
        until_asked(5);
        assert_eq!(posts(), 2);
        assert!(runtime.snapshot().advertised.unwrap().h264);
        assert_eq!(runtime.snapshot().state.problem, None);
        runtime.begin_shutdown();
        assert!(runtime.wait_finished(Duration::from_secs(10)));
    }

    // --- Play while the decoders are asked ------------------------------------------------------

    use crate::model::fixture::{FixtureControl, APPS};
    use quasar_client_core::control::exchange::Exchange;
    use quasar_client_core::control::{ApiError, HttpMethod, HttpRequest, HttpResponse};
    use quasar_client_core::media_candidate::{
        CandidateCommand, CandidateFailure, CandidateIdentity, CandidateOutput, CandidateRuntime,
        NoMediaEngine,
    };
    use std::collections::BTreeMap;

    /// A question to the decoders that a test holds. H.264 is the answer it lets go.
    struct HeldQuestion {
        hold: Option<mpsc::Receiver<()>>,
        asking: bool,
        answered: bool,
    }

    /// By the client name in the facts of the test's report: the decoders are plain functions.
    static HELD: Mutex<BTreeMap<String, HeldQuestion>> = Mutex::new(BTreeMap::new());

    fn held<T>(name: &str, look: impl FnOnce(&mut HeldQuestion) -> T) -> T {
        look(HELD.lock().unwrap().get_mut(name).unwrap())
    }

    fn known_of_held(facts: DeviceFacts, measured: Measurements) -> Capabilities {
        let hardware = quasar_client_core::capability::HardwareDecode {
            h264: held(&facts.client_name, |question| question.answered),
            hevc: false,
            av1: false,
            max_height: 1080,
        };
        let name = facts.client_name;
        Capabilities::linux_gstreamer(name, facts.os, facts.display, measured, vec![], hardware)
    }

    fn ask_held(facts: DeviceFacts, measured: Measurements) -> Capabilities {
        let hold = held(&facts.client_name, |question| {
            question.asking |= question.hold.is_some();
            question.hold.take()
        });
        if let Some(hold) = hold {
            let _ = hold.recv();
            held(&facts.client_name, |question| question.answered = true);
        }
        known_of_held(facts, measured)
    }

    /// A fixture server that notes, in order, each report with what it says of H.264, and each session
    /// made and ended.
    struct NotingServer {
        inner: FixtureControl,
        noted: Mutex<Vec<String>>,
    }

    impl HttpTransport for NotingServer {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            let note = match (&request.method, request.path.as_str()) {
                (HttpMethod::Post, "/v1/me/devices") => request
                    .body
                    .as_ref()
                    .map(|body| format!("H.264: {}", body["capabilities"]["codecs"]["h264"])),
                (HttpMethod::Post, "/v1/sessions") => Some("session made".to_owned()),
                (HttpMethod::Delete, path) if path.starts_with("/v1/sessions/") => {
                    Some("session ended".to_owned())
                }
                _ => None,
            };
            self.noted.lock().unwrap().extend(note);
            self.inner.execute(request)
        }
        fn exchange(&self, request: HttpRequest) -> Exchange {
            Exchange::from_executed(self.execute(request))
        }
    }

    impl TransportBaseUrl for NotingServer {
        fn transport_base_url(&self) -> String {
            self.inner.transport_base_url()
        }
    }

    impl ControlPlane for NotingServer {
        fn base_url(&self) -> String {
            ControlPlane::base_url(&self.inner)
        }
        fn last_failure(&self) -> Option<TransportFailure> {
            None
        }
        fn measure_warm_rtt_ms(&self) -> Option<i64> {
            None
        }
    }

    /// An engine that takes every command and never shows anything, so that a session stays up until it
    /// is ended.
    struct SilentEngine;

    impl MediaCandidate for SilentEngine {
        fn identity(&self) -> CandidateIdentity {
            NoMediaEngine.identity()
        }
        fn configure(&mut self, _: CandidateRuntime) -> Result<(), CandidateFailure> {
            Ok(())
        }
        fn execute(&mut self, _: CandidateCommand) -> Result<(), CandidateFailure> {
            Ok(())
        }
        fn drain(&mut self) -> CandidateOutput {
            CandidateOutput::default()
        }
    }

    /// The worker asks the decoders and is held in it, and then Play is pressed. `let_go` answers.
    struct PlayPressed {
        runtime: PlayerRuntime,
        server: Arc<NotingServer>,
        let_go: mpsc::Sender<()>,
    }

    impl PlayPressed {
        fn while_asking(name: &str) -> Self {
            let (let_go, hold) = mpsc::channel();
            let question = HeldQuestion {
                hold: Some(hold),
                asking: false,
                answered: false,
            };
            HELD.lock().unwrap().insert(name.to_owned(), question);
            let mut facts = facts();
            facts.client_name = name.to_owned();
            let decoders = Decoders::MediaCodec(crate::device::MediaCodecReport {
                first: known_of_held,
                again: ask_held,
            });
            let play = PlayPressed {
                let_go,
                ..PlayPressed::over(facts, decoders)
            };
            play.until("asking", || held(name, |question| question.asking));
            play.play();
            // What the loader is shown by: a start that was sent and is not finished.
            assert_eq!(play.runtime.starts_sent(), 1);
            assert_eq!(play.runtime.snapshot().starts_finished, 0);
            assert_eq!(play.noted(), ["H.264: false"], "nothing goes out meanwhile");
            play
        }

        /// Signed in, and the first report is on its way.
        fn over(facts: DeviceFacts, decoders: Decoders) -> Self {
            let server = Arc::new(NotingServer {
                inner: FixtureControl::new("http://127.0.0.1:9", &lan()).unwrap(),
                noted: Mutex::default(),
            });
            let control = Arc::clone(&server);
            let key = Some("device-1".into());
            let runtime =
                PlayerRuntime::over_with(control, lan(), key, Box::new(SilentEngine)).unwrap();
            restore(&runtime);
            runtime.report_capabilities(facts, decoders);
            PlayPressed {
                runtime,
                server,
                let_go: mpsc::channel().0,
            }
        }

        fn play(&self) {
            self.runtime.dispatch(PlayerAction::Launch {
                app_id: APPS[0].0.parse().unwrap(),
                profile_id: None,
                microphone: false,
            });
        }

        fn noted(&self) -> Vec<String> {
            self.server.noted.lock().unwrap().clone()
        }

        fn until(&self, what: &str, done: impl Fn() -> bool) {
            let started = Instant::now();
            while !done() {
                let noted = self.noted();
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "{what}: {noted:?}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn close(self) {
            self.runtime.begin_shutdown();
            assert!(self.runtime.wait_finished(Duration::from_secs(10)));
        }
    }

    /// The launch waits for the answer and no longer (how long that may take is
    /// `capability::android::CHOICE_LIMIT`), and the server plans it from the newer report.
    #[test]
    fn play_while_the_decoders_are_asked_goes_on_with_the_new_answer() {
        let play = PlayPressed::while_asking("play");
        play.let_go.send(()).unwrap();
        play.until("launched", || play.runtime.snapshot().starts_finished == 1);
        let session = play.runtime.snapshot().state.session.clone();
        assert!(session.is_some_and(|session| session.phase.is_live()));
        assert_eq!(
            play.noted(),
            ["H.264: false", "H.264: true", "session made"]
        );
        play.close();
    }

    /// Cancel as the loader does it, before the worker has taken the launch.
    #[test]
    fn cancel_while_the_decoders_are_asked_leaves_no_session() {
        let play = PlayPressed::while_asking("cancel");
        play.runtime.cancel_launch();
        play.runtime.dispatch(PlayerAction::Stop);
        play.let_go.send(()).unwrap();
        play.until("ended", || {
            let published = play.runtime.snapshot();
            let session = published.state.session.as_ref();
            published.starts_finished == 1
                && session.is_none_or(|session| session.phase.is_terminal())
        });
        let made = play
            .noted()
            .iter()
            .filter(|note| *note == "session made")
            .count();
        let ended = play
            .noted()
            .iter()
            .filter(|note| *note == "session ended")
            .count();
        assert_eq!(made, ended, "{:?}", play.noted());
        assert_eq!(play.runtime.snapshot().state.problem, None);
        play.close();
    }

    #[test]
    fn the_decoders_are_not_asked_again_beside_a_session_or_a_start() {
        use quasar_client_core::player::PlaybackPhase;
        let mut state = PlayerState::default();
        assert!(!at_rest(&state, 0, 0), "nobody is signed in");
        state.authentication = AuthenticationState::SignedIn {
            account: Account {
                id: uuid::Uuid::nil(),
                email: "player@example.com".into(),
                username: "player".into(),
            },
            expires_at_unix_ms: None,
            expiry: TokenExpiry::Fresh,
        };
        assert!(at_rest(&state, 3, 3));
        assert!(!at_rest(&state, 4, 3), "a launch waits in the queue");
        let ended = [
            PlaybackPhase::Stopped,
            PlaybackPhase::Failed,
            PlaybackPhase::Rejected,
            PlaybackPhase::TakenOver,
        ];
        for phase in PlaybackPhase::ALL {
            let mut session = crate::model::fixture::active_session(uuid::Uuid::from_u128(1));
            session.phase = phase;
            state.session = Some(session);
            assert_eq!(at_rest(&state, 3, 3), ended.contains(&phase), "{phase:?}");
            assert!(!at_rest(&state, 4, 3), "{phase:?}, and a launch waits");
        }
    }

    /// The start of a session asks the decoders, and one that was busy at the sign-in is there now. The
    /// server hears of it after the session, though the ended session is still in the state.
    #[test]
    fn a_decoder_found_at_a_session_s_start_is_reported_after_its_end() {
        use std::sync::atomic::AtomicBool;
        static FOUND: AtomicBool = AtomicBool::new(false);
        fn known(facts: DeviceFacts, measured: Measurements) -> Capabilities {
            let hardware = quasar_client_core::capability::HardwareDecode {
                h264: FOUND.load(Ordering::SeqCst),
                hevc: false,
                av1: false,
                max_height: 1080,
            };
            let DeviceFacts {
                client_name,
                os,
                display,
            } = facts;
            Capabilities::linux_gstreamer(client_name, os, display, measured, vec![], hardware)
        }
        let decoders = Decoders::MediaCodec(crate::device::MediaCodecReport {
            first: known,
            again: known,
        });
        let run = PlayPressed::over(facts(), decoders);
        run.until("reported", || run.noted() == ["H.264: false"]);
        run.play();
        run.until("made", || run.runtime.snapshot().starts_finished == 1);
        FOUND.store(true, Ordering::SeqCst);
        // The launch posted the old report once more.
        let made = run.noted();
        assert_eq!(made, ["H.264: false", "H.264: false", "session made"]);
        // Two beats, and a little.
        std::thread::sleep(3 * quasar_client_core::player::SESSION_HEARTBEAT_INTERVAL);
        assert_eq!(run.noted(), made);
        run.runtime.dispatch(PlayerAction::Stop);
        run.until("reported again", || run.noted().len() == made.len() + 2);
        assert_eq!(run.noted()[made.len()..], ["session ended", "H.264: true"]);
        let session = run.runtime.snapshot().state.session.clone();
        assert!(session.is_some_and(|session| session.phase.is_terminal()));
        run.close();
    }

    /// Dropping a runtime does not block either; the teardown carries on on the worker.
    #[test]
    fn dropping_a_runtime_never_waits_for_the_worker() {
        let (base, seen) = server(Duration::from_secs(2));
        let runtime = PlayerRuntime::new(&base, lan(), Some("device-1".into())).unwrap();
        restore(&runtime);
        until_seen(&seen, "GET /v1/me");
        let started = Instant::now();
        drop(runtime);
        assert!(
            started.elapsed() < AT_ONCE,
            "dropping the runtime blocked for {:?}",
            started.elapsed()
        );
    }

    // --- storage on the worker -----------------------------------------------------------------

    use quasar_client_core::player::{Account, SessionToken, TokenExpiry};
    use quasar_client_core::storage::{
        Attempt, Credentials, ListStore, NewServer, Restored, SecretVault, SignInPort, SignedIn,
        Storage, StoreError, StoredTrust, VaultError, VaultItem,
    };
    use std::collections::HashMap;
    use zeroize::Zeroizing;

    #[derive(Default)]
    struct Vault(Mutex<HashMap<VaultItem, Vec<u8>>>);

    impl SecretVault for Vault {
        fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .get(&item)
                .cloned()
                .map(Zeroizing::new))
        }
        fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
            self.0.lock().unwrap().insert(item, value.to_vec());
            Ok(())
        }
        fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
            self.0
                .lock()
                .unwrap()
                .entry(item)
                .or_insert_with(|| value.to_vec());
            Ok(())
        }
        fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
            self.0.lock().unwrap().remove(&item);
            Ok(())
        }
    }

    #[derive(Default)]
    struct List(Mutex<Option<Vec<u8>>>);

    impl ListStore for List {
        fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
            *self.0.lock().unwrap() = Some(bytes.to_vec());
            Ok(())
        }
        fn set_aside(&self) -> Result<String, StoreError> {
            self.0.lock().unwrap().take();
            Ok("aside".into())
        }
    }

    /// Stands in for the sign-in that saved the server in an earlier run.
    struct EarlierRun(String);

    impl SignInPort for EarlierRun {
        fn server_origin(&self) -> Option<String> {
            Some(self.0.clone())
        }
        fn has_device_key(&self) -> bool {
            true
        }
        fn restore(&mut self, _: &SessionToken) -> Attempt {
            Attempt::SignedIn
        }
        fn sign_in(&mut self, _: &str, _: &str) -> Attempt {
            Attempt::SignedIn
        }
        fn session_token(&self) -> Option<SessionToken> {
            Some(SessionToken {
                access_token: "stored-token".into(),
                expires_at_unix_ms: None,
            })
        }
        fn revoke(&mut self) {}
    }

    const ME: &str = r#"{"user":{"id":"11111111-1111-4111-8111-111111111111","email":"player@example.com","username":"player","role":"user"}}"#;

    /// Launch with a saved server and a valid token: the worker restores it through core's
    /// storage policy and the published state is signed in, so the view shows the library with
    /// nothing typed. Signing out then forgets the token.
    #[test]
    fn a_saved_token_signs_in_on_the_worker_without_typing() {
        let (base, seen) = server_answering_me(Duration::ZERO, "200 OK", ME);
        let storage = Arc::new(Storage::open(Vault::default(), List::default()));
        let trust = StoredTrust {
            leaf_sha256: None,
            lan_http_acknowledged: true,
        };
        let SignedIn::Yes { id, .. } = storage
            .add_after_sign_in(
                NewServer {
                    name: "stand-in".into(),
                    url: base.clone(),
                    trust,
                },
                &mut EarlierRun(base.clone()),
                Credentials {
                    email: "player@example.com".into(),
                    password: Zeroizing::new("unused".into()),
                },
                false,
                unix_ms(),
            )
            .unwrap()
        else {
            panic!("not saved");
        };

        let opening = storage.opening(id).unwrap();
        let runtime = PlayerRuntime::new(
            &opening.origin,
            opening.trust.trust_policy(),
            Some(storage.device_key().unwrap()),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        let worker_storage = Arc::clone(&storage);
        runtime.with_player(move |player| {
            let _ = tx.send(worker_storage.restore(id, player, unix_ms()));
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Restored::WithToken
        );
        // `with_player` publishes after the job: the view reads a signed-in state.
        let started = Instant::now();
        while !matches!(
            runtime.snapshot().state.authentication,
            AuthenticationState::SignedIn { .. }
        ) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "never signed in"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(seen.lock().unwrap().as_slice(), ["GET /v1/me"]);

        let (tx, rx) = mpsc::channel();
        let worker_storage = Arc::clone(&storage);
        runtime.with_player(move |player| {
            player.dispatch(PlayerAction::SignOut);
            let _ = tx.send(worker_storage.sign_out(worker_storage.begin_sign_out(id)));
        });
        rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert!(!storage.has_sign_in(id).unwrap(), "the token is forgotten");
        runtime.begin_shutdown();
        assert!(runtime.wait_finished(Duration::from_secs(10)));
    }

    /// Sign out, then Change server (or quit) at once: the runtime's shutdown drops whatever is
    /// still queued on its worker, but the stored sign-in is forgotten all the same, so the next
    /// launch does not sign back in.
    #[test]
    fn signing_out_forgets_locally_even_when_shutdown_follows_at_once() {
        // `GET /v1/me` is held, so the worker is busy when Sign out and shutdown arrive.
        let (base, seen) = server_answering_me(Duration::from_millis(500), "200 OK", ME);
        let storage = Arc::new(Storage::open(Vault::default(), List::default()));
        let SignedIn::Yes { id, .. } = storage
            .add_after_sign_in(
                NewServer {
                    name: "stand-in".into(),
                    url: base.clone(),
                    trust: StoredTrust {
                        leaf_sha256: None,
                        lan_http_acknowledged: true,
                    },
                },
                &mut EarlierRun(base.clone()),
                Credentials {
                    email: "player@example.com".into(),
                    password: Zeroizing::new("unused".into()),
                },
                false,
                unix_ms(),
            )
            .unwrap()
        else {
            panic!("not saved");
        };
        assert!(storage.has_sign_in(id).unwrap());

        let local = LocalJobs::start();
        let runtime = PlayerRuntime::new(&base, lan(), Some("device-1".into())).unwrap();
        restore(&runtime);
        until_seen(&seen, "GET /v1/me");
        let forget = Arc::clone(&storage);
        let request = storage.begin_sign_out(id);
        runtime
            .sign_out(&local, move || {
                let _ = forget.sign_out(request);
            })
            .unwrap();
        runtime.begin_shutdown();
        assert!(local.finish(Duration::from_secs(5)));
        assert!(
            !storage.has_sign_in(id).unwrap(),
            "the sign-in survived Sign out followed by shutdown"
        );
        assert!(runtime.wait_finished(Duration::from_secs(10)));
    }
}
