//! The session lifecycle on the model (U9): Continue playing, a takeover and Take back, a lost
//! host, a rejoin that runs out, and End session's summary. Every state names where focus goes.

use super::*;
use crate::elements;
use crate::model::lifecycle::{CardKind, State};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use quasar_client_core::player::{
    LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind, RecordLaunch, ServerFailure,
    ServerSessionState, SessionEndReason, SessionRecord, StreamDescription,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;

pub(super) fn live_record(app: u128) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: uuid::Uuid::from_u128(SESSION),
        app_id: uuid::Uuid::from_u128(app),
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
        started_at_unix_ms: None,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: RecordLaunch::default(),
    }
}

/// Home's state with a session of `app` in `phase` (every launch step done).
fn session_state(app: u128, phase: PlaybackPhase) -> PlayerState {
    let mut state = home_state(&NAMES);
    let mut session = playing().session.expect("a session");
    session.app_id = uuid::Uuid::from_u128(app);
    session.id = Some(uuid::Uuid::from_u128(SESSION));
    session.phase = phase;
    session.server_state = Some(ServerSessionState::Running);
    session.progress = LaunchProgress {
        signaling_open: true,
        peer_connected: true,
        first_frame: true,
        input_open: true,
        host_assigned: true,
        server_running: true,
        launch: 1,
        app_presented: true,
        ..LaunchProgress::default()
    };
    state.session = Some(session);
    state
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

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

/// A session left live at cold start: the stage features it, Play reads Continue playing and
/// takes focus, and one press resumes it (a fresh token through core's `ReattachTo`) under the
/// loader.
#[test]
fn a_live_session_at_cold_start_is_one_press_from_continue_playing() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(3)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(
        count_dispatched(&runtime, "DiscoverSessions") >= 1,
        "asked for at sign-in"
    );
    let crate::screens::HeroPanel::Featured(featured) = hero_of(&rig) else {
        panic!("the stage features the live session");
    };
    assert_eq!(featured.app_id, uuid::Uuid::from_u128(3));
    assert!(featured.resume);
    assert_eq!(featured.action, "Still running on your server");
    let listed = elements::elements(&rig.model.screen());
    assert!(listed
        .iter()
        .any(|e| e.id == elements::HOME_HERO_LAUNCH && e.label.starts_with("Continue playing")));
    let life = rig.model.life();
    assert_eq!(life.state, State::ContinuePlaying);
    assert_eq!(life.focus.as_deref(), Some(elements::HOME_HERO_LAUNCH));
    // The sign-in's focus on the strip went first; then the stage's Play takes it.
    let first = rig.model.take_focus();
    let then = if first == Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.to_owned())) {
        first
    } else {
        rig.model.take_focus()
    };
    assert_eq!(
        then,
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.to_owned())),
        "focus lands on Continue playing"
    );
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(
        count_dispatched(&runtime, "Launch {"),
        0,
        "no second launch"
    );
    assert!(runtime
        .dispatched
        .borrow()
        .iter()
        .any(|action| action == &format!("ReattachTo({})", uuid::Uuid::from_u128(SESSION))));
    assert!(rig.model.loader_up(), "the loader follows the resume");
    assert_eq!(rig.model.life().state, State::Launching);
}

/// The game page of a live session's game says Continue playing too, and its Play resumes.
#[test]
fn the_game_page_of_a_live_game_continues_it() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(1)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1)));
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("the frame");
    };
    let crate::screens::Page::Game(game) = frame.page else {
        panic!("the game page");
    };
    assert_eq!(game.play_label, "Continue playing");
    assert!(game.play_enabled);
    assert_eq!(
        rig.model.life().focus.as_deref(),
        Some(elements::GAME_LAUNCH)
    );
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
}

/// PR #387 review: the palette's ⌘Return on a game with a live session resumes it, as the
/// tile's Play does, rather than launching it again.
#[test]
fn the_palettes_command_return_resumes_a_live_game() {
    use crate::model::library::PaletteCommand;
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(1)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("rally");
    rig.model.palette_command(PaletteCommand::Play);
    assert!(!rig.model.palette_open());
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
    assert_eq!(launches(&runtime), 0);
}

/// Another device took the session: the card says so with Take back focused; Take back resumes
/// it here; Leave goes Home with the session left running.
#[test]
fn a_takeover_offers_take_back_and_leave() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    let mut taken = session_state(1, PlaybackPhase::TakenOver);
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken.clone());
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::TakenOver));
    let life = rig.model.life();
    assert_eq!(life.state, State::TakenOver);
    assert_eq!(
        life.focus.as_deref(),
        Some(elements::LOADER_FAILURE_TAKE_BACK)
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::LOADER_FAILURE_TAKE_BACK.to_owned()
        ))
    );
    assert!(rig
        .model
        .activate(elements::LOADER_FAILURE_TAKE_BACK)
        .is_err());
    rig.clock
        .advance(Duration::from_millis(super::super::lifecycle::CARD_ARM_MS));
    rig.model
        .activate(elements::LOADER_FAILURE_TAKE_BACK)
        .unwrap();
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
    assert!(rig.model.loader_up(), "taken back under the loader");

    // Leave instead: Home, the session not stopped, Continue playing focused once it is offered.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    taken.resumable_sessions = vec![live_record(1)];
    runtime.publish(taken);
    rig.model.tick();
    let stops = count_dispatched(&runtime, "Stop");
    rig.clock
        .advance(Duration::from_millis(super::super::lifecycle::CARD_ARM_MS));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(
        count_dispatched(&runtime, "Stop"),
        stops,
        "Leave stops nothing"
    );
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.to_owned()))
    );
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
}

