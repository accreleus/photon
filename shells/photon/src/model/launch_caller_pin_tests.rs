//! Characterisation tests pinning `AppModel`'s callers of `session_view::launch::{launch_answered,
//! ending}` (and the toast/card lifecycle around them) before #84 PRs 3-5 move those callers into
//! `quasar-client-core`.
//!
//! Every test drives `AppModel` only through its public/model API (no private `loading`/`life`/
//! `live` field access), uses the stepped clock, and keeps every loop bounded.

use super::*;
use crate::elements;
use crate::model::lifecycle::{CardKind, CARD_ARM_MS};
use crate::model::loader::{LoaderView, ToastAction, ToastVariant, TOAST_MS};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use crate::screens::{RailKind, ToastPanel};
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    HighlightItem, HighlightReason, HighlightsState, LaunchProgress, PlaybackPhase, PlayerProblem,
    ProblemKind, RecordLaunch, ServerSessionState, SessionRecord, StreamDescription,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;

fn app_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn session_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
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

pub(super) fn live_record(id: u128, app: u128, started_at_unix_ms: Option<i64>) -> SessionRecord {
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
    }
}

fn no_host_problem(message: &str) -> PlayerProblem {
    PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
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

fn failure_card(rig: &Rig) -> Option<crate::screens::FailurePanel> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure,
        _ => None,
    }
}

fn card_kind(rig: &Rig) -> Option<CardKind> {
    failure_card(rig).map(|card| card.failure.kind)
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

// --- 1. `launch_answered` publish gate ----------------------------------------------------------

/// A refusal or problem already published at (or before) the press (`publishes <= since`) is not
/// treated as this launch's answer, either before or after `tick()` absorbs the press. The very
/// first publish after the press (`publishes == since + 1`) answers it, right at the boundary.
#[test]
fn launch_answered_publish_gate_blocks_pre_press_and_answers_on_first_publish_after_press() {
    let mut pre_press_refusal = home_state(&NAMES);
    pre_press_refusal.problem = Some(no_host_problem("earlier refusal"));

    // Subcase A: absorbed (`following`) path.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, pre_press_refusal.clone());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();

    // At `publishes == since`, before `tick()` (`ending_now` via `asked`).
    assert!(rig.model.loader_up(), "pre-press problem must not answer");
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
    assert_eq!(toast_on(&rig), None);

    // Still at `publishes == since`, after `tick()` absorbs into `following`.
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "absorbing at publishes == since must keep the loader up"
    );
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
    assert_eq!(toast_on(&rig), None);

    // Exact boundary: first publish after the press (`publishes == since + 1`) answers it.
    let mut after_press_refusal = home_state(&NAMES);
    after_press_refusal.problem = Some(no_host_problem("no host available"));
    runtime.publish(after_press_refusal.clone());

    let panel = toast_on(&rig).expect("first publish after press answers before tick");
    assert_eq!(panel.toast.variant, ToastVariant::Danger);
    assert_eq!(panel.toast.title, "Launch failed");
    assert_eq!(panel.toast.detail.as_deref(), Some("no host available"));

    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(!rig.model.failure_held());
    let held = toast_on(&rig).expect("toast held after tick");
    assert_eq!(held.toast.title, "Launch failed");
    assert_eq!(held.toast.detail.as_deref(), Some("no host available"));

    // Subcase B: un-absorbed (`asked`) path across the exact boundary without an intervening tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, pre_press_refusal);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert!(rig.model.loader_up());
    assert!(loader_on(&rig).is_some());

    runtime.publish(after_press_refusal);
    assert!(!rig.model.loader_up(), "answered at since + 1 before tick");
    let panel = toast_on(&rig).expect("unrefreshed press answered at exact boundary");
    assert_eq!(panel.toast.title, "Launch failed");
    assert_eq!(panel.toast.detail.as_deref(), Some("no host available"));

    // Subcase C: Continue playing (`resume_with`) also respects the publish gate.
    let store = Store::new();
    let mut resume_pre_press = home_state(&NAMES);
    resume_pre_press.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    resume_pre_press.problem = Some(problem(ProblemKind::InvalidAction, "earlier error"));
    let (mut rig, runtime) = playing_home_rig(&store, resume_pre_press);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert!(rig.model.loader_up());
    assert!(!rig.model.failure_held());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "resume press must not be answered by pre-press problem"
    );
    assert!(!rig.model.failure_held());

    let mut resume_after_press = home_state(&NAMES);
    resume_after_press.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available",
    ));
    runtime.publish(resume_after_press);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
}

