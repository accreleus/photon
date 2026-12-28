//! Characterisation tests pinning `AppModel`'s session presentation behaviour before #84 part 2
//! moves `session_life.rs` and `loading.rs` into `quasar-client-core`.
//!
//! Every test drives `AppModel` only through its public/model API (no private `loading`/`life`/
//! `live` field access), so the suite stays unchanged while the backing state machines move.

use super::*;
use crate::elements;
use crate::model::lifecycle::{CardKind, State, REJOIN_GRACE_MS};
use crate::model::loader::{
    Loader, LoaderView, StallKind, StepState, ToastAction, ToastVariant, ELAPSED_SHOWN_MS,
};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind, RecordLaunch, ServerSessionState,
    SessionRecord, StreamDescription,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;

fn app_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn session_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn all_signals() -> LaunchProgress {
    LaunchProgress {
        signaling_open: true,
        peer_connected: true,
        first_frame: true,
        input_open: true,
        host_assigned: true,
        server_running: true,
        app_presented: true,
        ..LaunchProgress::default()
    }
}

fn loading_state(app: u128, phase: PlaybackPhase, progress: LaunchProgress) -> PlayerState {
    let mut state = home_state(&NAMES);
    let mut session = playing().session.expect("a session");
    session.app_id = app_id(app);
    session.id = Some(session_id(SESSION));
    session.phase = phase;
    session.server_state = Some(ServerSessionState::Running);
    session.progress = progress;
    state.session = Some(session);
    state
}

fn live_record(id: u128, app: u128, started_at_unix_ms: Option<i64>) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: session_id(id),
        app_id: app_id(app),
        state: ServerSessionState::Running,
        state_detail: None,
        stream: StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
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
        started_at_unix_ms,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: RecordLaunch::default(),
    }
}

fn problem(kind: ProblemKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        retryable: !matches!(kind, ProblemKind::TakenOver),
        kind,
        message: message.into(),
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    }
}

fn loader_on(rig: &Rig) -> Option<LoaderView> {
    match rig.model.screen() {
        Screen::Session(session) => session.loader,
        _ => None,
    }
}

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

fn copy_label(rig: &Rig) -> Option<&'static str> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.copy_label()),
        _ => None,
    }
}

fn launch_actions(runtime: &ScriptedRuntime) -> Vec<String> {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter(|action| action.starts_with("Launch"))
        .cloned()
        .collect()
}

/// Like [`playing_home_rig`], starting the model's clock at `start_unix_ms` so tests can choose
/// an initial loader seed with low bits set.
fn playing_home_rig_at(
    store: &Store,
    state: PlayerState,
    start_unix_ms: i64,
) -> (Rig, Rc<ScriptedRuntime>) {
    let log: Log = Rc::default();
    let host = Rc::new(QueuedHost::default());
    let runtimes = Rc::new(ScriptedRuntimes {
        log: Rc::clone(&log),
        made: RefCell::default(),
        attempt: RefCell::new(Attempt::SignedIn),
        lie: RefCell::new(None),
        engine: Cell::new(true),
    });
    let reviewer = Arc::new(TableReviewer::default().offering(A, 1));
    let input = Rc::new(FakeInput {
        log: Rc::clone(&log),
        attached: RefCell::default(),
        interval: Cell::new(None),
        polls: Cell::new(0),
        ui_pads: RefCell::new(None),
        home_couch: Cell::new(true),
        captured: Cell::new(false),
        hint_recall: Cell::new(false),
        physical: Cell::new(0),
        engages: Cell::new(0),
        hud_request: Cell::new(false),
    });
    let video = Rc::new(FakeVideo {
        log: Rc::clone(&log),
        visible: Cell::new(true),
        size: Cell::new(None),
        busy: Cell::new(false),
        layers: Cell::new(1),
        tick: RefCell::new(None),
    });
    let device = Rc::new(FakeDevice {
        decoders: Cell::new(Decoders::VideoToolbox),
        form: Cell::new(Form::Phone),
        pyrowave: Cell::new(crate::device::PyroWaveDecoder::NotYet),
    });
    let clock = Arc::new(SteppedClock(AtomicI64::new(start_unix_ms)));
    let audio = crate::model::audio::FakeAudio::default();
    let model = AppModel::new(
        Platform {
            host: Rc::clone(&host) as Rc<dyn Host>,
            clock: Arc::clone(&clock) as Arc<dyn Clock>,
            runtimes: Rc::clone(&runtimes) as Rc<dyn RuntimeFactory>,
            reviewer: Arc::clone(&reviewer) as Arc<dyn super::super::Reviewer>,
            video: Rc::clone(&video) as Rc<dyn VideoSurface>,
            input: Rc::clone(&input) as Rc<dyn GameInput>,
            device: Rc::clone(&device) as Rc<dyn Device>,
            lifecycle: TEST_LIFECYCLE,
            dev_login: false,
            artwork: None,
            audio: Arc::new(audio.clone()),
            present: Default::default(),
        },
        Ok(store.open()),
    );
    let mut rig = Rig {
        model,
        host,
        runtimes,
        reviewer,
        input,
        video,
        device,
        log,
        clock,
        audio,
    };
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    runtime.publish(state);
    rig.model.tick();
    (rig, runtime)
}

