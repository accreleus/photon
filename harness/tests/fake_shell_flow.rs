//! The fake-shell end-to-end flow (#103).
//!
//! One session, start to finish, through the **real** [`Player`] and the harness's
//! [`FakeCandidate`]: sign in, report capabilities, load the library and the profiles, launch,
//! walk the negotiation rungs, play, lose focus, swap the app, survive a reconnect, and stop.
//!
//! ## Why it lives in the harness crate
//!
//! `FakeCandidate` is core's one fake engine (`quasar_client_core::media_fake`, feature
//! `fake-engine`) configured by the harness to answer an attach with the *fixture pack's own SDP
//! signatures* rather than with invented events: the closest thing to a host that does not need a
//! host. The fixture packs live in `quasar-harness` (`expectations.rs`), so the test lives here.
//!
//! ## What it is for
//!
//! The policy tests in `core/tests/player_policy.rs` each drive one behaviour from a rig built for
//! it. None of them walks a whole session, and a lifecycle bug that only appears when the earlier
//! steps really happened — capabilities reported before the launch, a library loaded, a focus loss
//! between playback and a swap — is invisible to all of them. This is the one test that does the
//! steps in the order a person does them.

use std::sync::{Arc, Mutex};

use quasar_client_core::capability::{Capabilities, Measurements, OsInfo};
use quasar_client_core::media_candidate::{
    CandidateConfig, CandidateEvent, CandidateKind, CandidateRuntime, MediaCandidate,
    NativeSurface, SystemMeasurementClock,
};
use quasar_client_core::player::{
    Account, AuthenticationState, CancellationToken, ControlFailure, ControlPlane, HealthSample,
    LaunchIntent, LaunchResult, LibraryItem, LibraryState, PlaybackPhase, Player, PlayerAction,
    ProfileOption, ServerSessionState, SessionRecord, SessionToken, SignInResult, SignOutFailure,
    SignalingCoordinates, StreamDescription, StreamTelemetry,
};
use quasar_harness::expectations::{FixturePack, WireSignature};
use quasar_harness::fake::{FakeCandidate, FakeCandidateExt as _, FakeControlState};
use uuid::Uuid;

const APP: u128 = 0xA001;
const OTHER_APP: u128 = 0xA002;
const SESSION: u128 = 0x5E5510;

#[derive(Default)]
struct ControlLog {
    capability_reports: usize,
    launches: Vec<LaunchIntent>,
    swaps: Vec<(Uuid, Uuid)>,
    mints: usize,
    stops: Vec<Uuid>,
    health_batches: Vec<usize>,
}

struct FakeControl {
    log: Arc<Mutex<ControlLog>>,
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

fn record(state: ServerSessionState) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: Uuid::from_u128(SESSION),
        app_id: Uuid::from_u128(APP),
        state,
        state_detail: None,
        stream: stream(),
        started_at_unix_ms: None,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: Default::default(),
    }
}

fn coordinates() -> SignalingCoordinates {
    SignalingCoordinates {
        url: "wss://rig.example/v1/signal".into(),
        token: "one-shot".into(),
        ice_servers: Vec::new(),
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
        Ok(())
    }

    fn report_capabilities(&mut self, _capabilities: &Capabilities) -> Result<(), ControlFailure> {
        self.log.lock().expect("log").capability_reports += 1;
        Ok(())
    }

    fn load_library(&mut self) -> Result<Vec<LibraryItem>, ControlFailure> {
        Ok(vec![LibraryItem {
            id: Uuid::from_u128(APP),
            name: "Fixture Game".into(),
            description: "the app this fake shell launches".into(),
            cover_url: None,
            hero_url: None,
            logo_url: None,
            advertised_stream: None,
            favourite: false,
            kind: quasar_client_core::player::LibraryItemKind::Game,
            genres: Vec::new(),
            added_at_unix_ms: None,
            external_source: String::new(),
            parent_app_id: None,
            details: Default::default(),
        }])
    }

    fn set_favourite(&mut self, _app_id: Uuid, _favourite: bool) -> Result<(), ControlFailure> {
        Ok(())
    }

    fn load_highlights(
        &mut self,
    ) -> Result<Vec<quasar_client_core::player::HighlightItem>, ControlFailure> {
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
        self.log.lock().expect("log").launches.push(intent.clone());
        Ok(LaunchResult {
            session: record(ServerSessionState::Running),
            signaling: coordinates(),
            webtransport: None,
        })
    }

    fn session(&mut self, _session_id: Uuid) -> Result<SessionRecord, ControlFailure> {
        Ok(record(ServerSessionState::Running))
    }

    fn swap_app(&mut self, session_id: Uuid, app_id: Uuid) -> Result<(), ControlFailure> {
        self.log
            .lock()
            .expect("log")
            .swaps
            .push((session_id, app_id));
        Ok(())
    }

    fn mint_signaling(
        &mut self,
        _session_id: Uuid,
    ) -> Result<SignalingCoordinates, ControlFailure> {
        self.log.lock().expect("log").mints += 1;
        Ok(coordinates())
    }

    fn report_health(
        &mut self,
        _session_id: Uuid,
        samples: &[HealthSample],
    ) -> Result<(), ControlFailure> {
        self.log
            .lock()
            .expect("log")
            .health_batches
            .push(samples.len());
        Ok(())
    }

    fn set_credential_transport(
        &mut self,
        _transport: quasar_client_core::control::CredentialTransport,
    ) {
        // A scripted fake: there is no base URL and nothing reaches a wire.
    }

    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure> {
        self.log.lock().expect("log").stops.push(session_id);
        Ok(())
    }
}