/// The host went away (the reaper's `host_lost` detail, which core reports as a lost host): the
/// web client's card, Launch again focused (the primary), and Back to library goes to the
/// library.
#[test]
fn a_lost_host_shows_its_card_and_goes_back_to_the_library() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    let mut lost = session_state(1, PlaybackPhase::Failed);
    let mut failure = problem(ProblemKind::HostLost, "the host went away");
    failure.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".into()),
        ..ServerFailure::default()
    }));
    lost.problem = Some(failure);
    runtime.publish(lost);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::HostLost));
    assert_eq!(rig.model.life().state, State::HostLost);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::LOADER_FAILURE_RETRY.to_owned()
        ))
    );
    // The Return still held for the game when the card appeared presses nothing: the card is
    // not armed for its first moment, and stays up with focus where it was.
    let dispatched = count_dispatched(&runtime, "Launch");
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    assert_eq!(card_kind(&rig), Some(CardKind::HostLost));
    assert_eq!(count_dispatched(&runtime, "Launch"), dispatched);
    assert_eq!(rig.model.take_focus(), None, "focus stays on Launch again");
    rig.clock.advance(Duration::from_millis(
        super::super::lifecycle::CARD_ARM_MS - 1,
    ));
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    rig.clock.advance(Duration::from_millis(1));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Library);
}

/// A drop mid-session: the picture's alert counts down the rejoin's time in mono, focus stays on
/// the picture; the session failing while it is rejoined is a rejoin that ran out.
#[test]
fn a_rejoin_counts_down_and_running_out_is_its_own_card() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(5));
    rig.model.tick();
    let mut dropped = session_state(1, PlaybackPhase::Reattaching);
    dropped.session.as_mut().unwrap().background_media_active = true;
    runtime.publish(dropped);
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(4_500));
    rig.model.tick();
    let life = rig.model.life();
    assert_eq!(life.state, State::Rejoining);
    assert_eq!(life.focus.as_deref(), Some(elements::SESSION_VIDEO));
    assert_eq!(life.rejoin_left_ms, Some(115_500));
    let Screen::Session(session) = rig.model.screen() else {
        panic!("still the session");
    };
    let alert = session
        .hud
        .expect("the HUD layer")
        .alerts
        .into_iter()
        .find(|alert| alert.figure.is_some())
        .expect("the rejoin alert");
    assert_eq!(alert.title, "Reconnecting to the control plane");
    assert_eq!(alert.figure.as_deref(), Some("up to 1:56 left"));

    let mut ended = session_state(1, PlaybackPhase::Failed);
    ended.problem = Some(problem(
        ProblemKind::Media,
        "signaling could not be re-attached within 120 s",
    ));
    runtime.publish(ended);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert_eq!(rig.model.life().state, State::RejoinExpired);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::LOADER_FAILURE_RETRY.to_owned()
        ))
    );
}

/// End session: the stop goes out at once (no confirmation), the frame comes back, and the
/// summary of what was played shows over it until it is dismissed or the page is left.
#[test]
fn end_session_stops_at_once_and_leaves_its_summary_until_dismissed() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(42));
    rig.model.tick();
    assert!(rig.model.end_session());
    assert_eq!(count_dispatched(&runtime, "Stop"), 1);
    // Core confirms the stop (`Stopped`, the release answered).
    let mut ended = session_state(1, PlaybackPhase::Stopped);
    // A list read before the end still names it: it is not offered again.
    ended.resumable_sessions = vec![live_record(1)];
    runtime.publish(ended);
    rig.model.tick();
    let life = rig.model.life();
    assert_eq!(life.state, State::Ended);
    let summary = life.summary.expect("the summary");
    assert_eq!(summary.app_name, "Rally Forever");
    assert_eq!(summary.play_ms, 42_000);
    assert_eq!(summary.end_reason, "Ended by you");
    let listed = elements::elements(&rig.model.screen());
    assert!(listed.iter().any(|e| e.id == elements::SUMMARY_DISMISS));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned())),
        "focus lands on the summary's Dismiss"
    );
    rig.model.activate(elements::SUMMARY_DISMISS).unwrap();
    assert!(rig.model.summary().is_none());
    assert_eq!(rig.model.life().state, State::Idle, "not Continue playing");
}

/// #35: a game that closed by itself ends without a card; the summary says the game closed.
#[test]
fn a_game_that_closes_by_itself_leaves_a_summary_saying_so() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(45));
    rig.model.tick();
    let mut ended = session_state(1, PlaybackPhase::Stopped);
    ended.session_end_reason = Some(SessionEndReason::AppExited);
    runtime.publish(ended);
    rig.model.tick();
    let life = rig.model.life();
    assert_eq!(life.state, State::Ended);
    let summary = life.summary.expect("the summary");
    assert_eq!(summary.end_reason, "The game closed");
    assert_eq!(summary.play_ms, 45_000);
    assert_eq!(card_kind(&rig), None);
}