// --- 1. Failure card or toast shown before the next refresh -------------------------------------

/// A refusal published before the next refresh suppresses both the loader and the frame's problem
/// banner, and its actions (Details, Escape/Dismiss, Try again) act on the pending toast without
/// waiting for `tick()`, both when the launch was already observed by a prior refresh and when the
/// press has not been refreshed yet.
#[test]
fn refusal_toast_before_tick_suppresses_banner_and_handles_actions_before_and_after_refresh() {
    let assert_no_host_toast = |panel: &crate::screens::ToastPanel| {
        assert_eq!(panel.toast.variant, ToastVariant::Danger);
        assert_eq!(panel.toast.title, "Launch failed");
        assert!(panel.toast.body.contains("No host is available"));
        assert_eq!(panel.toast.action, Some(ToastAction::TryAgain));
        assert_eq!(panel.toast.detail.as_deref(), Some("no host available"));
    };

    // Subcase A: press already observed by a refresh, then refused before the next tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());

    let mut refused = loading_state(2, PlaybackPhase::Rejected, LaunchProgress::default());
    refused.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
        ..problem(ProblemKind::NoHost, "no host available")
    });
    runtime.publish(refused.clone());

    // Before `tick()`: the pending refusal suppresses the loader on screen, so the frame shows the
    // toast and its banner does not repeat the problem. (`loader_up()` stays true until an action
    // holds the toast or `tick()` clears the followed launch.)
    assert!(rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with pending toast");
    };
    let panel = frame.toast.expect("pending toast shows before tick");
    assert_no_host_toast(&panel);
    assert_eq!(
        frame.problem, None,
        "frame banner must not duplicate a problem already shown as a pending toast"
    );

    // Details toggle holds the pending toast (clearing the loader) and Back/Escape dismisses it
    // before any tick.
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(!rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame");
    };
    assert!(frame.toast.expect("held by details toggle").details_open);
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    assert!(rig.model.go_back(), "Back dismisses the pending toast");
    assert_eq!(count_dispatched(&runtime, "DismissProblem"), dismissed + 1);
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame");
    };
    assert!(frame.toast.is_none());

    // Subcase B: press not yet refreshed (no tick yet), refused immediately, then Try again before
    // tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let initial_launches = launch_actions(&runtime);
    assert_eq!(initial_launches.len(), 1);
    assert!(
        initial_launches[0].contains(&format!("app_id: {}", app_id(2))),
        "initial launch should target app 2: {}",
        initial_launches[0]
    );
    runtime.publish(refused);

    assert!(!rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with pending toast");
    };
    let panel = frame.toast.expect("pending toast shows before tick");
    assert_no_host_toast(&panel);
    assert_eq!(frame.problem, None);

    rig.model.activate(elements::TOAST_ACTION).unwrap();
    let after_retry = launch_actions(&runtime);
    assert_eq!(
        after_retry.len(),
        initial_launches.len() + 1,
        "Try again acts on the pending toast before tick"
    );
    assert_eq!(
        after_retry.last(),
        initial_launches.first(),
        "Try again dispatches a launch of app 2 with the same choice"
    );
    assert!(rig.model.loader_up());
}

/// A launch press that fails, or a Continue playing press that is refused, before any refresh has
/// run shows its failure card immediately: `loader_up()` drops, `life()` names the card state, and
/// Details / Copy / Retry act on it before `tick()`.
#[test]
fn failure_card_before_tick_from_unrefreshed_launch_and_resume() {
    // Subcase A: launch press fails before tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "stream died immediately"));
    runtime.publish(failed);

    assert!(!rig.model.loader_up());
    assert!(rig.model.failure_held());
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    let life = rig.model.life();
    assert_eq!(life.state, State::Failed);
    assert_eq!(life.app_id, Some(app_id(2)));
    assert_eq!(life.focus.as_deref(), Some(elements::LOADER_FAILURE_RETRY));

    assert!(rig.model.failure_toggle_details());
    assert!(rig.model.copy_failure_details());
    assert!(rig
        .model
        .take_clipboard()
        .is_some_and(|text| text.contains("Orbital Garden")));
    rig.clock.advance(Duration::from_millis(400));
    let before = launches(&runtime);
    rig.model.failure_retry().unwrap();
    assert_eq!(launches(&runtime), before + 1);
    assert!(!rig.model.failure_held());

    // Subcase B: Continue playing refused before tick shows RejoinExpired.
    let store = Store::new();
    let mut home = home_state(&NAMES);
    home.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, runtime) = playing_home_rig(&store, home);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available to resume",
    ));
    runtime.publish(gone);

    assert!(!rig.model.loader_up());
    assert!(rig.model.failure_held());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));
}

