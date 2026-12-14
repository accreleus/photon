//! Characterisation tests pinning `AppModel`'s session presentation behaviour before #84 part 2
//! moves `session_life.rs` and `loading.rs` into `quasar-client-core`.
//!
//! Every test drives `AppModel` only through its public/model API (no private `loading`/`life`/
//! `live` field access), so the suite stays unchanged while the backing state machines move.

use super::*;
use crate::elements;
use crate::model::lifecycle::{CardKind, State, CARD_ARM_MS, REJOIN_GRACE_MS};
use crate::model::loader::{
    Loader, LoaderView, StallKind, StepState, COPIED_MS, ELAPSED_SHOWN_MS, TRANSPORT_STALL_MS,
};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind, RecordLaunch, ServerSessionState,
    SessionRecord, StreamDescription,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;

fn app_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn session_id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn all_signals() -> LaunchProgress {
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
    }
}

fn loader_on(rig: &Rig) -> Option<LoaderView> {
    match rig.model.screen() {
        Screen::Session(session) => session.loader,
        _ => None,
    }
}

fn card_kind(rig: &Rig) -> Option<CardKind> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.failure.kind),
        _ => None,
    }
}

fn copy_label(rig: &Rig) -> Option<&'static str> {
    match rig.model.screen() {
        Screen::Session(session) => session.failure.map(|card| card.copy_label()),
        _ => None,
    }
}

// --- 1. Failure card or toast shown before the next refresh (`ending_now`) ----------------------

/// A refusal published before the next refresh (`ending_now`) suppresses both the loader and the
/// frame's problem banner, and its actions (Details, Escape/Dismiss, Try again) act on the pending
/// toast without waiting for `tick()`, whether the press was already absorbed into `following` or
/// still waiting in `asked`.
#[test]
fn ending_now_toast_before_tick_suppresses_banner_and_handles_actions_from_asked_and_following() {
    // Subcase A: press absorbed (`following`, unbound), then refused before the next tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());

    let mut refused = loading_state(2, PlaybackPhase::Rejected, LaunchProgress::default());
    refused.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
        ..problem(ProblemKind::NoHost, "no host available")
    });
    runtime.publish(refused.clone());

    // Before `tick()`: `pending_loader` yields to `ending_now`, so the frame shows the toast and
    // its banner does not repeat the problem. (`loader_up()` still reads `following.view` until
    // `hold_pending_toast()` or `tick()` clears `following`.)
    assert!(rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with pending toast");
    };
    assert!(frame.toast.is_some(), "pending toast shows before tick");
    assert_eq!(
        frame.problem, None,
        "frame banner must not duplicate a problem represented by ending_now"
    );

    // Details toggle holds the pending toast (clearing `following`) and Back/Escape dismisses it
    // before any tick.
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(!rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame");
    };
    assert!(frame.toast.expect("held by details toggle").details_open);
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    assert!(rig.model.go_back(), "Back dismisses the pending toast");
    assert_eq!(count_dispatched(&runtime, "DismissProblem"), dismissed + 1);
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame");
    };
    assert!(frame.toast.is_none());

    // Subcase B: press still in `asked` (no tick yet), refused immediately, then Try again before tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    runtime.publish(refused);

    assert!(!rig.model.loader_up());
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("expected frame with pending toast from asked");
    };
    assert!(frame.toast.is_some());
    assert_eq!(frame.problem, None);

    let before = launches(&runtime);
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(
        launches(&runtime),
        before + 1,
        "Try again acts on the pending toast before tick"
    );
    assert!(rig.model.loader_up());
}