// --- 2. Stale-session branch --------------------------------------------------------------------

/// When a stale session from an earlier launch is still published at the press:
/// - a refusal published while that stale session remains on record answers the launch and shows
///   the refusal toast (even when the stale session belonged to another app), both before and
///   after `tick()`;
/// - re-publishing that same stale session with no problem does not falsely end the launch.
#[test]
fn stale_session_at_press_answers_on_refusal_and_ignores_stale_republish() {
    let stale_other_app = loading_state(
        1,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    let mut refusal_with_stale = stale_other_app.clone();
    refusal_with_stale.problem = Some(no_host_problem("all hosts busy"));

    let assert_refusal_toast = |panel: &ToastPanel| {
        assert_eq!(panel.toast.variant, ToastVariant::Danger);
        assert_eq!(panel.toast.title, "Launch failed");
        assert!(panel.toast.body.contains("No host is available"));
        assert_eq!(panel.toast.action, Some(ToastAction::TryAgain));
        assert_eq!(panel.toast.detail.as_deref(), Some("all hosts busy"));
    };

    // Subcase A: absorbed (`following`) path with stale session of app 1, pressing Play on app 2.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, stale_other_app.clone());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );

    runtime.publish(refusal_with_stale.clone());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with refusal toast while stale session stays published");
    };
    assert_refusal_toast(&frame.toast.expect("refusal toast before tick"));
    assert_eq!(frame.problem, None);
    assert!(!rig.model.failure_held());

    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(!rig.model.failure_held());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame holding refusal toast after tick");
    };
    assert_refusal_toast(&frame.toast.expect("refusal toast held after tick"));
    assert_eq!(frame.problem, None);

    // Subcase B: un-absorbed (`asked`) path with stale session of app 1 + refusal before tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, stale_other_app);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    runtime.publish(refusal_with_stale);
    assert!(!rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with refusal toast from unrefreshed press");
    };
    assert_refusal_toast(&frame.toast.expect("refusal toast from unrefreshed press"));
    assert_eq!(frame.problem, None);

    // Subcase C: stale terminal session of the SAME app (app 2) re-published with no problem must
    // NOT end the new launch of app 2.
    let store = Store::new();
    let stale_same_app = loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 7,
            ..LaunchProgress::default()
        },
    );
    let (mut rig, runtime) = playing_home_rig(&store, stale_same_app.clone());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());

    runtime.publish(stale_same_app);
    assert!(
        rig.model.loader_up(),
        "stale terminal session without a new problem must not answer before tick"
    );
    assert!(loader_on(&rig).is_some());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "stale terminal session without a new problem must not end the launch on tick"
    );
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
}

// --- 3. Terminal session belonging to another app -----------------------------------------------

/// A terminal (`Stopped` or `Failed`) session belonging to a different app (`app_id` mismatch)
/// does not end an active launch, either before or after `tick()` absorbs the press.
#[test]
fn terminal_session_of_another_app_does_not_end_launch() {
    let other_stopped = loading_state(
        1,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    let mut other_failed = loading_state(
        1,
        PlaybackPhase::Failed,
        LaunchProgress {
            launch: 2,
            ..LaunchProgress::default()
        },
    );
    other_failed.problem = Some(problem(ProblemKind::Media, "other app failed"));

    // Subcase A: absorbed (`following`) path.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );

    runtime.publish(other_stopped.clone());
    assert!(rig.model.loader_up());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "another app's Stopped session must not end this launch"
    );
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
    assert!(!rig.model.failure_held());

    runtime.publish(other_failed.clone());
    assert!(rig.model.loader_up());
    assert!(!rig.model.failure_held());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "another app's Failed session must not end this launch"
    );
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
    assert!(!rig.model.failure_held());

    // A terminal session of THIS app (app 2) does end the launch.
    let mut ours_failed = loading_state(
        2,
        PlaybackPhase::Failed,
        LaunchProgress {
            launch: 3,
            ..LaunchProgress::default()
        },
    );
    ours_failed.problem = Some(problem(ProblemKind::Media, "orbital garden crashed"));
    runtime.publish(ours_failed);
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    assert_eq!(rig.model.life().app_id, Some(app_id(2)));

    // Subcase B: un-absorbed (`asked`) path before any tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();

    runtime.publish(other_stopped);
    assert!(
        rig.model.loader_up(),
        "another app's Stopped session must not answer an unrefreshed press"
    );
    assert!(loader_on(&rig).is_some());

    runtime.publish(other_failed);
    assert!(
        rig.model.loader_up(),
        "another app's Failed session must not answer an unrefreshed press"
    );
    assert!(!rig.model.failure_held());
    assert_eq!(
        loader_on(&rig).map(|v| v.title),
        Some("Starting Orbital Garden".to_owned())
    );
}