// --- 2. Loader seed and start-time parity across the first refresh ------------------------------

/// Drawing the loader before `tick()` stamps the launch's start time, and the subsequent refresh
/// carries that exact start time forward so elapsed time and step timings measure from the first
/// drawn frame rather than resetting at `tick()`. Without an earlier draw, `tick()` starts the
/// clock at `tick()`'s own timestamp.
#[test]
fn loader_start_time_carries_from_first_press_draw_across_first_tick() {
    // Drawn at t0, refreshed at t0 + 2_000 ms: start stays t0.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let at_press = loader_on(&rig).expect("first press draw stamps start time");
    assert_eq!(at_press.elapsed_ms, 0);
    assert_eq!(at_press.elapsed, None);

    rig.clock.advance(Duration::from_millis(2_000));
    let before_tick = loader_on(&rig).expect("still pending before tick");
    assert_eq!(before_tick.elapsed_ms, 2_000);

    rig.model.tick();
    let after_tick = loader_on(&rig).expect("followed at the same timestamp");
    assert_eq!(
        before_tick, after_tick,
        "first refresh must preserve the press loader's exact view and start time"
    );

    rig.clock
        .advance(Duration::from_millis(ELAPSED_SHOWN_MS - 2_000));
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Signaling,
        LaunchProgress {
            signaling_open: true,
            host_assigned: true,
            server_running: true,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    let at_five_s = loader_on(&rig).expect("loader still up at step 1");
    assert_eq!(at_five_s.elapsed_ms, ELAPSED_SHOWN_MS);
    assert_eq!(at_five_s.elapsed.as_deref(), Some("0:05"));
    let (_, steps) = rig.model.loader_steps().expect("step times");
    assert_eq!(
        steps[0],
        Some(ELAPSED_SHOWN_MS),
        "step times run from the first press draw, not from the first refresh"
    );

    // Contrast: if no frame was drawn before `tick()`, the first refresh starts the clock at its own `now`.
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.clock.advance(Duration::from_millis(2_000));
    rig.model.tick();
    let drawn_after_tick = loader_on(&rig).expect("loader followed without prior draw");
    assert_eq!(
        drawn_after_tick.elapsed_ms, 0,
        "without a prior press draw, start is the first refresh's timestamp"
    );
}

/// The loader seed follows `base_seed ^ launch_no` (starting at 1), keeps advancing across
/// consecutive launches, as read after the first refresh. Before that refresh a press shows a
/// session still launching, whose steps carry no seeded phrase, so the seed a press draws with is
/// not visible and not pinned here; the views' equality pins only their start time. Uses a clock
/// base with low bits set so XOR and addition diverge after `| 1`.
#[test]
fn loader_seed_parity_follows_xor_sequence_across_launches() {
    // Low bits set (`...0b111`): for launches 1..=5, `(base ^ n) | 1` takes three distinct values
    // (`...7`, `...5`, `...3`) and differs from `(base + n) | 1` on every launch.
    let start_unix_ms = FixedClock.unix_ms() + 7;
    let base_seed = u64::try_from(start_unix_ms).unwrap_or(0);
    let booting = |launch: u64| {
        loading_state(
            2,
            PlaybackPhase::WaitingForFirstFrame,
            LaunchProgress {
                signaling_open: true,
                peer_connected: true,
                first_frame: true,
                host_assigned: true,
                server_running: true,
                app_booting: true,
                app_presented: false,
                launch,
                ..LaunchProgress::default()
            },
        )
    };
    let phrase_for = |seed: u64, state: &PlayerState| {
        let session = state.session.as_ref().expect("booting session");
        Loader::new(0, seed)
            .observe(session, "Orbital Garden", 0)
            .line
    };

    // Sanity check: the chosen clock base actually separates XOR from addition and exercises
    // multiple distinct phrases across launches 1..=5.
    let probe = booting(1);
    let xor_phrases: Vec<String> = (1_u64..=5)
        .map(|n| phrase_for(base_seed ^ n, &probe))
        .collect();
    let add_phrases: Vec<String> = (1_u64..=5)
        .map(|n| phrase_for(base_seed.wrapping_add(n), &probe))
        .collect();
    assert_ne!(
        xor_phrases, add_phrases,
        "clock base must distinguish XOR from addition after Loader::new's `| 1`"
    );
    let distinct_xor: std::collections::HashSet<&str> =
        xor_phrases.iter().map(String::as_str).collect();
    assert!(
        distinct_xor.len() >= 3,
        "launches 1..=5 should span distinct phrases after `| 1`, got {xor_phrases:?}"
    );

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig_at(&store, home_state(&NAMES), start_unix_ms);
    for launch_no in 1_u64..=5 {
        rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        let before = loader_on(&rig).expect("pre-tick loader");
        rig.clock.advance(Duration::from_millis(250));
        let before_tick = loader_on(&rig).expect("pre-tick loader after advance");
        assert_eq!(before_tick.elapsed_ms, 250);
        rig.model.tick();
        let after_tick = loader_on(&rig).expect("post-tick loader");
        assert_eq!(
            before_tick, after_tick,
            "launch {launch_no}: pre-tick and post-tick loader views must match"
        );
        assert_eq!(before.elapsed_ms, 0);

        let state = booting(launch_no);
        runtime.publish(state.clone());
        rig.model.tick();
        let view = loader_on(&rig).expect("booting loader");
        assert_eq!(
            view.line,
            phrase_for(base_seed ^ launch_no, &state),
            "launch {launch_no}: getting-ready phrase must come from base_seed ^ {launch_no}"
        );

        assert!(rig.model.cancel_launch());
        runtime.publish(loading_state(
            2,
            PlaybackPhase::Stopped,
            LaunchProgress {
                launch: launch_no,
                ..LaunchProgress::default()
            },
        ));
        rig.model.tick();
    }
}

/// A booting session found running without any Play press still seeds its loader from
/// `base_seed ^ 1` (not addition), using the same low-bits-set clock base.
#[test]
fn unpressed_running_session_loader_seed_follows_xor() {
    let start_unix_ms = FixedClock.unix_ms() + 7;
    let base_seed = u64::try_from(start_unix_ms).unwrap_or(0);
    let booting = loading_state(
        2,
        PlaybackPhase::WaitingForFirstFrame,
        LaunchProgress {
            signaling_open: true,
            peer_connected: true,
            first_frame: true,
            host_assigned: true,
            server_running: true,
            app_booting: true,
            app_presented: false,
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    let phrase_for = |seed: u64| {
        let session = booting.session.as_ref().expect("booting session");
        Loader::new(0, seed)
            .observe(session, "Orbital Garden", 0)
            .line
    };
    let xor_phrase = phrase_for(base_seed ^ 1);
    let add_phrase = phrase_for(base_seed.wrapping_add(1));
    assert_ne!(
        xor_phrase, add_phrase,
        "clock base must distinguish base_seed ^ 1 from base_seed + 1 after Loader::new's `| 1`"
    );

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig_at(&store, home_state(&NAMES), start_unix_ms);
    runtime.publish(booting);
    rig.model.tick();
    assert_eq!(launches(&runtime), 0, "no Play press was dispatched");
    let view = loader_on(&rig).expect("booting session found running shows loader");
    assert_eq!(
        view.line, xor_phrase,
        "unpressed running session must seed its getting-ready phrase from base_seed ^ 1"
    );
}

// --- 3. Keep waiting's rail reset ---------------------------------------------------------------

/// Pressing Keep waiting on a stalled loader immediately clears the stall, closes Details, flips
/// `StepState::Stalled` back to `StepState::Active` (leaving `Done` and `Pending` steps intact),
/// focuses Cancel before any `tick()`, and re-arms one full budget before stalling again.
#[test]
fn keep_waiting_resets_stalled_rail_immediately_focuses_cancel_and_rearms_budget() {
    const TRANSPORT_STALL_BUDGET_MS: u64 = 12_000;

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Signaling,
        LaunchProgress {
            signaling_open: true,
            host_assigned: true,
            server_running: true,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();

    assert!(!rig.model.loader_keep_waiting(), "no-op while not stalled");
    assert!(!rig.model.loader_toggle_details());

    rig.clock
        .advance(Duration::from_millis(TRANSPORT_STALL_BUDGET_MS - 1));
    rig.model.tick();
    assert_eq!(
        loader_on(&rig).expect("loader before 12_000 ms").stall,
        None,
        "must not stall before 12_000 ms"
    );
    rig.clock.advance(Duration::from_millis(1));
    rig.model.tick();
    let stalled = loader_on(&rig).expect("stalled loader");
    assert_eq!(
        stalled.stall.as_ref().map(|s| s.kind),
        Some(StallKind::Transport)
    );
    assert!(stalled.can_keep_waiting);
    assert_eq!(
        stalled.rail,
        [
            StepState::Done,
            StepState::Stalled,
            StepState::Pending,
            StepState::Pending,
        ]
    );

    rig.model.activate(elements::LOADER_DETAILS).unwrap();
    assert!(loader_on(&rig).expect("stalled").details_open);
    let _ = rig.model.take_focus();

    // Activate Keep waiting: effects apply immediately before any tick.
    rig.model.activate(elements::LOADER_KEEP_WAITING).unwrap();
    let reset = loader_on(&rig).expect("loader after Keep waiting");
    assert_eq!(reset.stall, None);
    assert!(!reset.can_keep_waiting);
    assert!(!reset.details_open);
    assert_eq!(
        reset.rail,
        [
            StepState::Done,
            StepState::Active,
            StepState::Pending,
            StepState::Pending,
        ],
        "only Stalled resets to Active; Done and Pending stay unchanged"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::LOADER_CANCEL.into()))
    );
    assert!(
        !rig.model.loader_keep_waiting(),
        "cannot keep waiting again until another stall"
    );

    // One full 12_000 ms budget before stalling again.
    rig.model.tick();
    assert_eq!(loader_on(&rig).expect("loader").stall, None);
    rig.clock
        .advance(Duration::from_millis(TRANSPORT_STALL_BUDGET_MS - 1));
    rig.model.tick();
    assert_eq!(loader_on(&rig).expect("loader").stall, None);
    rig.clock.advance(Duration::from_millis(1));
    rig.model.tick();
    let re_stalled = loader_on(&rig).expect("stalled again after renewed budget");
    assert!(re_stalled.stall.is_some());
    assert!(re_stalled.can_keep_waiting);
    assert_eq!(re_stalled.rail[1], StepState::Stalled);
}

// --- 4. Cancel of a queued press ----------------------------------------------------------------

/// Cancelling a Play pressed while an earlier cancelled session is still winding down drops the
/// queued press without sending an extra Stop/Detach/cancel to the runtime, returns to the origin
/// with focus on Play, and never dispatches the dropped press when the earlier session finishes.
#[test]
fn cancel_of_queued_press_drops_it_without_extra_stop_and_never_launches_later() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Game(app_id(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();

    assert!(rig.model.cancel_launch());
    let stops_after_first = count_dispatched(&runtime, "Stop");
    let detaches_after_first = count_dispatched(&runtime, "Detach");
    let cancels_after_first = runtime.launch_cancels.get();
    let launches_before = launches(&runtime);

    // Press Play while launch 1 is still winding down: queued behind it under the loader.
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(launches(&runtime), launches_before, "queued, not sent");
    assert!(rig.model.loader_up(), "loader shows the queued press");

    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_CANCEL).unwrap();
    assert!(!rig.model.loader_up());
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    assert_eq!(
        count_dispatched(&runtime, "Stop"),
        stops_after_first,
        "cancelling a queued press must not send another Stop"
    );
    assert_eq!(
        count_dispatched(&runtime, "Detach"),
        detaches_after_first,
        "cancelling a queued press must not send Detach"
    );
    assert_eq!(
        runtime.launch_cancels.get(),
        cancels_after_first,
        "cancelling a queued press must not call runtime.cancel_launch"
    );

    // Earlier session finishes: the dropped queued press must NOT launch now.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before,
        "the cancelled queued press must not fire after wind-down"
    );
    assert!(!rig.model.loader_up());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

// --- 5. Suspended session within and past the grace period --------------------------------------

/// Edge cases around suspended sessions: `kept_session()` reports the live playing session (and
/// `None` after detach); returning past the grace does not wait for detach to be published before
/// showing `RejoinExpired`; and a reload whose saved timestamp is past the grace shows
/// `RejoinExpired` once signed in rather than dispatching `RejoinTo`.
#[test]
fn suspended_session_past_grace_before_detach_and_reload_past_grace() {
    // Subcase A: kept_session() + returning past grace while session is still published on screen.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals()),
    );
    assert_eq!(
        rig.model.kept_session(),
        Some((session_id(SESSION), app_id(3)))
    );

    let _ = rig.model.entered_background();
    // Do NOT publish the detach yet: session is still on screen.
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    assert!(rig.model.tick(), "past grace shows the card immediately");
    assert_eq!(count_dispatched(&runtime, "RejoinTo"), 0);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));

    // Once detached, kept_session() is None.
    runtime.publish(home_state(&NAMES));
    assert_eq!(rig.model.kept_session(), None);

    // Subcase B: reload past grace shows RejoinExpired on sign-in without RejoinTo.
    let store = Store::new();
    let mut signing_in = home_state(&NAMES);
    signing_in.authentication = AuthenticationState::SigningIn;
    let (mut rig, runtime) = playing_home_rig(&store, signing_in);
    let left_past_grace = rig.clock.unix_ms() - (REJOIN_GRACE_MS as i64 + 1);
    rig.model
        .resume_after_reload(session_id(SESSION), app_id(3), left_past_grace);
    rig.model.tick();
    assert_eq!(card_kind(&rig), None, "waits for sign-in");

    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "RejoinTo"), 0);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));
}

