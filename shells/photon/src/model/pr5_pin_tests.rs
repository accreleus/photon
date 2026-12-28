//! Characterisation pins from the #157 gate (seat B) before #84 PR 5 moves `Asked` (`Press`),
//! the queued-press bookkeeping (`queued`, `winding_down`), and `absorb` / `pending_loader` /
//! `send_queued` into `quasar_client_core::session_view::launch`.
//!
//! Drives `AppModel` only through its model API (no private `loading`/`life`/`live` field
//! access), uses the stepped clock, and keeps every loop bounded.
//!
//! Pins already covered exactly by existing tests:
//! - Item 1 (C25, microphone on -> `Launch { microphone: true }`):
//!   `move_followup_pin_tests::microphone_launch_sets_microphone_true_across_server_default_and_profile_choices`.
//! - Item 3 first half (cancelling a queued press):
//!   `session_presentation_pin_tests::cancel_of_queued_press_drops_it_without_extra_stop_and_never_launches_later`.
//! - Item 4 (the problem and session at the press not taken as launch answer):
//!   `launch_caller_pin_tests::problem_present_at_press_is_not_treated_as_launch_answer` and
//!   `launch_caller_pin_tests::stale_session_at_press_answers_on_refusal_and_ignores_stale_republish`.
//! - Item 5 `pending_loader` path across 5 launches:
//!   `session_presentation_pin_tests::loader_seed_parity_follows_xor_sequence_across_launches`.

use super::*;
use crate::elements;
use crate::model::lifecycle::CardKind;
use crate::model::loader::{Loader, LoaderView};
use crate::model::nav::Route;
use crate::screens::ToastPanel;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    HighlightItem, HighlightReason, HighlightsState, LaunchProgress, PlaybackPhase, PlayerProblem,
    ProblemKind, RecordLaunch, ServerSessionState, SessionEndReason, SessionRecord,
    StreamDescription,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;
const OTHER_SESSION: u128 = 0x6e66;

fn app_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn session_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn all_signals_launch(launch: u64) -> LaunchProgress {
    LaunchProgress {
        signaling_open: true,
        peer_connected: true,
        first_frame: true,
        input_open: true,
        host_assigned: true,
        server_running: true,
        app_presented: true,
        launch,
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
        retryable: !matches!(kind, ProblemKind::TakenOver | ProblemKind::Compatibility),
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

fn refusal_problem(refusal: LaunchOutcomeKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        launch_refusal: Some(refusal),
        ..problem(ProblemKind::NoHost, message)
    }
}

fn loader_on(rig: &Rig) -> Option<LoaderView> {
    match rig.model.screen() {
        Screen::Session(session) => session.loader,
        _ => None,
    }
}

fn toast_on(rig: &Rig) -> Option<ToastPanel> {
    match rig.model.screen() {
        Screen::Frame(frame) => frame.toast,
        _ => None,
    }
}

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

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

/// Pin 2 (N5): `resume_with` dismisses the end summary immediately at press time, so even when
/// core refuses the resume before `tick()` absorbs the press (and the refusal is dismissed or
/// left before `absorb_asked` ever runs), the old summary never reappears.
#[test]
fn resume_with_dismisses_summary_when_refused_before_press_is_absorbed() {
    let setup_with_summary_and_offer = |store: &Store| {
        let (mut rig, runtime) = playing_home_rig(
            store,
            loading_state(1, PlaybackPhase::Playing, all_signals_launch(1)),
        );
        rig.model.tick();
        rig.clock.advance(Duration::from_secs(30));

        // Game closes cleanly -> EndSummary is recorded on Home, while another live session
        // (OTHER_SESSION of app 3) is offered to Continue playing on Home's hero.
        let mut stopped = loading_state(1, PlaybackPhase::Stopped, all_signals_launch(1));
        stopped.session_end_reason = Some(SessionEndReason::GameExited);
        stopped.resumable_sessions = vec![live_record(OTHER_SESSION, 3, Some(1_000))];
        runtime.publish(stopped);
        rig.model.tick();
        assert!(
            rig.model.summary().is_some(),
            "end summary must be present before Continue playing"
        );
        (rig, runtime)
    };

    // Subcase A: resume refused with a toast before `tick()`, then dismissed before `tick()`.
    let store = Store::new();
    let (mut rig, runtime) = setup_with_summary_and_offer(&store);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(
        rig.model.summary(),
        None,
        "resume_with dismisses the summary at the press, before absorb"
    );

    let mut refused = home_state(&NAMES);
    refused.problem = Some(refusal_problem(
        LaunchOutcomeKind::NoHostAvailable,
        "host unavailable",
    ));
    runtime.publish(refused);
    assert!(toast_on(&rig).is_some(), "refusal toast shows before tick");
    assert_eq!(rig.model.summary(), None);

    // Dismissing the pending toast takes `asked` so `absorb_asked()` never runs.
    assert!(rig.model.dismiss_toast());
    assert_eq!(rig.model.summary(), None);
    rig.model.tick();
    assert_eq!(
        rig.model.summary(),
        None,
        "summary must remain dismissed after tick when resume was refused before absorb"
    );

    // Subcase B: resume refused with `InvalidAction` (`RejoinExpired` card) before `tick()`, then
    // Back to game before `tick()` (again taking `asked` before `absorb_asked` ever runs).
    let store = Store::new();
    let (mut rig, runtime) = setup_with_summary_and_offer(&store);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(rig.model.summary(), None);

    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available",
    ));
    runtime.publish(gone);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert_eq!(rig.model.summary(), None);

    assert!(rig.model.failure_back());
    assert_eq!(rig.model.summary(), None);
    rig.model.tick();
    assert_eq!(
        rig.model.summary(),
        None,
        "summary must remain dismissed after RejoinExpired back before absorb"
    );
}