/// An unabsorbed press (`asked`) that fails or a resume (`asked.resume`) refused before the next
/// refresh shows its failure card through `ending_now` immediately: `loader_up()` drops, `life()`
/// names the card state, and Details / Copy / Retry act on it before `tick()`.
#[test]
fn ending_now_card_before_tick_from_unabsorbed_press_and_resume() {
    // Subcase A: unabsorbed launch press fails before tick.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "stream died immediately"));
    runtime.publish(failed);

    assert!(!rig.model.loader_up());
    assert!(rig.model.failure_held());
    assert_eq!(card_kind(&rig), Some(CardKind::Failure));
    let life = rig.model.life();
    assert_eq!(life.state, State::Failed);
    assert_eq!(life.app_id, Some(app_id(2)));
    assert_eq!(life.focus.as_deref(), Some(elements::LOADER_FAILURE_RETRY));

    assert!(rig.model.failure_toggle_details());
    assert!(rig.model.copy_failure_details());
    assert!(rig
        .model
        .take_clipboard()
        .is_some_and(|text| text.contains("Orbital Garden")));
    let before = launches(&runtime);
    rig.model.failure_retry().unwrap();
    assert_eq!(launches(&runtime), before + 1);
    assert!(!rig.model.failure_held());

    // Subcase B: unabsorbed Continue playing (`asked.resume`) refused before tick shows RejoinExpired.
    let store = Store::new();
    let mut home = home_state(&NAMES);
    home.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, runtime) = playing_home_rig(&store, home);
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let mut gone = home_state(&NAMES);
    gone.problem = Some(problem(
        ProblemKind::InvalidAction,
        "that session is no longer available to resume",
    ));
    runtime.publish(gone);

    assert!(!rig.model.loader_up());
    assert!(rig.model.failure_held());
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));
}

// --- 2. Loader seed and start-time parity between press and absorb ------------------------------