// --- 6. Fresh-list unmark and the 16-item ended ring --------------------------------------------

/// A fresh `resumable_sessions` list unmarks only the sessions it still lists, an identical
/// re-published list never unmarks, and a still-published `Stopped` session is marked only once
/// so subsequent refreshes do not re-mark it after a fresh list overrides the mark.
#[test]
fn fresh_list_unmark_survives_next_tick_and_only_unmarks_listed_sessions() {
    let store = Store::new();
    let s1 = 0x1001_u128;
    let s2 = 0x1002_u128;
    let both = vec![
        live_record(s1, 1, Some(2_000)),
        live_record(s2, 2, Some(1_000)),
    ];

    let mut initial = home_state(&NAMES);
    initial.resumable_sessions = both.clone();
    let (mut rig, runtime) = playing_home_rig(&store, initial);
    assert_eq!(rig.model.life().session_id, Some(session_id(s1)));

    // Confirm s1 stopped, then s2 stopped, keeping the stale list unchanged.
    for (sid, app) in [(s1, 1), (s2, 2)] {
        let mut stopped = loading_state(app, PlaybackPhase::Stopped, all_signals());
        stopped.session.as_mut().unwrap().id = Some(session_id(sid));
        stopped.resumable_sessions = both.clone();
        runtime.publish(stopped);
        rig.model.tick();
    }
    assert_eq!(rig.model.life().state, State::Idle);

    // Re-publishing the identical list does not unmark either session.
    let mut still_stale = loading_state(2, PlaybackPhase::Stopped, all_signals());
    still_stale.session.as_mut().unwrap().id = Some(session_id(s2));
    still_stale.resumable_sessions = both;
    runtime.publish(still_stale);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Idle);

    // Keep s2 published as Stopped, and publish a fresh list that differs from the one marked at
    // the stop (changed `state_detail` and omitting s1) and still lists s2: s2 is unmarked while
    // s1 stays marked.
    let mut fresh_s2 = live_record(s2, 2, Some(1_000));
    fresh_s2.state_detail = Some("app presented".into());
    let mut fresh = loading_state(2, PlaybackPhase::Stopped, all_signals());
    fresh.session.as_mut().unwrap().id = Some(session_id(s2));
    fresh.resumable_sessions = vec![fresh_s2];
    runtime.publish(fresh);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(rig.model.life().session_id, Some(session_id(s2)));

    // A second refresh with s2 still published as Stopped must not re-mark s2.
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(rig.model.life().session_id, Some(session_id(s2)));

    // s1 was absent from the fresh list, so it remains marked ended.
    let mut with_s1_again = home_state(&NAMES);
    with_s1_again.resumable_sessions = vec![live_record(s1, 1, Some(2_000))];
    runtime.publish(with_s1_again);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Idle);
}