// --- 4. `problem_at_press` ignored --------------------------------------------------------------

/// A problem that was already published at the press (`problem_at_press`), as well as that problem
/// clearing to `None` while the stale session remains published, is not read as this launch's
/// answer. Only a distinct new problem answers it. Tested for both a normal launch retry and a
/// Take-back resume.
#[test]
fn problem_present_at_press_is_not_treated_as_launch_answer() {
    // Subcase A: normal launch retry (`mod.rs` `Asked::problem_at_press`).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();

    let old_problem = problem(ProblemKind::Media, "earlier stream crash");
    let mut failed = loading_state(
        2,
        PlaybackPhase::Failed,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    failed.problem = Some(old_problem);
    runtime.publish(failed.clone());
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));

    // Arm the card and press Retry: `stale` is the failed launch 1 and `problem_at_press` is
    // `old_problem`.
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    rig.model.activate(elements::LOADER_FAILURE_RETRY).unwrap();
    assert!(rig.model.loader_up());

    // Re-publish the stale session with the SAME `old_problem` (`publishes == since + 1`): must
    // not answer either before `tick()` (`asked`) or after `tick()` (`following`).
    runtime.publish(failed.clone());
    assert!(
        rig.model.loader_up(),
        "re-published problem_at_press must not answer before tick"
    );
    assert!(!rig.model.failure_held());
    assert!(loader_on(&rig).is_some());

    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "re-published problem_at_press must not answer on tick"
    );
    assert!(!rig.model.failure_held());
    assert!(loader_on(&rig).is_some());

    // Clearing the old problem to `None` while the stale session stays published must also keep
    // the loader up (checks `state.problem.is_some()` in the stale arm).
    let mut problem_cleared = failed.clone();
    problem_cleared.problem = None;
    runtime.publish(problem_cleared);
    assert!(rig.model.loader_up());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "clearing problem_at_press to None must not end the launch"
    );
    assert!(!rig.model.failure_held());

    // A distinct new problem while the stale session is still published DOES answer the launch.
    let mut new_refusal = failed;
    new_refusal.problem = Some(no_host_problem("hosts full now"));
    runtime.publish(new_refusal);
    let pending = toast_on(&rig).expect("distinct new problem answers before tick");
    assert_eq!(pending.toast.detail.as_deref(), Some("hosts full now"));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(!rig.model.failure_held());
    let held = toast_on(&rig).expect("new refusal toast held after tick");
    assert_eq!(held.toast.detail.as_deref(), Some("hosts full now"));

    // Subcase B: Take back resume (`session_life.rs` `Asked::problem_at_press`).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    rig.model.tick();

    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals_launch(1));
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken.clone());
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::TakenOver));

    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    rig.model
        .activate(elements::LOADER_FAILURE_TAKE_BACK)
        .unwrap();
    assert!(rig.model.loader_up());

    // Re-publish the stale TakenOver session with the SAME problem: must stay loading.
    runtime.publish(taken.clone());
    assert!(rig.model.loader_up());
    assert!(!rig.model.failure_held());
    rig.model.tick();
    assert!(
        rig.model.loader_up(),
        "stale TakenOver problem_at_press must not answer Take back"
    );
    assert!(!rig.model.failure_held());

    // A new problem while the stale session stays published answers Take back with RejoinExpired.
    let mut gone = taken;
    gone.problem = Some(problem(
        ProblemKind::Control,
        "that session is no longer resumable",
    ));
    runtime.publish(gone);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
}

// --- 5. Compatibility problem ends as a toast, not a card ---------------------------------------