/// Drawing the loader before `tick()` stamps the press's start time (`shown_ms`), and `absorb_asked`
/// carries that exact start time forward so elapsed time and step timings measure from the first
/// drawn frame rather than resetting at `tick()`. Without an earlier draw, `tick()` starts the
/// clock at `tick()`'s own timestamp.
#[test]
fn loader_start_time_carries_from_first_press_draw_into_absorb() {
    // Drawn at t0, absorbed at t0 + 2_000 ms: start stays t0.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    let at_press = loader_on(&rig).expect("first press draw stamps shown_ms");
    assert_eq!(at_press.elapsed_ms, 0);
    assert_eq!(at_press.elapsed, None);

    rig.clock.advance(Duration::from_millis(2_000));
    let before_absorb = loader_on(&rig).expect("still pending before tick");
    assert_eq!(before_absorb.elapsed_ms, 2_000);

    rig.model.tick();
    let after_absorb = loader_on(&rig).expect("absorbed at the same timestamp");
    assert_eq!(
        before_absorb, after_absorb,
        "absorb must preserve the press loader's exact view and start time"
    );

    rig.clock
        .advance(Duration::from_millis(ELAPSED_SHOWN_MS - 2_000));
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Signaling,
        LaunchProgress {
            signaling_open: true,
            host_assigned: true,
            server_running: true,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    let at_five_s = loader_on(&rig).expect("loader still up at step 1");
    assert_eq!(at_five_s.elapsed_ms, ELAPSED_SHOWN_MS);
    assert_eq!(at_five_s.elapsed.as_deref(), Some("0:05"));
    let (_, steps) = rig.model.loader_steps().expect("step times");
    assert_eq!(
        steps[0],
        Some(ELAPSED_SHOWN_MS),
        "step times run from the first press draw, not from absorb"
    );

    // Contrast: if no frame was drawn before `tick()`, absorb starts the clock at `tick()`'s `now`.
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.clock.advance(Duration::from_millis(2_000));
    rig.model.tick();
    let drawn_after_absorb = loader_on(&rig).expect("loader absorbed without prior draw");
    assert_eq!(
        drawn_after_absorb.elapsed_ms, 0,
        "without a prior press draw, start is absorb's timestamp"
    );
}

/// The loader seed follows `base_seed ^ launch_no` (starting at 1), keeps incrementing across
/// consecutive launches, and stays consistent between `press_loader` and `absorb_asked` even when
/// `launches > 0`.
#[test]
fn loader_seed_parity_follows_xor_sequence_across_launches() {
    let base_seed = u64::try_from(FixedClock.unix_ms()).unwrap_or(0);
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
    let expected_phrase = |launch_no: u64, state: &PlayerState| {
        let session = state.session.as_ref().expect("booting session");
        Loader::new(0, base_seed ^ launch_no)
            .observe(session, "Orbital Garden", 0)
            .line
    };

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    for launch_no in 1_u64..=3 {
        rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        let before = loader_on(&rig).expect("press loader");
        rig.clock.advance(Duration::from_millis(250));
        let before_tick = loader_on(&rig).expect("press loader after advance");
        assert_eq!(before_tick.elapsed_ms, 250);
        rig.model.tick();
        let after_tick = loader_on(&rig).expect("absorbed loader");
        assert_eq!(
            before_tick, after_tick,
            "launch {launch_no}: press and absorb must produce identical views"
        );
        assert_eq!(before.elapsed_ms, 0);

        let state = booting(launch_no);
        runtime.publish(state.clone());
        rig.model.tick();
        let view = loader_on(&rig).expect("booting loader");
        assert_eq!(
            view.line,
            expected_phrase(launch_no, &state),
            "launch {launch_no}: getting-ready phrase must come from base_seed ^ {launch_no}"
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

// --- 3. Keep waiting's rail reset ---------------------------------------------------------------

/// Pressing Keep waiting on a stalled loader immediately clears the stall, closes Details, flips
/// `StepState::Stalled` back to `StepState::Active` (leaving `Done` and `Pending` steps intact),
/// focuses Cancel before any `tick()`, and re-arms one full budget before stalling again.
#[test]
fn keep_waiting_resets_stalled_rail_immediately_focuses_cancel_and_rearms_budget() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Signaling,
        LaunchProgress {
            signaling_open: true,
            host_assigned: true,
            server_running: true,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();

    assert!(!rig.model.loader_keep_waiting(), "no-op while not stalled");
    assert!(!rig.model.loader_toggle_details());

    rig.clock.advance(Duration::from_millis(TRANSPORT_STALL_MS));
    rig.model.tick();
    let stalled = loader_on(&rig).expect("stalled loader");
    assert_eq!(
        stalled.stall.as_ref().map(|s| s.kind),
        Some(StallKind::Transport)
    );
    assert!(stalled.can_keep_waiting);
    assert_eq!(
        stalled.rail,
        [
            StepState::Done,
            StepState::Stalled,
            StepState::Pending,
            StepState::Pending,
        ]
    );

    rig.model.activate(elements::LOADER_DETAILS).unwrap();
    assert!(loader_on(&rig).expect("stalled").details_open);
    let _ = rig.model.take_focus();

    // Activate Keep waiting: effects apply immediately before any tick.
    rig.model.activate(elements::LOADER_KEEP_WAITING).unwrap();
    let reset = loader_on(&rig).expect("loader after Keep waiting");
    assert_eq!(reset.stall, None);
    assert!(!reset.can_keep_waiting);
    assert!(!reset.details_open);
    assert_eq!(
        reset.rail,
        [
            StepState::Done,
            StepState::Active,
            StepState::Pending,
            StepState::Pending,
        ],
        "only Stalled resets to Active; Done and Pending stay unchanged"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::LOADER_CANCEL.into()))
    );
    assert!(
        !rig.model.loader_keep_waiting(),
        "cannot keep waiting again until another stall"
    );

    // One full budget before stalling again.
    rig.model.tick();
    assert_eq!(loader_on(&rig).expect("loader").stall, None);
    rig.clock
        .advance(Duration::from_millis(TRANSPORT_STALL_MS - 1));
    rig.model.tick();
    assert_eq!(loader_on(&rig).expect("loader").stall, None);
    rig.clock.advance(Duration::from_millis(1));
    rig.model.tick();
    let re_stalled = loader_on(&rig).expect("stalled again after renewed budget");
    assert!(re_stalled.stall.is_some());
    assert!(re_stalled.can_keep_waiting);
    assert_eq!(re_stalled.rail[1], StepState::Stalled);
}

// --- 4. Cancel of a queued press ----------------------------------------------------------------

/// Cancelling a Play pressed while an earlier cancelled session is still winding down drops the
/// queued press without sending an extra Stop/Detach/cancel to the runtime, returns to the origin
/// with focus on Play, and never dispatches the dropped press when the earlier session finishes.
#[test]
fn cancel_of_queued_press_drops_it_without_extra_stop_and_never_launches_later() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Game(app_id(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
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

    assert!(rig.model.cancel_launch());
    let stops_after_first = count_dispatched(&runtime, "Stop");
    let detaches_after_first = count_dispatched(&runtime, "Detach");
    let cancels_after_first = runtime.launch_cancels.get();
    let launches_before = launches(&runtime);

    // Press Play while launch 1 is still winding down: queued behind it under the loader.
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(launches(&runtime), launches_before, "queued, not sent");
    assert!(rig.model.loader_up(), "loader shows the queued press");

    let _ = rig.model.take_focus();
    rig.model.activate(elements::LOADER_CANCEL).unwrap();
    assert!(!rig.model.loader_up());
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    assert_eq!(
        count_dispatched(&runtime, "Stop"),
        stops_after_first,
        "cancelling a queued press must not send another Stop"
    );
    assert_eq!(
        count_dispatched(&runtime, "Detach"),
        detaches_after_first,
        "cancelling a queued press must not send Detach"
    );
    assert_eq!(
        runtime.launch_cancels.get(),
        cancels_after_first,
        "cancelling a queued press must not call runtime.cancel_launch"
    );

    // Earlier session finishes: the dropped queued press must NOT launch now.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        launches_before,
        "the cancelled queued press must not fire after wind-down"
    );
    assert!(!rig.model.loader_up());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

// --- 5. Suspended session within and past the grace period --------------------------------------

/// Edge cases around suspended sessions: `kept_session()` reports the live playing session (and
/// `None` after detach); returning past the grace does not wait for detach to be published before
/// showing `RejoinExpired`; and a reload whose saved timestamp is past the grace shows
/// `RejoinExpired` once signed in rather than dispatching `RejoinTo`.
#[test]
fn suspended_session_past_grace_before_detach_and_reload_past_grace() {
    // Subcase A: kept_session() + returning past grace while session is still published on screen.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals()),
    );
    assert_eq!(
        rig.model.kept_session(),
        Some((session_id(SESSION), app_id(3)))
    );

    let _ = rig.model.entered_background();
    // Do NOT publish the detach yet: session is still on screen.
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    assert!(rig.model.tick(), "past grace shows the card immediately");
    assert_eq!(count_dispatched(&runtime, "RejoinTo"), 0);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));

    // Once detached, kept_session() is None.
    runtime.publish(home_state(&NAMES));
    assert_eq!(rig.model.kept_session(), None);

    // Subcase B: reload past grace shows RejoinExpired on sign-in without RejoinTo.
    let store = Store::new();
    let mut signing_in = home_state(&NAMES);
    signing_in.authentication = AuthenticationState::SigningIn;
    let (mut rig, runtime) = playing_home_rig(&store, signing_in);
    let left_past_grace = rig.clock.unix_ms() - (REJOIN_GRACE_MS as i64 + 1);
    rig.model
        .resume_after_reload(session_id(SESSION), app_id(3), left_past_grace);
    rig.model.tick();
    assert_eq!(card_kind(&rig), None, "waits for sign-in");

    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "RejoinTo"), 0);
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));
    let life = rig.model.life();
    assert_eq!(life.state, State::RejoinExpired);
    assert_eq!(life.session_id, Some(session_id(SESSION)));
    assert_eq!(life.app_id, Some(app_id(3)));
}

