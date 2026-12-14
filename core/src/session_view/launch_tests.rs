//! Pure leaf rules of the launch presentation (`session_view::launch`).

use super::*;
use crate::launch_outcome::LaunchOutcomeKind;
use crate::player::{AppDetails, LibraryItem, LibraryItemKind};
use crate::session_view::loader::ToastAction;

fn app(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn library_state(entries: &[(u128, &str)]) -> PlayerState {
    PlayerState {
        library: LibraryState::Ready {
            items: entries
                .iter()
                .map(|(id, name)| LibraryItem {
                    id: app(*id),
                    name: (*name).to_owned(),
                    description: String::new(),
                    cover_url: None,
                    hero_url: None,
                    logo_url: None,
                    advertised_stream: None,
                    favourite: false,
                    kind: LibraryItemKind::Game,
                    genres: Vec::new(),
                    added_at_unix_ms: None,
                    external_source: String::new(),
                    parent_app_id: None,
                    details: AppDetails::default(),
                })
                .collect(),
            loaded_at_unix_ms: 0,
        },
        ..PlayerState::default()
    }
}

fn problem(kind: ProblemKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        kind,
        message: message.to_owned(),
        retryable: true,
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

#[test]
fn launch_choice_maps_each_variant_to_its_player_action() {
    let id = app(7);
    assert_eq!(
        LaunchChoice::ServerDefault.action(id, false),
        PlayerAction::Launch {
            app_id: id,
            profile_id: None,
            microphone: false,
        }
    );
    assert_eq!(
        LaunchChoice::ServerDefault.action(id, true),
        PlayerAction::Launch {
            app_id: id,
            profile_id: None,
            microphone: true,
        }
    );
    assert_eq!(
        LaunchChoice::PyroWave {
            profile_id: "ultra".into(),
        }
        .action(id, true),
        PlayerAction::LaunchPyroWave {
            app_id: id,
            profile_id: Some("ultra".into()),
            microphone: true,
        }
    );
    assert_eq!(
        LaunchChoice::Profile {
            profile_id: "1080p60".into(),
            codec: None,
            risky: true,
        }
        .action(id, false),
        PlayerAction::Launch {
            app_id: id,
            profile_id: Some("1080p60".into()),
            microphone: false,
        }
    );
    assert_eq!(
        LaunchChoice::Profile {
            profile_id: "1080p60".into(),
            codec: Some(PlayerCodec::H265),
            risky: false,
        }
        .action(id, true),
        PlayerAction::LaunchWithCodec {
            app_id: id,
            profile_id: "1080p60".into(),
            microphone: true,
            codec: PlayerCodec::H265,
        }
    );
    assert_eq!(
        LaunchChoice::Profile {
            profile_id: "4k60".into(),
            codec: Some(PlayerCodec::Av1),
            risky: true,
        }
        .action(id, false),
        PlayerAction::LaunchManual {
            app_id: id,
            profile_id: "4k60".into(),
            microphone: false,
            codec: Some(PlayerCodec::Av1),
        }
    );
}

#[test]
fn pending_session_starts_launching_with_no_signals_reached() {
    let session = pending_session(app(42));
    assert_eq!(session.id, None);
    assert_eq!(session.app_id, app(42));
    assert_eq!(session.phase, PlaybackPhase::Launching);
    assert_eq!(session.server_state, None);
    assert_eq!(session.stream, None);
    assert_eq!(session.state_detail, None);
    assert_eq!(session.reconnect_attempt, 0);
    assert_eq!(session.next_attempt_at_ms, None);
    assert!(!session.microphone);
    assert!(!session.background_media_active);
    assert_eq!(session.audio_output, None);
    assert!(session.microphone_available);
    assert_eq!(session.progress, LaunchProgress::default());
    assert_eq!(session.decoded_codec, None);
    assert_eq!(session.transport_fallback, None);
    assert_eq!(session.swap_target, None);
}

#[test]
fn app_name_reads_ready_library_and_falls_back_to_the_game() {
    let ready = library_state(&[(1, "Rally Forever"), (2, "Orbital Garden")]);
    assert_eq!(app_name(&ready, app(1)), "Rally Forever");
    assert_eq!(app_name(&ready, app(2)), "Orbital Garden");
    assert_eq!(app_name(&ready, app(99)), "the game");

    for library in [
        LibraryState::Unloaded,
        LibraryState::Loading,
        LibraryState::Failed,
    ] {
        let state = PlayerState {
            library,
            ..PlayerState::default()
        };
        assert_eq!(app_name(&state, app(1)), "the game");
    }
}

#[test]
fn launch_answered_handles_publish_gate_stale_sessions_terminal_sessions_and_problems() {
    let mut stale = pending_session(app(1));
    stale.progress.launch = 3;
    stale.phase = PlaybackPhase::Failed;

    let old_problem = problem(ProblemKind::Media, "old");
    let new_problem = problem(ProblemKind::NoHost, "busy");

    // Nothing published after the press yet.
    let mut state = PlayerState {
        session: Some(stale.clone()),
        problem: Some(new_problem.clone()),
        ..PlayerState::default()
    };
    assert!(!launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        5
    ));
    assert!(!launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        4
    ));

    // Stale session still on record: only a *different* problem counts as an answer.
    state.problem = None;
    assert!(!launch_answered(app(1), 5, Some(&stale), None, &state, 6));
    state.problem = Some(old_problem.clone());
    assert!(!launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        6
    ));
    state.problem = Some(new_problem.clone());
    assert!(launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        6
    ));

    // Fresh launch session: answered only when terminal and for this app.
    let mut fresh = pending_session(app(1));
    fresh.progress.launch = 4;
    fresh.phase = PlaybackPhase::Connecting;
    state.session = Some(fresh.clone());
    assert!(!launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        6
    ));
    fresh.phase = PlaybackPhase::Failed;
    state.session = Some(fresh.clone());
    assert!(launch_answered(
        app(1),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        6
    ));
    assert!(!launch_answered(
        app(2),
        5,
        Some(&stale),
        Some(&old_problem),
        &state,
        6
    ));

    // No session published: a problem is the answer; no problem is not.
    state.session = None;
    state.problem = None;
    assert!(!launch_answered(app(1), 5, None, None, &state, 6));
    state.problem = Some(new_problem);
    assert!(launch_answered(app(1), 5, None, None, &state, 6));
}