/// A `ProblemKind::Compatibility` problem (with no `launch_refusal` and no `Rejected` phase) ends
/// a launch — and even a resume — as a Danger toast ("Update Photon to play") with no action and
/// version details, never as a failure card.
#[test]
fn compatibility_problem_ends_launch_as_danger_toast_not_card() {
    let compat_problem = PlayerProblem {
        retryable: false,
        min_client_version: Some("0.7.0".into()),
        latest_client_version: Some("0.7.2".into()),
        ..problem(
            ProblemKind::Compatibility,
            "client version 0.6.0 is too old",
        )
    };
    let assert_compat_toast = |panel: &ToastPanel| {
        assert_eq!(panel.toast.variant, ToastVariant::Danger);
        assert_eq!(panel.toast.title, "Update Photon to play");
        assert_eq!(
            panel.toast.body,
            "This server needs a newer version of Photon than this one."
        );
        assert_eq!(panel.toast.action, None);
        assert_eq!(
            panel.toast.detail.as_deref(),
            Some("client version 0.6.0 is too old\nMinimum version: 0.7.0\nLatest version: 0.7.2")
        );
    };

    // Subcase A: normal launch with `session: None` (so `is_refusal` is false).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());

    let mut compat = home_state(&NAMES);
    compat.problem = Some(compat_problem.clone());
    runtime.publish(compat.clone());

    assert!(
        !rig.model.failure_held(),
        "compatibility must not be a card"
    );
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with compatibility toast before tick");
    };
    assert_compat_toast(&frame.toast.expect("compatibility toast before tick"));
    assert_eq!(frame.problem, None);

    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(!rig.model.failure_held());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame holding compatibility toast after tick");
    };
    assert_compat_toast(&frame.toast.expect("compatibility toast held after tick"));
    assert_eq!(frame.problem, None);
    assert!(
        rig.model.activate(elements::TOAST_ACTION).is_err(),
        "compatibility toast has no action"
    );
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(toast_on(&rig).expect("toast").details_open);
    rig.clock.advance(Duration::from_millis(TOAST_MS * 3));
    rig.model.tick();
    assert!(
        toast_on(&rig).is_some(),
        "compatibility Danger toast stays until dismissed"
    );
    rig.model.activate(elements::TOAST_DISMISS).unwrap();
    assert_eq!(toast_on(&rig), None);

    // Subcase B: Continue playing (rejoin) with Compatibility still produces a toast, not a
    // RejoinExpired card.
    let store = Store::new();
    let mut home = home_state(&NAMES);
    home.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, runtime) = playing_home_rig(&store, home);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(compat);
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(
        !rig.model.failure_held(),
        "compatibility on resume must still be a toast, not a RejoinExpired card"
    );
    assert_compat_toast(&toast_on(&rig).expect("compatibility toast on resume"));
}

// --- 6. `home_in_use` refusal toast opens the exact named session -------------------------------