// --- 6. Fresh-list unmark and the 16-item ended ring --------------------------------------------

/// A fresh `resumable_sessions` list unmarks only the sessions it still lists, an identical
/// re-published list never unmarks, and `stopped_seen` prevents the still-published `Stopped`
/// session from being re-marked on the subsequent refresh.
#[test]
fn fresh_list_unmark_survives_next_tick_and_only_unmarks_listed_sessions() {
    let store = Store::new();
    let s1 = 0x1001_u128;
    let s2 = 0x1002_u128;
    let both = vec![
        live_record(s1, 1, Some(2_000)),
        live_record(s2, 2, Some(1_000)),
    ];

    let mut initial = home_state(&NAMES);
    initial.resumable_sessions = both.clone();
    let (mut rig, runtime) = playing_home_rig(&store, initial);
    assert_eq!(rig.model.life().session_id, Some(session_id(s1)));

    // Confirm s1 stopped, then s2 stopped, keeping the stale list unchanged.
    for (sid, app) in [(s1, 1), (s2, 2)] {
        let mut stopped = loading_state(app, PlaybackPhase::Stopped, all_signals());
        stopped.session.as_mut().unwrap().id = Some(session_id(sid));
        stopped.resumable_sessions = both.clone();
        runtime.publish(stopped);
        rig.model.tick();
    }
    assert_eq!(rig.model.life().state, State::Idle);

    // Re-publishing the identical list does not unmark either session.
    let mut still_stale = loading_state(2, PlaybackPhase::Stopped, all_signals());
    still_stale.session.as_mut().unwrap().id = Some(session_id(s2));
    still_stale.resumable_sessions = both;
    runtime.publish(still_stale);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Idle);

    // Fresh list lists s1 only (with s2 still published as Stopped): s1 is unmarked, s2 stays marked.
    let mut fresh = loading_state(2, PlaybackPhase::Stopped, all_signals());
    fresh.session.as_mut().unwrap().id = Some(session_id(s2));
    fresh.resumable_sessions = vec![live_record(s1, 1, Some(2_000))];
    runtime.publish(fresh);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(rig.model.life().session_id, Some(session_id(s1)));

    // A second refresh with the same stopped session must not re-mark it.
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(rig.model.life().session_id, Some(session_id(s1)));

    // s2 was absent from the fresh list, so it remains marked ended.
    let mut with_s2_again = home_state(&NAMES);
    with_s2_again.resumable_sessions = vec![live_record(s2, 2, Some(1_000))];
    runtime.publish(with_s2_again);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::Idle);
}

