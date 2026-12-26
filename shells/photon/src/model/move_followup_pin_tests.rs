//! Characterisation tests pinning the #84 gate follow-ups (PRs #141, #143 and #145) before PRs 3–5
//! move more session-presentation code into `quasar-client-core`.
//!
//! Every test drives `AppModel` only through its public/model API (no private `loading`/`life`/
//! `live` field access), uses the stepped clock, and keeps every loop bounded.

use super::*;
use crate::elements;
use crate::model::library::PaletteCommand;
use crate::model::lifecycle::{CardKind, State, CARD_ARM_MS, REJOIN_GRACE_MS};
use crate::model::loader::{
    LaunchPhase, LoaderView, StepState, ToastVariant, PHASE_WORDS, STEP_STATUS, TOAST_MS,
};
use crate::model::nav::Route;
use crate::screens::ToastPanel;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    AccountResource, AccountStatus, LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind,
    ServerSessionState, SessionEndReason,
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

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

// --- 1. `ending_now` ended guard in the following branch ----------------------------------------

/// A non-terminal session (`Reconnecting`) published with a card-mapping problem (`HostLost`) does
/// not trip `ending_now`'s following branch: `life().state` stays `Rejoining` and no failure card
/// is held.
#[test]
fn ending_now_ended_guard_keeps_rejoining_and_holds_no_card_on_non_terminal_host_lost() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();

    runtime.publish(loading_state(
        2,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Playing);
    assert!(!rig.model.failure_held());

    let mut reconnecting = loading_state(2, PlaybackPhase::Reconnecting, all_signals_launch(1));
    reconnecting.problem = Some(problem(ProblemKind::HostLost, "host connection dropped"));
    runtime.publish(reconnecting);

    assert!(
        !rig.model.failure_held(),
        "non-terminal Reconnecting session must not show a card before tick"
    );
    assert_eq!(card_kind(&rig), None);

    rig.model.tick();
    assert_eq!(
        rig.model.life().state,
        State::Rejoining,
        "non-terminal Reconnecting session with HostLost must stay Rejoining"
    );
    assert!(
        !rig.model.failure_held(),
        "no failure card may be held while the session is still non-terminal"
    );
    assert_eq!(card_kind(&rig), None);
}

// --- 2. Tile-refusal toast variant and persistence ----------------------------------------------

/// A tile Play refused by the shell shows a Danger toast that remains visible past `TOAST_MS`
/// until explicitly dismissed.
///
/// Fails if a timeout is added to the shell-refused toast (proven on PR #280's first head).
#[test]
fn tile_refusal_toast_is_danger_and_stays_past_toast_ms() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));

    // Open the palette on Rally Forever, put a launch in flight through runtime_actions, then
    // trigger the tile Play path (⌘Return) so the launch guard refuses it.
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("rally");
    (rig.model.runtime_actions().unwrap().launch)(app_id(2));
    rig.model.palette_command(PaletteCommand::Play);

    // Cancel the in-flight launch to return to the frame where the refusal toast shows.
    assert!(rig.model.cancel_launch());

    let panel = toast_on(&rig).expect("tile refusal toast shows on the frame");
    assert_eq!(panel.toast.variant, ToastVariant::Danger);
    assert_eq!(panel.toast.title, "Rally Forever didn't start");
    assert_eq!(panel.toast.body, "A launch is already out.");
    assert_eq!(panel.toast.action, None);
    assert_eq!(panel.toast.detail, None);

    rig.clock.advance(Duration::from_millis(TOAST_MS * 3));
    rig.model.tick();
    let still_shown = toast_on(&rig).expect("tile refusal toast stays past TOAST_MS");
    assert_eq!(still_shown.toast.variant, ToastVariant::Danger);
    assert_eq!(still_shown.toast.title, "Rally Forever didn't start");
    assert_eq!(still_shown.toast.body, "A launch is already out.");

    rig.model.activate(elements::TOAST_DISMISS).unwrap();
    assert_eq!(toast_on(&rig), None);
}

// --- 3. Microphone launch across ServerDefault and Profile choices ------------------------------

