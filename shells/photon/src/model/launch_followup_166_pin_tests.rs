//! Characterisation and regression pins for #166 (the #84 session_view move follow-ups):
//! 1. Queued-send wind-down guard through `AppModel` (presses counter + queued press origin).
//! 2. `represented` preserved after a refused failure card retry or taken-over take back.
//! 3. Every `CardKind` exits through core's single `Exit` mapping in `AppModel`.

use super::*;
use crate::elements;
use crate::model::lifecycle::{CardKind, CARD_ARM_MS};
use crate::model::nav::Route;
use quasar_client_core::player::{
    LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind, ServerSessionState,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;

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

fn frame_problem_on(rig: &Rig) -> Option<String> {
    match rig.model.screen() {
        Screen::Frame(frame) => frame.problem,
        _ => None,
    }
}

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

/// Hold a retryable failure card for Orbital Garden (app 2) on a fresh rig.
fn hold_failure_card(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = playing_home_rig(store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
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
    let mut failed = loading_state(
        2,
        PlaybackPhase::Failed,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    rig.model.tick();
    assert!(rig.model.failure_held(), "failure card is held");
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    (rig, runtime)
}

/// Pin 1 (#166): while a cancelled launch is winding down, `send_queued_launch` must not attempt
/// to send a queued Play on intermediate ticks (which would re-queue it through `launch_with` and
/// keep bumping `live.presses`). Once the cancelled launch finishes winding down, the queued Play
/// dispatches once and preserves its origin on cancel.
#[test]
fn queued_send_wind_down_does_not_requeue_or_bump_presses_before_stop() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Library));
    rig.model
        .activate(&elements::app_launch(app_id(1)))
        .unwrap();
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

    // Cancel launch 1 while its loader is up so it enters wind-down.
    assert!(rig.model.cancel_launch());
    assert_eq!(rig.model.route(), Route::Library);
    let launches_before = launches(&runtime);

    // Press Play on app 2's Library tile while launch 1 is winding down: queued with its origin.
    rig.model
        .activate(&elements::app_launch(app_id(2)))
        .unwrap();
    let presses_after_queue = rig.model.live.presses.get();
    assert_eq!(launches(&runtime), launches_before);

    // Intermediate ticks while launch 1 is still Starting or Stopping must not fire `launch_with`
    // (which would re-queue and increment `presses` on every tick).
    rig.model.tick();
    assert_eq!(
        rig.model.live.presses.get(),
        presses_after_queue,
        "queued launch must not be retried/re-queued on tick while Starting"
    );
    assert_eq!(launches(&runtime), launches_before);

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
        rig.model.live.presses.get(),
        presses_after_queue,
        "queued launch must not be retried/re-queued on tick while Stopping"
    );
    assert_eq!(launches(&runtime), launches_before);

    // Launch 1 finishes winding down: queued Play dispatches exactly once and bumps `presses` by 1.
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(launches(&runtime), launches_before + 1);
    assert_eq!(
        rig.model.live.presses.get(),
        presses_after_queue + 1,
        "queued launch dispatches once when wind-down finishes"
    );
    assert!(rig.model.loader_up());

    // Cancelling the dispatched launch returns to the queued press's origin (app 2's Library tile).
    let _ = rig.model.take_focus();
    assert!(rig.model.cancel_launch());
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::app_open(app_id(2))))
    );
}