/// The model remembers at most 16 ended sessions (FIFO): stopping 16 distinct sessions keeps the
/// oldest suppressed, and stopping the 17th evicts the oldest so a stale list offers it again.
#[test]
fn ended_ring_holds_sixteen_sessions_and_evicts_oldest_on_seventeenth() {
    let store = Store::new();
    // 17 sessions of app 1: s1 is newest (100_000), s2..=s16 are 2_000..=16_000, s17 is oldest (1_000).
    let ids: Vec<u128> = (1_u128..=17).map(|n| 0xee00 + n).collect();
    let all_seventeen: Vec<SessionRecord> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let started = match i {
                0 => 100_000,
                16 => 1_000,
                n => (n as i64 + 1) * 1_000,
            };
            live_record(id, 1, Some(started))
        })
        .collect();

    let mut initial = home_state(&NAMES);
    initial.resumable_sessions = all_seventeen.clone();
    let (mut rig, runtime) = playing_home_rig(&store, initial);
    assert_eq!(rig.model.life().session_id, Some(session_id(ids[0])));

    // Stop sessions 1..=16 while the stale list stays identical: all 16 fit in the ring, so only
    // s17 remains offered (s1 is still suppressed).
    for &id in &ids[..16] {
        let mut stopped = loading_state(1, PlaybackPhase::Stopped, all_signals());
        stopped.session.as_mut().unwrap().id = Some(session_id(id));
        stopped.resumable_sessions = all_seventeen.clone();
        runtime.publish(stopped);
        rig.model.tick();
    }
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[16])),
        "all 16 ended sessions are still remembered, leaving only the 17th"
    );

    // Stop the 17th session: the ring evicts the oldest (s1), so s1 is offered again while
    // s2..=s17 stay suppressed.
    let mut stopped_17 = loading_state(1, PlaybackPhase::Stopped, all_signals());
    stopped_17.session.as_mut().unwrap().id = Some(session_id(ids[16]));
    stopped_17.resumable_sessions = all_seventeen.clone();
    runtime.publish(stopped_17);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[0])),
        "the 17th stop evicts the 1st from the 16-item ring"
    );

    // Stopping s1 again pushes s1 back in and evicts s2.
    let mut stopped_1_again = loading_state(1, PlaybackPhase::Stopped, all_signals());
    stopped_1_again.session.as_mut().unwrap().id = Some(session_id(ids[0]));
    stopped_1_again.resumable_sessions = all_seventeen;
    runtime.publish(stopped_1_again);
    rig.model.tick();
    assert_eq!(rig.model.life().state, State::ContinuePlaying);
    assert_eq!(
        rig.model.life().session_id,
        Some(session_id(ids[1])),
        "re-ending s1 evicts s2"
    );
}