/// With audio capture enabled, pressing Play dispatches `microphone: true` for both `ServerDefault`
/// and `Profile` choices (with and without an explicit codec); with capture off it dispatches
/// `microphone: false`.
#[test]
fn microphone_launch_sets_microphone_true_across_server_default_and_profile_choices() {
    // Subcase A: ServerDefault with microphone capture on.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.audio.edit(|audio| audio.can_capture = true);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let default_on = last_launch(&runtime);
    assert!(
        default_on.starts_with("Launch {"),
        "expected ServerDefault Launch: {default_on}"
    );
    assert!(default_on.contains("profile_id: None"), "{default_on}");
    assert!(default_on.contains("microphone: true"), "{default_on}");

    // Subcase B: ServerDefault with microphone capture off.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.audio.edit(|audio| audio.can_capture = false);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let default_off = last_launch(&runtime);
    assert!(
        default_off.starts_with("Launch {"),
        "expected ServerDefault Launch: {default_off}"
    );
    assert!(default_off.contains("profile_id: None"), "{default_off}");
    assert!(default_off.contains("microphone: false"), "{default_off}");

    // Helper for the Profile choice path on a game page with loaded launch options.
    let game_with_options = |can_capture: bool| {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.audio.edit(|audio| audio.can_capture = can_capture);
        assert!(rig.model.navigate(Route::Game(app_id(1))));
        let mut state = with_menu(home_state(&NAMES), 1, rig.clock.unix_ms());
        state.account.profile_preferences = AccountResource {
            status: AccountStatus::Ready,
            value: Some(Default::default()),
            failure: None,
        };
        runtime.publish(state);
        rig.model.tick();
        rig.model.activate(elements::GAME_SETTINGS_CHANGE).unwrap();
        (store, rig, runtime)
    };

    // Subcase C: Profile choice (codec: None -> PlayerAction::Launch { profile_id: Some(..), microphone: true }).
    let (_store, mut rig, runtime) = game_with_options(true);
    let other_fps = panel_of(&rig)
        .columns
        .fps
        .iter()
        .find(|row| row.enabled && !row.selected)
        .map(|row| row.id.clone())
        .expect("fixture menu offers another frame rate");
    rig.model.activate(&other_fps).unwrap();
    rig.model.activate(elements::GAME_OPTIONS_LAUNCH).unwrap();
    let profile_on = last_launch(&runtime);
    assert!(
        profile_on.starts_with("Launch {"),
        "expected Profile Launch: {profile_on}"
    );
    assert!(profile_on.contains("profile_id: Some("), "{profile_on}");
    assert!(profile_on.contains("microphone: true"), "{profile_on}");

    // Subcase D: Profile choice with explicit codec (LaunchWithCodec { ..., microphone: true }).
    let (_store, mut rig, runtime) = game_with_options(true);
    rig.model.activate("game.options.codec.hevc").unwrap();
    rig.model.activate(elements::GAME_OPTIONS_LAUNCH).unwrap();
    let codec_on = last_launch(&runtime);
    assert!(
        codec_on.starts_with("LaunchWithCodec {"),
        "expected Profile LaunchWithCodec: {codec_on}"
    );
    assert!(codec_on.contains("microphone: true"), "{codec_on}");

    // Subcase E: Profile choice with microphone capture off.
    let (_store, mut rig, runtime) = game_with_options(false);
    let other_fps = panel_of(&rig)
        .columns
        .fps
        .iter()
        .find(|row| row.enabled && !row.selected)
        .map(|row| row.id.clone())
        .expect("fixture menu offers another frame rate");
    rig.model.activate(&other_fps).unwrap();
    rig.model.activate(elements::GAME_OPTIONS_LAUNCH).unwrap();
    let profile_off = last_launch(&runtime);
    assert!(profile_off.contains("profile_id: Some("), "{profile_off}");
    assert!(profile_off.contains("microphone: false"), "{profile_off}");
}

// --- 6. `follow_life`'s card_shown and toast_shown wiring with no `state.problem` ---------------

/// A held card (S02) or a shown toast (S03) with `state.problem == None` blocks `follow_life` from
/// recording an ended-elsewhere summary when a previously played session transitions to `Stopped`.
#[test]
fn follow_life_held_card_or_shown_toast_without_problem_blocks_ended_elsewhere_summary() {
    let stopped_game_exited = || {
        let mut state = loading_state(3, PlaybackPhase::Stopped, all_signals_launch(1));
        state.session_end_reason = Some(SessionEndReason::GameExited);
        state.problem = None;
        state
    };

    // Subcase A (S02): held RejoinExpired card with no `state.problem` blocks the summary.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    let _ = rig.model.entered_background();
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    assert!(rig.model.failure_held());

    runtime.publish(stopped_game_exited());
    rig.model.tick();
    assert_eq!(
        rig.model.summary(),
        None,
        "held card with no state.problem must block the ended-elsewhere summary"
    );
    assert_eq!(rig.model.life().state, State::RejoinExpired);

    // Subcase B (S03): shown toast with no card and no `state.problem` blocks the summary.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals_launch(1)),
    );
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();

    // Hold a refusal toast before any tick absorbs the press (keeping the tracked session intact).
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut refused = home_state(&NAMES);
    refused.problem = Some(no_host_problem("all hosts busy"));
    runtime.publish(refused);
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(toast_on(&rig).is_some());

    // Expire the suspended session to raise a card alongside the toast, then dismiss the card so
    // `represented` is cleared while the held toast remains shown.
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));

    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert!(!rig.model.failure_held());
    assert!(toast_on(&rig).is_some());

    runtime.publish(stopped_game_exited());
    rig.model.tick();
    assert!(!rig.model.failure_held());
    assert!(
        toast_on(&rig).is_some(),
        "held toast must remain shown when state.problem is None"
    );
    assert_eq!(
        rig.model.summary(),
        None,
        "shown toast with no state.problem must block the ended-elsewhere summary"
    );
    assert_ne!(rig.model.life().state, State::Ended);
}