/// #140: the host ended the session for `client_disconnected` (while playing or while in
/// recovery) without raising a problem card: the summary says connection was lost and focus lands
/// on its Dismiss.
#[test]
fn client_disconnected_while_playing_leaves_a_connection_lost_summary() {
    for in_recovery in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
        rig.model.tick();
        rig.clock.advance(Duration::from_secs(30));
        rig.model.tick();
        if in_recovery {
            runtime.publish(session_state(1, PlaybackPhase::Reattaching));
            rig.model.tick();
            rig.clock.advance(Duration::from_secs(15));
            rig.model.tick();
        }
        let _ = rig.model.take_focus();
        let mut ended = session_state(1, PlaybackPhase::Stopped);
        ended.session_end_reason = Some(SessionEndReason::ClientDisconnected);
        runtime.publish(ended);
        rig.model.tick();
        let life = rig.model.life();
        assert_eq!(life.state, State::Ended, "in_recovery={in_recovery}");
        assert_eq!(
            life.focus.as_deref(),
            Some(elements::SUMMARY_DISMISS),
            "in_recovery={in_recovery}"
        );
        let summary = life.summary.expect("the summary");
        assert_eq!(summary.end_reason, "Lost connection to the host");
        assert_eq!(summary.play_ms, if in_recovery { 45_000 } else { 30_000 });
        assert_eq!(card_kind(&rig), None);
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned())),
            "focus lands on the summary's Dismiss (in_recovery={in_recovery})"
        );
    }
}

/// #140: `idle_timeout` while playing (the host's idle reap after peer loss) uses the same
/// connection-lost summary copy and focuses Dismiss.
#[test]
fn idle_timeout_while_playing_leaves_a_connection_lost_summary() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(35));
    rig.model.tick();
    let _ = rig.model.take_focus();
    let mut ended = session_state(1, PlaybackPhase::Stopped);
    ended.session_end_reason = Some(SessionEndReason::IdleTimeout);
    runtime.publish(ended);
    rig.model.tick();
    let life = rig.model.life();
    assert_eq!(life.state, State::Ended);
    assert_eq!(life.focus.as_deref(), Some(elements::SUMMARY_DISMISS));
    let summary = life.summary.expect("the summary");
    assert_eq!(summary.end_reason, "Lost connection to the host");
    assert_eq!(summary.play_ms, 35_000);
    assert_eq!(card_kind(&rig), None);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()))
    );
}

/// #144: a played session that passes through `stopping` (`idle_timeout`, "tearing down") and then
/// lands on the server's terminal `failed` record (mapped by core to `PlaybackPhase::Stopped` with
/// no problem and `server_state: Failed`) lands in `State::Ended` with the "Lost connection to the
/// host" summary and no failure card.
#[test]
fn played_session_ending_via_stopping_idle_timeout_then_failed_shows_connection_lost_summary() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(35));
    rig.model.tick();
    let _ = rig.model.take_focus();

    let mut stopping = session_state(1, PlaybackPhase::Stopping);
    if let Some(session) = stopping.session.as_mut() {
        session.server_state = Some(ServerSessionState::Stopping);
        session.state_detail = Some("tearing down".into());
    }
    stopping.session_end_reason = Some(SessionEndReason::IdleTimeout);
    runtime.publish(stopping);
    rig.model.tick();

    let mut ended = session_state(1, PlaybackPhase::Stopped);
    if let Some(session) = ended.session.as_mut() {
        session.server_state = Some(ServerSessionState::Failed);
    }
    ended.session_end_reason = Some(SessionEndReason::IdleTimeout);
    runtime.publish(ended);
    rig.model.tick();

    let life = rig.model.life();
    assert_eq!(life.state, State::Ended);
    assert_eq!(life.focus.as_deref(), Some(elements::SUMMARY_DISMISS));
    let summary = life.summary.expect("the summary");
    assert_eq!(summary.end_reason, "Lost connection to the host");
    assert_eq!(summary.play_ms, 35_000);
    assert_eq!(card_kind(&rig), None);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()))
    );
}

/// #144: the never-played variant (`idle_timeout` on a session that never reached `Playing`,
/// "idle: transport never established") stays a launch failure card with no end summary.
#[test]
fn never_played_session_ending_via_idle_timeout_failed_shows_failure_card_without_summary() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());

    let mut connecting = session_state(2, PlaybackPhase::Connecting);
    if let Some(session) = connecting.session.as_mut() {
        session.progress.first_frame = false;
        session.progress.app_presented = false;
    }
    runtime.publish(connecting);
    rig.model.tick();

    let mut stopping = session_state(2, PlaybackPhase::Stopping);
    if let Some(session) = stopping.session.as_mut() {
        session.progress.first_frame = false;
        session.progress.app_presented = false;
        session.server_state = Some(ServerSessionState::Stopping);
        session.state_detail = Some("tearing down".into());
    }
    stopping.session_end_reason = Some(SessionEndReason::IdleTimeout);
    runtime.publish(stopping);
    rig.model.tick();

    let mut failed = session_state(2, PlaybackPhase::Failed);
    if let Some(session) = failed.session.as_mut() {
        session.progress.first_frame = false;
        session.progress.app_presented = false;
        session.server_state = Some(ServerSessionState::Failed);
    }
    failed.session_end_reason = Some(SessionEndReason::IdleTimeout);
    failed.problem = Some(problem(
        ProblemKind::Control,
        "idle: transport never established",
    ));
    runtime.publish(failed);
    rig.model.tick();

    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    assert_eq!(rig.model.life().state, State::Failed);
    assert!(rig.model.summary().is_none());
    assert!(rig.model.life().summary.is_none());
}

/// #140: `admin_stopped` leaves the summary saying an administrator ended it.
#[test]
fn admin_stopped_leaves_an_administrator_summary() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(20));
    rig.model.tick();
    let _ = rig.model.take_focus();
    let mut ended = session_state(1, PlaybackPhase::Stopped);
    ended.session_end_reason = Some(SessionEndReason::AdminStopped);
    runtime.publish(ended);
    rig.model.tick();
    let life = rig.model.life();
    assert_eq!(life.state, State::Ended);
    assert_eq!(life.focus.as_deref(), Some(elements::SUMMARY_DISMISS));
    let summary = life.summary.expect("the summary");
    assert_eq!(summary.end_reason, "Ended by an administrator");
    assert_eq!(summary.play_ms, 20_000);
    assert_eq!(card_kind(&rig), None);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()))
    );
}