/// [`FakeCandidate`] with a side door for events the engine would report on its own.
///
/// The fake answers commands; a transport drop is not a command, it is something that happens to
/// a session. Wrapping rather than extending the fake keeps that distinction where it belongs —
/// the fake stays a model of an engine responding to instructions, and this test supplies the
/// weather.
struct Injectable {
    inner: FakeCandidate,
    queued: Arc<Mutex<Vec<CandidateEvent>>>,
    /// Every input payload the policy forwarded, in order.
    input: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl MediaCandidate for Injectable {
    fn identity(&self) -> quasar_client_core::media_candidate::CandidateIdentity {
        self.inner.identity()
    }

    fn configure(
        &mut self,
        runtime: CandidateRuntime,
    ) -> Result<(), quasar_client_core::media_candidate::CandidateFailure> {
        self.inner.configure(runtime)
    }

    fn execute(
        &mut self,
        command: quasar_client_core::media_candidate::CandidateCommand,
    ) -> Result<(), quasar_client_core::media_candidate::CandidateFailure> {
        if let quasar_client_core::media_candidate::CandidateCommand::SendInput(payload) = &command
        {
            let decoded: serde_json::Value = serde_json::from_slice(payload)
                .expect("the policy must send well-formed JSON to the engine");
            let clock_sync = matches!(decoded["t"].as_str(), Some("ping") | Some("pong"));
            self.input.lock().expect("input log").push(decoded);
            // Clock sync is forwarded, because `FakeCandidate` validates the canonical ping shape
            // and that check is worth keeping — intercepting every input would have quietly
            // switched it off. Ordinary input is only recorded, because the fake *rejects*
            // anything that is not a ping: right for the conformance runs it was written for, and
            // it would make the focus-loss step below impossible, since releasing a held key
            // sends a key-up.
            if !clock_sync {
                return Ok(());
            }
        }
        self.inner.execute(command)
    }

    fn drain(&mut self) -> quasar_client_core::media_candidate::CandidateOutput {
        let mut output = self.inner.drain();
        output
            .events
            .extend(self.queued.lock().expect("queued events").drain(..));
        output
    }
}

fn probe() -> Capabilities {
    Capabilities::macos_videotoolbox(
        String::from("photon-fake-shell"),
        OsInfo {
            name: "macOS".into(),
            version: "26.0".into(),
            arch: "arm64".into(),
        },
        None,
        Measurements::new(Some(12), Some(120_000)),
        Vec::new(),
    )
}

/// One session, in the order a person performs it.
#[test]
fn a_fake_shell_drives_one_session_from_sign_in_to_stop() {
    let log = Arc::new(Mutex::new(ControlLog::default()));
    let queued: Arc<Mutex<Vec<CandidateEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let input: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let candidate = Injectable {
        inner: FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264AbrFec,
            Arc::new(Mutex::new(FakeControlState::default())),
        ),
        queued: queued.clone(),
        input: input.clone(),
    };
    let mut player = Player::new(
        Box::new(FakeControl { log: log.clone() }),
        Box::new(candidate),
        CandidateRuntime {
            surface: NativeSurface::headless(1920, 1080),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        },
    );

    let phase = |player: &Player| player.state().session.as_ref().map(|session| session.phase);
    let sound = |player: &Player, where_: &str| {
        assert!(
            player.check_invariants().is_empty(),
            "{where_}: {:?}",
            player.check_invariants()
        );
    };

    // --- account, library, capabilities -------------------------------------------------
    let state = player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    assert!(matches!(
        state.authentication,
        AuthenticationState::SignedIn { .. }
    ));

