//! The lifecycle torture gate (#103).
//!
//! A thousand randomised sequences of everything a shell, a runtime and an engine can do to a
//! [`Player`], in every order, with the clock jumping around underneath — and after **every single
//! step**, the player is asked whether it still holds its own invariants.
//!
//! ## Why randomised rather than more hand-written cases
//!
//! The hand-written policy tests each pin one story: this event, in this phase, produces that
//! outcome. They are the right tool for the behaviour anyone thought of. What they cannot cover is
//! the shape of the bug that actually bites a lifecycle machine — a `Cancel` arriving between an
//! attach and its first frame, a `TakenOver` during a swap that is itself during a reconnect, a
//! clock that jumps backwards while a release is being retried. Nobody writes those tests, because
//! nobody thinks of those orderings. A generator does not have to think of them.
//!
//! ## What is asserted
//!
//! [`Player::check_invariants`] holds the rules that live in the core; this file adds the ones that
//! need a history to state — release accounting, teardown progress, per-step latency. The two
//! together run after every step, so a violation is caught at the step that caused it rather than
//! at the end of a sequence, where it would be indistinguishable from any of the two hundred steps
//! before it.
//!
//! ## Determinism
//!
//! Every sequence is a seed. A failure prints the seed and the exact step list, and
//! [`replay_the_recorded_failure`] takes a seed back — so a red run reproduces on the first try
//! rather than after a hunt.
//!
//! The per-step latency is the one thing here that is measured in wall time, and a shared machine
//! can stand still for longer than a step may take. So a late step is a failure only when the same
//! sequence is late again each time ([`unless_late_every_time`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quasar_client_core::input_capture::CaptureEvent;
use quasar_client_core::media_candidate::{
    CandidateCommand, CandidateEvent, CandidateFailure, CandidateIdentity, CandidateKind,
    CandidateOutput, CandidateRuntime, FailureKind, MeasurementSource, MediaCandidate, MetricName,
    MetricSample, NativeSurface, PeerConnection, SdpRole, SystemMeasurementClock, TrackKind,
};
use quasar_client_core::player::{
    Account, CancellationToken, ControlFailure, ControlPlane, HealthSample, HighlightItem,
    LaunchIntent, LaunchResult, LibraryItem, PlaybackPhase, Player, PlayerAction, ProfileOption,
    ServerSessionState, SessionRecord, SessionToken, SignInResult, SignOutFailure,
    SignalingCoordinates, StreamDescription, StreamTelemetry,
};
use quasar_client_core::wire::{CodecSignature, MediaSignature, SdpSignature};
use uuid::Uuid;

// --- the generator ---------------------------------------------------------------------

/// xorshift64*, because the property this test needs from a generator is reproducibility, not
/// statistical quality, and `proptest` is not a dependency of this crate. Adding one to shuffle a
/// twenty-variant enum would be a poor trade.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // A zero state is a fixed point of xorshift — it would emit zeros forever, and every
        // sequence would be one step repeated. Substituted rather than OR-ed with 1: `seed | 1`
        // also collapses every even seed onto its odd neighbour, so two "different" seeds would
        // silently produce one sequence. `the_same_seed_produces_the_same_sequence` caught that.
        Rng(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound.max(1)
    }

    fn one_of<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

/// One thing that can happen to a player. Shell actions, runtime heartbeats, and engine reports,
/// deliberately in one vocabulary: the interesting orderings are the ones that interleave them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Launch,
    Cancel,
    Stop,
    SignOut,
    SwapApp,
    SetMicrophone(bool),
    SetAudioOutput(bool),
    FocusLost,
    PressKey(u32),
    ReleaseKey(u32),
    /// A monotonic clock reading, including ones that go backwards.
    Synchronize(u64),
    ReportHealth,
    ObserveRoundTrip,
    AttachSurface(u32),
    ReconfigureSurface(u32),
    PresentTick,
    /// Engine reports.
    SdpObserved(bool),
    PeerConnected(bool),
    /// Both peer connections up and the video track ready, in one step.
    ///
    /// A composite because the rung it produces is only observable between steps: emitting the
    /// three events separately means the next drain sees a first frame too, and the session walks
    /// through `WaitingForFirstFrame` without ever being caught in it.
    BothPeersReady,
    TrackReady,
    FirstFrame,
    Interrupted,
    Disconnected,
    Recovered,
    RecoveryAttempt(u32),
    RecoveryExhausted,
    CloseObserved(u16),
    EngineFailed,
    DecodeUnsupported,
    DecoderFailed,
    Stopped,
    SwapContinuous,
    /// The shell engages capture and the user presses a key: the only way a key reaches the held
    /// record at all, since keyboard input is dropped while capture is released.
    CaptureAndPress(u32),
    /// The engine starts (or stops) refusing input sends: an input channel that closed under a
    /// live session. A detached engine refuses them regardless, as a real one does.
    InputFails(bool),
    /// The engine decoded frames: per-frame metrics, which is what pays a frame owed after a
    /// recovery (#151, #159) and what the stall clocks read as a frame (#172).
    VideoFrames,
    /// The engine heard its video peer and decoded nothing (`VideoPeerHeard` alone): the static
    /// screen.
    PeerHeard,
    /// A replacement socket came up on the kept peer connections.
    Reattached,
    /// The replacement socket is confirmed open, whoever asked for it.
    SignalingOpened,
    /// The engine says whether it serves the attach on new peer connections.
    AttachServed(bool),
    /// A run of 500 ms heartbeats from `from`, with nothing else in between: the only way the
    /// stall clocks (20 s each) can run out, since they restart across any larger clock jump.
    Heartbeats {
        from: u64,
        count: u16,
    },
}

/// Every close code `signaling.md` defines, plus the ones the real world produces. Enumerated
/// rather than random so each is actually exercised: a uniform `u16` would hit `4410` roughly
/// never, and `4410` is the one that ends a session terminally.
const CLOSE_CODES: [u16; 9] = [1000, 1001, 1006, 1011, 4400, 4401, 4404, 4409, 4410];

const CLOCK_JUMPS: [i64; 8] = [1, 16, 250, 1_000, 30_000, 400_000, -5_000, 0];

/// How many heartbeats a [`Step::Heartbeats`] runs: a few, one stall bound (20 s is 40 of them),
/// or enough for the frame deadline after it as well.
const HEARTBEAT_RUNS: [u16; 3] = [5, 45, 90];
const HEARTBEAT_MS: u64 = 500;