/// #140: `host_draining` and any unknown/future wire end reason leave the server-ended summary.
#[test]
fn host_draining_and_unknown_wire_reason_leave_a_server_ended_summary() {
    let wire_unknown: quasar_client_core::api::generated::SessionEndReason =
        serde_json::from_str(r#""future_server_reason""#).expect("unknown wire reason decodes");
    assert!(
        matches!(
            wire_unknown,
            quasar_client_core::api::generated::SessionEndReason::Unknown(ref s)
                if s == "future_server_reason"
        ),
        "unknown wire string should decode to Unknown(_): {wire_unknown:?}"
    );
    let mapped_unknown = SessionEndReason::from(&wire_unknown);

    for (label, reason) in [
        ("host_draining", SessionEndReason::HostDraining),
        ("unknown", mapped_unknown),
    ] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
        rig.model.tick();
        rig.clock.advance(Duration::from_secs(25));
        rig.model.tick();
        let _ = rig.model.take_focus();
        let mut ended = session_state(1, PlaybackPhase::Stopped);
        ended.session_end_reason = Some(reason);
        runtime.publish(ended);
        rig.model.tick();
        let life = rig.model.life();
        assert_eq!(life.state, State::Ended, "{label}");
        assert_eq!(
            life.focus.as_deref(),
            Some(elements::SUMMARY_DISMISS),
            "{label}"
        );
        let summary = life.summary.expect("the summary");
        assert_eq!(
            summary.end_reason, "The session was ended by the server",
            "{label}"
        );
        assert_eq!(summary.play_ms, 25_000, "{label}");
        assert_eq!(card_kind(&rig), None, "{label}");
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned())),
            "{label}"
        );
    }
}

/// #140: reasons that raise a problem card (`entitlement_revoked` on `Stopped`, `host_lost` on
/// `Failed`, or any host-ended reason accompanied by a problem) keep their card and record no
/// summary.
#[test]
fn a_reason_that_raises_a_card_leaves_no_summary() {
    // Subcase A: entitlement_revoked (ends Stopped with ProblemKind::SessionEnded).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(25));
    rig.model.tick();
    let mut revoked = session_state(1, PlaybackPhase::Stopped);
    revoked.session_end_reason = Some(SessionEndReason::EntitlementRevoked);
    let mut access_problem = problem(
        ProblemKind::SessionEnded,
        "Your access to this app was removed, so the session was stopped.",
    );
    access_problem.retryable = false;
    revoked.problem = Some(access_problem);
    runtime.publish(revoked);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    assert_eq!(rig.model.life().state, State::Failed);
    assert!(rig.model.summary().is_none());
    assert!(rig.model.life().summary.is_none());

    // Subcase B: host_lost (ends Failed with ProblemKind::HostLost).
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(25));
    rig.model.tick();
    let mut lost = session_state(1, PlaybackPhase::Failed);
    lost.session_end_reason = Some(SessionEndReason::HostLost);
    let mut host_problem = problem(ProblemKind::HostLost, "the host went away");
    host_problem.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".into()),
        ..ServerFailure::default()
    }));
    lost.problem = Some(host_problem);
    runtime.publish(lost);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::HostLost));
    assert_eq!(rig.model.life().state, State::HostLost);
    assert!(rig.model.summary().is_none());
    assert!(rig.model.life().summary.is_none());

    // Subcase C: even a summary-eligible reason records no summary when a problem card is up.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(25));
    rig.model.tick();
    let mut drained_with_problem = session_state(1, PlaybackPhase::Stopped);
    drained_with_problem.session_end_reason = Some(SessionEndReason::HostDraining);
    drained_with_problem.problem = Some(problem(
        ProblemKind::Control,
        "the server did not confirm release",
    ));
    runtime.publish(drained_with_problem);
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    assert_eq!(rig.model.life().state, State::Failed);
    assert!(rig.model.summary().is_none());
    assert!(rig.model.life().summary.is_none());
}

/// #140: End session's "Ended by you" still wins when the confirmed stop arrives, even if the
/// server carries another end reason.
#[test]
fn end_session_summary_still_wins_over_host_end_reason() {
    for reason in [
        SessionEndReason::UserStopped,
        SessionEndReason::ClientDisconnected,
    ] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
        rig.model.tick();
        rig.clock.advance(Duration::from_secs(42));
        rig.model.tick();
        assert!(rig.model.end_session());
        let mut ended = session_state(1, PlaybackPhase::Stopped);
        ended.session_end_reason = Some(reason);
        runtime.publish(ended);
        rig.model.tick();
        let life = rig.model.life();
        assert_eq!(life.state, State::Ended, "{reason:?}");
        let summary = life.summary.expect("the summary");
        assert_eq!(summary.end_reason, "Ended by you", "{reason:?}");
        assert_eq!(summary.play_ms, 42_000, "{reason:?}");
    }
}

/// Take back on a session that is gone by then: core refuses before it builds a session, so the
/// published session is still the taken-over one; the new problem is the answer, and the loader
/// gives way to the card that says the session could not be rejoined (no loader left hanging).
#[test]
fn a_take_back_too_late_ends_its_loader_with_the_rejoin_card() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    let mut taken = session_state(1, PlaybackPhase::TakenOver);
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken.clone());
    rig.model.tick();
    rig.clock
        .advance(Duration::from_millis(super::super::lifecycle::CARD_ARM_MS));
    rig.model
        .activate(elements::LOADER_FAILURE_TAKE_BACK)
        .unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());
    // Core: the record says it ended; the stale session stays published, a new problem with it.
    let mut refused = taken;
    refused.problem = Some(problem(
        ProblemKind::Control,
        "that session is no longer resumable (server reports it stopped)",
    ));
    runtime.publish(refused);
    rig.model.tick();
    assert!(!rig.model.loader_up(), "the loader does not hang");
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert_eq!(rig.model.life().state, State::RejoinExpired);
}