/// Pin 3: a Play pressed while a cancelled launch is still winding down is queued (not dispatched
/// on intermediate ticks while the cancelled session is still non-terminal), and is sent only
/// after the cancelled launch finishes winding down — preserving the queued `LaunchChoice` and
/// origin. Cancelling a queued press keeps `winding_down` active so a subsequent press still
/// queues until wind-down completes.
///
/// This pins the observable result only: with the queued-send guard removed, `launch_with`
/// refuses the early send (the session is still on screen) and queues it again, so nothing extra
/// is dispatched. The guard itself is pinned in core by
/// `pending_launches_queue_wind_down_cancel_and_reset`.
#[test]
fn queued_play_behind_cancelled_launch_waits_for_wind_down() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Game(app_id(1)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Starting,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert!(rig.model.loader_up());

    // Cancel launch 1 while its loader is up: it enters wind-down.
    assert!(rig.model.cancel_launch());
    let launches_before = launches(&runtime);

    // Press Play for app 2 via a Profile choice while launch 1 is winding down: must queue.
    let queued_choice = crate::model::game::LaunchChoice::Profile {
        profile_id: "1080p60".into(),
        codec: Some(quasar_client_core::player::PlayerCodec::H265),
        risky: false,
    };
    assert!(
        (rig.model.runtime_actions().unwrap().launch_with)(app_id(2), queued_choice.clone()),
        "Play while winding down is accepted into the queue"
    );
    assert_eq!(
        launches(&runtime),
        launches_before,
        "queued Play must not dispatch immediately while winding down"
    );
    let view = loader_on(&rig).expect("loader shows queued app");
    assert_eq!(view.title, "Starting Orbital Garden");

    // Intermediate ticks while launch 1 is still non-terminal must NOT send the queued Play.
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before,
        "queued Play must stay queued while launch 1 is still Starting"
    );
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Stopping,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before,
        "queued Play must stay queued while launch 1 is still Stopping"
    );
    assert!(rig.model.loader_up());

    // Cancel the queued press, then queue a replacement press on app 3: `winding_down` must still
    // hold so the replacement also waits until launch 1 stops.
    assert!(rig.model.cancel_launch());
    assert!(!rig.model.loader_up());
    assert!(
        (rig.model.runtime_actions().unwrap().launch_with)(app_id(3), queued_choice),
        "replacement Play after cancelling queued press still queues while winding down"
    );
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before,
        "replacement queued Play must also wait for wind-down"
    );
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Night Train".to_owned())
    );

    // Launch 1 finishes winding down (`Stopped`): `tick()` clears `winding_down` and dispatches
    // the queued Play with its exact app and LaunchChoice.
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before + 1,
        "queued Play dispatches once the cancelled launch has wound down"
    );
    let dispatched = last_launch(&runtime);
    assert!(
        dispatched.starts_with("LaunchWithCodec {"),
        "queued Profile+codec choice preserved: {dispatched}"
    );
    assert!(
        dispatched.contains(&app_id(3).to_string()),
        "queued app_id preserved: {dispatched}"
    );
    assert!(
        dispatched.contains("1080p60"),
        "queued profile_id preserved: {dispatched}"
    );
    assert!(rig.model.loader_up());
}