// --- 7. Copied expiry and card arming -----------------------------------------------------------

/// Copy details shows "Copied" up to `COPIED_MS - 1` without redrawing, and reverts to
/// "Copy details" at exact `COPIED_MS` while asking for a redraw.
#[test]
fn copied_label_boundary_and_redraw_at_exact_copied_ms() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    while rig.model.tick() {}

    rig.model
        .activate(elements::LOADER_FAILURE_DETAILS)
        .unwrap();
    rig.model.activate(elements::LOADER_FAILURE_COPY).unwrap();
    assert!(rig.model.take_clipboard().is_some());
    assert_eq!(copy_label(&rig), Some("Copied"));

    rig.clock.advance(Duration::from_millis(COPIED_MS - 1));
    assert!(!rig.model.tick(), "no redraw before COPIED_MS");
    assert_eq!(copy_label(&rig), Some("Copied"));

    rig.clock.advance(Duration::from_millis(1));
    assert!(rig.model.tick(), "exact COPIED_MS asks for a redraw");
    assert_eq!(copy_label(&rig), Some("Copy details"));
    assert!(!rig.model.tick(), "no further redraw once reverted");
}

/// Card arming blocks primary/exit actions for `CARD_ARM_MS` on both a `show_rejoin_expired` card
/// and a pending card activated before `tick()`, while allowing Details and Copy immediately.
#[test]
fn card_arming_blocks_actions_until_arm_ms_while_allowing_details_and_copy() {
    // Subcase A: rejoin-expired card from a suspended session past grace.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(3, PlaybackPhase::Playing, all_signals()),
    );
    let _ = rig.model.entered_background();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    rig.clock
        .advance(Duration::from_millis(REJOIN_GRACE_MS + 1));
    rig.model.entering_foreground();
    rig.model.tick();
    assert_eq!(card_kind(&rig), Some(CardKind::RejoinExpired));

    // Before CARD_ARM_MS: primary/exit refuse, but Details and Copy succeed immediately.
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    rig.model
        .activate(elements::LOADER_FAILURE_DETAILS)
        .unwrap();
    rig.model.activate(elements::LOADER_FAILURE_COPY).unwrap();
    assert!(rig.model.take_clipboard().is_some());

    rig.clock.advance(Duration::from_millis(CARD_ARM_MS - 1));
    assert!(rig.model.activate(elements::LOADER_FAILURE_RETRY).is_err());
    rig.clock.advance(Duration::from_millis(1));
    let before = launches(&runtime);
    rig.model.activate(elements::LOADER_FAILURE_RETRY).unwrap();
    assert_eq!(launches(&runtime), before + 1);

    // Subcase B: a pending (un-held) card activated before `tick()` is held and armed from then.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    // No tick yet: activate holds the pending card and refuses until CARD_ARM_MS elapses.
    assert!(rig.model.activate(elements::LOADER_FAILURE_BACK).is_err());
    assert!(rig.model.failure_held());
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert!(!rig.model.failure_held());
    assert_eq!(rig.model.route(), Route::Game(app_id(2)));
}

// --- 8. Automation JSON shape of `LifeView` -----------------------------------------------------