fn generate(rng: &mut Rng, steps: usize) -> Vec<Step> {
    let mut clock: i64 = 0;
    (0..steps)
        .map(|_| match rng.below(38) {
            0 => Step::Launch,
            1 => Step::Cancel,
            2 => Step::Stop,
            3 => Step::SignOut,
            4 => Step::SwapApp,
            5 => Step::SetMicrophone(rng.below(2) == 0),
            6 => Step::SetAudioOutput(rng.below(2) == 0),
            7 => Step::FocusLost,
            8 => Step::PressKey(rng.below(4) as u32),
            9 => Step::ReleaseKey(rng.below(4) as u32),
            10 => {
                // The clock jumps, including backwards — a laptop waking, a monotonic source
                // being re-read across a suspend. Policy must not underflow or stall on either.
                clock = (clock + rng.one_of(&CLOCK_JUMPS)).max(0);
                Step::Synchronize(clock as u64)
            }
            11 => Step::ReportHealth,
            12 => Step::ObserveRoundTrip,
            13 => Step::AttachSurface(rng.below(4) as u32),
            14 => Step::ReconfigureSurface(rng.below(4) as u32),
            15 => Step::PresentTick,
            16 => Step::PeerConnected(rng.below(2) == 0),
            27 => Step::SdpObserved(rng.below(2) == 0),
            29 => Step::BothPeersReady,
            17 => Step::TrackReady,
            18 => Step::FirstFrame,
            19 => Step::Interrupted,
            20 => Step::Disconnected,
            21 => Step::Recovered,
            22 => Step::RecoveryAttempt(rng.below(4) as u32 + 1),
            23 => Step::RecoveryExhausted,
            24 => Step::CloseObserved(*rng.one_of(&CLOSE_CODES)),
            25 => Step::EngineFailed,
            26 => {
                if rng.below(2) == 0 {
                    Step::DecodeUnsupported
                } else {
                    Step::DecoderFailed
                }
            }
            28 => {
                if rng.below(2) == 0 {
                    Step::Stopped
                } else {
                    Step::SwapContinuous
                }
            }
            30 => Step::CaptureAndPress(rng.below(4) as u32),
            31 => Step::InputFails(rng.below(2) == 0),
            32 => Step::VideoFrames,
            33 => Step::PeerHeard,
            34 => Step::Reattached,
            36 => Step::AttachServed(rng.below(2) == 0),
            37 => Step::SignalingOpened,
            35 => {
                let count = *rng.one_of(&HEARTBEAT_RUNS);
                let from = clock as u64;
                clock += (u64::from(count) * HEARTBEAT_MS) as i64;
                Step::Heartbeats { from, count }
            }
            _ => Step::PresentTick,
        })
        .collect()
}

fn video_signature(codec: &str) -> SdpSignature {
    let mut codecs = BTreeMap::new();
    codecs.insert(
        96,
        CodecSignature {
            name: codec.into(),
            clock_rate: 90_000,
            channels: None,
            fmtp: BTreeMap::new(),
            rtcp_feedback: BTreeSet::new(),
        },
    );
    SdpSignature {
        bundle: vec!["0".into()],
        media: vec![MediaSignature {
            kind: "video".into(),
            protocol: "UDP/TLS/RTP/SAVPF".into(),
            formats: vec!["96".into()],
            mid: Some("0".into()),
            direction: None,
            codecs,
            extensions: BTreeSet::new(),
            attributes: BTreeSet::new(),
            sctp_port: None,
            max_message_size: None,
            rejected: false,
        }],
    }
}

// --- fakes -----------------------------------------------------------------------------

#[derive(Default)]
struct ControlLog {
    /// Sessions the server admitted, in order.
    launched: Vec<Uuid>,
    /// Every `DELETE` attempt, successful or not.
    stop_attempts: Vec<Uuid>,
    /// The ones the server acknowledged.
    released: Vec<Uuid>,
    /// Remaining transient `DELETE` failures. Bounded below the release budget on purpose: a
    /// control plane that refuses forever legitimately produces an unreleased session, and the
    /// release invariant would then be asserting the wrong thing.
    stop_failures: usize,
    /// How long a launch keeps its caller waiting: nothing, except where a test wants a late step.
    launch_takes: Duration,
    signed_out: bool,
}

struct FakeControl {
    log: Arc<Mutex<ControlLog>>,
    next_session: u128,
}

impl FakeControl {
    fn new(log: Arc<Mutex<ControlLog>>) -> Self {
        FakeControl {
            log,
            next_session: 1,
        }
    }
}

fn stream() -> StreamDescription {
    StreamDescription {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: None,
        microphone_granted: true,
        rungs: Vec::new(),
        external_resize_supported: None,
        external_width: None,
        external_height: None,
        external_owner: None,
        render_width: None,
        render_height: None,
        ui_scale: None,
        playout0_ms: None,
    }
}

impl ControlPlane for FakeControl {
    fn sign_in(&mut self, _email: &str, _password: &str) -> Result<SignInResult, ControlFailure> {
        Ok(SignInResult {
            account: Account {
                id: Uuid::from_u128(7),
                email: "player@example.com".into(),
                username: "player".into(),
            },
            minimum_client_version: None,
            latest_client_version: None,
            expires_at_unix_ms: None,
        })
    }

    fn restore_session(
        &mut self,
        _access_token: &str,
        _expires_at_unix_ms: Option<i64>,
    ) -> Result<SignInResult, ControlFailure> {
        self.sign_in("", "")
    }

    fn session_token(&self) -> Option<SessionToken> {
        Some(SessionToken {
            access_token: "token".into(),
            expires_at_unix_ms: None,
        })
    }

    fn sign_out(&mut self) -> Result<(), SignOutFailure> {
        self.log.lock().expect("log").signed_out = true;
        Ok(())
    }

    fn report_capabilities(
        &mut self,
        _capabilities: &quasar_client_core::capability::Capabilities,
    ) -> Result<(), ControlFailure> {
        Ok(())
    }

    fn load_library(&mut self) -> Result<Vec<LibraryItem>, ControlFailure> {
        Ok(Vec::new())
    }

    fn set_favourite(&mut self, _app_id: Uuid, _favourite: bool) -> Result<(), ControlFailure> {
        Ok(())
    }

    fn load_highlights(&mut self) -> Result<Vec<HighlightItem>, ControlFailure> {
        Ok(Vec::new())
    }

    fn load_profiles(&mut self) -> Result<Vec<ProfileOption>, ControlFailure> {
        Ok(Vec::new())
    }