/// A `home_in_use` refusal toast carries `problem.session_id` so "Go to your session" navigates to
/// Home and focuses that exact session's control (the Highlights rail tile when another live
/// session occupies the hero, and Home's nav item rather than an unrelated live session when the
/// named session is not on Home).
#[test]
fn home_in_use_refusal_toast_action_opens_exact_named_session() {
    let hero_session = session_id(0xaa01);
    let rail_session = session_id(0xbb02);
    let unknown_session = session_id(0xcc03);

    let two_live_sessions = || {
        let mut state = home_state(&NAMES);
        state.highlights = HighlightsState::Ready {
            items: vec![
                HighlightItem {
                    app_id: app_id(2),
                    reason: HighlightReason::Live,
                    session_id: Some(hero_session),
                    session_started_at_unix_ms: None,
                    play_seconds: 0,
                    last_played_at_unix_ms: None,
                },
                HighlightItem {
                    app_id: app_id(3),
                    reason: HighlightReason::Live,
                    session_id: Some(rail_session),
                    session_started_at_unix_ms: None,
                    play_seconds: 0,
                    last_played_at_unix_ms: None,
                },
            ],
            loaded_at_unix_ms: 1,
        };
        state
    };

    let home_in_use_state = |named: uuid::Uuid| {
        let mut state = two_live_sessions();
        state.session =
            loading_state(1, PlaybackPhase::Rejected, LaunchProgress::default()).session;
        state.problem = Some(PlayerProblem {
            launch_refusal: Some(LaunchOutcomeKind::HomeInUse),
            session_id: Some(named),
            home_in_use_reason: None,
            ..problem(ProblemKind::SessionInUse, "home directory already in use")
        });
        state
    };

    // Subcase A: after `tick()` holds the toast, "Go to your session" focuses `rail_session`'s
    // tile (app 3), NOT the hero (`hero_session`, app 2).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, two_live_sessions());
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(app_id(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(home_in_use_state(rail_session));
    rig.model.tick();

    let panel = toast_on(&rig).expect("home_in_use toast");
    assert_eq!(panel.toast.variant, ToastVariant::Danger);
    assert_eq!(panel.toast.title, "Rally Forever is already running");
    assert_eq!(panel.toast.body, "Go to your session to continue playing.");
    assert_eq!(panel.toast.action, Some(ToastAction::OpenSession));

    let _ = rig.model.take_focus();
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(toast_on(&rig), None);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::home_tile(
            RailKind::Highlights,
            app_id(3)
        ))),
        "must focus the exact session named by problem.session_id, not the hero session"
    );

    // Subcase B: before `tick()` (`hold_pending_toast` -> `ending_now`), the same action still
    // carries `problem.session_id` and focuses app 3's tile.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, two_live_sessions());
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(app_id(1)))
        .unwrap();
    runtime.publish(home_in_use_state(rail_session));

    let _ = rig.model.take_focus();
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::home_tile(
            RailKind::Highlights,
            app_id(3)
        ))),
        "pending home_in_use toast must also open the exact named session"
    );

    // Subcase C: when `problem.session_id` names a session not present on Home, "Go to your
    // session" falls back to Home's nav item instead of focusing an unrelated live session.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, two_live_sessions());
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(app_id(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(home_in_use_state(unknown_session));
    rig.model.tick();

    let _ = rig.model.take_focus();
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::nav_item(Route::Home.destination()).into()
        )),
        "must not jump to an unrelated live session when the named session is absent"
    );
}

// --- 7. Refusal toast lifetime, tick-held card arming, and blank-detail filter ------------------

/// Refusal toasts keep `until_ms: None` (staying past `TOAST_MS` and clearing once core clears
/// the represented problem), and a failure card held on `tick()` (`launch_ended`) sets its
/// `armed_at_ms` from the timestamp of that `tick()` rather than from launch start or zero.
#[test]
fn refusal_toast_stay_policy_and_tick_held_card_arming_from_appearance() {
    // Part A: refusal toasts (Danger held on tick, and Info-with-action held before tick via
    // Details) do not auto-expire after `TOAST_MS`, and do clear when core resolves the problem.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let mut refused = home_state(&NAMES);
    refused.problem = Some(no_host_problem("all hosts busy"));
    runtime.publish(refused);
    rig.model.tick();
    assert!(toast_on(&rig).is_some());

    rig.clock.advance(Duration::from_millis(TOAST_MS * 3));
    rig.model.tick();
    assert!(
        toast_on(&rig).is_some(),
        "staying refusal toast must not auto-expire after TOAST_MS"
    );

    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(
        toast_on(&rig),
        None,
        "staying refusal toast clears when core resolves its problem"
    );

    // Info-with-action refusal (`HostNotReady`) held via `hold_pending_toast` (Details before
    // tick): also stays past `TOAST_MS` and clears when resolved.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut not_ready = home_state(&NAMES);
    not_ready.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::HostNotReady),
        ..problem(ProblemKind::Control, "host warming up")
    });
    runtime.publish(not_ready);
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(toast_on(&rig).expect("held before tick").details_open);

    rig.clock.advance(Duration::from_millis(TOAST_MS * 3));
    rig.model.tick();
    assert!(
        toast_on(&rig).is_some(),
        "info refusal toast with Try again must not expire after TOAST_MS"
    );
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(toast_on(&rig), None);

    // Part B: failure card held via `tick()` (`launch_ended`) is armed for exact `CARD_ARM_MS`
    // measured from the `tick()` that held it, even when the screen drew the pending card earlier.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(1_000));
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();

    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "stream died"));
    runtime.publish(failed);
    // Drawing before `tick()` shows the card via `ending_now` without holding or arming it yet.
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    rig.clock.advance(Duration::from_millis(500));

    // `tick()` holds the card now and arms it for `CARD_ARM_MS` from this timestamp.
    rig.model.tick();
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());

    rig.clock.advance(Duration::from_millis(CARD_ARM_MS - 1));
    assert!(
        rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err(),
        "must remain unarmed at CARD_ARM_MS - 1 after tick held the card"
    );
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());

    rig.clock.advance(Duration::from_millis(1));
    let before = launches(&runtime);
    rig.model.activate(elements::LOADER_FAILURE_RETRY).unwrap();
    assert_eq!(
        launches(&runtime),
        before + 1,
        "must arm at exact CARD_ARM_MS after tick held the card"
    );
}

