//! Characterisation pins from the #156 gate (seat B) before #84 PR 4 moves the held card, shown
//! toast, refused toast and represented-problem lifecycle and actions into
//! `quasar_client_core::session_view::launch`.
//!
//! Drives `AppModel` only through its model API (no private `loading`/`life`/`live` field
//! access), uses the stepped clock, and keeps every loop bounded.
//!
//! Note on item 6 (timed info toast `until_ms`, `loading.rs` ~289/367): unreachable through
//! `AppModel` today because `loader::launch_toast`'s only `ToastVariant::Info` refusal
//! (`HostNotReady`) always attaches `ToastAction::TryAgain`, so `Toast::stays()` is `true` for
//! every reachable refusal toast, and `play_refused_toast` uses `ToastVariant::Danger`. Left in
//! place for PR 4 and tested directly on `core`'s `Launches` state machine.

use super::*;
use crate::elements;
use crate::model::library::PaletteCommand;
use crate::model::lifecycle::{CardKind, State, CARD_ARM_MS, REJOIN_GRACE_MS};
use crate::model::loader::ToastVariant;
use crate::screens::ToastPanel;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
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
    }
}

fn refusal_problem(refusal: LaunchOutcomeKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        launch_refusal: Some(refusal),
        ..problem(ProblemKind::NoHost, message)
    }
}

fn toast_on(rig: &Rig) -> Option<ToastPanel> {
    match rig.model.screen() {
        Screen::Frame(frame) => frame.toast,
        _ => None,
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

/// Hold a retryable launch-refusal toast for Orbital Garden (app 2) on a fresh rig.
fn hold_refusal_toast(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = playing_home_rig(store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let mut refused = loading_state(
        2,
        PlaybackPhase::Rejected,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    refused.problem = Some(refusal_problem(
        LaunchOutcomeKind::NoHostAvailable,
        "no host available",
    ));
    runtime.publish(refused);
    rig.model.tick();
    assert!(toast_on(&rig).is_some(), "refusal toast is held");
    assert_eq!(
        frame_problem_on(&rig),
        None,
        "represented problem is suppressed from the frame banner"
    );
    (rig, runtime)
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

/// Pin 1a: toast Try again refused by the launch guard puts the toast back and keeps `represented`
/// intact; a Try again that succeeds clears `represented`.
#[test]
fn toast_try_again_refused_restores_toast_and_clears_represented_only_on_success() {
    // Refused branch: a launch is already out.
    let store = Store::new();
    let (mut rig, runtime) = hold_refusal_toast(&store);
    (rig.model.runtime_actions().unwrap().launch)(app_id(3));

    let err = rig
        .model
        .toast_action()
        .expect_err("Try again is refused while a launch is out");
    assert!(err.contains("a launch is already out"), "{err}");

    // Still held (a second Try again sees the toast and hits the launch guard again, not "no toast").
    let err2 = rig
        .model
        .toast_action()
        .expect_err("toast was put back after refusal");
    assert!(err2.contains("a launch is already out"), "{err2}");

    // Dismissing the restored toast still dispatches DismissProblem because `represented` was kept.
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    assert!(
        rig.model.dismiss_toast(),
        "restored toast can still be dismissed"
    );
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed + 1,
        "represented problem was not cleared by a refused retry"
    );

    // Success branch: no launch out -> Try again succeeds and clears `represented`.
    let store = Store::new();
    let (mut rig, _runtime) = hold_refusal_toast(&store);
    rig.model.toast_action().expect("Try again succeeds");
    assert!(rig.model.cancel_launch(), "cancel the retried launch");
    assert_eq!(toast_on(&rig), None, "toast is gone after successful retry");
    assert_eq!(
        frame_problem_on(&rig).as_deref(),
        Some("no host available"),
        "represented was cleared on success, so the unchanged state.problem is no longer masked"
    );
}

/// Pin 1b: `failure_retry` refused by the launch guard puts the failure card back.
#[test]
fn failure_retry_refused_by_launch_guard_puts_card_back() {
    let store = Store::new();
    let (mut rig, _runtime) = hold_failure_card(&store);
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));

    // Put another launch out so the guard refuses the retry.
    (rig.model.runtime_actions().unwrap().launch)(app_id(3));
    let err = rig
        .model
        .failure_retry()
        .expect_err("retry refused while a launch is out");
    assert!(err.contains("a launch is already out"), "{err}");

    assert!(rig.model.failure_held(), "card was put back");
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    let err2 = rig
        .model
        .failure_retry()
        .expect_err("second retry still sees the restored card, not 'no failure card'");
    assert!(err2.contains("a launch is already out"), "{err2}");
}

/// Pin 1c: `take_back` refused by the launch guard puts the taken-over card back.
#[test]
fn take_back_refused_by_launch_guard_puts_card_back() {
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

    // Put a launch out so `resume_session` is refused by the launch guard.
    (rig.model.runtime_actions().unwrap().launch)(app_id(3));
    let err = rig
        .model
        .take_back()
        .expect_err("take_back refused while a launch is out");
    assert!(err.contains("a launch is already out"), "{err}");

    assert!(rig.model.failure_held(), "taken-over card was put back");
    assert_eq!(card_kind(&rig), Some(CardKind::TakenOver));
    let err2 = rig
        .model
        .take_back()
        .expect_err("second take_back still sees the restored card, not 'no card'");
    assert!(err2.contains("a launch is already out"), "{err2}");
}

/// Pin 2: `DismissProblem` is NOT sent when core's problem has changed since the card or toast
/// recorded `represented`.
#[test]
fn dismiss_problem_is_not_sent_when_cores_problem_changed() {
    // Card case: leave card after core published a different problem.
    let store = Store::new();
    let (mut rig, runtime) = hold_failure_card(&store);
    let mut other = home_state(&NAMES);
    other.problem = Some(problem(ProblemKind::Control, "different problem"));
    runtime.publish(other);
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    assert!(rig.model.failure_back());
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed,
        "DismissProblem must not be sent when state.problem changed under the card"
    );

    // Toast case: dismiss toast after core published a different problem.
    let store = Store::new();
    let (mut rig, runtime) = hold_refusal_toast(&store);
    let mut other = home_state(&NAMES);
    other.problem = Some(problem(ProblemKind::Control, "different problem"));
    runtime.publish(other);
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    assert!(rig.model.dismiss_toast());
    assert_eq!(
        count_dispatched(&runtime, "DismissProblem"),
        dismissed,
        "DismissProblem must not be sent when state.problem changed under the toast"
    );
}

/// Pin 3: a session nobody pressed Play for (`Follow::from_session`) clears a held failure card.
#[test]
fn unsolicited_session_clears_held_card() {
    let store = Store::new();
    let (mut rig, runtime) = hold_failure_card(&store);
    assert_eq!(rig.model.life().state, State::Failed);

    // Core publishes a live session nobody pressed Play for.
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Playing,
        all_signals_launch(2),
    ));
    rig.model.tick();
    assert!(
        !rig.model.failure_held(),
        "Follow::from_session clears the held card"
    );
    assert_eq!(rig.model.life().state, State::Playing);
    assert_eq!(card_kind(&rig), None);

    // Once that session ends cleanly, the old failure card does not come back.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.failure_held());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