/// Snapshot of `LifeView`'s automation JSON schema across every lifecycle state: top-level keys,
/// `state` snake_case names, optional fields, and nested `EndSummary` keys.
#[cfg(feature = "automation")]
#[test]
fn life_view_automation_json_shape_snapshot() {
    use quasar_client_core::player::ServerFailure;
    use serde_json::{json, Value};

    const LIFE_KEYS: [&str; 6] = [
        "app_id",
        "focus",
        "rejoin_left_ms",
        "session_id",
        "state",
        "summary",
    ];
    const SUMMARY_KEYS: [&str; 9] = [
        "app_id",
        "app_name",
        "end_reason",
        "fps_p50",
        "fps_p95",
        "latency_p50_ms",
        "latency_p95_ms",
        "play_ms",
        "recommendation",
    ];

    let sorted_keys = |value: &Value| -> Vec<String> {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("JSON object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    let snap = |rig: &Rig| -> Value {
        let value = serde_json::to_value(rig.model.life()).expect("LifeView serializes");
        assert_eq!(sorted_keys(&value), LIFE_KEYS);
        value
    };

    let app1 = app_id(1).to_string();
    let app3 = app_id(3).to_string();
    let sess = session_id(SESSION).to_string();

    // Idle
    let store = Store::new();
    let (rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert_eq!(
        snap(&rig),
        json!({
            "state": "idle",
            "focus": null,
            "session_id": null,
            "app_id": null,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // ContinuePlaying -> Launching
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(SESSION, 3, Some(1_000))];
    let (mut rig, _runtime) = playing_home_rig(&store, state);
    assert_eq!(
        snap(&rig),
        json!({
            "state": "continue_playing",
            "focus": elements::HOME_HERO_LAUNCH,
            "session_id": sess,
            "app_id": app3,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "launching",
            "focus": elements::LOADER_CANCEL,
            "session_id": null,
            "app_id": null,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Playing -> Rejoining -> RejoinExpired
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "playing",
            "focus": elements::SESSION_VIDEO,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );
    let mut dropped = loading_state(1, PlaybackPhase::Reattaching, all_signals());
    dropped.session.as_mut().unwrap().background_media_active = true;
    runtime.publish(dropped);
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(4_500));
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "rejoining",
            "focus": elements::SESSION_VIDEO,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": REJOIN_GRACE_MS - 4_500,
            "summary": null,
        })
    );
    let mut expired = loading_state(1, PlaybackPhase::Failed, all_signals());
    expired.problem = Some(problem(ProblemKind::Media, "rejoin expired"));
    runtime.publish(expired);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "rejoin_expired",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // TakenOver
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut taken = loading_state(1, PlaybackPhase::TakenOver, all_signals());
    taken.problem = Some(problem(ProblemKind::TakenOver, "taken over"));
    runtime.publish(taken);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "taken_over",
            "focus": elements::LOADER_FAILURE_TAKE_BACK,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // HostLost
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut lost = loading_state(1, PlaybackPhase::Failed, all_signals());
    let mut host_prob = problem(ProblemKind::HostLost, "host went away");
    host_prob.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".into()),
        ..ServerFailure::default()
    }));
    lost.problem = Some(host_prob);
    runtime.publish(lost);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "host_lost",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Failed
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    let mut failed = loading_state(1, PlaybackPhase::Failed, all_signals());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    rig.model.tick();
    assert_eq!(
        snap(&rig),
        json!({
            "state": "failed",
            "focus": elements::LOADER_FAILURE_RETRY,
            "session_id": sess,
            "app_id": app1,
            "rejoin_left_ms": null,
            "summary": null,
        })
    );

    // Ended (with nested EndSummary)
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(
        &store,
        loading_state(1, PlaybackPhase::Playing, all_signals()),
    );
    rig.model.tick();
    rig.clock.advance(Duration::from_secs(42));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(loading_state(1, PlaybackPhase::Stopped, all_signals()));
    rig.model.tick();
    let ended = snap(&rig);
    assert_eq!(ended["state"], json!("ended"));
    assert_eq!(ended["focus"], json!(elements::SUMMARY_DISMISS));
    assert_eq!(ended["session_id"], Value::Null);
    assert_eq!(ended["app_id"], json!(app1));
    assert_eq!(ended["rejoin_left_ms"], Value::Null);
    assert_eq!(sorted_keys(&ended["summary"]), SUMMARY_KEYS);
    assert_eq!(ended["summary"]["app_id"], json!(app1));
    assert_eq!(ended["summary"]["app_name"], json!("Rally Forever"));
    assert_eq!(ended["summary"]["play_ms"], json!(42_000));
    assert_eq!(ended["summary"]["end_reason"], json!("Ended by you"));
}