#[test]
fn ending_turns_refusals_and_compatibility_into_toasts() {
    let choice = LaunchChoice::Profile {
        profile_id: "1080p60".into(),
        codec: Some(PlayerCodec::H264),
        risky: false,
    };
    let running = Uuid::from_u128(0x5e55);
    let mut state = library_state(&[(1, "Rally Forever")]);
    assert_eq!(ending(&state, app(1), None, &choice, false), None);

    state.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::HomeInUse),
        session_id: Some(running),
        ..problem(ProblemKind::SessionInUse, "already running")
    });
    let Some(Ending::Toast(shown)) = ending(&state, app(1), None, &choice, false) else {
        panic!("expected refusal toast");
    };
    assert_eq!(shown.toast.title, "Rally Forever is already running");
    assert_eq!(shown.toast.action, Some(ToastAction::OpenSession));
    assert_eq!(shown.until_ms, None);
    assert!(!shown.details_open);
    assert_eq!(shown.app_id, app(1));
    assert_eq!(shown.choice, choice);
    assert_eq!(shown.session_id, Some(running));

    state.problem = Some(problem(ProblemKind::Compatibility, "client too old"));
    let Some(Ending::Toast(compat)) = ending(&state, app(1), None, &choice, false) else {
        panic!("expected compatibility toast");
    };
    assert_eq!(compat.toast.title, "Update Photon to play");
    assert_eq!(compat.toast.action, None);
}

#[test]
fn ending_turns_failures_into_cards_and_maps_rejoin_failures_appropriately() {
    let choice = LaunchChoice::ServerDefault;
    let sid = Some(Uuid::from_u128(0x5e55));
    let mut state = library_state(&[(1, "Rally Forever")]);

    // Plain failure -> Failure card, closed details, unarmed (armed_at_ms = 0).
    state.problem = Some(problem(ProblemKind::Media, "engine crashed"));
    let Some(Ending::Card(card)) = ending(&state, app(1), sid, &choice, false) else {
        panic!("expected failure card");
    };
    assert_eq!(card.app_id, app(1));
    assert_eq!(card.session_id, sid);
    assert_eq!(card.failure.kind, CardKind::Failure);
    assert!(!card.details_open);
    assert_eq!(card.choice, choice);
    assert_eq!(card.copied_until, None);
    assert_eq!(card.armed_at_ms, 0);

    // Same failure while rejoining -> RejoinExpired, preserving non-empty detail.
    let Some(Ending::Card(expired)) = ending(&state, app(1), sid, &choice, true) else {
        panic!("expected rejoin expired card");
    };
    assert_eq!(expired.failure.kind, CardKind::RejoinExpired);
    assert_eq!(expired.failure.detail.as_deref(), Some("engine crashed"));

    // Blank message produces detail: None on rejoin_expired.
    state.problem = Some(problem(ProblemKind::Media, "   "));
    let Some(Ending::Card(blank)) = ending(&state, app(1), sid, &choice, true) else {
        panic!("expected rejoin expired card");
    };
    assert_eq!(blank.failure.kind, CardKind::RejoinExpired);
    assert_eq!(blank.failure.detail, None);

    // TakenOver and HostLost keep their own card kinds even when rejoining.
    state.problem = Some(problem(ProblemKind::TakenOver, "taken"));
    let Some(Ending::Card(taken)) = ending(&state, app(1), sid, &choice, true) else {
        panic!("expected taken over card");
    };
    assert_eq!(taken.failure.kind, CardKind::TakenOver);

    state.problem = Some(problem(ProblemKind::HostLost, "host gone"));
    let Some(Ending::Card(lost)) = ending(&state, app(1), sid, &choice, true) else {
        panic!("expected host lost card");
    };
    assert_eq!(lost.failure.kind, CardKind::HostLost);

    // Problem that has no failure card (e.g. InvalidAction): None normally, RejoinExpired on rejoin.
    state.problem = Some(problem(ProblemKind::InvalidAction, "session not found"));
    assert_eq!(ending(&state, app(1), sid, &choice, false), None);
    let Some(Ending::Card(refused_resume)) = ending(&state, app(1), sid, &choice, true) else {
        panic!("expected rejoin expired card for refused resume");
    };
    assert_eq!(refused_resume.failure.kind, CardKind::RejoinExpired);
    assert_eq!(
        refused_resume.failure.detail.as_deref(),
        Some("session not found")
    );
}

#[test]
fn play_refused_toast_capitalises_and_punctuates_reason() {
    let toast = play_refused_toast("Rally Forever", "a launch is already out");
    assert_eq!(
        toast,
        Toast {
            variant: ToastVariant::Danger,
            title: "Rally Forever didn't start".to_owned(),
            body: "A launch is already out.".to_owned(),
            action: None,
            detail: None,
        }
    );

    let empty = play_refused_toast("", "");
    assert_eq!(empty.title, " didn't start");
    assert_eq!(empty.body, "");
}