/// The model remembers at most 16 ended sessions (FIFO): stopping 16 distinct sessions keeps the
/// oldest suppressed, and stopping the 17th evicts the oldest so a stale list offers it again.
#[test]
fn ended_ring_holds_sixteen_sessions_and_evicts_oldest_on_seventeenth() {
    let store = Store::new();
    // 17 sessions of app 1: s1 is newest (100_000), s2..=s16 are 2_000..=16_000, s17 is oldest (1_000).
    let ids: Vec<u128> = (1_u128..=17).map(|n| 0xee00 + n).collect();
    let all_seventeen: Vec<SessionRecord> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let started = match i {
                0 => 100_000,
                16 => 1_000,
                n => (n as i64 + 1) * 1_000,
            };
            live_record(id, 1, Some(started))
        })
        .collect();

    let mut initial = home_state(&NAMES);
    initial.resumable_sessions = all_seventeen.clone();
    let (mut rig, runtime) = playing_home_rig(&store, initial);
    assert_eq!(rig.model.life().session_id, Some(session_id(ids[0])));

    // Stop sessions 1..=16 while the stale list stays identical: all 16 fit in the ring, so only
    // s17 remains offered (s1 is still suppressed).
    for &id in &ids[..16] {
        let mut stopped = loading_state(1, PlaybackPhase::Stopped, all_signals());
        stopped.session.as_mut().unwrap().id = Some(session_id(id));
        stopped.resumable_sessions = all_seventeen.clone();
        runtime.publish(stopped);
        rig.model.tick();
    }
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[16])),
        "all 16 ended sessions are still remembered, leaving only the 17th"
    );

    // Stop the 17th session: the ring evicts the oldest (s1), so s1 is offered again while
    // s2..=s17 stay suppressed.
    let mut stopped_17 = loading_state(1, PlaybackPhase::Stopped, all_signals());
    stopped_17.session.as_mut().unwrap().id = Some(session_id(ids[16]));
    stopped_17.resumable_sessions = all_seventeen.clone();
    runtime.publish(stopped_17);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[0])),
        "the 17th stop evicts the 1st from the 16-item ring"
    );

    // Stopping s1 again pushes s1 back in and evicts s2.
    let mut stopped_1_again = loading_state(1, PlaybackPhase::Stopped, all_signals());
    stopped_1_again.session.as_mut().unwrap().id = Some(session_id(ids[0]));
    stopped_1_again.resumable_sessions = all_seventeen;
    runtime.publish(stopped_1_again);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[1])),
        "re-ending s1 evicts s2"
    );
}