/// Continue playing on a session that ended in the meantime: core no longer offers it (an
/// invalid action, no session at all), and the card says so.
#[test]
fn continue_playing_a_session_that_ended_meanwhile_shows_the_rejoin_card() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(3)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());
    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available to resume",
    ));
    runtime.publish(gone);
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
}

/// Escape (Cancel) on Continue playing's loader lets go on this device only: core's `Detach`,
/// never `Stop`. Ending the session stays End session's.
#[test]
fn cancelling_a_resume_detaches_and_never_ends_the_session() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(3)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.cancel_launch());
    assert_eq!(count_dispatched(&runtime, "Detach"), 1);
    assert_eq!(count_dispatched(&runtime, "Stop"), 0, "no DELETE");
    // #106: back where it was continued from (Home), on its Continue playing, where it can still
    // be continued.
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.to_owned()))
    );
}

/// Two live sessions: Home offers the newest; each game page its own.
#[test]
fn with_two_live_sessions_home_offers_the_newest_and_a_page_its_own() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    let mut older = live_record(1);
    older.id = uuid::Uuid::from_u128(0xa1);
    older.started_at_unix_ms = Some(1_000);
    let mut newer = live_record(3);
    newer.id = uuid::Uuid::from_u128(0xa3);
    newer.started_at_unix_ms = Some(9_000);
    state.resumable_sessions = vec![older, newer];
    let (mut rig, _) = playing_home_rig(&store, state);
    let crate::screens::HeroPanel::Featured(featured) = hero_of(&rig) else {
        panic!("the stage features a live session");
    };
    assert_eq!(featured.session_id, Some(uuid::Uuid::from_u128(0xa3)));
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1)));
    let life = rig.model.life();
    assert_eq!(life.state, State::ContinuePlaying);
    assert_eq!(life.session_id, Some(uuid::Uuid::from_u128(0xa1)));
}

/// A session is marked ended only on core's confirmed `Stopped`, and a fresh list from the server
/// that still offers it overrides the mark (the server's word wins).
#[test]
fn only_a_confirmed_stop_marks_a_session_ended_and_a_fresh_list_overrides_it() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    // Confirmed: the stale list no longer offers it.
    let mut stopped = session_state(1, PlaybackPhase::Stopped);
    stopped.resumable_sessions = vec![live_record(1)];
    runtime.publish(stopped.clone());
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Idle);
    // A fresh answer (a different list) that still lists it: offered again.
    let mut fresh = live_record(1);
    fresh.state_detail = Some("app presented".into());
    stopped.resumable_sessions = vec![fresh];
    runtime.publish(stopped);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
}

/// PF-1: a heartbeat no longer redraws, so Home's continue-playing age ("Session live · 2
/// minutes", counted from the session's start) is redrawn when its own minute turns, not the wall
/// clock's up to 59 s later, and nothing between.
#[test]
fn the_continue_playing_age_redraws_when_its_own_minute_turns() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    let mut record = live_record(3);
    // 2 min 30 s ago: the label turns 30 s from now, the wall-clock minute 60 s from now.
    record.started_at_unix_ms = Some(FixedClock.unix_ms() - 150_000);
    state.resumable_sessions = vec![record];
    let (mut rig, _runtime) = playing_home_rig(&store, state);
    while rig.model.tick() {}
    rig.clock.advance(Duration::from_secs(20));
    assert!(!rig.model.tick(), "the label has not turned");
    rig.clock.advance(Duration::from_secs(15));
    assert!(rig.model.tick(), "its minute turned at 30 s");
    rig.clock.advance(Duration::from_secs(30));
    assert!(
        !rig.model.tick(),
        "the wall-clock minute alone redraws nothing on Home"
    );
    rig.clock.advance(Duration::from_secs(30));
    assert!(rig.model.tick(), "its next minute, at 90 s");
}

/// PF-1: an age redraws every minute in its first hour, then every hour, then every day, each in
/// its own phase.
#[test]
fn an_age_turns_at_its_own_precision() {
    use crate::model::ClockAnchor;
    const MIN: i64 = 60_000;
    let at = 1_000_000_000_000 + 17_000;
    let turned = |from: i64, to: i64| ClockAnchor::Age(at).turned(at + from, at + to);
    assert!(!turned(10 * MIN + 1_000, 10 * MIN + 59_000));
    assert!(turned(10 * MIN + 59_000, 11 * MIN));
    assert!(turned(59 * MIN + 59_000, 60 * MIN), "59 minutes to 1 hour");
    assert!(!turned(90 * MIN, 91 * MIN), "an hour old: hourly");
    assert!(turned(119 * MIN + 59_000, 120 * MIN));
    assert!(turned(24 * 60 * MIN - 1, 24 * 60 * MIN), "into a day");
    assert!(!turned(30 * 60 * MIN, 31 * 60 * MIN), "a day old: daily");
    assert!(ClockAnchor::RunTime(at).turned(at + 90 * MIN - 1, at + 90 * MIN));
}

// --- the app in the background (iOS, tvOS: spec P06-046) ---------------------------------------

/// A rig with a session of app 3 playing (id [`SESSION`]).
fn backgrounding_rig(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    playing_home_rig(store, session_state(3, PlaybackPhase::Playing))
}