    fn list_sessions(&mut self) -> Result<Vec<SessionRecord>, ControlFailure> {
        Ok(Vec::new())
    }

    fn launch(
        &mut self,
        intent: &LaunchIntent,
        _cancel: &CancellationToken,
    ) -> Result<LaunchResult, ControlFailure> {
        let launch_takes = self.log.lock().expect("log").launch_takes;
        if !launch_takes.is_zero() {
            std::thread::sleep(launch_takes);
        }
        let id = Uuid::from_u128(self.next_session);
        self.next_session += 1;
        self.log.lock().expect("log").launched.push(id);
        Ok(LaunchResult {
            session: SessionRecord {
                stream_profile_id: None,
                id,
                app_id: intent.app_id,
                state: ServerSessionState::Running,
                state_detail: None,
                stream: stream(),
                started_at_unix_ms: None,
                host_id: None,
                end_reason: None,
                error_message: None,
                transport: None,
                launch: Default::default(),
            },
            signaling: SignalingCoordinates {
                url: "wss://rig.example/v1/signal".into(),
                token: "one-shot".into(),
                ice_servers: Vec::new(),
            },
            webtransport: None,
        })
    }

    fn session(&mut self, session_id: Uuid) -> Result<SessionRecord, ControlFailure> {
        Ok(SessionRecord {
            stream_profile_id: None,
            id: session_id,
            app_id: Uuid::from_u128(0xA001),
            state: ServerSessionState::Running,
            state_detail: None,
            stream: stream(),
            started_at_unix_ms: None,
            host_id: None,
            end_reason: None,
            error_message: None,
            transport: None,
            launch: Default::default(),
        })
    }

    fn swap_app(&mut self, _session_id: Uuid, _app_id: Uuid) -> Result<(), ControlFailure> {
        Ok(())
    }

    fn mint_signaling(
        &mut self,
        _session_id: Uuid,
    ) -> Result<SignalingCoordinates, ControlFailure> {
        Ok(SignalingCoordinates {
            url: "wss://rig.example/v1/signal".into(),
            token: "one-shot".into(),
            ice_servers: Vec::new(),
        })
    }

    fn report_health(
        &mut self,
        _session_id: Uuid,
        _samples: &[HealthSample],
    ) -> Result<(), ControlFailure> {
        Ok(())
    }

    fn set_credential_transport(
        &mut self,
        _transport: quasar_client_core::control::CredentialTransport,
    ) {
        // A scripted fake: there is no base URL and nothing reaches a wire.
    }

    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure> {
        let mut log = self.log.lock().expect("log");
        log.stop_attempts.push(session_id);
        if log.stop_failures > 0 {
            log.stop_failures -= 1;
            return Err(ControlFailure::Other {
                message: "the control plane is busy".into(),
                retryable: true,
                retry_after_secs: None,
                cause: Default::default(),
            });
        }
        log.released.push(session_id);
        Ok(())
    }
}

#[derive(Default)]
struct EngineQueue {
    events: Vec<CandidateEvent>,
    metrics: Vec<MetricSample>,
    /// The clock policy measures by, so a sample is stamped as an engine stamps it: policy
    /// takes a frame observed before video last stopped as no proof of the video since.
    clock: Option<Arc<SystemMeasurementClock>>,
    attached: bool,
    /// See [`Step::InputFails`].
    input_fails: bool,
    /// Input sends the engine refused, over the whole sequence.
    refused_inputs: usize,
}

#[derive(Clone, Default)]
struct EngineHandle(Arc<Mutex<EngineQueue>>);

impl EngineHandle {
    fn emit(&self, event: CandidateEvent) {
        self.0.lock().expect("engine").events.push(event);
    }

    fn emit_metric(&self, name: MetricName) {
        let mut queue = self.0.lock().expect("engine");
        let observed_at_ns = queue.clock.as_ref().map_or(0, |clock| {
            quasar_client_core::media_candidate::MeasurementClock::now_ns(clock.as_ref())
        });
        queue.metrics.push(MetricSample {
            name,
            source: MeasurementSource::CandidateInternal,
            observed_at_ns,
            value: 1.0,
        });
    }

    /// Nothing queued for the next drain.
    fn is_quiet(&self) -> bool {
        let queue = self.0.lock().expect("engine");
        queue.events.is_empty() && queue.metrics.is_empty()
    }
}

struct FakeEngine(EngineHandle);

impl MediaCandidate for FakeEngine {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "torture".into(),
            presentation_path: "headless".into(),
        }
    }

    fn configure(&mut self, _runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        let mut queue = self.0 .0.lock().expect("engine");
        match command {
            CandidateCommand::Attach(_) | CandidateCommand::Reattach { .. } => {
                queue.attached = true
            }
            CandidateCommand::Stop => {
                queue.attached = false;
                queue.events.push(CandidateEvent::Stopped);
            }
            CandidateCommand::SendInput(_) if queue.input_fails || !queue.attached => {
                queue.refused_inputs += 1;
                return Err(CandidateFailure::Media(if queue.attached {
                    "input channel closed".into()
                } else {
                    "candidate is not attached".into()
                }));
            }
            _ => {}
        }
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        let mut queue = self.0 .0.lock().expect("engine");
        CandidateOutput {
            events: std::mem::take(&mut queue.events),
            metrics: std::mem::take(&mut queue.metrics),
        }
    }
}

// --- the harness -----------------------------------------------------------------------

/// Phases a player may legally be in. The whole set, because the point is that nothing produces
/// something outside it — not that a particular step produces a particular one.
fn legal_phases() -> BTreeSet<&'static str> {
    PlaybackPhase::ALL.iter().map(|p| p.name()).collect()
}

struct Harness {
    player: Player,
    engine: EngineHandle,
    log: Arc<Mutex<ControlLog>>,
    app: Uuid,
    clock: u64,
    /// Session starts dispatched, and the highest of them a session was seen to come of.
    starts: u64,
    built: u64,
    /// How each session ended, recorded as it happens: once a terminal session is replaced by the
    /// next launch there is nothing left to read it from.
    outcomes: BTreeMap<Uuid, PlaybackPhase>,
    /// Every phase this harness was ever observed in, for the coverage assertion.
    visited: BTreeSet<&'static str>,
    /// The most sessions the server was ever left holding at once, across this sequence.
    max_outstanding: usize,
    /// Sessions the player has told the user it may have failed to release.
    ///
    /// A leak the client *reports* is a different thing from one it hides: once the release
    /// budget is spent, naming the id in a problem the user can act on is the best outcome
    /// available. Read out of the problem message because putting the id there is the documented
    /// contract of that message — an operator reconciles against the server with it.
    reported_unreleased: BTreeSet<Uuid>,
    /// Sessions whose release was refused once more by the attempt a sign-out makes, after which
    /// there is no token to release them with ([`Step::SignOut`]).
    given_up_at_sign_out: BTreeSet<Uuid>,
}