/// Pin 5: when core publishes a session before `tick()` absorbs the press (`asked_loader`), the
/// first draw stamps `shown_ms`, `absorb_asked()` carries that exact start time and XOR seed
/// forward, and a second launch resets `shown_ms` and advances the XOR seed (`base_seed ^ 2`).
#[test]
fn asked_loader_preserves_start_time_and_seed_across_two_launches() {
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

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig_at(&store, home_state(&NAMES), start_unix_ms);

    for (launch_no, advance_ms) in [(1_u64, 750_u64), (2_u64, 1_250_u64)] {
        rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        // Publish Starting BEFORE `tick()` so `screen()` goes through `asked_loader`.
        runtime.publish(loading_state(
            2,
            PlaybackPhase::Starting,
            LaunchProgress {
                launch: launch_no,
                ..LaunchProgress::default()
            },
        ));
        let first_draw = loader_on(&rig).expect("asked_loader on first draw");
        assert_eq!(first_draw.elapsed_ms, 0, "launch {launch_no}: starts at 0");

        rig.clock.advance(Duration::from_millis(advance_ms));
        let before_tick = loader_on(&rig).expect("asked_loader after clock advance");
        assert_eq!(
            before_tick.elapsed_ms, advance_ms,
            "launch {launch_no}: elapsed runs from first asked_loader draw"
        );

        rig.model.tick();
        let after_tick = loader_on(&rig).expect("followed loader right after tick");
        assert_eq!(
            before_tick, after_tick,
            "launch {launch_no}: absorb carries asked_loader's exact start time and view"
        );

        let boot = booting(launch_no);
        runtime.publish(boot.clone());
        rig.model.tick();
        let boot_view = loader_on(&rig).expect("booting loader");
        assert_eq!(
            boot_view.line,
            phrase_for(base_seed ^ launch_no, &boot),
            "launch {launch_no}: XOR seed base_seed ^ {launch_no}"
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

/// Pin 6: re-entrancy when `ending_now` borrows `asked` while `hold_pending_*` takes it and then
/// dispatches a follow-up press — covered directly through `toast_action` (`TryAgain` and
/// `OpenSession`) and `failure_retry` / `failure_back` on an unabsorbed press (no `tick()` and no
/// prior `screen()` / toggle call). Neither may panic, and each must match today's outcome.
#[test]
fn reentrancy_toast_action_and_failure_retry_on_unabsorbed_press() {
    // Subcase A: `toast_action` (`TryAgain`) directly on an unabsorbed refused press.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let launches_before = launches(&runtime);

    let mut refused = loading_state(2, PlaybackPhase::Rejected, LaunchProgress::default());
    refused.problem = Some(refusal_problem(
        LaunchOutcomeKind::NoHostAvailable,
        "no host available",
    ));
    runtime.publish(refused);

    // No `tick()` and no prior `screen()`/`toast_toggle_details()`: `toast_action` itself runs
    // `hold_pending_toast` (`ending_now` borrow -> `asked.take()` borrow_mut) then `launch_with`
    // (another `asked` borrow_mut).
    rig.model
        .toast_action()
        .expect("toast_action TryAgain on unabsorbed press succeeds without panic");
    assert_eq!(
        launches(&runtime),
        launches_before + 1,
        "TryAgain dispatched a second launch"
    );
    assert!(rig.model.loader_up(), "retried launch is under the loader");
    assert_eq!(toast_on(&rig), None, "toast cleared after TryAgain");

    // Subcase B: `toast_action` (`OpenSession`) directly on an unabsorbed `home_in_use` press.
    let live_session = session_id(OTHER_SESSION);
    let mut home_with_live = home_state(&NAMES);
    home_with_live.highlights = HighlightsState::Ready {
        items: vec![HighlightItem {
            app_id: app_id(3),
            reason: HighlightReason::Live,
            session_id: Some(live_session),
            session_started_at_unix_ms: None,
            play_seconds: 0,
            last_played_at_unix_ms: None,
        }],
        loaded_at_unix_ms: 1,
    };
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_with_live.clone());
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(app_id(1)))
        .unwrap();

    let mut in_use = home_with_live;
    in_use.session = loading_state(1, PlaybackPhase::Rejected, LaunchProgress::default()).session;
    in_use.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::HomeInUse),
        session_id: Some(live_session),
        ..problem(ProblemKind::SessionInUse, "home directory in use")
    });
    runtime.publish(in_use);

    let dismissed = count_dispatched(&runtime, "DismissProblem");
    let _ = rig.model.take_focus();
    rig.model
        .toast_action()
        .expect("toast_action OpenSession on unabsorbed press succeeds without panic");
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed + 1,
        "DismissProblem sent for the pending toast"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.into()))
    );
    assert_eq!(
        toast_on(&rig),
        None,
        "asked was taken so the pending toast does not reappear"
    );

    // Subcase C: `failure_retry` directly on an unabsorbed failed press.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let launches_before = launches(&runtime);

    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "stream died immediately"));
    runtime.publish(failed);

    // No `tick()` and no prior `failure_toggle_details()`/`screen()`: `failure_retry` itself runs
    // `hold_pending_card` (`ending_now` borrow -> `asked.take()` borrow_mut) then `launch_with`
    // (another `asked` borrow_mut).
    rig.model
        .failure_retry()
        .expect("failure_retry on unabsorbed press succeeds without panic");
    assert_eq!(
        launches(&runtime),
        launches_before + 1,
        "failure_retry dispatched a second launch"
    );
    assert!(!rig.model.failure_held(), "card cleared after retry");
    assert!(rig.model.loader_up(), "retried launch is under the loader");

    // Subcase D: `failure_back` directly on an unabsorbed failed press (proves `asked` is taken).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();

    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "stream died immediately"));
    runtime.publish(failed);

    let dismissed = count_dispatched(&runtime, "DismissProblem");
    assert!(
        rig.model.failure_back(),
        "failure_back on unabsorbed press succeeds without panic"
    );
    assert_eq!(count_dispatched(&runtime, "DismissProblem"), dismissed + 1);
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
    assert!(
        !rig.model.failure_held(),
        "asked was taken so the pending failure card does not reappear"
    );
}