/// The app's own rejoins of the session left running (core's `RejoinTo`).
fn reattached(runtime: &ScriptedRuntime) -> usize {
    count_dispatched(
        runtime,
        &format!("RejoinTo({})", uuid::Uuid::from_u128(SESSION)),
    )
}

/// Leaving the foreground with a session playing keeps it on the host: core detaches this device
/// (no `Stop`, no release, no launch cancelled) and the wait says the session was left running.
/// Nothing is resumed while the app is still in the background.
#[test]
fn backgrounding_a_playing_session_leaves_it_running_on_the_host() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let stops = count_dispatched(&runtime, "Stop");
    let backgrounding = rig.model.entered_background();
    assert_eq!(count_dispatched(&runtime, "Detach"), 1);
    assert_eq!(
        count_dispatched(&runtime, "Stop"),
        stops,
        "the session was stopped"
    );
    assert_eq!(runtime.launch_cancels.get(), 0);
    assert_eq!(
        runtime.jobs.borrow().len(),
        1,
        "only the detach's acknowledgement is queued, no release"
    );
    runtime.run_jobs();
    assert!(runtime.player.borrow().released_within.is_empty());
    assert_eq!(backgrounding.wait().session, Release::LeftRunning);
    // Core publishes the detach; the app is still in the background.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0, "resumed before the app came back");
    assert!(card_kind(&rig).is_none(), "the detach showed a card");
}

/// A Play pressed while the last session is still ending waits for it to go. The app is left before
/// that: the press is dropped, so no stream starts behind and none on the way back. The next
/// press is one like any other.
#[test]
fn a_play_that_waits_is_dropped_when_the_app_is_left() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    rig.model.tick();
    let route = rig.model.route();
    assert!(rig.model.end_session());
    runtime.publish(session_state(3, PlaybackPhase::Stopping));
    rig.model.tick();
    let press = |rig: &Rig| {
        (rig.model.runtime_actions().unwrap().launch)(uuid::Uuid::from_u128(2));
    };
    press(&rig);
    assert_eq!(launches(&runtime), 0, "it waits for the session to go");
    assert!(rig.model.loader_up());

    let before = rig.model.revision();
    let _ = rig.model.entered_background();
    assert_ne!(rig.model.revision(), before, "the loader goes at once");
    runtime.publish(home_state(&NAMES));
    for _ in 0..3 {
        rig.model.tick();
    }
    assert_eq!(launches(&runtime), 0, "launched from behind");
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(launches(&runtime), 0, "launched on the way back");
    assert!(!rig.model.loader_up(), "no loader for a dropped press");
    assert_eq!(rig.model.route(), route, "where it was pressed");

    press(&rig);
    rig.model.tick();
    assert_eq!(launches(&runtime), 1);
}

/// Back within the grace: the session left running is resumed (core's `RejoinTo`: no second
/// launch, and no fresh launch should it not land) under the loader, as Continue playing is.
#[test]
fn a_return_within_the_grace_reattaches_to_the_session_left_running() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(
        crate::model::lifecycle::REJOIN_GRACE_MS,
    ));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
    assert_eq!(
        count_dispatched(&runtime, "ReattachTo"),
        0,
        "the rejoin may fall back to a fresh launch"
    );
    assert_eq!(count_dispatched(&runtime, "Launch {"), 0, "a second launch");
    assert!(rig.model.loader_up(), "the loader follows the resume");
    assert_eq!(rig.model.life().state, State::Launching);
    // Once: later refreshes do not resume it again.
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
}

/// Back within the grace before core has published the detach: the resume waits for it rather
/// than being refused for a session still on screen.
#[test]
fn a_return_within_the_grace_waits_for_the_detach_to_land() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let _ = rig.model.entered_background();
    rig.clock.advance(Duration::from_secs(5));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(
        reattached(&runtime),
        0,
        "resumed over a session still on screen"
    );
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
}

/// Back after the grace: the server has let the session go, so nothing is reattached and the
/// could-not-rejoin card shows (Launch again focused).
#[test]
fn a_return_past_the_grace_shows_the_session_ended_card() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(
        crate::model::lifecycle::REJOIN_GRACE_MS + 1,
    ));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert_eq!(rig.model.life().state, State::RejoinExpired);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::LOADER_FAILURE_RETRY.to_owned()
        ))
    );
}

/// Back within the grace, but the server no longer has the session (its own grace was shorter,
/// or the host went): the resume's refusal shows the could-not-rejoin card.
#[test]
fn a_return_within_the_grace_to_a_session_the_server_dropped_shows_the_card() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(30));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available to resume",
    ));
    runtime.publish(gone);
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
}

/// A launch still on its way has nothing to come back to: it is cancelled and stopped as before,
/// and the return resumes nothing.
#[test]
fn a_launch_in_flight_is_still_stopped_on_backgrounding() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(3, PlaybackPhase::Connecting));
    let _ = rig.model.entered_background();
    assert_eq!(count_dispatched(&runtime, "Detach"), 0);
    assert_eq!(runtime.launch_cancels.get(), 1);
    assert_eq!(runtime.jobs.borrow().len(), 1, "no release was queued");
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0);
}