impl Harness {
    fn new(stop_failures: usize) -> Self {
        let log = Arc::new(Mutex::new(ControlLog {
            stop_failures,
            ..ControlLog::default()
        }));
        let engine = EngineHandle::default();
        let clock = Arc::new(SystemMeasurementClock::new());
        engine.0.lock().expect("engine").clock = Some(clock.clone());
        let mut player = Player::new(
            Box::new(FakeControl::new(log.clone())),
            Box::new(FakeEngine(engine.clone())),
            CandidateRuntime {
                surface: NativeSurface::headless(1920, 1080),
                clock,
                config: Default::default(),
            },
        );
        player.dispatch(PlayerAction::SignIn {
            email: "player@example.com".into(),
            password: "hunter2".into(),
        });
        Harness {
            player,
            engine,
            log,
            app: Uuid::from_u128(0xA001),
            clock: 0,
            starts: 0,
            built: 0,
            outcomes: BTreeMap::new(),
            visited: BTreeSet::new(),
            max_outstanding: 0,
            reported_unreleased: BTreeSet::new(),
            given_up_at_sign_out: BTreeSet::new(),
        }
    }

    fn phase(&self) -> Option<PlaybackPhase> {
        self.player
            .state()
            .session
            .as_ref()
            .map(|session| session.phase)
    }

