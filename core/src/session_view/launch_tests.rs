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

// --- Follow<O> state machine --------------------------------------------------------------------

fn session_for(
    app_id: Uuid,
    session_id: Option<Uuid>,
    phase: PlaybackPhase,
    launch: u64,
    progress: LaunchProgress,
) -> ActiveSession {
    ActiveSession {
        id: session_id,
        app_id,
        phase,
        server_state: Some(crate::player::ServerSessionState::Running),
        progress: LaunchProgress { launch, ..progress },
        ..pending_session(app_id)
    }
}

fn all_signals_progress() -> LaunchProgress {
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

fn press_follow<O>(
    app_id: Uuid,
    origin: O,
    resume: bool,
    since: u64,
    stale: Option<ActiveSession>,
    problem_at_press: Option<PlayerProblem>,
) -> Follow<O> {
    Follow::from_press(
        FollowPress {
            app_id,
            choice: LaunchChoice::ServerDefault,
            resume,
            origin,
            since,
            stale,
            problem_at_press,
            started_ms: 1_000,
            now_ms: 1_000,
            seed: 42,
            handoff_ms: 250,
        },
        Some("Rally Forever"),
    )
}

#[test]
fn follow_walks_pending_bound_revealed_handoff_over_and_ended() {
    let sid = Uuid::from_u128(0x5e55);
    let mut follow = press_follow(app(1), "game:1", false, 5, None, None);

    assert_eq!(follow.state(), FollowState::Pending);
    assert!(follow.is_pending());
    assert!(!follow.is_bound());
    assert!(!follow.is_cancelled());
    assert!(!follow.is_ended());
    assert!(follow.loader_up());
    assert!(!follow.handoff_active());
    assert!(follow.covers_launch());
    assert_eq!(follow.session_id(), None);
    assert_eq!(follow.view().expect("initial pending view").step, 0);

    // Before core publishes anything new, pending view stays unchanged at the same timestamp.
    let empty = PlayerState::default();
    assert_eq!(
        follow.observe(&empty, 5, "Rally Forever", 1_000),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );

    // Core publishes a starting session with signaling open: Pending -> Bound.
    let starting = PlayerState {
        session: Some(session_for(
            app(1),
            Some(sid),
            PlaybackPhase::Signaling,
            1,
            LaunchProgress {
                signaling_open: true,
                host_assigned: true,
                server_running: true,
                ..LaunchProgress::default()
            },
        )),
        ..PlayerState::default()
    };
    assert_eq!(
        follow.observe(&starting, 6, "Rally Forever", 1_300),
        FollowUpdate {
            changed: true,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::Bound);
    assert!(!follow.is_pending());
    assert!(follow.is_bound());
    assert_eq!(follow.session_id(), Some(sid));
    assert_eq!(follow.view().expect("bound view").step, 1);
    assert_eq!(follow.step_times()[0], Some(300));
    assert!(follow.loader_up());
    assert!(follow.covers_launch());

    // All signals arrive: Bound -> Revealed { at: 1_500 }, loader drops, handoff fade begins.
    let playing = PlayerState {
        session: Some(session_for(
            app(1),
            Some(sid),
            PlaybackPhase::Playing,
            1,
            all_signals_progress(),
        )),
        ..PlayerState::default()
    };
    assert_eq!(
        follow.observe(&playing, 7, "Rally Forever", 1_500),
        FollowUpdate {
            changed: true,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::Revealed { at: 1_500 });
    assert!(follow.view().is_none());
    assert!(!follow.loader_up());
    assert!(follow.handoff_active());
    assert!(!follow.covers_launch());
    // Cancel is refused once the loader has handed off.
    assert_eq!(follow.cancel(), None);

    // Just before handoff_ms: still Revealed, no change.
    assert_eq!(
        follow.observe(&playing, 7, "Rally Forever", 1_749),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert!(follow.handoff_active());

    // At handoff_ms: Revealed -> HandoffOver with changed: true.
    assert_eq!(
        follow.observe(&playing, 7, "Rally Forever", 1_750),
        FollowUpdate {
            changed: true,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::HandoffOver);
    assert!(!follow.handoff_active());

    // Subsequent observations while HandoffOver produce no change.
    assert_eq!(
        follow.observe(&playing, 7, "Rally Forever", 2_000),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );

    // Terminal session transitions to Ended { cancelled: false } and further observes are no-ops.
    let stopped = PlayerState {
        session: Some(session_for(
            app(1),
            Some(Uuid::from_u128(0x9999)),
            PlaybackPhase::Stopped,
            1,
            all_signals_progress(),
        )),
        ..PlayerState::default()
    };
    // Different session_id is not owned, so bound Follow ends because its own session went away.
    assert_eq!(
        follow.observe(&stopped, 8, "Rally Forever", 2_100),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(follow.state(), FollowState::Ended { cancelled: false });
    assert!(follow.is_ended());
    assert!(!follow.is_cancelled());
    // Session id is not overwritten on end.
    assert_eq!(follow.session_id(), Some(sid));
    // Further observations on an Ended follow are idempotent no-ops.
    assert_eq!(
        follow.observe(&stopped, 9, "Rally Forever", 2_200),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
}

#[test]
fn follow_zero_handoff_ms_reaches_handoff_over_on_reveal() {
    let mut follow = Follow::from_press(
        FollowPress {
            app_id: app(1),
            choice: LaunchChoice::ServerDefault,
            resume: false,
            origin: (),
            since: 0,
            stale: None,
            problem_at_press: None,
            started_ms: 100,
            now_ms: 100,
            seed: 1,
            handoff_ms: 0,
        },
        None,
    );
    assert_eq!(follow.view(), None);
    let playing = PlayerState {
        session: Some(session_for(
            app(1),
            Some(Uuid::from_u128(1)),
            PlaybackPhase::Playing,
            1,
            all_signals_progress(),
        )),
        ..PlayerState::default()
    };
    assert_eq!(
        follow.observe(&playing, 1, "Rally Forever", 200),
        FollowUpdate {
            changed: true,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::HandoffOver);
    assert!(!follow.handoff_active());
}

#[test]
fn follow_from_session_starts_bound_and_ends_when_session_disappears() {
    let sid = Uuid::from_u128(0x5e55);
    let session = session_for(
        app(2),
        Some(sid),
        PlaybackPhase::Playing,
        3,
        all_signals_progress(),
    );
    let mut follow = Follow::from_session(&session, 10, "home", 5_000, 7, 200);
    assert_eq!(follow.state(), FollowState::Bound);
    assert!(follow.is_bound());
    assert!(!follow.is_resume());
    assert_eq!(follow.choice(), &LaunchChoice::ServerDefault);
    assert_eq!(follow.app_id(), app(2));
    assert_eq!(follow.session_id(), Some(sid));
    assert!(follow.view().is_none());

    let state = PlayerState {
        session: Some(session),
        ..PlayerState::default()
    };
    assert!(follow.owns(&state, 10).is_some());
    assert_eq!(
        follow.observe(&state, 10, "Orbital Garden", 5_000),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::Revealed { at: 5_000 });
    assert!(follow.handoff_active());

    // Session disappears without terminal phase -> Ended.
    assert_eq!(
        follow.observe(&PlayerState::default(), 11, "Orbital Garden", 5_050),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(follow.state(), FollowState::Ended { cancelled: false });
}

#[test]
fn follow_owns_and_answered_enforce_publish_gate_stale_launch_and_identity() {
    let mut stale = pending_session(app(1));
    stale.progress.launch = 3;
    let old_problem = problem(ProblemKind::Media, "old");
    let new_problem = problem(ProblemKind::NoHost, "busy");
    let follow = press_follow(
        app(1),
        "origin",
        false,
        5,
        Some(stale.clone()),
        Some(old_problem.clone()),
    );

    // Same publish count: neither owned nor answered.
    let fresh_session = session_for(
        app(1),
        Some(Uuid::from_u128(10)),
        PlaybackPhase::Starting,
        4,
        LaunchProgress::default(),
    );
    let state_at_press = PlayerState {
        session: Some(fresh_session.clone()),
        problem: Some(new_problem.clone()),
        ..PlayerState::default()
    };
    assert!(follow.owns(&state_at_press, 5).is_none());
    assert!(!follow.answered(&state_at_press, 5));

    // Stale launch number after press: not owned; answered only on a new problem.
    let stale_same_problem = PlayerState {
        session: Some(stale.clone()),
        problem: Some(old_problem),
        ..PlayerState::default()
    };
    assert!(follow.owns(&stale_same_problem, 6).is_none());
    assert!(!follow.answered(&stale_same_problem, 6));

    let stale_new_problem = PlayerState {
        session: Some(stale),
        problem: Some(new_problem.clone()),
        ..PlayerState::default()
    };
    assert!(follow.owns(&stale_new_problem, 6).is_none());
    assert!(follow.answered(&stale_new_problem, 6));

    // Different app: not owned.
    let other_app = PlayerState {
        session: Some(session_for(
            app(2),
            Some(Uuid::from_u128(11)),
            PlaybackPhase::Starting,
            4,
            LaunchProgress::default(),
        )),
        ..PlayerState::default()
    };
    assert!(follow.owns(&other_app, 6).is_none());

    // Fresh session of this app after press: owned.
    let fresh_state = PlayerState {
        session: Some(fresh_session),
        ..PlayerState::default()
    };
    assert!(follow.owns(&fresh_state, 6).is_some());
}

#[test]
fn follow_keep_waiting_and_toggle_details_act_on_active_stall_and_rearm_budget() {
    let mut follow = press_follow(app(1), "game:1", false, 0, None, None);
    let empty = PlayerState::default();

    // Not stalled yet: both are no-ops.
    assert!(!follow.keep_waiting());
    assert!(!follow.toggle_details());

    // Advance past the Host stall budget while pending.
    let stall_at = 1_000 + loader::LaunchPhase::Host.stall_ms();
    assert_eq!(
        follow.observe(&empty, 0, "Rally Forever", stall_at),
        FollowUpdate {
            changed: true,
            ended: false,
        }
    );
    let stalled = follow.view().expect("stalled view");
    assert!(stalled.stall.is_some());
    assert!(stalled.can_keep_waiting);
    assert!(!stalled.details_open);
    assert_eq!(stalled.rail[0], loader::StepState::Stalled);

    // Toggle details open and closed.
    assert!(follow.toggle_details());
    assert!(follow.view().unwrap().details_open);
    assert!(follow.toggle_details());
    assert!(!follow.view().unwrap().details_open);
    assert!(follow.toggle_details());
    assert!(follow.view().unwrap().details_open);

    // Keep waiting clears stall, details, and resets the stalled rail step immediately.
    assert!(follow.keep_waiting());
    let reset = follow.view().expect("reset view");
    assert_eq!(reset.stall, None);
    assert!(!reset.can_keep_waiting);
    assert!(!reset.details_open);
    assert_eq!(reset.rail[0], loader::StepState::Active);
    // Second keep_waiting before the next stall is a no-op.
    assert!(!follow.keep_waiting());

    // Next observation stays unstalled for a full new budget, then stalls again.
    let _ = follow.observe(&empty, 0, "Rally Forever", stall_at + 1_000);
    assert_eq!(follow.view().unwrap().stall, None);
    let _ = follow.observe(
        &empty,
        0,
        "Rally Forever",
        stall_at + 1_000 + loader::LaunchPhase::Host.stall_ms(),
    );
    assert!(follow.view().unwrap().stall.is_some());
}

#[test]
fn follow_cancel_returns_plan_and_tracks_binding_through_wind_down() {
    // Resume launch: detach_only is true.
    let mut resume_follow = press_follow(app(1), "home:continue", true, 2, None, None);
    assert_eq!(
        resume_follow.cancel(),
        Some(CancelPlan {
            detach_only: true,
            origin: "home:continue",
        })
    );
    assert_eq!(
        resume_follow.state(),
        FollowState::Cancelled { bound: false }
    );
    assert!(resume_follow.is_cancelled());
    assert!(!resume_follow.is_bound());
    assert!(resume_follow.view().is_none());
    assert!(!resume_follow.loader_up());
    assert!(!resume_follow.covers_launch());
    assert_eq!(resume_follow.cancel(), None);

    // A non-terminal session arrives after a pending cancel: records bound: true without reviving
    // the view or signalling a change, so a later clean disappearance still ends the follow.
    let sid = Uuid::from_u128(0xabc);
    let starting = PlayerState {
        session: Some(session_for(
            app(1),
            Some(sid),
            PlaybackPhase::Starting,
            1,
            LaunchProgress::default(),
        )),
        ..PlayerState::default()
    };
    assert_eq!(
        resume_follow.observe(&starting, 3, "Rally Forever", 1_200),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert_eq!(
        resume_follow.state(),
        FollowState::Cancelled { bound: true }
    );
    assert!(resume_follow.is_bound());
    assert_eq!(resume_follow.session_id(), Some(sid));
    assert!(resume_follow.view().is_none());

    // Session disappears cleanly (no terminal state, no problem): ends because bound is true.
    assert_eq!(
        resume_follow.observe(&PlayerState::default(), 4, "Rally Forever", 1_300),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(
        resume_follow.state(),
        FollowState::Ended { cancelled: true }
    );
    assert!(resume_follow.is_cancelled());
    assert!(resume_follow.is_ended());

    // Fresh launch cancelled while bound: detach_only is false, terminal session ends it.
    let mut launch_follow = press_follow(app(2), "library:tile:2", false, 0, None, None);
    let starting_2 = PlayerState {
        session: Some(session_for(
            app(2),
            Some(Uuid::from_u128(0xdef)),
            PlaybackPhase::Starting,
            1,
            LaunchProgress::default(),
        )),
        ..PlayerState::default()
    };
    let _ = launch_follow.observe(&starting_2, 1, "Orbital Garden", 1_100);
    assert_eq!(launch_follow.state(), FollowState::Bound);
    assert_eq!(
        launch_follow.cancel(),
        Some(CancelPlan {
            detach_only: false,
            origin: "library:tile:2",
        })
    );
    assert_eq!(
        launch_follow.state(),
        FollowState::Cancelled { bound: true }
    );
    let stopped_2 = PlayerState {
        session: Some(session_for(
            app(2),
            Some(Uuid::from_u128(0xdef)),
            PlaybackPhase::Stopped,
            1,
            LaunchProgress::default(),
        )),
        problem: Some(problem(ProblemKind::HostLost, "host gone")),
        ..PlayerState::default()
    };
    assert_eq!(
        launch_follow.observe(&stopped_2, 2, "Orbital Garden", 1_200),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(
        launch_follow.state(),
        FollowState::Ended { cancelled: true }
    );
}

#[test]
fn follow_mark_cancelled_winds_down_after_handoff_and_blocks_cancel() {
    let mut follow = press_follow(app(1), "game:1", false, 0, None, None);
    let playing = PlayerState {
        session: Some(session_for(
            app(1),
            Some(Uuid::from_u128(1)),
            PlaybackPhase::Playing,
            1,
            all_signals_progress(),
        )),
        ..PlayerState::default()
    };
    let _ = follow.observe(&playing, 1, "Rally Forever", 1_200);
    assert_eq!(follow.state(), FollowState::Revealed { at: 1_200 });
    assert!(follow.handoff_active());

    // `cancel()` refuses after handoff; `mark_cancelled()` transitions to Cancelled { bound: true }.
    assert_eq!(follow.cancel(), None);
    assert!(follow.mark_cancelled());
    assert_eq!(follow.state(), FollowState::Cancelled { bound: true });
    assert!(!follow.handoff_active());
    assert!(follow.is_cancelled());
    assert!(!follow.mark_cancelled());
    assert_eq!(follow.cancel(), None);
}

// --- #84 PR 4 characterisation pins -------------------------------------------------------------

/// C17: a pending launch cancelled, then observed with no session, holds no view and no loader.
#[test]
fn follow_cancelled_pending_observed_with_no_session_holds_no_view() {
    let mut follow = press_follow(app(1), "game:1", false, 5, None, None);
    assert!(follow.loader_up());
    assert_eq!(
        follow.cancel(),
        Some(CancelPlan {
            detach_only: false,
            origin: "game:1",
        })
    );

    let empty = PlayerState::default();
    for (publishes, now_ms) in [
        (5, 1_100),
        (6, 1_200),
        (7, 1_000 + loader::LaunchPhase::Host.stall_ms()),
    ] {
        assert_eq!(
            follow.observe(&empty, publishes, "Rally Forever", now_ms),
            FollowUpdate {
                changed: false,
                ended: false,
            },
            "publishes {publishes}"
        );
        assert_eq!(follow.state(), FollowState::Cancelled { bound: false });
        assert_eq!(follow.view(), None);
        assert!(!follow.loader_up());
        assert!(!follow.covers_launch());
    }
}

/// C32: `mark_cancelled` while Pending and while Bound drops the view and the loader.
#[test]
fn follow_mark_cancelled_while_pending_or_bound_drops_the_view() {
    // Pending.
    let mut pending = press_follow(app(1), "game:1", false, 0, None, None);
    assert_eq!(pending.state(), FollowState::Pending);
    assert!(pending.view().is_some());
    assert!(pending.mark_cancelled());
    assert_eq!(pending.state(), FollowState::Cancelled { bound: false });
    assert_eq!(pending.view(), None);
    assert!(!pending.loader_up());
    assert!(!pending.mark_cancelled());
    assert_eq!(pending.cancel(), None);

    // Bound.
    let sid = Uuid::from_u128(0xb0);
    let mut bound = press_follow(app(1), "game:1", false, 0, None, None);
    let starting = PlayerState {
        session: Some(session_for(
            app(1),
            Some(sid),
            PlaybackPhase::Starting,
            1,
            LaunchProgress::default(),
        )),
        ..PlayerState::default()
    };
    let _ = bound.observe(&starting, 1, "Rally Forever", 1_100);
    assert_eq!(bound.state(), FollowState::Bound);
    assert!(bound.view().is_some());
    assert!(bound.mark_cancelled());
    assert_eq!(bound.state(), FollowState::Cancelled { bound: true });
    assert_eq!(bound.view(), None);
    assert!(!bound.loader_up());
    assert_eq!(bound.session_id(), Some(sid));
    // A later observation of the same live session does not bring the view back.
    assert_eq!(
        bound.observe(&starting, 2, "Rally Forever", 1_200),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert_eq!(bound.view(), None);
    assert!(!bound.loader_up());
}

/// C03: a bound launch owns only its own session id; a second session of the same app is not its.
#[test]
fn follow_bound_owns_only_its_own_session_id() {
    let own = Uuid::from_u128(0xa1);
    let other = Uuid::from_u128(0xa2);
    let mut follow = press_follow(app(1), "game:1", false, 0, None, None);
    let state_of = |id: Uuid, launch: u64| PlayerState {
        session: Some(session_for(
            app(1),
            Some(id),
            PlaybackPhase::Starting,
            launch,
            LaunchProgress::default(),
        )),
        ..PlayerState::default()
    };
    let _ = follow.observe(&state_of(own, 1), 1, "Rally Forever", 1_100);
    assert_eq!(follow.state(), FollowState::Bound);
    assert_eq!(follow.session_id(), Some(own));

    assert_eq!(
        follow.owns(&state_of(own, 1), 2).map(|session| session.id),
        Some(Some(own))
    );
    assert_eq!(
        follow.owns(&state_of(other, 1), 2).map(|s| s.id),
        None,
        "same app, same launch number, another session id"
    );
    assert_eq!(
        follow.owns(&state_of(other, 2), 3).map(|s| s.id),
        None,
        "same app, a later launch, another session id"
    );
    // Asking does not rebind it.
    assert_eq!(follow.session_id(), Some(own));
    assert_eq!(follow.state(), FollowState::Bound);
}

/// C16: `observe` with a problem and no session ends the launch once published after the press.
#[test]
fn follow_observe_with_a_problem_and_no_session_ends_the_launch() {
    let answer = PlayerState {
        problem: Some(problem(ProblemKind::NoHost, "all hosts busy")),
        ..PlayerState::default()
    };

    // At the press's own publish: not this launch's answer yet; the pending view stays.
    let mut follow = press_follow(app(1), "game:1", false, 5, None, None);
    assert_eq!(
        follow.observe(&answer, 5, "Rally Forever", 1_000),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::Pending);
    assert!(follow.loader_up());

    // Published after the press: ended, not cancelled, view dropped.
    assert_eq!(
        follow.observe(&answer, 6, "Rally Forever", 1_100),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(follow.state(), FollowState::Ended { cancelled: false });
    assert_eq!(follow.view(), None);
    assert!(!follow.loader_up());
    assert!(!follow.is_cancelled());
    assert_eq!(follow.session_id(), None);

    // The same answer after a cancel ends it as cancelled.
    let mut cancelled = press_follow(app(1), "game:1", false, 5, None, None);
    assert!(cancelled.cancel().is_some());
    assert_eq!(
        cancelled.observe(&answer, 6, "Rally Forever", 1_100),
        FollowUpdate {
            changed: true,
            ended: true,
        }
    );
    assert_eq!(cancelled.state(), FollowState::Ended { cancelled: true });
    assert_eq!(cancelled.view(), None);
}