/// The background's wait outlasts the detach: it returns once the worker has run core's
/// `Detach` (its acknowledgement, queued behind it), and never later than the session's budget
/// when the worker does not get to it.
#[test]
fn backgrounding_waits_for_the_detach_within_the_budget() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let backgrounding = rig.model.entered_background();
    runtime.run_jobs();
    let started = quasar_client_core::timing::Instant::now();
    assert_eq!(backgrounding.wait().session, Release::LeftRunning);
    assert!(
        started.elapsed() < AT_ONCE,
        "waited {:?} for a detach already done",
        started.elapsed()
    );

    let store = Store::new();
    let (mut rig, _runtime) = backgrounding_rig(&store);
    let budget = TEST_LIFECYCLE.background.session;
    // Read before the budget begins to run, so the wait never ends sooner than `budget` after it.
    let started = quasar_client_core::timing::Instant::now();
    let backgrounding = rig.model.entered_background();
    let outcome = std::thread::spawn(move || backgrounding.wait())
        .join()
        .unwrap();
    let took = started.elapsed();
    assert_eq!(outcome.session, Release::LeftRunning);
    assert!(took >= budget, "did not wait for the detach: {took:?}");
    assert!(took < budget * 2, "waited past the budget: {took:?}");
}

/// The first refresh after the return acts on it and asks for a redraw: the loader (within the
/// grace) or the could-not-rejoin card (past it) is on that frame, never Home first.
#[test]
fn the_first_refresh_after_a_return_redraws_with_the_loader_or_the_card() {
    for (after_ms, rejoins) in [
        (5_000, true),
        (crate::model::lifecycle::REJOIN_GRACE_MS + 1, false),
    ] {
        let store = Store::new();
        let (mut rig, runtime) = backgrounding_rig(&store);
        let _ = rig.model.entered_background();
        runtime.publish(home_state(&NAMES));
        while rig.model.tick() {}
        rig.clock.advance(Duration::from_millis(after_ms));
        rig.model.entering_foreground();
        assert!(rig.model.tick(), "no redraw asked for ({after_ms} ms)");
        if rejoins {
            assert_eq!(reattached(&runtime), 1);
            assert!(
                rig.model.loader_up(),
                "the loader is not up on that refresh"
            );
            assert!(matches!(rig.model.screen(), Screen::Session(_)));
        } else {
            assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
        }
    }
}

/// A return and a leave again before the next refresh: nothing is rejoined from the background,
/// and the return that was not acted on is forgotten; the next return (from an active scene)
/// rejoins.
#[test]
fn a_return_then_leaving_again_before_the_refresh_rejoins_nothing_in_the_background() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    rig.model.window_key_changed(false);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(5));
    // Back: the scene enters the foreground and becomes active ...
    rig.model.window_key_changed(true);
    rig.model.entering_foreground();
    // ... and resigns, on its way back to the background, before any refresh.
    rig.model.window_key_changed(false);
    let _ = rig.model.entered_background();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0, "rejoined while backgrounded");
    // Active again without a return in between (Control Center pulled down and up): nothing.
    rig.model.window_key_changed(true);
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0, "a return not acted on was kept");
    // A real return rejoins, still inside the grace counted from the first leaving.
    rig.model.window_key_changed(false);
    rig.model.window_key_changed(true);
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
}

/// A return while the scene is not active (it entered the foreground, but has not become active
/// yet): the rejoin waits for it to be.
#[test]
fn a_return_rejoins_only_from_an_active_scene() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    rig.model.window_key_changed(false);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0);
}

/// Core's rejoin that cannot land before its first frame lets the session go without a release
/// (`RejoinTo`): the loader gives way to the could-not-rejoin card.
#[test]
fn a_rejoin_core_could_not_land_shows_the_could_not_rejoin_card() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(5));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
    // Core built the rejoin's session, then let it go with the ladder's failure.
    let mut rejoining = session_state(3, PlaybackPhase::Connecting);
    if let Some(session) = rejoining.session.as_mut() {
        session.progress.launch = 2;
        session.progress.first_frame = false;
    }
    runtime.publish(rejoining);
    rig.model.tick();
    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::Media,
        "the session could not be rejoined: media recovery exhausted its budget",
    ));
    runtime.publish(gone);
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
}

/// A media services reset with a stream live sends the output again (the engine rebuilds its
/// sink on the new audio session); with none live, nothing.
#[test]
fn a_media_services_reset_rebuilds_a_live_streams_audio_output() {
    let store = Store::new();
    let (mut rig, runtime) = backgrounding_rig(&store);
    let before = count_dispatched(&runtime, "SetAudioOutput");
    assert!(rig.model.audio_services_reset());
    assert_eq!(count_dispatched(&runtime, "SetAudioOutput"), before + 1);
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.audio_services_reset());
    assert_eq!(count_dispatched(&runtime, "SetAudioOutput"), before + 1);
}

// --- a reload (the browser build) ---------------------------------------------------------------

/// A reloaded page rejoins the session it played (core's `RejoinTo`) without a Continue playing,
/// once the saved sign-in has landed: the server holds it only for its short peer-rejoin grace.
#[test]
fn a_reloaded_page_rejoins_its_session_once_signed_in() {
    use crate::model::platform::Clock as _;
    let store = Store::new();
    let mut signing_in = home_state(&NAMES);
    signing_in.authentication = quasar_client_core::player::AuthenticationState::SigningIn;
    let (mut rig, runtime) = playing_home_rig(&store, signing_in);
    let left = rig.clock.unix_ms() - 2_000;
    rig.model.resume_after_reload(
        uuid::Uuid::from_u128(SESSION),
        uuid::Uuid::from_u128(3),
        left,
    );
    // Opening the saved server starts the lifecycle afresh: the rejoin outlives it.
    rig.model.reset_loading();
    rig.model.tick();
    assert_eq!(reattached(&runtime), 0, "not before the sign-in lands");
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1);
    rig.model.tick();
    assert_eq!(reattached(&runtime), 1, "once");
}