    fn apply(&mut self, step: Step) {
        use quasar_client_core::input::InputEvent;
        match step {
            Step::Launch => {
                self.starts += 1;
                self.player.dispatch(PlayerAction::Launch {
                    app_id: self.app,
                    profile_id: None,
                    microphone: true,
                });
            }
            Step::Cancel => {
                self.player.dispatch(PlayerAction::Cancel);
            }
            Step::Stop => {
                self.player.dispatch(PlayerAction::Stop);
            }
            Step::SignOut => {
                let session = |player: &Player| {
                    let session = player.state().session.as_ref();
                    session.and_then(|session| session.id)
                };
                let held = session(&self.player);
                let tried = self.log.lock().expect("log").stop_attempts.len();
                self.player.dispatch(PlayerAction::SignOut);
                // Signed out of a session whose release was tried once more and refused: no
                // token is left for another try, and that one is what is owed. Policy says it in
                // the log. One it never tried still counts as leaked.
                if let Some(id) = held.filter(|_| session(&self.player).is_none()) {
                    let log = self.log.lock().expect("log");
                    if log.stop_attempts[tried..].contains(&id) && !log.released.contains(&id) {
                        self.given_up_at_sign_out.insert(id);
                    }
                }
            }
            Step::SwapApp => {
                self.player
                    .dispatch(PlayerAction::SwapApp { app_id: self.app });
            }
            Step::SetMicrophone(enabled) => {
                self.player.dispatch(PlayerAction::SetMicrophone {
                    enabled,
                    device_id: None,
                });
            }
            Step::SetAudioOutput(named) => {
                self.player.dispatch(PlayerAction::SetAudioOutput {
                    device_uid: named.then(|| "device-uid".to_string()),
                });
            }
            Step::FocusLost => {
                self.player.dispatch(PlayerAction::FocusLost);
            }
            Step::PressKey(code) => {
                let _ = self.player.send_input(&InputEvent::Key {
                    code,
                    pressed: true,
                });
            }
            Step::ReleaseKey(code) => {
                let _ = self.player.send_input(&InputEvent::Key {
                    code,
                    pressed: false,
                });
            }
            Step::Synchronize(now) => {
                self.clock = now;
                self.player.dispatch(PlayerAction::Synchronize {
                    now_monotonic_ms: now,
                    now_unix_ms: now as i64,
                });
            }
            Step::ReportHealth => {
                self.player.dispatch(PlayerAction::ReportHealth {
                    observed_at_unix_ms: self.clock as i64,
                    inputs: Default::default(),
                    telemetry: StreamTelemetry::default(),
                });
            }
            Step::ObserveRoundTrip => {
                self.player.dispatch(PlayerAction::ObserveRoundTrip {
                    round_trip_ms: (self.clock % 50) as f64,
                });
            }
            Step::AttachSurface(generation) => {
                let mut surface = NativeSurface::headless(1280, 720);
                surface.generation = u64::from(generation);
                self.player.attach_surface(surface);
            }
            Step::ReconfigureSurface(generation) => {
                let _ = self.player.present_sink().reconfigure_surface(
                    1280,
                    720,
                    u64::from(generation),
                );
            }
            Step::PresentTick => {
                let _ = self.player.present_sink().tick();
            }
            // Both a decodable codec and one this device never advertised: the second is how a
            // launch is refused at the signaling rung rather than stalling on a stream that would
            // never decode.
            Step::SdpObserved(decodable) => self.engine.emit(CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::HostOffer,
                signature: video_signature(if decodable { "H264" } else { "VP9" }),
            }),
            Step::BothPeersReady => {
                for peer in [PeerConnection::Video, PeerConnection::Audio] {
                    self.engine.emit(CandidateEvent::PeerConnected { peer });
                }
                self.engine.emit(CandidateEvent::TrackReady {
                    track: TrackKind::Video,
                });
            }
            Step::PeerConnected(video) => self.engine.emit(CandidateEvent::PeerConnected {
                peer: if video {
                    PeerConnection::Video
                } else {
                    PeerConnection::Audio
                },
            }),
            Step::TrackReady => self.engine.emit(CandidateEvent::TrackReady {
                track: TrackKind::Video,
            }),
            // An engine that shows a frame has heard its peer, and says so: this is what arms
            // the `Playing` stall clock, which stays off for an engine that never reports it.
            Step::FirstFrame => {
                self.engine.emit(CandidateEvent::FirstFrame);
                self.engine.emit_metric(MetricName::VideoPeerHeard);
            }
            Step::VideoFrames => {
                self.engine.emit_metric(MetricName::FramesDecoded);
                self.engine.emit_metric(MetricName::VideoPeerHeard);
            }
            Step::PeerHeard => self.engine.emit_metric(MetricName::VideoPeerHeard),
            Step::Reattached => self.engine.emit(CandidateEvent::Reattached),
            Step::SignalingOpened => self.engine.emit(CandidateEvent::SignalingOpened),
            Step::AttachServed(new_peer_connections) => {
                self.engine.emit(CandidateEvent::AttachServed {
                    new_peer_connections,
                })
            }
            Step::Heartbeats { from, count } => {
                let before = self.phase();
                let quiet = self.engine.is_quiet();
                for beat in 1..=u64::from(count) {
                    self.clock = from + beat * HEARTBEAT_MS;
                    self.player.dispatch(PlayerAction::Synchronize {
                        now_monotonic_ms: self.clock,
                        now_unix_ms: self.clock as i64,
                    });
                }
                // With nothing queued in the engine, only a clock moved the phase.
                if quiet && before == Some(PlaybackPhase::Playing) {
                    match self.phase() {
                        Some(PlaybackPhase::Reconnecting) => {
                            self.visited.insert(STALLED_WHILE_PLAYING);
                        }
                        Some(PlaybackPhase::Reattaching | PlaybackPhase::Connecting) => {
                            self.visited.insert(STALLED_WHILE_PLAYING);
                            self.visited.insert(FRAME_DEADLINE_ESCALATED);
                        }
                        _ => {}
                    }
                }
            }
            Step::Interrupted => self.engine.emit(CandidateEvent::Interrupted {
                peer: PeerConnection::Video,
            }),
            Step::Disconnected => self.engine.emit(CandidateEvent::Disconnected),
            Step::Recovered => self.engine.emit(CandidateEvent::Recovered {
                peer: PeerConnection::Video,
            }),
            Step::RecoveryAttempt(attempt) => self.engine.emit(CandidateEvent::RecoveryAttempt {
                peer: PeerConnection::Video,
                attempt,
            }),
            Step::RecoveryExhausted => self.engine.emit(CandidateEvent::RecoveryExhausted {
                peer: PeerConnection::Video,
                attempts: 3,
            }),
            Step::CloseObserved(code) => self.engine.emit(CandidateEvent::CloseObserved { code }),
            Step::EngineFailed => self.engine.emit(CandidateEvent::Failed {
                message: "the pipeline gave up".into(),
                kind: FailureKind::Pipeline,
            }),
            Step::DecodeUnsupported => self.engine.emit(CandidateEvent::Failed {
                message: "no decoder".into(),
                kind: FailureKind::DecodeUnsupported {
                    codec: "av1".into(),
                },
            }),
            Step::DecoderFailed => self.engine.emit(CandidateEvent::Failed {
                message: "the decoder gave an error".into(),
                kind: FailureKind::DecoderFailed,
            }),
            Step::Stopped => self.engine.emit(CandidateEvent::Stopped),
            Step::SwapContinuous => self.engine.emit(CandidateEvent::SwapContinuous),
            Step::CaptureAndPress(code) => {
                self.player.capture_sink().handle(CaptureEvent::Engage {
                    pointer_lock: true,
                    keyboard_lock: true,
                });
                let _ = self.player.send_input(&InputEvent::Key {
                    code,
                    pressed: true,
                });
            }
            Step::InputFails(fails) => self.engine.0.lock().expect("engine").input_fails = fails,
        }
    }

    /// The invariants that need a history, on top of [`Player::check_invariants`].
    fn check(&mut self, legal: &BTreeSet<&'static str>) -> Vec<String> {
        let mut violations = self.player.check_invariants();
        // Coverage for the held-record rule in `check_invariants`: keys still held with input
        // closed, after the engine refused a send (a failed release burst, typically the exit
        // burst). Recorded so a run can prove it reached that state rather than assume it.
        let sink = self.player.input_sink();
        if !sink.flow().open
            && !sink.with_held(|held| held.is_empty())
            && self.engine.0.lock().expect("engine").refused_inputs > 0
        {
            self.visited.insert(HELD_OUTSIDE_PLAYBACK);
        }
        let state = self.player.state();

        // Every start is answered once, whatever else happens, and a session came of one that was
        // sent, never of an earlier one than the last did.
        let finished = self.player.starts_finished();
        if finished != self.starts {
            violations.push(format!(
                "{finished} session starts finished of {} sent",
                self.starts
            ));
        }
        if let Some(session) = state.session.as_ref() {
            let start = session.progress.start;
            if start == 0 || start < self.built || start > self.starts {
                violations.push(format!(
                    "a session of start {start}: {} sent, one of start {} seen",
                    self.starts, self.built
                ));
            }
            self.built = start;
        }

        if let Some(message) = state.problem.as_ref().map(|problem| &problem.message) {
            let launched = self.log.lock().expect("log").launched.clone();
            for id in launched {
                if message.contains(&id.to_string()) {
                    self.reported_unreleased.insert(id);
                }
            }
        }

        if let Some(session) = state.session.as_ref() {
            if !legal.contains(session.phase.name()) {
                violations.push(format!(
                    "phase {} is not a legal phase",
                    session.phase.name()
                ));
            }
            self.visited.insert(session.phase.name());
            if session.phase.is_terminal() {
                if let Some(id) = session.id {
                    self.outcomes.insert(id, session.phase);
                }
            }
        }

        let log = self.log.lock().expect("log");
        // At most one *acknowledged* release per session. Attempts may legitimately repeat — that
        // is the retry budget — but a second acknowledged DELETE means policy lost track of a
        // session it had already given back, and on a real server the second one is a 404 against
        // somebody else's session id.
        let mut released: BTreeMap<Uuid, usize> = BTreeMap::new();
        for id in &log.released {
            *released.entry(*id).or_default() += 1;
        }
        for (id, count) in released {
            if count > 1 {
                violations.push(format!("session {id} was released {count} times"));
            }
        }

        // One stream at a time, counted **server-side**. Counting `state.session` was vacuous:
        // it is an `Option`, so the count could never exceed one and the assertion could never
        // fire. What can actually go wrong is the server holding two: a session the client
        // launched, walked past without releasing, and then launched over the top of. So the count
        // is what the server was left holding — launched, not yet released, and not ended by the
        // server itself.
        let outstanding: Vec<Uuid> = log
            .launched
            .iter()
            .copied()
            .filter(|id| !log.released.contains(id))
            .filter(|id| {
                !matches!(
                    self.outcomes.get(id),
                    Some(PlaybackPhase::TakenOver) | Some(PlaybackPhase::Rejected)
                )
            })
            .filter(|id| !self.reported_unreleased.contains(id))
            .filter(|id| !self.given_up_at_sign_out.contains(id))
            .collect();
        self.max_outstanding = self.max_outstanding.max(outstanding.len());
        if outstanding.len() > 1 {
            violations.push(format!(
                "{} sessions held server-side at once: {outstanding:?}",
                outstanding.len()
            ));
        }

        violations
    }
}