/// A whitespace-only problem message is filtered out: rejoin-expired cards carry `detail: None`
/// (both from a failed resume and a refused resume) and omit `Detail:` from copied details, and a
/// refusal toast with a blank message carries `detail: None` and exposes no `TOAST_DETAILS`
/// control.
#[test]
fn blank_problem_message_hides_details_on_rejoin_cards_and_refusal_toasts() {
    // Subcase A: rejoin failure (`rejoin && failure.kind == CardKind::Failure`) with blank detail.
    let store = Store::new();
    let mut home = home_state(&NAMES);
    home.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, runtime) = playing_home_rig(&store, home.clone());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();

    let mut failed_resume = loading_state(3, PlaybackPhase::Failed, LaunchProgress::default());
    failed_resume.problem = Some(problem(ProblemKind::Media, "   \t\n  "));
    runtime.publish(failed_resume);

    let pending = failure_card(&rig).expect("pending rejoin card before tick");
    assert_eq!(pending.failure.kind, CardKind::RejoinExpired);
    assert_eq!(pending.failure.detail, None);

    rig.model.tick();
    let held = failure_card(&rig).expect("held rejoin card after tick");
    assert_eq!(held.failure.kind, CardKind::RejoinExpired);
    assert_eq!(held.failure.detail, None);
    let details = rig.model.failure_details().expect("failure details text");
    assert!(
        !details.contains("Detail:"),
        "blank detail must not appear in copied details: {details}"
    );

    // Subcase B: refused resume (`None if rejoin`) with blank detail vs non-blank detail.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home.clone());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();

    let mut refused_resume = home_state(&NAMES);
    refused_resume.problem = Some(problem(ProblemKind::InvalidAction, "   \t  "));
    runtime.publish(refused_resume);

    let pending = failure_card(&rig).expect("pending refused-resume card");
    assert_eq!(pending.failure.kind, CardKind::RejoinExpired);
    assert_eq!(pending.failure.detail, None);

    rig.model.tick();
    let held = failure_card(&rig).expect("held refused-resume card");
    assert_eq!(held.failure.kind, CardKind::RejoinExpired);
    assert_eq!(held.failure.detail, None);
    let details = rig.model.failure_details().expect("failure details text");
    assert!(!details.contains("Detail:"));

    // Contrast: non-blank detail IS preserved on rejoin_expired.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let mut refused_with_detail = home_state(&NAMES);
    refused_with_detail.problem = Some(problem(ProblemKind::InvalidAction, "session ended"));
    runtime.publish(refused_with_detail);
    rig.model.tick();
    let held = failure_card(&rig).expect("held refused-resume card with detail");
    assert_eq!(held.failure.kind, CardKind::RejoinExpired);
    assert_eq!(held.failure.detail.as_deref(), Some("session ended"));
    assert!(rig
        .model
        .failure_details()
        .expect("details")
        .contains("Detail: session ended"));

    // Subcase C: refusal toast with blank message shows no Details control.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let mut blank_refusal = home_state(&NAMES);
    blank_refusal.problem = Some(no_host_problem("   \t  "));
    runtime.publish(blank_refusal);
    rig.model.tick();

    let panel = toast_on(&rig).expect("refusal toast");
    assert_eq!(panel.toast.detail, None);
    let listed = elements::elements(&rig.model.screen());
    assert!(
        !listed.iter().any(|e| e.id == elements::TOAST_DETAILS),
        "blank refusal detail must not offer a Details button"
    );
    assert!(!rig.model.toast_toggle_details());
}