// --- 7. Copied expiry and card arming -----------------------------------------------------------

/// Copy details shows "Copied" up to 1_999 ms without redrawing, and reverts to
/// "Copy details" at exact 2_000 ms while asking for a redraw.
#[test]
fn copied_label_boundary_and_redraw_at_exact_copied_ms() {
    const COPIED_WINDOW_MS: u64 = 2_000;

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    for _ in 0..8 {
        if !rig.model.tick() {
            break;
        }
    }
    assert!(!rig.model.tick(), "model did not settle after failure");

    rig.model
        .activate(elements::LOADER_FAILURE_DETAILS)
        .unwrap();
    rig.model.activate(elements::LOADER_FAILURE_COPY).unwrap();
    assert!(rig.model.take_clipboard().is_some());
    assert_eq!(copy_label(&rig), Some("Copied"));

    rig.clock
        .advance(Duration::from_millis(COPIED_WINDOW_MS - 1));
    assert!(!rig.model.tick(), "no redraw before 2_000 ms");
    assert_eq!(copy_label(&rig), Some("Copied"));

    rig.clock.advance(Duration::from_millis(1));
    assert!(rig.model.tick(), "exact 2_000 ms asks for a redraw");
    assert_eq!(copy_label(&rig), Some("Copy details"));
    assert!(!rig.model.tick(), "no further redraw once reverted");
}