/// How long a step may keep its caller, in wall time.
const STEP_BUDGET: Duration = Duration::from_millis(250);

/// How often a sequence is run before a late step in it is a failure (#444).
const RUNS_WHEN_LATE: usize = 3;

/// What was wrong with one run of a sequence.
#[derive(Debug)]
enum Failure {
    /// A step was over [`STEP_BUDGET`], and nothing else was wrong up to the end of the sequence.
    /// That is the player, or the machine standing still.
    Late(String),
    /// Anything else, late or not.
    Broken(String),
}

/// Run a sequence, and again while a step in it is late. A player that blocks does so in every run
/// of the same steps, and a machine that stood still for a moment does not, so only a sequence that
/// is late [`RUNS_WHEN_LATE`] times has failed. Any other failure is one at once, in whichever run.
fn unless_late_every_time(mut attempt: impl FnMut() -> Result<(), Failure>) -> Option<String> {
    let mut late = Vec::new();
    while late.len() < RUNS_WHEN_LATE {
        match attempt() {
            Ok(()) => return None,
            Err(Failure::Broken(why)) => return Some(why),
            Err(Failure::Late(why)) => {
                println!("late, so the sequence is run again: {why}");
                late.push(why);
            }
        }
    }
    Some(format!(
        "late in each of {RUNS_WHEN_LATE} runs: {}",
        late.join("; ")
    ))
}

/// Run one sequence by the rule of [`unless_late_every_time`]. Returns the violations, with the
/// step that produced them.
fn run(
    seed: u64,
    steps: &[Step],
    legal: &BTreeSet<&'static str>,
    visited: &mut BTreeSet<&'static str>,
    max_outstanding: &mut usize,
) -> Option<String> {
    // A different, deterministic transient-failure budget per sequence, always below the release
    // budget so an unreleased session is a bug rather than the designed give-up.
    let harness = || Harness::new((seed % 4) as usize);
    unless_late_every_time(|| run_once(harness(), steps, legal, visited, max_outstanding))
}

/// One run of a sequence on a fresh harness. A late step does not end it: the player's own clocks
/// moved with the stall, and what that breaks may show only later. Only a run with nothing wrong
/// adds to `visited` and `max_outstanding`, so a sequence that was run again counts once.
fn run_once(
    mut harness: Harness,
    steps: &[Step],
    legal: &BTreeSet<&'static str>,
    visited: &mut BTreeSet<&'static str>,
    max_outstanding: &mut usize,
) -> Result<(), Failure> {
    let mut late = None;
    for (index, step) in steps.iter().enumerate() {
        let started = Instant::now();
        harness.apply(*step);
        let elapsed = started.elapsed();
        let violations = harness.check(legal);
        if !violations.is_empty() {
            return Err(Failure::Broken(format!(
                "after step {index} ({step:?}): {}",
                violations.join("; ")
            )));
        }
        if elapsed > STEP_BUDGET && late.is_none() {
            late = Some(format!(
                "step {index} ({step:?}) took {elapsed:?}, past the {STEP_BUDGET:?} budget"
            ));
        }
    }

    // Wind the sequence down: stop, then let the release budget run. Every session the server
    // admitted must come back, or the user is paying quota for something nobody will reclaim.
    harness.apply(Step::Stop);
    // A fixed base, so these are forty one-second ticks. Advancing from `harness.clock` each time
    // compounded — `clock + tick * 1000` on an already-advanced clock — so the run covered about
    // fourteen minutes of backoff in the first few iterations and the later ones tested nothing
    // the earlier ones had not.
    let teardown_from = harness.clock;
    for tick in 1..=40u64 {
        harness.apply(Step::Synchronize(teardown_from + tick * 1_000));
        let violations = harness.check(legal);
        if !violations.is_empty() {
            return Err(Failure::Broken(format!(
                "during teardown: {}",
                violations.join("; ")
            )));
        }
    }

    // Sign-out is *not* exempt. It used to be, on the reasoning that a signed-out player has no
    // session left to account for — but the accounting is about what the **server** was left
    // holding, which sign-out does not change. `SignOut` is one of thirty generator arms, so the
    // escape skipped the headline assertion for the large majority of sequences, and skipped it
    // precisely on the path where a release was found to be dropped.
    let log = harness.log.lock().expect("log");
    let released: BTreeSet<Uuid> = log.released.iter().copied().collect();
    // A session the *server* ended is not ours to delete. `TakenOver` means another client now
    // owns it — a `DELETE` would end somebody else's stream — and `Rejected` means the server
    // never gave us one. Everything else the client launched, the client owes back.
    let leaked: Vec<Uuid> = log
        .launched
        .iter()
        .copied()
        .filter(|id| !released.contains(id))
        .filter(|id| {
            !matches!(
                harness.outcomes.get(id),
                Some(PlaybackPhase::TakenOver) | Some(PlaybackPhase::Rejected)
            )
        })
        // A release the client could not complete and *said so* about is not a silent leak. At a
        // sign-out the token a `DELETE` needs is about to go, so one last attempt is all there is:
        // it must have been made. What must never happen is the session disappearing with nothing
        // said and nothing tried.
        .filter(|id| !harness.reported_unreleased.contains(id))
        .filter(|id| !harness.given_up_at_sign_out.contains(id))
        .collect();
    if !leaked.is_empty() {
        let phase = harness
            .player
            .state()
            .session
            .as_ref()
            .map(|session| session.phase.name());
        return Err(Failure::Broken(format!(
            "sessions never released after teardown: {leaked:?} \
             (launched {:?}, attempts {:?}, released {:?}, final phase {phase:?})",
            log.launched, log.stop_attempts, log.released
        )));
    }

    // Teardown finished: nothing may still be sitting in `Stopping` once the budget has run.
    let phase = harness
        .player
        .state()
        .session
        .as_ref()
        .map(|session| session.phase);
    if phase == Some(PlaybackPhase::Stopping) {
        return Err(Failure::Broken(
            "still Stopping after the whole release budget".into(),
        ));
    }
    if let Some(why) = late {
        return Err(Failure::Late(why));
    }
    visited.extend(harness.visited.iter().copied());
    *max_outstanding = (*max_outstanding).max(harness.max_outstanding);
    Ok(())
}

const SEQUENCES: u64 = 1_000;
const MAX_STEPS: usize = 200;