/// Pin 2 (#166): a refused card retry (`failure_retry`) or refused take back (`take_back`) must
/// leave `represented` as it was before the attempt (and must not dispatch `DismissProblem` on a
/// refused take back), so leaving the restored card later still dismisses core's problem instead
/// of letting the already-shown problem reappear on the frame banner.
#[test]
fn represented_survives_refused_card_retry_and_take_back() {
    // Subcase A: `failure_retry` refused by the launch guard keeps `represented` intact.
    let store = Store::new();
    let (mut rig, runtime) = hold_failure_card(&store);
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));

    // Put another launch out so the launch guard refuses the retry.
    (rig.model.runtime_actions().unwrap().launch)(app_id(3));
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    let err = rig
        .model
        .failure_retry()
        .expect_err("retry refused while a launch is out");
    assert!(err.contains("a launch is already out"), "{err}");
    assert!(rig.model.failure_held(), "card restored after refusal");
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed,
        "refused retry does not dispatch DismissProblem"
    );

    // Leaving the restored card must still dismiss core's matching problem.
    assert!(rig.model.failure_back());
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed + 1,
        "leaving the restored failure card must still dispatch DismissProblem"
    );

    // Subcase B: `take_back` refused by the launch guard neither dispatches `DismissProblem` nor
    // drops `represented`.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();
    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals_launch(1));
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::TakenOver));
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));

    (rig.model.runtime_actions().unwrap().launch)(app_id(3));
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    let err = rig
        .model
        .take_back()
        .expect_err("take_back refused while a launch is out");
    assert!(err.contains("a launch is already out"), "{err}");
    assert!(
        rig.model.failure_held(),
        "taken-over card restored after refusal"
    );
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed,
        "refused take_back must not dispatch DismissProblem prematurely"
    );

    assert!(rig.model.failure_back());
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed + 1,
        "leaving the restored taken-over card must still dispatch DismissProblem"
    );

    // Subcase C: successful `failure_retry` clears `represented` without dispatching
    // `DismissProblem` (in core the new launch replaces the problem; on `ScriptedRuntime` the
    // unchanged `state.problem` is therefore no longer masked on the frame banner once the
    // retried launch is cancelled).
    let store = Store::new();
    let (mut rig, runtime) = hold_failure_card(&store);
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    rig.model.failure_retry().expect("retry succeeds");
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed,
        "successful failure_retry clears represented without dispatching DismissProblem"
    );
    assert!(rig.model.cancel_launch());
    assert_eq!(
        frame_problem_on(&rig).as_deref(),
        Some("the stream gave out"),
        "represented was cleared on success, so ScriptedRuntime's unchanged state.problem is no longer masked"
    );

    // Subcase D: successful `take_back` dispatches `DismissProblem` before `ReattachTo`.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();
    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals_launch(1));
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken);
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));

    let before_len = runtime.dispatched.borrow().len();
    rig.model.take_back().expect("take_back succeeds");
    let actions = runtime.dispatched.borrow();
    let tail = &actions[before_len..];
    let dismiss_pos = tail
        .iter()
        .position(|a| a == "DismissProblem")
        .expect("DismissProblem dispatched on successful take_back");
    let reattach_pos = tail
        .iter()
        .position(|a| a.starts_with("ReattachTo"))
        .expect("ReattachTo dispatched on successful take_back");
    assert!(
        dismiss_pos < reattach_pos,
        "DismissProblem must be dispatched before ReattachTo: {tail:?}"
    );
}

/// Pin 3 (#166): every `CardKind` exits through core's single `Exit` mapping in `AppModel`:
/// `Failure` and `RejoinExpired` return to the game page with Play focused; `TakenOver` leaves to
/// Home with Continue playing focused; `HostLost` returns to Library with its nav item focused.
#[test]
fn card_back_exits_every_card_kind_through_cores_single_mapping() {
    use crate::model::lifecycle::REJOIN_GRACE_MS;
    use quasar_client_core::player::ServerFailure;

    // 1. Failure -> Route::Game(app 2) + GAME_LAUNCH.
    let store = Store::new();
    let (mut rig, _runtime) = hold_failure_card(&store);
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );

    // 2. RejoinExpired -> Route::Game(app 2) + GAME_LAUNCH.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(2, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );

    // 3. TakenOver -> Route::Home + HOME_HERO_LAUNCH (starting from Library to prove navigation).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Library));
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    rig.model.tick();
    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals_launch(1));
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::TakenOver));
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.into()))
    );

    // 4. HostLost -> Route::Library + Library nav item.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();
    let mut lost = loading_state(1, PlaybackPhase::Failed, all_signals_launch(1));
    let mut host_lost = problem(ProblemKind::HostLost, "host went away");
    host_lost.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".into()),
        ..ServerFailure::default()
    }));
    lost.problem = Some(host_lost);
    runtime.publish(lost);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::HostLost));
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::nav_item(Route::Library.destination()).into()
        ))
    );
}