/// Card arming blocks primary/exit actions for 400 ms on both a rejoin-expired card after
/// background grace expiry and a pending failure card held on activation before `tick()`, while
/// allowing Details and Copy immediately.
#[test]
fn card_arming_blocks_actions_until_arm_ms_while_allowing_details_and_copy() {
    const CARD_ARM_WINDOW_MS: u64 = 400;

    // Subcase A: rejoin-expired card from a suspended session past grace.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals()),
    );
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));

    // Before 400 ms: primary/exit refuse, but Details and Copy succeed immediately.
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    rig.model
        .activate(elements::LOADER_FAILURE_DETAILS)
        .unwrap();
    rig.model.activate(elements::LOADER_FAILURE_COPY).unwrap();
    assert!(rig.model.take_clipboard().is_some());

    rig.clock
        .advance(Duration::from_millis(CARD_ARM_WINDOW_MS - 1));
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    rig.clock.advance(Duration::from_millis(1));
    let before = launches(&runtime);
    rig.model.activate(elements::LOADER_FAILURE_RETRY).unwrap();
    assert_eq!(launches(&runtime), before + 1);

    // Subcase B: a pending (un-held) card activated before `tick()` is held and armed from then.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    // Drawing the pending card before `tick()` shows it without holding or arming it yet.
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    rig.clock.advance(Duration::from_millis(500));
    // No tick yet: activate holds the pending card and arms it from this timestamp.
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    assert!(rig.model.failure_held());
    rig.clock
        .advance(Duration::from_millis(CARD_ARM_WINDOW_MS - 1));
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    rig.clock.advance(Duration::from_millis(1));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert!(!rig.model.failure_held());
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
}

// --- 8. Automation JSON shape of `LifeView` -----------------------------------------------------

/// Snapshot of `LifeView`'s automation JSON schema across every lifecycle state: top-level keys,
/// `state` snake_case names, optional fields, and nested `EndSummary` keys.
#[cfg(feature = "automation")]
#[test]
fn life_view_automation_json_shape_snapshot() {
    use quasar_client_core::player::ServerFailure;
    use serde_json::{json, Value};

    const LIFE_KEYS: [&str; 6] = [
        "app_id",
        "focus",
        "rejoin_left_ms",
        "session_id",
        "state",
        "summary",
    ];
    const SUMMARY_KEYS: [&str; 12] = [
        "app_id",
        "app_name",
        "end_reason",
        "fps_p50",
        "fps_p95",
        "latency_p50_ms",
        "latency_p95_ms",
        "play_ms",
        "presented_decoded_ratio",
        "presented_fps_p50",
        "presented_fps_p95",
        "recommendation",
    ];

    let sorted_keys = |value: &Value| -> Vec<String> {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("JSON object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    let snap = |rig: &Rig| -> Value {
        let value = serde_json::to_value(rig.model.life()).expect("LifeView serializes");
        assert_eq!(sorted_keys(&value), LIFE_KEYS);
        value
    };

    let app1 = app_id(1).to_string();
    let app3 = app_id(3).to_string();
    let sess = session_id(SESSION).to_string();

    // Idle
    let store = Store::new();
    let (rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert_eq!(
        snap(&rig),
        json!({
            "state": "idle",
            "focus": null,
            "session_id": null,
            "app_id": null,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // ContinuePlaying -> Launching
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, _runtime) = playing_home_rig(&store, state);
    assert_eq!(
        snap(&rig),
        json!({
            "state": "continue_playing",
            "focus": elements::HOME_HERO_LAUNCH,
            "session_id": sess,
            "app_id": app3,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "launching",
            "focus": elements::LOADER_CANCEL,
            "session_id": null,
            "app_id": null,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Playing -> Rejoining -> RejoinExpired
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "playing",
            "focus": elements::SESSION_VIDEO,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );
    let mut dropped = loading_state(1, PlaybackPhase::Reattaching, all_signals());
    dropped.session.as_mut().unwrap().background_media_active = true;
    runtime.publish(dropped);
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(4_500));
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "rejoining",
            "focus": elements::SESSION_VIDEO,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": REJOIN_GRACE_MS - 4_500,
            "summary": null,
        })
    );
    let mut expired = loading_state(1, PlaybackPhase::Failed, all_signals());
    expired.problem = Some(problem(ProblemKind::Media, "rejoin expired"));
    runtime.publish(expired);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "rejoin_expired",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // TakenOver
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals());
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "taken_over",
            "focus": elements::LOADER_FAILURE_TAKE_BACK,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // HostLost
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut lost = loading_state(1, PlaybackPhase::Failed, all_signals());
    let mut host_prob = problem(ProblemKind::HostLost, "host went away");
    host_prob.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".into()),
        ..ServerFailure::default()
    }));
    lost.problem = Some(host_prob);
    runtime.publish(lost);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "host_lost",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Failed
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut failed = loading_state(1, PlaybackPhase::Failed, all_signals());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "failed",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Ended (with nested EndSummary)
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(42));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(loading_state(1, PlaybackPhase::Stopped, all_signals()));
    rig.model.tick();
    let ended = snap(&rig);
    assert_eq!(sorted_keys(&ended["summary"]), SUMMARY_KEYS);
    assert_eq!(
        ended,
        json!({
            "state": "ended",
            "focus": elements::SUMMARY_DISMISS,
            "session_id": null,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": {
                "app_id": app1,
                "app_name": "Rally Forever",
                "play_ms": 42_000,
                "fps_p50": null,
                "fps_p95": null,
                "presented_fps_p50": null,
                "presented_fps_p95": null,
                "presented_decoded_ratio": null,
                "latency_p50_ms": null,
                "latency_p95_ms": null,
                "end_reason": "Ended by you",
                "recommendation": "This profile was sustained; use it again for the next session.",
            },
        })
    );
}