/// Recorded in `visited` when a step ends with keys held while input is closed, after a refused
/// send (see [`Harness::check`]).
const HELD_OUTSIDE_PLAYBACK: &str = "held input outside playback";

/// Recorded in `visited` when a run of heartbeats alone took a `Playing` session to
/// `Reconnecting` (the `Playing` stall clock, #172), and on to a re-attach (the frame deadline
/// after it, #159). See [`Step::Heartbeats`].
const STALLED_WHILE_PLAYING: &str = "stalled while playing";
const FRAME_DEADLINE_ESCALATED: &str = "frame deadline escalated";

#[test]
fn a_thousand_randomised_lifecycles_hold_every_invariant() {
    let legal = legal_phases();
    let mut visited: BTreeSet<&'static str> = BTreeSet::new();
    let mut max_outstanding = 0usize;
    let started = Instant::now();

    for sequence in 0..SEQUENCES {
        // Seeded off the sequence index, so the whole run is reproducible and any one sequence can
        // be replayed on its own.
        let seed = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(sequence + 1);
        let mut rng = Rng::new(seed);
        let length = (rng.below(MAX_STEPS as u64) + 1) as usize;
        let steps = generate(&mut rng, length);

        if let Some(failure) = run(seed, &steps, &legal, &mut visited, &mut max_outstanding) {
            // Everything needed to reproduce, in the failure itself. A torture failure that only
            // says "an invariant broke" costs an afternoon; one that hands back the seed and the
            // sequence costs a `cargo test`.
            panic!(
                "sequence {sequence} (seed {seed:#x}, {length} steps) failed: {failure}\n\
                 replay: REPLAY_SEED={seed:#x} cargo test -p quasar-client-core \\\n\
                 --test lifecycle_torture replay_the_recorded_failure\n\
                 steps: {steps:?}"
            );
        }
    }

    let elapsed = started.elapsed();
    println!(
        "{SEQUENCES} sequences in {elapsed:?}; phases reached: {visited:?}; \
         most sessions held server-side at once: {max_outstanding}"
    );

    // The one-stream rule is asserted per step above, and across a thousand sequences it never
    // fired — policy never left the server holding two. That is the answer we want, but an
    // assertion that cannot fail says nothing about whether it would catch the regression, so the
    // quantity is asserted from below as well: the accounting has to have seen a real outstanding
    // session, or it is measuring nothing and the bound above is decoration.
    assert_eq!(
        max_outstanding, 1,
        "the server-side session count never reached one, so the one-stream bound is vacuous"
    );

    // A torture gate that stopped reaching playback would keep passing while testing nothing, and
    // nothing about the run would say so. These are the phases whose *transitions* carry the rules
    // worth breaking: playback itself, both recovery paths, and each way a session can end.
    // `Launching` is deliberately absent: the fake control plane answers synchronously, so the
    // session is `Queued`/`Connecting` by the time any step can observe it. Making it observable
    // would mean a control adapter that blocks mid-launch, which is a different test.
    for phase in [
        "Connecting",
        "Signaling",
        "WaitingForFirstFrame",
        "Playing",
        "Reconnecting",
        "Reattaching",
        "Stopping",
        "Stopped",
        "Failed",
        "TakenOver",
    ] {
        assert!(
            visited.contains(phase),
            "a thousand sequences never reached {phase}; the gate is not exercising what it claims"
        );
    }

    assert!(
        elapsed < Duration::from_secs(120),
        "the torture gate took {elapsed:?}; it is meant to stay inside a normal `cargo test`"
    );
}

/// The steps that take a fresh harness to `Playing` with capture engaged and a key held.
const INTO_HELD_PLAYBACK: [Step; 6] = [
    Step::Launch,
    Step::BothPeersReady,
    Step::Synchronize(1),
    Step::FirstFrame,
    Step::Synchronize(2),
    Step::CaptureAndPress(0),
];

/// A sequence that starts from held input in playback and leans on input: one step in three is a
/// capture-and-press, a key-up, a focus loss, or the engine starting or stopping refusing input.
/// The plain generator reaches playback too rarely (a few dozen steps in a thousand sequences)
/// for a press and a refused burst to line up; this is how the held-record rule meets a failed
/// release burst, including the exit burst, followed by everything that can come after it.
fn generate_from_held_playback(rng: &mut Rng, steps: usize) -> Vec<Step> {
    let mut sequence = INTO_HELD_PLAYBACK.to_vec();
    let mut clock = 2;
    for step in generate(rng, steps) {
        sequence.push(match rng.below(9) {
            0 => Step::CaptureAndPress(rng.below(4) as u32),
            1 => Step::ReleaseKey(rng.below(4) as u32),
            2 => Step::InputFails(rng.below(3) != 0),
            _ => match step {
                // Keep the clock moving forward from the prelude's.
                Step::Synchronize(now) => {
                    clock = clock.max(now);
                    Step::Synchronize(clock)
                }
                other => other,
            },
        });
    }
    sequence
}

#[test]
fn a_thousand_lifecycles_from_held_input_hold_every_invariant() {
    let legal = legal_phases();
    let mut visited: BTreeSet<&'static str> = BTreeSet::new();
    let mut max_outstanding = 0usize;

    for sequence in 0..SEQUENCES {
        let seed = 0xD1B5_4A32_D192_ED03u64.wrapping_mul(sequence + 1);
        let mut rng = Rng::new(seed);
        let length = (rng.below(MAX_STEPS as u64) + 1) as usize;
        let steps = generate_from_held_playback(&mut rng, length);
        if let Some(failure) = run(seed, &steps, &legal, &mut visited, &mut max_outstanding) {
            panic!(
                "held-input sequence {sequence} (seed {seed:#x}, {} steps) failed: {failure}\n\
                 steps: {steps:?}",
                steps.len()
            );
        }
    }

    assert!(
        visited.contains("Playing"),
        "the prelude never reached playback; the sequences test nothing about held input"
    );
    assert!(
        visited.contains(HELD_OUTSIDE_PLAYBACK),
        "no sequence left keys held outside playback after a refused send, so the held-record \
         rule never met a failed release burst"
    );
    // These sequences start in playback on an engine that has reported its peer heard, so they
    // are where the stall clocks get to run out. A gate that stopped reaching them would keep
    // passing while the clocks' transitions went unchecked against the invariants.
    for marker in [STALLED_WHILE_PLAYING, FRAME_DEADLINE_ESCALATED] {
        assert!(
            visited.contains(marker),
            "no sequence reached \"{marker}\": the stall clocks never ran out under torture"
        );
    }
}