// --- 7. Refused Rejoin inside grace falls back to RejoinExpired card ----------------------------

/// Returning within the grace period when `resume_with` refuses the rejoin (here because another
/// launch is already out) falls back to the `RejoinExpired` card without dispatching `RejoinTo`.
#[test]
fn refused_rejoin_within_grace_shows_rejoin_expired_card() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals_launch(1)),
    );

    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();

    // Stay well inside the rejoin grace, and put another launch in flight (and absorbed) so the
    // launch guard refuses `resume_with`.
    rig.clock.advance(Duration::from_millis(10_000));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.launch_refused().is_some());

    let rejoins_before = count_dispatched(&runtime, "RejoinTo");
    rig.model.entering_foreground();
    assert!(rig.model.tick(), "refused rejoin fallback updates screen");

    assert_eq!(
        count_dispatched(&runtime, "RejoinTo"),
        rejoins_before,
        "refused rejoin must not dispatch RejoinTo"
    );
    assert!(rig.model.failure_held());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));
    assert_eq!(life.focus.as_deref(), Some(elements::LOADER_FAILURE_RETRY));
}

// --- 8. Route change clears end summary ---------------------------------------------------------

/// Leaving the route over which an end summary is shown dismisses the summary (`home.rs`).
#[test]
fn leaving_route_clears_end_summary() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(
        &store,
        loading_state(2, PlaybackPhase::Playing, all_signals_launch(1)),
    );

    rig.clock.advance(Duration::from_secs(5));
    assert!(rig.model.end_session());
    assert!(rig.model.summary().is_some());
    assert_eq!(rig.model.life().state, State::Ended);
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with end summary");
    };
    assert!(frame.summary.is_some());

    assert!(rig.model.navigate(Route::Library));
    assert_eq!(rig.model.summary(), None);
    assert_eq!(rig.model.life().state, State::Idle);
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame on Library");
    };
    assert_eq!(frame.summary, None);
}

// --- 9. Pending loader stage text and unknown app_name fallback ---------------------------------

/// Before core publishes a session, the pending loader shows step 0's stage text ("Connecting…",
/// "Establishing" / "connection", `PENDING_PHASE`) and stalls on the `Host` budget; an app missing
/// from the library falls back to `"the game"` in both the loader and the end summary.
#[test]
fn pending_loader_stage_text_and_unknown_app_name_fallback() {
    // Subcase A (C17): pending loader stage text before and after tick, plus Host stall phase.
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();

    let assert_pending_stage = |rig: &Rig| {
        let Screen::Session(session) = rig.model.screen() else {
            panic!("expected pending session screen");
        };
        assert_eq!(session.phase, crate::screens::PENDING_PHASE);
        assert_eq!(session.app_name, "Orbital Garden");
        let loader = session.loader.expect("pending loader view");
        assert_eq!(loader.step, 0);
        assert_eq!(loader.title, "Starting Orbital Garden");
        assert_eq!(loader.status, STEP_STATUS[0]);
        assert_eq!(loader.verb, "Establishing");
        assert_eq!(loader.word, PHASE_WORDS[0]);
        assert_eq!(
            loader.rail,
            [
                StepState::Active,
                StepState::Pending,
                StepState::Pending,
                StepState::Pending,
            ]
        );
        assert!(!loader.revealed);
        assert_eq!(loader.stall, None);
    };

    assert_pending_stage(&rig);
    rig.model.tick();
    assert_pending_stage(&rig);

    // Without a published session, the pending loader's phase is Host (30 s budget).
    rig.clock
        .advance(Duration::from_millis(LaunchPhase::Host.stall_ms()));
    rig.model.tick();
    let stalled = loader_on(&rig).expect("stalled pending loader");
    assert_eq!(
        stalled.stall.as_ref().map(|s| s.title),
        Some("Still looking for a host")
    );

    // Subcase B (C21): app missing from the library falls back to "the game".
    let missing_app = 999_u128;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    (rig.model.runtime_actions().unwrap().launch)(app_id(missing_app));

    for after_tick in [false, true] {
        if after_tick {
            rig.model.tick();
        }
        let Screen::Session(session) = rig.model.screen() else {
            panic!("expected pending session screen for missing app");
        };
        assert_eq!(session.app_name, "the game");
        let loader = session.loader.expect("pending loader for missing app");
        assert_eq!(loader.title, "Starting the game");
    }

    runtime.publish(loading_state(
        missing_app,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(3));
    assert!(rig.model.end_session());
    assert_eq!(
        rig.model.summary().expect("end summary").app_name,
        "the game"
    );
}
