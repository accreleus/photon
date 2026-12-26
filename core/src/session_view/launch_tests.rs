//! Pure leaf rules of the launch presentation (`session_view::launch`).

use super::*;
use crate::launch_outcome::{HomeInUseReason, LaunchOutcomeKind};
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
        cause: Default::default(),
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

/// Until core has finished the press's own action nothing in the state answers it; from then on it
/// is over unless a live session came of it.
#[test]
fn launch_answered_only_once_its_own_action_has_finished() {
    let of = |n: u128, launch: u64, phase: PlaybackPhase| {
        session_for(app(n), None, phase, launch, LaunchProgress::default())
    };
    let stale = of(1, 3, PlaybackPhase::Failed);
    let refused = Some(problem(ProblemKind::NoHost, "busy"));
    let answered = |session: &Option<ActiveSession>, problem: &Option<PlayerProblem>, finished| {
        let state = PlayerState {
            session: session.clone(),
            problem: problem.clone(),
            ..PlayerState::default()
        };
        launch_answered(app(1), 5, Some(&stale), &state, finished)
    };
    let live = Some(of(1, 4, PlaybackPhase::Launching));
    let over = [
        None,
        // The one the press saw: core refused before it built another.
        Some(stale.clone()),
        Some(of(1, 4, PlaybackPhase::Stopped)),
        Some(of(1, 4, PlaybackPhase::Failed)),
        // Another app's, up already: this launch was refused for it.
        Some(of(2, 4, PlaybackPhase::Playing)),
    ];
    for problem in [None, refused] {
        for session in over.iter().chain([&live]) {
            for finished in [0, 4, 5] {
                assert!(!answered(session, &problem, finished), "{session:?}");
            }
        }
        for session in &over {
            assert!(answered(session, &problem, 6), "{session:?}");
            assert!(answered(session, &problem, 7), "{session:?}");
        }
        assert!(!answered(&live, &problem, 6), "it is starting");
    }
}

/// The session of an earlier start is never a later press's, though the press did not see it: that
/// press was refused because of it.
#[test]
fn a_session_of_an_earlier_start_is_not_this_presss() {
    let up = |start: u64| PlayerState {
        session: Some(session_for(
            app(1),
            None,
            PlaybackPhase::Launching,
            1,
            LaunchProgress {
                start,
                ..LaunchProgress::default()
            },
        )),
        ..PlayerState::default()
    };
    // Five sent before it, its own the sixth.
    let follow = press_follow(app(1), "game:1", false, 5, None);
    for (start, own) in [(4, false), (5, false), (6, true), (0, true)] {
        assert_eq!(follow.owns(&up(start), 6).is_some(), own, "{start}");
        assert_eq!(follow.answered(&up(start), 6), !own, "{start}");
    }
}