/// Replay one sequence by seed, for when the gate above goes red.
///
/// `REPLAY_SEED=0x… cargo test … replay_the_recorded_failure -- --nocapture` reruns exactly the
/// sequence that failed and prints its steps. Without the variable it replays the first sequence,
/// so the replay path itself is covered by every run rather than rotting until it is needed.
/// A late step is run again here as well ([`unless_late_every_time`]).
#[test]
fn replay_the_recorded_failure() {
    let seed = std::env::var("REPLAY_SEED")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim().trim_start_matches("0x");
            u64::from_str_radix(trimmed, 16).ok()
        })
        .unwrap_or(0x9E37_79B9_7F4A_7C15);

    let mut rng = Rng::new(seed);
    let length = (rng.below(MAX_STEPS as u64) + 1) as usize;
    let steps = generate(&mut rng, length);
    println!("seed {seed:#x}, {length} steps: {steps:?}");

    if let Some(failure) = run(seed, &steps, &legal_phases(), &mut BTreeSet::new(), &mut 0) {
        panic!("seed {seed:#x} failed: {failure}\nsteps: {steps:?}");
    }
}

/// A sequence is late only when it is late every time, and nothing but lateness is tried again.
#[test]
fn only_a_late_step_is_given_another_run() {
    let late = || Err(Failure::Late("late".into()));
    let broken = || Err(Failure::Broken("broken".into()));
    let runs_of = |script: Vec<Result<(), Failure>>| {
        let mut runs = 0;
        let mut script = script.into_iter();
        let failure = unless_late_every_time(|| {
            runs += 1;
            script.next().expect("one run too many")
        });
        (failure, runs)
    };

    assert_eq!(runs_of(vec![Ok(())]), (None, 1));
    assert_eq!(runs_of(vec![late(), Ok(())]), (None, 2));
    assert_eq!(runs_of(vec![late(), late(), Ok(())]), (None, 3));
    let (failure, runs) = runs_of(vec![late(), late(), late()]);
    assert_eq!(
        failure.as_deref(),
        Some("late in each of 3 runs: late; late; late")
    );
    assert_eq!(runs, 3);

    assert_eq!(runs_of(vec![broken()]), (Some("broken".into()), 1));
    assert_eq!(runs_of(vec![late(), broken()]), (Some("broken".into()), 2));
}

/// The same with real steps and the real clock: a launch that keeps its caller waiting in every
/// run is a failure, one that does so once is not, and the sequence then counts as if it had been
/// run once.
#[test]
fn a_step_that_blocks_is_a_failure_and_a_machine_that_stood_still_once_is_not() {
    let legal = legal_phases();
    let steps = INTO_HELD_PLAYBACK;
    // The launch of the first `blocked` runs takes longer than a step may.
    let run = |blocked: usize| {
        let (mut visited, mut max_outstanding, mut runs) = (BTreeSet::new(), 0, 0);
        let failure = unless_late_every_time(|| {
            let harness = Harness::new(0);
            if runs < blocked {
                harness.log.lock().expect("log").launch_takes =
                    STEP_BUDGET + Duration::from_millis(20);
            }
            runs += 1;
            run_once(harness, &steps, &legal, &mut visited, &mut max_outstanding)
        });
        (failure, visited, max_outstanding)
    };

    let (failure, visited, max_outstanding) = run(usize::MAX);
    let failure = failure.expect("a player that blocks its caller");
    assert!(failure.starts_with("late in each of 3 runs"), "{failure}");
    assert!(failure.contains("step 0 (Launch) took"), "{failure}");
    assert_eq!((visited.len(), max_outstanding), (0, 0), "{visited:?}");

    let (failure, visited, max_outstanding) = run(1);
    assert_eq!(failure, None);
    assert!(visited.contains("Playing"), "{visited:?}");
    assert_eq!(max_outstanding, 1);
    let (_, never_late, _) = run(0);
    assert_eq!(visited, never_late);
}

/// What breaks after a late step is a failure at once: the late run is seen through to its end.
#[test]
fn a_failure_behind_a_late_step_is_not_given_another_run() {
    // The launch is late, and a phase that only a later step reaches is not a legal one here.
    let mut legal = legal_phases();
    assert!(legal.remove("Playing"));
    let mut runs = 0;
    let failure = unless_late_every_time(|| {
        runs += 1;
        let harness = Harness::new(0);
        harness.log.lock().expect("log").launch_takes = STEP_BUDGET + Duration::from_millis(20);
        run_once(
            harness,
            &INTO_HELD_PLAYBACK,
            &legal,
            &mut BTreeSet::new(),
            &mut 0,
        )
    });
    let failure = failure.expect("the phase is not legal");
    assert!(failure.starts_with("after step "), "{failure}");
    assert!(failure.contains("Playing"), "{failure}");
    assert_eq!(runs, 1);
}

/// The generator is deterministic: the same seed is the same sequence, every time.
///
/// Without this the replay above is a promise rather than a fact, and a red gate would print a
/// seed that reproduces nothing.
#[test]
fn the_same_seed_produces_the_same_sequence() {
    let first = generate(&mut Rng::new(0xDEAD_BEEF), 200);
    let second = generate(&mut Rng::new(0xDEAD_BEEF), 200);
    assert_eq!(first, second);

    let different = generate(&mut Rng::new(0xDEAD_BEEE), 200);
    assert_ne!(
        first, different,
        "two seeds producing one sequence would make the run a thousand copies of one test"
    );
}

/// Every step variant is reachable from the generator.
///
/// A torture gate that silently stopped generating `TakenOver` would keep passing while covering
/// less, and nothing about the run would say so.
#[test]
fn the_generator_reaches_every_kind_of_step() {
    let mut seen: std::collections::HashSet<std::mem::Discriminant<Step>> =
        std::collections::HashSet::new();
    let mut rng = Rng::new(1);
    for _ in 0..200 {
        for step in generate(&mut rng, 200) {
            seen.insert(std::mem::discriminant(&step));
        }
    }
    // Exact, not a floor: `>=` would keep passing if a new arm were added and never generated,
    // which is the drift this test exists to catch. Forty kinds from thirty-eight generator arms:
    // two arms produce either of two (`Stopped` or `SwapContinuous`, `DecodeUnsupported` or
    // `DecoderFailed`).
    assert_eq!(
        seen.len(),
        40,
        "the generator reached {} step kinds, not the 40 it declares",
        seen.len()
    );
}