// --- 9. Live-session discovery cadence ----------------------------------------------------------

/// While Home or a game page is on screen and the window is key, `tick()` dispatches
/// `DiscoverSessions` once every 30 s, never before the full interval elapses, and never while
/// the window is not key, on other routes, or while no frame is showing.
#[test]
fn discover_sessions_cadence_and_gates_through_tick() {
    const DISCOVER_INTERVAL_MS: u64 = 30_000;

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let base = count_dispatched(&runtime, "DiscoverSessions");
    assert!(base >= 1, "initial sign-in/Home should have discovered");

    // No extra dispatch until the full 30_000 ms interval elapses.
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "DiscoverSessions"), base);
    rig.clock
        .advance(Duration::from_millis(DISCOVER_INTERVAL_MS - 1));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        base,
        "must not dispatch before 30_000 ms"
    );
    rig.clock.advance(Duration::from_millis(1));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        base + 1,
        "must dispatch once at exact 30_000 ms on Home"
    );
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        base + 1,
        "must not repeat immediately after dispatching"
    );

    // Same 30_000 ms cadence on a Game page.
    assert!(rig.model.navigate(Route::Game(app_id(2))));
    let on_game = count_dispatched(&runtime, "DiscoverSessions");
    rig.clock
        .advance(Duration::from_millis(DISCOVER_INTERVAL_MS - 1));
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "DiscoverSessions"), on_game);
    rig.clock.advance(Duration::from_millis(1));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        on_game + 1,
        "must dispatch once at exact 30_000 ms on Game"
    );

    // Window not key: no dispatch even after the full interval; dispatches once key again.
    rig.model.window_key_changed(false);
    let before_unkey = count_dispatched(&runtime, "DiscoverSessions");
    rig.clock
        .advance(Duration::from_millis(DISCOVER_INTERVAL_MS));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        before_unkey,
        "must not dispatch while window is not key"
    );
    rig.model.window_key_changed(true);
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        before_unkey + 1,
        "dispatches once window becomes key again after interval elapsed"
    );

    // Off Home/Game: no dispatch on Library, Search, or Account.
    for route in [Route::Library, Route::Search, Route::Account] {
        assert!(rig.model.navigate(route));
        let before_route = count_dispatched(&runtime, "DiscoverSessions");
        rig.clock
            .advance(Duration::from_millis(DISCOVER_INTERVAL_MS));
        rig.model.tick();
        assert_eq!(
            count_dispatched(&runtime, "DiscoverSessions"),
            before_route,
            "must not dispatch on {route:?}"
        );
    }

    // No frame showing (still on Home and window key, but a session covers the frame): no dispatch.
    assert!(rig.model.navigate(Route::Home));
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    let during_session = count_dispatched(&runtime, "DiscoverSessions");
    rig.clock
        .advance(Duration::from_millis(DISCOVER_INTERVAL_MS));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "DiscoverSessions"),
        during_session,
        "must not dispatch while no frame is showing"
    );
}