/// Two rejoins in a row refused in the same words, the ended session still on record: each is
/// answered by its own action (#304).
#[test]
fn two_equal_refusals_in_a_row_both_answer() {
    let mut state = signed_in_library(&[(1, "Rally Forever")]);
    state.session = Some(session_for(
        app(1),
        Some(Uuid::from_u128(0x50)),
        PlaybackPhase::Stopped,
        1,
        LaunchProgress::default(),
    ));
    let mut pending = PendingLaunches::default();
    let mut launches = Launches::<&'static str>::default();
    for sent_before in [1, 2] {
        let _ = pending.press_resume(
            Uuid::from_u128(0x50),
            app(1),
            Resume::Rejoin,
            sent_before,
            &state,
        );
        let press = pending.take_press().unwrap();
        assert_eq!(press.sent_before, sent_before);
        launches.absorb(press, Some(&state), "home", 100, 7, 250);
        let before = launches.follow(&state, sent_before, 200, 7, 250, || "", |_, _| true);
        assert_eq!(before.held, None, "still out");
        assert!(launches.loader_up());
        state.problem = Some(problem(
            ProblemKind::InvalidAction,
            "that session is no longer available to resume",
        ));
        let after = launches.follow(&state, sent_before + 1, 300, 7, 250, || "", |_, _| true);
        assert!(matches!(after.held, Some(Ending::Card(_))), "{after:?}");
        assert!(!launches.loader_up());
    }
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

/// A connection that failed while relays were left out says so in one more sentence, on the
/// failure card and on the could-not-rejoin card. Any other ending, and a failure with nothing
/// left out, keep their words.
#[test]
fn a_failed_connection_says_that_relays_were_left_out() {
    use crate::relay::{RelaySummary, TcpRelaysOff};
    let choice = LaunchChoice::ServerDefault;
    let mut state = library_state(&[(1, "Rally Forever")]);
    state.problem = Some(problem(ProblemKind::Media, "no path to the host"));
    let message = |state: &PlayerState, rejoin: bool| {
        let Some(Ending::Card(card)) = ending(state, app(1), None, &choice, rejoin) else {
            panic!("expected a card");
        };
        card.failure.message
    };
    let (plain, plain_rejoin) = (message(&state, false), message(&state, true));

    state.connection.relays = RelaySummary {
        udp: 1,
        skipped: Some(TcpRelaysOff::Runtime),
        ..Default::default()
    };
    assert_eq!(message(&state, false), plain, "it did not fail to connect");
    state.connection.failed = true;
    let runtime =
        "TCP relays are disabled on this build's media runtime, and some networks need one.";
    assert_eq!(message(&state, false), format!("{plain} {runtime}"));
    assert_eq!(message(&state, true), format!("{plain_rejoin} {runtime}"));
    state.connection.relays.skipped = Some(TcpRelaysOff::Setting);
    assert_eq!(
        message(&state, false),
        format!("{plain} TCP relays are disabled by your setting, and some networks need one.")
    );
    state.connection.relays.skipped = None;
    assert_eq!(message(&state, false), plain);
    state.connection.relays.unusable = Some(crate::relay::Unusable::Relays);
    assert_eq!(
        message(&state, false),
        format!(
            "{plain} None of the relays the server gave could be used, and some networks need one."
        )
    );
    state.connection.relays.unusable = None;

    state.connection.relays.skipped = Some(TcpRelaysOff::Setting);
    state.problem = Some(problem(ProblemKind::HostLost, "gone"));
    assert!(!message(&state, false).contains("TCP relays"));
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
    sent_before: u64,
    stale: Option<ActiveSession>,
) -> Follow<O> {
    Follow::from_press(
        FollowPress {
            app_id,
            choice: LaunchChoice::ServerDefault,
            resume,
            origin,
            sent_before,
            stale,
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
    let mut follow = press_follow(app(1), "game:1", false, 5, None);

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
            sent_before: 0,
            stale: None,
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
fn follow_owns_and_answered_wait_for_their_own_action_and_check_identity() {
    let mut stale = pending_session(app(1));
    stale.progress.launch = 3;
    let new_problem = problem(ProblemKind::NoHost, "busy");
    let follow = press_follow(app(1), "origin", false, 5, Some(stale.clone()));

    // Its action has not finished: neither owned nor answered.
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

    // The session of the press after it: not owned, and the answer.
    let refused = PlayerState {
        session: Some(stale),
        problem: Some(new_problem),
        ..PlayerState::default()
    };
    assert!(follow.owns(&refused, 6).is_none());
    assert!(!follow.answered(&refused, 5));
    assert!(follow.answered(&refused, 6));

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
    let mut follow = press_follow(app(1), "game:1", false, 0, None);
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
    let mut resume_follow = press_follow(app(1), "home:continue", true, 2, None);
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
    let mut launch_follow = press_follow(app(2), "library:tile:2", false, 0, None);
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
    let mut follow = press_follow(app(1), "game:1", false, 0, None);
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

/// C17: a pending launch cancelled, then observed with no session, holds no view and no loader,
/// and is over once core is done with it.
#[test]
fn follow_cancelled_pending_observed_with_no_session_holds_no_view() {
    let mut follow = press_follow(app(1), "game:1", false, 5, None);
    assert!(follow.loader_up());
    assert_eq!(
        follow.cancel(),
        Some(CancelPlan {
            detach_only: false,
            origin: "game:1",
        })
    );

    let empty = PlayerState::default();
    for (finished, now_ms, ended) in [
        (4, 1_100, false),
        (5, 1_000 + loader::LaunchPhase::Host.stall_ms(), false),
        (6, 200_000, true),
    ] {
        assert_eq!(
            follow.observe(&empty, finished, "Rally Forever", now_ms),
            FollowUpdate {
                changed: ended,
                ended,
            },
            "finished {finished}"
        );
        assert!(follow.is_cancelled());
        assert_eq!(follow.view(), None);
        assert!(!follow.loader_up());
        assert!(!follow.covers_launch());
    }
}

/// C32: `mark_cancelled` while Pending and while Bound drops the view and the loader.
#[test]
fn follow_mark_cancelled_while_pending_or_bound_drops_the_view() {
    // Pending.
    let mut pending = press_follow(app(1), "game:1", false, 0, None);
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
    let mut bound = press_follow(app(1), "game:1", false, 0, None);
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
    let mut follow = press_follow(app(1), "game:1", false, 0, None);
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

/// C16: `observe` with a problem and no session ends the launch once its action has finished.
#[test]
fn follow_observe_with_a_problem_and_no_session_ends_the_launch() {
    let answer = PlayerState {
        problem: Some(problem(ProblemKind::NoHost, "all hosts busy")),
        ..PlayerState::default()
    };

    // Its action has not finished: another's problem; the pending view stays.
    let mut follow = press_follow(app(1), "game:1", false, 5, None);
    assert_eq!(
        follow.observe(&answer, 5, "Rally Forever", 1_000),
        FollowUpdate {
            changed: false,
            ended: false,
        }
    );
    assert_eq!(follow.state(), FollowState::Pending);
    assert!(follow.loader_up());

    // Finished: ended, not cancelled, view dropped.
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
    let mut cancelled = press_follow(app(1), "game:1", false, 5, None);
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

// --- Launches<O> owner tests ---------------------------------------------------------------------

fn make_press(app_id: Uuid, sent_before: u64, now_ms: u64, seed: u64) -> FollowPress<&'static str> {
    FollowPress {
        app_id,
        choice: LaunchChoice::Profile {
            profile_id: "1080p60".into(),
            codec: Some(PlayerCodec::H265),
            risky: false,
        },
        resume: false,
        origin: "home",
        sent_before,
        stale: None,
        started_ms: now_ms,
        now_ms,
        seed,
        handoff_ms: 250,
    }
}

#[test]
fn launches_follow_holds_card_arms_and_maps_card_back_exits() {
    let mut launches = Launches::<&'static str>::default();
    let seed = launches.next_loader_seed(42);
    launches.follow_press(make_press(app(1), 0, 1_000, seed), Some("Rally Forever"));
    assert!(launches.loader_up());

    // Bind to starting session, then fail with Media.
    let mut starting = library_state(&[(1, "Rally Forever")]);
    starting.session = Some(session_for(
        app(1),
        Some(Uuid::from_u128(0x11)),
        PlaybackPhase::Starting,
        1,
        LaunchProgress::default(),
    ));
    let _ = launches.follow(&starting, 1, 1_100, 42, 250, || "home", |_, _| false);

    let media = problem(ProblemKind::Media, "stream dropped");
    let mut failed = starting.clone();
    failed.session.as_mut().unwrap().phase = PlaybackPhase::Failed;
    failed.problem = Some(media.clone());

    let update = launches.follow(&failed, 2, 2_000, 42, 250, || "home", |_, _| false);
    assert!(update.changed);
    assert!(!update.wound_down);
    assert!(matches!(update.held, Some(Ending::Card(_))));
    assert!(launches.following().is_none());
    assert!(launches.card().is_some());
    assert!(launches.problem_represented(&media));

    // Armed boundary: disarmed before 2_000 + CARD_ARM_MS, armed at exact boundary.
    assert!(launches.card_armed(2_000).is_err());
    assert!(launches.card_armed(2_000 + CARD_ARM_MS - 1).is_err());
    assert!(launches.card_armed(2_000 + CARD_ARM_MS).is_ok());

    // card_back with unchanged problem dispatches DismissProblem and returns to game.
    assert_eq!(
        launches.card_back(Some(&failed)),
        Some(CardBack {
            exit: Exit::ReturnToGame(app(1)),
            dismiss_problem: true,
        })
    );
    assert!(launches.card().is_none());
    assert!(!launches.problem_represented(&media));
    assert_eq!(launches.card_back(Some(&failed)), None);

    // Check every CardKind exit mapping and the changed-problem DismissProblem guard.
    for (kind, expected_exit) in [
        (CardKind::Failure, Exit::ReturnToGame(app(2))),
        (CardKind::RejoinExpired, Exit::ReturnToGame(app(2))),
        (CardKind::TakenOver, Exit::Home),
        (CardKind::HostLost, Exit::Library),
    ] {
        let p_old = problem(ProblemKind::HostLost, "old");
        let p_new = problem(ProblemKind::Control, "new");
        let card = HeldCard {
            app_id: app(2),
            session_id: Some(Uuid::from_u128(0x22)),
            failure: Failure {
                title: "t".into(),
                message: "m".into(),
                detail: None,
                log_tail: None,
                retryable: kind != CardKind::TakenOver,
                kind,
            },
            details_open: false,
            choice: LaunchChoice::ServerDefault,
            copied_until: None,
            armed_at_ms: 0,
        };
        assert!(launches.hold_pending_card(card, Some(p_old), 5_000));
        let changed_state = PlayerState {
            problem: Some(p_new),
            ..PlayerState::default()
        };
        assert_eq!(
            launches.card_back(Some(&changed_state)),
            Some(CardBack {
                exit: expected_exit,
                dismiss_problem: false,
            })
        );
    }
}

#[test]
fn launches_card_retry_take_back_copy_and_toggle_details() {
    let mut launches = Launches::<&'static str>::default();
    assert_eq!(launches.card_retry(), Err("no failure card"));
    assert_eq!(launches.take_back(None), Err("no card"));
    assert!(!launches.card_toggle_details());

    // Non-retryable card refuses card_retry.
    let sid = Uuid::from_u128(0x33);
    let taken_problem = problem(ProblemKind::TakenOver, "taken over");
    let taken_card = HeldCard {
        app_id: app(1),
        session_id: Some(sid),
        failure: Failure {
            title: "Taken over".into(),
            message: "Elsewhere".into(),
            detail: Some("4410".into()),
            log_tail: None,
            retryable: false,
            kind: CardKind::TakenOver,
        },
        details_open: false,
        choice: LaunchChoice::ServerDefault,
        copied_until: None,
        armed_at_ms: 0,
    };
    assert!(launches.hold_pending_card(taken_card.clone(), Some(taken_problem.clone()), 1_000));
    // Second hold_pending_card is a no-op while a card is already held.
    assert!(!launches.hold_pending_card(taken_card, Some(taken_problem.clone()), 1_500));
    assert_eq!(launches.card_retry(), Err("this failure cannot be retried"));

    // Details toggle and copy + Copied expiry boundary.
    assert!(launches.card_toggle_details());
    assert!(launches.card().unwrap().details_open);
    let state = PlayerState {
        problem: Some(taken_problem.clone()),
        ..library_state(&[(1, "Rally Forever")])
    };
    let copied = launches
        .copy_card_details(&state, 3_000)
        .expect("details text");
    assert!(copied.contains("Rally Forever"));
    assert_eq!(
        launches.card().unwrap().copied_until,
        Some(3_000 + loader::COPIED_MS)
    );
    let before = launches.follow(
        &state,
        1,
        3_000 + loader::COPIED_MS - 1,
        0,
        250,
        || "home",
        |_, _| false,
    );
    assert!(!before.changed);
    assert!(launches.card().unwrap().copied_until.is_some());
    let at = launches.follow(
        &state,
        1,
        3_000 + loader::COPIED_MS,
        0,
        250,
        || "home",
        |_, _| false,
    );
    assert!(at.changed);
    assert_eq!(launches.card().unwrap().copied_until, None);

    // take_back succeeds and restore_card puts both the card and represented back.
    let plan = launches.take_back(Some(&state)).expect("take back");
    assert_eq!(plan.session_id, sid);
    assert_eq!(plan.app_id, app(1));
    assert!(plan.dismiss_problem);
    assert!(launches.card().is_none());
    assert!(!launches.problem_represented(&taken_problem));
    launches.restore_card(plan.card);
    assert!(launches.card().is_some());
    assert!(launches.problem_represented(&taken_problem));

    // Retryable card: card_retry takes card and clears represented; restore_card puts card back.
    launches.reset();
    let media_problem = problem(ProblemKind::Media, "lost");
    let retryable_card = HeldCard {
        app_id: app(2),
        session_id: Some(sid),
        failure: Failure {
            title: "Failed".into(),
            message: "lost".into(),
            detail: None,
            log_tail: None,
            retryable: true,
            kind: CardKind::Failure,
        },
        details_open: false,
        choice: LaunchChoice::PyroWave {
            profile_id: "ultra".into(),
        },
        copied_until: None,
        armed_at_ms: 0,
    };
    assert!(launches.hold_pending_card(retryable_card, Some(media_problem.clone()), 1_000));
    assert_eq!(
        launches.take_back(None),
        Err("only a taken-over session can be taken back")
    );
    let card = launches.card_retry().expect("retryable");
    assert!(launches.card().is_none());
    assert!(!launches.problem_represented(&media_problem));
    assert_eq!(
        card.choice(),
        &LaunchChoice::PyroWave {
            profile_id: "ultra".into(),
        }
    );
    launches.restore_card(card);
    assert!(launches.card().is_some());
    assert!(launches.problem_represented(&media_problem));
}

/// No server refusal dismisses itself: every one `launch_toast` accepts is an error, a warning or
/// has an action, stays past `TOAST_MS`, and goes once core clears its problem.
#[test]
fn every_refusal_toast_stays_until_core_clears_its_problem() {
    use LaunchOutcomeKind as Kind;
    let kinds = [
        Kind::SessionQuotaExceeded,
        Kind::NoHostAvailable,
        Kind::CapacityExhausted,
        Kind::SteamRestarting,
        Kind::HostNotReady,
        Kind::CompatToolMissing,
        Kind::HomeHostUnavailable,
        Kind::HomeInUse,
        Kind::PreviousSessionClosing,
    ];
    // A new refusal code does not compile here until it is added to `kinds` too.
    for kind in kinds {
        match kind {
            Kind::SessionQuotaExceeded
            | Kind::NoHostAvailable
            | Kind::CapacityExhausted
            | Kind::SteamRestarting
            | Kind::HostNotReady
            | Kind::CompatToolMissing
            | Kind::HomeHostUnavailable
            | Kind::HomeInUse
            | Kind::PreviousSessionClosing => {}
        }
    }
    let reasons = [
        None,
        Some(HomeInUseReason::SteamGameRunning),
        Some(HomeInUseReason::SteamLibraryOpenInDesktop),
    ];
    // Each case is the problem and, where it takes one to be a refusal, the session's phase.
    let mut refusals = Vec::new();
    for kind in kinds {
        for reason in reasons {
            for retryable in [false, true] {
                let refusal = PlayerProblem {
                    launch_refusal: Some(kind),
                    home_in_use_reason: reason,
                    retryable,
                    ..problem(ProblemKind::Control, "refused")
                };
                refusals.push((refusal, None));
            }
        }
    }
    // Refusals with no code: an old client, and what only the problem kind marks as a refusal.
    for kind in [
        ProblemKind::Compatibility,
        ProblemKind::NoHost,
        ProblemKind::QuotaExceeded,
        ProblemKind::SessionInUse,
    ] {
        for retryable in [false, true] {
            let refusal = PlayerProblem {
                retryable,
                ..problem(kind.clone(), "refused")
            };
            refusals.push((refusal, None));
        }
    }
    // A rejected session with no code: only its phase marks the problem as a refusal.
    for retryable in [false, true] {
        let refusal = PlayerProblem {
            retryable,
            ..problem(ProblemKind::Control, "refused")
        };
        refusals.push((refusal, Some(PlaybackPhase::Rejected)));
    }

    for (refusal, phase) in refusals {
        let state = PlayerState {
            problem: Some(refusal.clone()),
            session: phase.map(|phase| ActiveSession {
                phase,
                ..pending_session(app(1))
            }),
            ..library_state(&[(1, "Rally Forever")])
        };
        let Some(Ending::Toast(toast)) =
            ending(&state, app(1), None, &LaunchChoice::ServerDefault, false)
        else {
            panic!("expected a toast for {refusal:?}");
        };
        assert!(
            toast.toast.variant != ToastVariant::Info || toast.toast.action.is_some(),
            "{refusal:?}"
        );

        let mut launches = Launches::<&'static str>::default();
        assert!(launches.hold_pending_toast(toast, Some(refusal.clone())));
        let later = launches.follow(
            &state,
            1,
            loader::TOAST_MS * 10,
            0,
            250,
            || "home",
            |_, _| false,
        );
        assert!(!later.changed, "{refusal:?}");
        assert!(launches.toast().is_some(), "{refusal:?}");

        let cleared = launches.follow(
            &PlayerState::default(),
            2,
            loader::TOAST_MS * 10,
            0,
            250,
            || "home",
            |_, _| false,
        );
        assert!(cleared.changed, "{refusal:?}");
        assert!(launches.toast().is_none(), "{refusal:?}");
        assert!(!launches.problem_represented(&refusal), "{refusal:?}");
    }
}

#[test]
fn launches_toast_dismiss_and_actions() {
    let mut launches = Launches::<&'static str>::default();
    assert_eq!(
        launches.toast_dismiss(None),
        ToastDismiss {
            dismissed: false,
            dismiss_problem: false,
        }
    );
    assert_eq!(launches.toast_action(None), Err("no toast"));

    // Nothing to press and no server words: no action, no Details.
    let old = problem(ProblemKind::Compatibility, "");
    let old_toast = ShownToast {
        toast: loader::launch_toast(&old, "Rally Forever"),
        details_open: false,
        app_id: app(1),
        choice: LaunchChoice::ServerDefault,
        session_id: None,
    };
    assert!(launches.hold_pending_toast(old_toast, Some(old)));
    assert!(!launches.toast_toggle_details(), "no detail to toggle");
    assert_eq!(
        launches.toast_action(None),
        Err("this refusal has no action")
    );
    assert!(launches.toast_dismiss(None).dismissed);

    // Danger + TryAgain: keeps represented across a refused TryAgain until
    // toast_retry_succeeded().
    let refusal = PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
        ..problem(ProblemKind::NoHost, "all busy")
    };
    let try_again_toast = ShownToast {
        toast: loader::launch_toast(&refusal, "Rally Forever"),
        details_open: false,
        app_id: app(1),
        choice: LaunchChoice::ServerDefault,
        session_id: None,
    };
    assert!(launches.hold_pending_toast(try_again_toast, Some(refusal.clone())));
    assert!(launches.toast_toggle_details());
    assert!(launches.toast().unwrap().details_open);

    let refusal_state = PlayerState {
        problem: Some(refusal.clone()),
        ..PlayerState::default()
    };
    // TryAgain keeps represented; restore_toast puts it back; toast_retry_succeeded clears it.
    let ToastActionPlan::TryAgain {
        app_id: retry_app,
        toast,
        ..
    } = launches
        .toast_action(Some(&refusal_state))
        .expect("TryAgain")
    else {
        panic!("expected TryAgain");
    };
    assert_eq!(retry_app, app(1));
    assert!(launches.toast().is_none());
    assert!(launches.problem_represented(&refusal));
    launches.restore_toast(toast);
    assert!(launches.toast().is_some());
    assert!(launches.problem_represented(&refusal));
    let _ = launches
        .toast_action(Some(&refusal_state))
        .expect("TryAgain again");
    launches.toast_retry_succeeded();
    assert!(!launches.problem_represented(&refusal));

    // OpenSession consumes represented and reports dismiss_problem.
    let sid = Uuid::from_u128(0x77);
    let in_use = PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::HomeInUse),
        session_id: Some(sid),
        ..problem(ProblemKind::SessionInUse, "running")
    };
    let open_toast = ShownToast {
        toast: loader::launch_toast(&in_use, "Rally Forever"),
        details_open: false,
        app_id: app(1),
        choice: LaunchChoice::ServerDefault,
        session_id: Some(sid),
    };
    assert!(launches.hold_pending_toast(open_toast, Some(in_use.clone())));
    let in_use_state = PlayerState {
        problem: Some(in_use),
        ..PlayerState::default()
    };
    assert_eq!(
        launches.toast_action(Some(&in_use_state)),
        Ok(ToastActionPlan::OpenSession {
            session_id: Some(sid),
            dismiss_problem: true,
        })
    );
    assert!(launches.toast().is_none());

    // Shell-refused toast dismisses without DismissProblem.
    launches.set_refused("Rally Forever", "a launch is already out");
    assert!(launches.refused().is_some());
    assert_eq!(
        launches.toast_dismiss(Some(&in_use_state)),
        ToastDismiss {
            dismissed: true,
            dismiss_problem: false,
        }
    );
    assert!(launches.refused().is_none());
}

#[test]
fn launches_unsolicited_session_end_session_rejoin_expired_and_reset() {
    let mut launches = Launches::<&'static str>::default();

    // hold_rejoin_expired arms after CARD_ARM_MS with ServerDefault.
    let sid = Uuid::from_u128(0x88);
    let failure = launches.hold_rejoin_expired(sid, app(2), 4_000);
    assert_eq!(failure.kind, CardKind::RejoinExpired);
    let card = launches.card().expect("rejoin expired card");
    assert_eq!(card.choice, LaunchChoice::ServerDefault);
    assert_eq!(card.armed_at_ms, 4_000 + CARD_ARM_MS);
    assert!(launches.card_armed(4_000 + CARD_ARM_MS - 1).is_err());
    assert!(launches.card_armed(4_000 + CARD_ARM_MS).is_ok());

    // Unsolicited session adopts via Follow::from_session and clears the held card.
    let mut playing = library_state(&[(1, "Rally Forever")]);
    playing.session = Some(session_for(
        app(1),
        Some(Uuid::from_u128(0x99)),
        PlaybackPhase::Playing,
        1,
        all_signals_progress(),
    ));
    let update = launches.follow(&playing, 1, 5_000, 10, 250, || "library", |_, _| false);
    assert!(update.changed);
    assert!(launches.card().is_none());
    assert!(launches.following().is_some());

    // end_session only cancels when shown_app matches the followed app.
    assert!(!launches.end_session(Some(app(2))));
    assert!(!launches.end_session(None));
    assert!(launches.end_session(Some(app(1))));

    // Cancelled launch ending sets wound_down: true.
    let empty = library_state(&[(1, "Rally Forever")]);
    let ended = launches.follow(&empty, 2, 5_100, 10, 250, || "library", |_, _| false);
    assert!(ended.changed);
    assert!(ended.wound_down);
    assert!(launches.following().is_none());

    // reset drops toast/refused/card/represented/following while keeping the seed counter.
    let seed_before = launches.next_loader_seed(10);
    launches.set_refused("Rally Forever", "busy");
    let _ = launches.hold_rejoin_expired(sid, app(2), 6_000);
    launches.reset();
    assert!(launches.card().is_none());
    assert!(launches.toast().is_none());
    assert!(launches.refused().is_none());
    assert!(launches.following().is_none());
    assert_eq!(
        launches.next_loader_seed(10),
        seed_before,
        "reset preserves the launch seed counter"
    );
}

// --- Press & PendingLaunches ---------------------------------------------------------------------

fn signed_in_library(entries: &[(u128, &str)]) -> PlayerState {
    let mut state = library_state(entries);
    state.authentication = AuthenticationState::SignedIn {
        account: crate::player::Account {
            id: Uuid::from_u128(0xacc0),
            email: "player@example.test".into(),
            username: "player".into(),
        },
        expires_at_unix_ms: None,
        expiry: crate::player::TokenExpiry::Fresh,
    };
    state
}

#[test]
fn pending_launches_press_launch_and_resume_return_dispatches_and_capture_stale() {
    let mut pending = PendingLaunches::default();
    let mut state = signed_in_library(&[(1, "Rally Forever"), (2, "Orbital Garden")]);
    let old_session = session_for(
        app(1),
        Some(Uuid::from_u128(0x50)),
        PlaybackPhase::Failed,
        3,
        LaunchProgress::default(),
    );
    state.session = Some(old_session.clone());

    let choice = LaunchChoice::Profile {
        profile_id: "1080p60".into(),
        codec: Some(PlayerCodec::H265),
        risky: false,
    };
    let action = pending.press_launch(app(2), choice.clone(), true, 10, &state);
    assert_eq!(
        action,
        PlayerAction::LaunchWithCodec {
            app_id: app(2),
            profile_id: "1080p60".into(),
            microphone: true,
            codec: PlayerCodec::H265,
        }
    );
    assert!(pending.has_press());
    let press = pending.press().expect("recorded launch press");
    assert_eq!(press.app_id, app(2));
    assert_eq!(press.choice, choice);
    assert_eq!(press.sent_before, 10);
    assert_eq!(press.stale.as_ref(), Some(&old_session));
    assert_eq!(press.shown_ms.get(), None);
    assert_eq!(press.resume, None);

    // Resume captures session id and returns [DiscoverSessions, ReattachTo/RejoinTo].
    let sid = Uuid::from_u128(0x77);
    let actions = pending.press_resume(sid, app(1), Resume::Continue, 11, &state);
    assert_eq!(
        actions,
        [
            PlayerAction::DiscoverSessions,
            PlayerAction::ReattachTo(sid)
        ]
    );
    let resume_press = pending.press().expect("recorded resume press");
    assert_eq!(resume_press.app_id, app(1));
    assert_eq!(resume_press.choice, LaunchChoice::ServerDefault);
    assert_eq!(resume_press.resume, Some(sid));
    assert_eq!(resume_press.stale.as_ref(), Some(&old_session));
    assert_eq!(resume_press.sent_before, 11);

    let rejoin_actions = pending.press_resume(sid, app(1), Resume::Rejoin, 12, &state);
    assert_eq!(
        rejoin_actions,
        [PlayerAction::DiscoverSessions, PlayerAction::RejoinTo(sid)]
    );
}

#[test]
fn pending_launches_queue_wind_down_cancel_and_reset() {
    let mut pending = PendingLaunches::default();
    let choice = LaunchChoice::PyroWave {
        profile_id: "ultra".into(),
    };

    // Cannot queue when not winding down.
    assert!(!pending.is_winding_down());
    assert!(!pending.queue_if_winding_down(app(2), choice.clone()));
    assert!(pending.queued().is_none());

    // Begin wind-down -> queue succeeds, take_ready_queued stays None while winding down.
    pending.begin_wind_down();
    assert!(pending.is_winding_down());
    assert!(pending.queue_if_winding_down(app(2), choice.clone()));
    assert_eq!(
        pending.queued(),
        Some(&QueuedPress {
            app_id: app(2),
            choice: choice.clone(),
        })
    );
    assert_eq!(pending.take_ready_queued(), None);

    // Cancelling the queued press drops it while keeping `winding_down` intact.
    assert_eq!(pending.cancel_queued(), Some(app(2)));
    assert!(pending.queued().is_none());
    assert!(pending.is_winding_down());
    assert_eq!(pending.cancel_queued(), None);

    // A second queued press waits until `wound_down()`, then `take_ready_queued()` returns it once.
    assert!(pending.queue_if_winding_down(app(3), choice.clone()));
    assert_eq!(pending.take_ready_queued(), None);
    pending.wound_down();
    assert!(!pending.is_winding_down());
    assert_eq!(
        pending.take_ready_queued(),
        Some(QueuedPress {
            app_id: app(3),
            choice: choice.clone(),
        })
    );
    assert_eq!(pending.take_ready_queued(), None);

    // A Continue playing takes the place of what was winding down.
    let state = signed_in_library(&[(1, "Rally Forever")]);
    pending.begin_wind_down();
    let _ = pending.press_resume(app(9), app(1), Resume::Continue, 0, &state);
    assert!(!pending.is_winding_down());

    // Reset clears press, queued, and winding_down.
    let state = signed_in_library(&[(1, "Rally Forever")]);
    pending.begin_wind_down();
    assert!(pending.queue_if_winding_down(app(1), LaunchChoice::ServerDefault));
    let _ = pending.press_launch(app(1), LaunchChoice::ServerDefault, false, 1, &state);
    pending.reset();
    assert!(!pending.has_press());
    assert!(pending.queued().is_none());
    assert!(!pending.is_winding_down());
}

#[test]
fn press_shown_ms_and_xor_seed_match_across_draw_and_absorb_for_two_launches() {
    let base_seed: u64 = 1_700_000_000_007;
    let state = signed_in_library(&[(2, "Orbital Garden")]);
    let mut launches = Launches::<&'static str>::default();
    let mut pending = PendingLaunches::default();

    for (launch_no, t0, advance) in [(1_u64, 1_000_u64, 400_u64), (2_u64, 9_000_u64, 850_u64)] {
        let _ = pending.press_launch(
            app(2),
            LaunchChoice::ServerDefault,
            false,
            launch_no,
            &state,
        );

        // First draw through `pending_loader` stamps `shown_ms` via interior mutability.
        let (shown_app, first) = launches
            .pending_loader(&pending, &state, launch_no, t0, base_seed, |_, _| false)
            .expect("pending loader on first draw");
        assert_eq!(shown_app, app(2));
        assert_eq!(first.elapsed_ms, 0);
        assert_eq!(pending.press().unwrap().shown_ms.get(), Some(t0));

        // Second draw at t0 + advance reflects elapsed from t0 (both pending_loader and press_loader_for).
        let (_, before_absorb) = launches
            .pending_loader(
                &pending,
                &state,
                launch_no,
                t0 + advance,
                base_seed,
                |_, _| false,
            )
            .expect("pending loader after advance");
        assert_eq!(before_absorb.elapsed_ms, advance);
        let via_asked = launches
            .press_loader_for(&pending, &state, app(2), t0 + advance, base_seed)
            .expect("press_loader_for matching app");
        assert_eq!(via_asked, before_absorb);
        assert_eq!(
            launches.press_loader_for(&pending, &state, app(9), t0 + advance, base_seed),
            None
        );

        // Absorb carries the exact `shown_ms` start time and `base_seed ^ launch_no` seed.
        let press = pending.take_press().expect("unabsorbed press");
        launches.absorb(press, Some(&state), "home", t0 + advance, base_seed, 250);
        let after_absorb = launches
            .following()
            .and_then(Follow::view)
            .cloned()
            .expect("followed loader view");
        assert_eq!(before_absorb, after_absorb);

        // Observing a booting session uses `base_seed ^ launch_no`.
        let mut booting = state.clone();
        booting.session = Some(session_for(
            app(2),
            Some(Uuid::from_u128(launch_no as u128)),
            PlaybackPhase::WaitingForFirstFrame,
            launch_no,
            LaunchProgress {
                signaling_open: true,
                peer_connected: true,
                first_frame: true,
                host_assigned: true,
                server_running: true,
                app_booting: true,
                app_presented: false,
                launch: launch_no,
                ..LaunchProgress::default()
            },
        ));
        let _ = launches.follow(
            &booting,
            launch_no + 1,
            t0 + advance + 50,
            base_seed,
            250,
            || "home",
            |_, _| false,
        );
        let expected_line = Loader::new(t0, base_seed ^ launch_no)
            .observe(
                booting.session.as_ref().unwrap(),
                "Orbital Garden",
                t0 + advance + 50,
            )
            .line;
        assert_eq!(
            launches.following().and_then(Follow::view).unwrap().line,
            expected_line,
            "launch {launch_no}: XOR seed base_seed ^ {launch_no}"
        );

        // End launch cleanly before next iteration.
        let _ = launches.cancel();
        let mut stopped = state.clone();
        stopped.session = Some(session_for(
            app(2),
            Some(Uuid::from_u128(launch_no as u128)),
            PlaybackPhase::Stopped,
            launch_no,
            LaunchProgress::default(),
        ));
        let ended = launches.follow(
            &stopped,
            launch_no + 2,
            t0 + advance + 100,
            base_seed,
            250,
            || "home",
            |_, _| false,
        );
        assert!(ended.wound_down);
    }
}

#[test]
fn pending_loader_ending_now_and_card_shown_respect_signed_in_queued_and_stale() {
    let base_seed = 42_u64;
    let launches = Launches::<&'static str>::default();
    let mut pending = PendingLaunches::default();

    // Signed out: ending_now, card_shown, and pending_loader all return None.
    let mut signed_out = library_state(&[(2, "Orbital Garden")]);
    signed_out.problem = Some(problem(ProblemKind::Media, "crash"));
    let _ = pending.press_launch(app(2), LaunchChoice::ServerDefault, false, 1, &signed_out);
    assert!(launches
        .ending_now(&pending, &signed_out, 2, |_, _| false)
        .is_none());
    assert!(launches
        .card_shown(&pending, &signed_out, 2, |_, _| false)
        .is_none());
    assert!(launches
        .pending_loader(&pending, &signed_out, 2, 100, base_seed, |_, _| false)
        .is_none());

    // Signed in, the press's action not finished: what is on record is no answer.
    let mut stale_state = signed_in_library(&[(2, "Orbital Garden")]);
    stale_state.session = Some(session_for(
        app(2),
        Some(Uuid::from_u128(0x11)),
        PlaybackPhase::Failed,
        1,
        LaunchProgress::default(),
    ));
    stale_state.problem = Some(problem(ProblemKind::Media, "earlier failure"));
    let _ = pending.press_launch(app(2), LaunchChoice::ServerDefault, false, 5, &stale_state);
    assert!(launches
        .ending_now(&pending, &stale_state, 5, |_, _| false)
        .is_none());
    assert!(launches
        .card_shown(&pending, &stale_state, 5, |_, _| false)
        .is_none());
    assert!(launches
        .pending_loader(&pending, &stale_state, 5, 500, base_seed, |_, _| false)
        .is_some());

    // Finished with a failure: the answer to the unabsorbed press -> card_shown returns it, pending_loader hides.
    let mut new_fail = stale_state.clone();
    new_fail.problem = Some(problem(ProblemKind::Media, "brand new failure"));
    let card = launches
        .card_shown(&pending, &new_fail, 7, |_, _| false)
        .expect("new failure answers unabsorbed press");
    assert_eq!(card.app_id, app(2));
    assert_eq!(card.failure.kind, CardKind::Failure);
    assert!(launches
        .pending_loader(&pending, &new_fail, 7, 600, base_seed, |_, _| false)
        .is_none());

    // Queued press shows its loader with base_seed while no non-cancelled session is on screen.
    let _ = pending.take_press();
    pending.begin_wind_down();
    assert!(pending.queue_if_winding_down(app(2), LaunchChoice::ServerDefault));
    let clean = signed_in_library(&[(2, "Orbital Garden")]);
    let (queued_app, queued_view) = launches
        .pending_loader(&pending, &clean, 8, 700, base_seed, |_, _| false)
        .expect("queued launch shows pending loader");
    assert_eq!(queued_app, app(2));
    assert_eq!(queued_view.title, "Starting Orbital Garden");
    assert_eq!(queued_view.elapsed_ms, 0);
}