    // Before the launch, deliberately: native profile lift resolves against a stored probe, and a
    // client that reports afterwards has already been floored for this session.
    player.dispatch(PlayerAction::ReportCapabilities(Box::new(probe())));
    assert_eq!(log.lock().unwrap().capability_reports, 1);

    let state = player.dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    assert!(
        matches!(&state.library, LibraryState::Ready { items, .. } if items.len() == 1),
        "the library did not load: {:?}",
        state.library
    );
    player.dispatch(PlayerAction::LoadProfiles);
    sound(&player, "after loading the library");

    // --- launch, and the ladder ---------------------------------------------------------
    player.dispatch(PlayerAction::Launch {
        app_id: Uuid::from_u128(APP),
        profile_id: None,
        microphone: true,
    });
    assert_eq!(log.lock().unwrap().launches.len(), 1);
    assert!(
        log.lock().unwrap().launches[0].microphone,
        "the launch must carry the mic request: the m-line rides the first and only audio offer"
    );

    // The fake answers an attach with the fixture pack's own SDP signatures, so the rungs below
    // are the ones a real negotiation walks rather than events invented for this test.
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 1_000,
        now_unix_ms: 1_000,
    });
    assert_eq!(phase(&player), Some(PlaybackPhase::Playing));
    sound(&player, "while playing");

    // The real shell engages pointer-lock-equivalent capture the moment the phase reaches
    // `Playing` (macOS `PlayView`'s `onChange(of: phase)`), and `InputSink::send` now requires it
    // before forwarding keyboard/mouse (accreleus/photon capture-release fix): mirror that here so
    // this end-to-end walk exercises the same gate a real session does.
    player.capture_sink().set_active(true);

    // Telemetry only exists once there is a session to attach it to.
    player.dispatch(PlayerAction::ReportHealth {
        observed_at_unix_ms: 1_000,
        inputs: Default::default(),
        telemetry: StreamTelemetry {
            fps: Some(59.9),
            ..StreamTelemetry::default()
        },
    });
    // Not asserted here: telemetry is *batched* (POL-24), so one sample does not become one
    // request. What it must not do is vanish — checked after teardown, which flushes.

    // --- focus loss -----------------------------------------------------------------------
    use quasar_client_core::input::InputEvent;
    player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input while playing");
    assert_eq!(
        input.lock().unwrap().len(),
        1,
        "the key press should have reached the engine"
    );

    player.dispatch(PlayerAction::FocusLost);
    sound(&player, "after focus loss");
    assert_eq!(
        phase(&player),
        Some(PlaybackPhase::Playing),
        "losing focus releases the keys; it does not end the stream"
    );
    // POL-13: a key the host still believes is down keeps acting on the game after the user has
    // walked away, so focus loss must *send* the release rather than merely forget it locally.
    let sent = input.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "focus loss did not release the held key");
    assert_eq!(sent[1]["t"], "k");
    assert_eq!(sent[1]["code"], 30);
    assert_eq!(sent[1]["pressed"], false);

    // --- swap ------------------------------------------------------------------------------
    player.dispatch(PlayerAction::SwapApp {
        app_id: Uuid::from_u128(OTHER_APP),
    });
    // Continuity is the engine's to confirm, not the control plane's: `swap` is defined as
    // producing no new offer, answer, ICE or DataChannel, so the only evidence that it worked is
    // that frames kept arriving across it.
    queued
        .lock()
        .expect("queued events")
        .push(CandidateEvent::SwapContinuous);
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 2_000,
        now_unix_ms: 2_000,
    });
    assert_eq!(
        log.lock().unwrap().swaps,
        vec![(Uuid::from_u128(SESSION), Uuid::from_u128(OTHER_APP))]
    );
    assert_eq!(
        phase(&player),
        Some(PlaybackPhase::Playing),
        "a swap keeps the same PeerConnection, so media never stops"
    );
    assert_eq!(
        player.state().session.as_ref().map(|s| s.app_id),
        Some(Uuid::from_u128(OTHER_APP)),
        "the swap must be reflected once the engine confirms continuity"
    );
    sound(&player, "after the swap");

    // --- reconnect --------------------------------------------------------------------------
    // A full transport drop: the old signaling token is spent, so recovery mints a new one and
    // re-attaches. The server session survives — no second launch, no second `DELETE`.
    let launches_before = log.lock().unwrap().launches.len();
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 3_000,
        now_unix_ms: 3_000,
    });
    // Injected through the engine seam, which is where a real drop arrives from.
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 3_100,
        now_unix_ms: 3_100,
    });
    // `Disconnected` is the "both peer connections are down and the token is spent" report — what
    // the engine emits when the socket is gone rather than merely stalled.
    queued
        .lock()
        .expect("queued events")
        .push(CandidateEvent::Disconnected);
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 3_200,
        now_unix_ms: 3_200,
    });
    assert_ne!(
        phase(&player),
        Some(PlaybackPhase::Playing),
        "the session should have left playback on a transport drop"
    );
    // Let the backoff elapse so the reattach is actually issued. Ten seconds, not longer: a
    // played session that is re-attached and shows no frame for 20 s is re-attached again
    // (`player::stall_watch`), and this engine reports nothing in between.
    for tick in 1..=5u64 {
        player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: 3_100 + tick * 2_000,
            now_unix_ms: 3_100 + (tick * 2_000) as i64,
        });
    }
    assert!(log.lock().unwrap().mints >= 1, "recovery must re-mint");

    // The reattached engine renegotiates and produces a frame. `FakeCandidate` answers a reattach
    // with `Reattached` alone — it models the command, not the negotiation that follows — so the
    // rungs come from here. Without a first frame the session is attached and showing nothing,
    // which is exactly the state `media_ready` exists to distinguish.
    {
        let mut events = queued.lock().expect("queued events");
        events.push(CandidateEvent::PeerConnected {
            peer: quasar_client_core::media_candidate::PeerConnection::Video,
        });
        events.push(CandidateEvent::PeerConnected {
            peer: quasar_client_core::media_candidate::PeerConnection::Audio,
        });
        events.push(CandidateEvent::TrackReady {
            track: quasar_client_core::media_candidate::TrackKind::Video,
        });
        events.push(CandidateEvent::FirstFrame);
    }
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 30_000,
        now_unix_ms: 30_000,
    });
    assert_eq!(
        log.lock().unwrap().launches.len(),
        launches_before,
        "a reconnect reuses the server session; it must not launch a second one"
    );
    assert_eq!(phase(&player), Some(PlaybackPhase::Playing));
    sound(&player, "after the reconnect");

    // --- stop --------------------------------------------------------------------------------
    player.dispatch(PlayerAction::Stop);
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 40_000,
        now_unix_ms: 40_000,
    });
    assert!(phase(&player).is_some_and(PlaybackPhase::is_terminal));
    assert_eq!(
        log.lock().unwrap().stops,
        vec![Uuid::from_u128(SESSION)],
        "the session is released exactly once"
    );
    // The queued telemetry is flushed by teardown rather than dropped with the session: a sample
    // the user's session paid to produce should not be discarded because the stream ended.
    assert!(
        !log.lock().unwrap().health_batches.is_empty(),
        "the queued telemetry never reached the control plane"
    );
    sound(&player, "after stop");
}

