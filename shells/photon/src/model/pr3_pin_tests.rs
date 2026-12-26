//! Characterisation pin requested by the #148 gate before #84 PR 3 moves `Following` into
//! `quasar_client_core::session_view::launch::Follow`.
//!
//! Drives `AppModel` only through its public/model API (no private `loading`/`life`/`live` field
//! access).

use super::*;
use crate::elements;
use crate::model::lifecycle::CardKind;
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

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

/// N2: cancelling a launch while the loader is up (whether still pending or already bound to a
/// starting session) and then publishing `Stopped` with a `HostLost` problem holds no failure card
/// either before or after the tick (guards `!following.cancelled` in `ending_now`).
#[test]
fn cancelled_launch_stopped_with_host_lost_holds_no_card_before_or_after_tick() {
    for bound in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        rig.model.tick();
        if bound {
            runtime.publish(loading_state(
                2,
                PlaybackPhase::Starting,
                LaunchProgress {
                    launch: 1,
                    ..LaunchProgress::default()
                },
            ));
            rig.model.tick();
        }
        assert!(rig.model.loader_up(), "loader is up (bound={bound})");
        assert!(rig.model.cancel_launch());
        assert!(!rig.model.loader_up(), "loader drops on cancel");

        let mut stopped = loading_state(
            2,
            PlaybackPhase::Stopped,
            LaunchProgress {
                launch: 1,
                ..LaunchProgress::default()
            },
        );
        stopped.problem = Some(problem(ProblemKind::HostLost, "host went offline"));
        runtime.publish(stopped);

        assert!(
            !rig.model.failure_held(),
            "cancelled launch must hold no card before tick (bound={bound})"
        );
        assert_eq!(card_kind(&rig), None);

        rig.model.tick();
        assert!(
            !rig.model.failure_held(),
            "cancelled launch must hold no card after tick (bound={bound})"
        );
        assert_eq!(card_kind(&rig), None);
    }
}