/// A session started at T, rejoined (after a reload or Continue playing) at T+150 s, and ended at
/// T+180 s must report 180 s (3m 00s) of play time, not the 30 s since this page attached.
#[test]
fn play_time_after_rejoin_counts_from_session_start() {
    use crate::model::platform::Clock as _;
    let store = Store::new();
    let mut state = session_state(3, PlaybackPhase::Playing);
    let attach_at = FixedClock.unix_ms();
    let started_at = attach_at - 150_000;
    state.session.as_mut().unwrap().started_at_unix_ms = Some(started_at);
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(30));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(session_state(3, PlaybackPhase::Stopped));
    rig.model.tick();
    let summary = rig.model.summary().expect("end summary recorded");
    assert_eq!(summary.play_ms, 180_000);
    assert_eq!(summary.figures()[0].value, "3m 00s");
}

/// A Continue playing press is a resume (`Life::begin_resume`), so a session first seen in
/// `Launching` with `progress.resumed` counts its play time from the server's `started_at`, not
/// from the attach.
#[test]
fn play_time_after_a_continue_playing_press_counts_from_session_start() {
    use crate::model::platform::Clock as _;
    let store = Store::new();
    let attach_at = FixedClock.unix_ms();
    let started_at = attach_at - 150_000;
    let mut state = home_state(&NAMES);
    let mut record = live_record(3);
    record.started_at_unix_ms = Some(started_at);
    state.resumable_sessions = vec![record];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
    rig.model.tick();

    let mut resuming = session_state(3, PlaybackPhase::Launching);
    let session = resuming.session.as_mut().unwrap();
    session.progress.resumed = true;
    session.started_at_unix_ms = Some(started_at);
    runtime.publish(resuming.clone());
    rig.model.tick();
    let session = resuming.session.as_mut().unwrap();
    session.phase = PlaybackPhase::Playing;
    runtime.publish(resuming);
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(30));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(session_state(3, PlaybackPhase::Stopped));
    rig.model.tick();
    let summary = rig.model.summary().expect("end summary recorded");
    assert_eq!(summary.play_ms, 180_000);
    assert_eq!(summary.figures()[0].value, "3m 00s");
}

/// The end summary reports presented fps (and presented/decoded ratio) next to decoded fps.
#[test]
fn end_summary_carries_presented_fps_next_to_decoded_fps() {
    let store = Store::new();
    let mut state = session_state(3, PlaybackPhase::Playing);
    let health = &mut state.session.as_mut().unwrap().stream_health;
    health.decoded_fps = Some(100.0);
    health.present_fps = Some(50.0);
    let (mut rig, runtime) = playing_home_rig(&store, state);
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(2));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(session_state(3, PlaybackPhase::Stopped));
    rig.model.tick();
    let summary = rig.model.summary().expect("end summary recorded");
    let figures = summary.figures();
    assert!(
        figures
            .iter()
            .any(|f| f.label == "Frame rate p50 / p95" && f.value == "100 / 100 fps"),
        "{figures:?}"
    );
    assert!(
        figures
            .iter()
            .any(|f| f.label == "Presented p50 / p95" && f.value == "50 / 50 fps (50%)"),
        "{figures:?}"
    );
}

/// A session that is still published after a sign-out can leave an end summary. A summary
/// ends with its sign-in.
#[test]
fn a_summary_recorded_after_a_sign_out_ends_with_its_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, session_state(1, PlaybackPhase::Playing));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(45));
    rig.model.tick();
    rig.model.sign_out();
    assert!(rig.model.summary().is_none(), "the sign-out leaves none");
    // Still published; then the game closes by itself.
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(5));
    rig.model.tick();
    let mut ended = session_state(1, PlaybackPhase::Stopped);
    ended.session_end_reason = Some(SessionEndReason::AppExited);
    runtime.publish(ended);
    rig.model.tick();
    assert!(
        rig.model.summary().is_some(),
        "the case: a summary recorded after the sign-out"
    );
    // The next sign-in.
    rig.model.email_changed("other@example.com");
    rig.model.password_changed("made-up-password");
    rig.model.sign_in();
    assert!(
        rig.model.summary().is_none(),
        "a summary ends with its sign-in"
    );
}

/// A reload's rejoin is for the account whose page played the session. The stored sign-in could
/// not be restored and another account signs in on the page: the rejoin is not tried, and
/// no card tells of it. The same account rejoins as before.
#[test]
fn a_reloads_rejoin_is_for_the_account_that_played_and_for_no_other() {
    use crate::model::platform::Clock as _;
    // The account `home_state` is signed in to, and another.
    for (played_by, rejoined) in [(uuid::Uuid::nil(), 1), (uuid::Uuid::from_u128(7), 0)] {
        let store = Store::new();
        let mut signing_in = home_state(&NAMES);
        signing_in.authentication = quasar_client_core::player::AuthenticationState::SigningIn;
        let (mut rig, runtime) = playing_home_rig(&store, signing_in);
        let left = rig.clock.unix_ms() - 2_000;
        rig.model.resume_after_reload(
            uuid::Uuid::from_u128(SESSION),
            uuid::Uuid::from_u128(3),
            left,
        );
        rig.model.rejoin_only_as(Some(played_by.to_string()));
        rig.model.reset_loading();
        rig.model.tick();
        assert_eq!(reattached(&runtime), 0, "not before the sign-in lands");
        runtime.publish(home_state(&NAMES));
        rig.model.tick();
        assert_eq!(reattached(&runtime), rejoined, "played by {played_by}");
        rig.model.tick();
        assert_eq!(reattached(&runtime), rejoined, "played by {played_by}");
        assert!(!rig.model.failure_held(), "played by {played_by}");
    }
}