/// The fake engine reports the audio PeerConnection too, so a mic-granted launch negotiates both.
#[test]
fn a_microphone_launch_negotiates_both_peer_connections() {
    let log = Arc::new(Mutex::new(ControlLog::default()));
    let candidate = FakeCandidate::new(
        CandidateKind::Gstreamer,
        FixturePack::Current,
        WireSignature::H264AbrFec,
        Arc::new(Mutex::new(FakeControlState::default())),
    );
    let mut player = Player::new(
        Box::new(FakeControl { log }),
        Box::new(candidate),
        CandidateRuntime {
            surface: NativeSurface::headless(1920, 1080),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        },
    );
    player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    player.dispatch(PlayerAction::Launch {
        app_id: Uuid::from_u128(APP),
        profile_id: None,
        microphone: true,
    });
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 1_000,
        now_unix_ms: 1_000,
    });

    let state = player.state();
    let session = state.session.as_ref().expect("a session");
    assert_eq!(session.phase, PlaybackPhase::Playing);
    assert!(
        session
            .stream
            .as_ref()
            .is_some_and(|stream| stream.microphone_granted),
        "a granted microphone must be reported as negotiated"
    );
    assert!(
        !session.microphone,
        "negotiated is not unmuted: the session starts with its microphone off"
    );

    // And it can be unmuted and muted without renegotiating.
    let microphone = |player: &Player| {
        player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .microphone
    };
    for (enabled, at) in [(true, 2_000), (false, 3_000)] {
        player.dispatch(PlayerAction::SetMicrophone {
            enabled,
            device_id: None,
        });
        player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: at,
            now_unix_ms: at as i64,
        });
        assert_eq!(microphone(&player), enabled);
    }
    assert!(player.check_invariants().is_empty());
}