/// Pin 4: `show_rejoin_expired` arms after `CARD_ARM_MS` and retries with `ServerDefault`.
#[test]
fn show_rejoin_expired_card_arms_and_uses_server_default_choice() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(2, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();

    let _ = rig.model.entered_background();
    // Core finishes detaching the session from this device.
    runtime.publish(home_state(&NAMES));
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    assert!(rig.model.tick(), "expired background rejoin shows its card");

    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert_eq!(rig.model.life().state, State::RejoinExpired);

    // Disarmed immediately and 1 ms before CARD_ARM_MS.
    let err = rig
        .model
        .activate(elements::LOADER_FAILURE_RETRY)
        .expect_err("not armed at t+0");
    assert!(err.contains("just appeared"), "{err}");
    let err = rig
        .model
        .activate(elements::LOADER_FAILURE_BACK)
        .expect_err("Back not armed at t+0");
    assert!(err.contains("just appeared"), "{err}");
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS - 1));
    let err = rig
        .model
        .activate(elements::LOADER_FAILURE_RETRY)
        .expect_err("not armed 1 ms before CARD_ARM_MS");
    assert!(err.contains("just appeared"), "{err}");

    // Armed at exactly CARD_ARM_MS, and Launch again dispatches ServerDefault (profile_id: None).
    rig.clock.advance(Duration::from_millis(1));
    let before = launches(&runtime);
    rig.model
        .activate(elements::LOADER_FAILURE_RETRY)
        .expect("armed at CARD_ARM_MS");
    assert_eq!(launches(&runtime), before + 1);
    let launch = last_launch(&runtime);
    assert!(
        launch.contains("Launch {") && launch.contains("profile_id: None"),
        "expected ServerDefault launch (profile_id: None), got: {launch}"
    );
    assert!(
        launch.contains(&app_id(2).to_string()),
        "expected app 2 in launch, got: {launch}"
    );
}

/// Pin 5: sign-out drops a held toast, the refused toast, and any pending clipboard copy.
#[test]
fn sign_out_drops_held_toast_refused_toast_and_clipboard() {
    // Held toast.
    let store = Store::new();
    let (mut rig, runtime) = hold_refusal_toast(&store);
    rig.model.sign_out();
    assert!(!rig.model.dismiss_toast(), "held toast dropped on sign-out");
    runtime.publish(home_state(&NAMES));
    assert_eq!(toast_on(&rig), None, "held toast does not come back");

    // Refused toast.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("rally");
    (rig.model.runtime_actions().unwrap().launch)(app_id(2));
    rig.model.palette_command(PaletteCommand::Play);
    assert!(rig.model.cancel_launch());
    let refused = toast_on(&rig).expect("refused toast is shown");
    assert_eq!(refused.toast.variant, ToastVariant::Danger);
    assert_eq!(refused.toast.title, "Rally Forever didn't start");

    rig.model.sign_out();
    assert!(
        !rig.model.dismiss_toast(),
        "refused toast dropped on sign-out"
    );
    runtime.publish(home_state(&NAMES));
    assert_eq!(toast_on(&rig), None, "refused toast does not come back");

    // Clipboard.
    let store = Store::new();
    let (mut rig, _runtime) = hold_failure_card(&store);
    assert!(
        rig.model.copy_failure_details(),
        "clipboard populated by Copy details"
    );
    rig.model.sign_out();
    assert_eq!(
        rig.model.take_clipboard(),
        None,
        "clipboard dropped on sign-out"
    );
}
