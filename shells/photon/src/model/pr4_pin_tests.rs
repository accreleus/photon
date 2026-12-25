//! Characterisation pins requested before #84 PR 4 moves the held card and toast lifecycle (and
//! their actions) into `quasar_client_core::session_view`.
//!
//! Drives `AppModel` only through its model API (no private `loading`/`life`/`live` field
//! access), uses the stepped clock, and keeps every loop bounded.

use super::*;
use crate::elements;
use crate::model::library::PaletteCommand;
use crate::model::lifecycle::State;
use crate::model::loader::{LaunchPhase, LoaderView, ToastVariant};
use crate::screens::ToastPanel;
use quasar_client_core::player::{LaunchProgress, PlaybackPhase, ServerSessionState};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const SESSION: u128 = 0x5e55;
const HANDOFF_MS: u64 = super::super::loading::HANDOFF_MS;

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

/// Signalling open on a running server: the loader's step 1, not revealed.
fn signalling_launch(launch: u64) -> LaunchProgress {
    LaunchProgress {
        signaling_open: true,
        host_assigned: true,
        server_running: true,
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

fn handoff_on(rig: &Rig) -> bool {
    match rig.model.screen() {
        Screen::Session(session) => session.cues.handoff,
        _ => false,
    }
}

/// Lay the video out once, as a session frame does: the fake surface shows.
fn place_video(rig: &Rig) {
    let place = rig.model.video_hook();
    place(
        Rect {
            x: 0.0,
            y: 40.0,
            width: 800.0,
            height: 450.0,
        },
        2.0,
    );
    assert!(rig.video.visible.get(), "the video shows once placed");
}

/// C17: a pending launch cancelled, then observed with no session, shows no loader.
#[test]
fn cancelled_pending_launch_observed_with_no_session_shows_no_loader() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let pending = loader_on(&rig).expect("the pending loader");
    assert_eq!(pending.step, 0);
    assert_eq!(pending.title, "Starting Orbital Garden");
    assert!(rig.model.loader_up());

    assert!(rig.model.cancel_launch());
    assert!(!rig.model.loader_up());
    assert_eq!(loader_on(&rig), None);
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));

    // Core publishes no session; the clock runs past the pending loader's Host stall.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(loader_on(&rig), None);
    rig.clock
        .advance(Duration::from_millis(LaunchPhase::Host.stall_ms()));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(loader_on(&rig), None);
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    assert!(!rig.model.failure_held());
    assert_eq!(toast_on(&rig), None);
}

/// C32: `leave_running` (the app backgrounded with its session playing) while the loader is up
/// drops the loader.
#[test]
fn leave_running_while_loader_up_drops_the_loader() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    // Playing (so it is kept through the background) but not yet revealed.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Playing,
        signalling_launch(1),
    ));
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert_eq!(loader_on(&rig).expect("loader").step, 1);
    place_video(&rig);

    let _ = rig.model.entered_background();
    assert!(!rig.model.loader_up());
    assert_eq!(loader_on(&rig), None);
    assert!(!rig.video.visible.get(), "the video hides on leave_running");
    assert_eq!(
        rig.model.kept_session(),
        Some((session_id(SESSION), app_id(2)))
    );
}

/// S13: `tick()` reports a change on loader progress and when the handoff's fade ends.
#[test]
fn tick_reports_change_on_loader_progress_and_handoff_end() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();

    // Loader progress on the clock alone (no publish): the Host stall.
    rig.clock
        .advance(Duration::from_millis(LaunchPhase::Host.stall_ms()));
    assert!(rig.model.tick(), "the stall shows");
    assert_eq!(
        loader_on(&rig)
            .expect("stalled loader")
            .stall
            .map(|stall| stall.title),
        Some("Still looking for a host")
    );

    // Loader progress from a publish: step 1.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        signalling_launch(1),
    ));
    assert!(rig.model.tick(), "step 1");
    assert_eq!(loader_on(&rig).expect("loader").step, 1);

    // Revealed: the loader goes and the handoff fade starts.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    assert!(rig.model.tick(), "revealed");
    assert_eq!(loader_on(&rig), None);
    assert!(handoff_on(&rig));

    rig.clock.advance(Duration::from_millis(HANDOFF_MS - 1));
    assert!(!rig.model.tick(), "no change 1 ms before the handoff's end");
    assert!(handoff_on(&rig), "still fading 1 ms before its end");

    rig.clock.advance(Duration::from_millis(1));
    assert!(rig.model.tick(), "the handoff's end");
    assert!(!handoff_on(&rig));
}

/// S10: End session while a different app's launch is followed stops, and leaves that launch's
/// loader and the video alone.
#[test]
fn end_session_while_a_different_app_is_followed_leaves_its_loader() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    // The hero's Play follows Orbital Garden (app 2) ...
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    // ... while core's session on screen is Night Train's (app 3).
    runtime.publish_meanwhile(loading_state(
        3,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    rig.model.tick();
    assert!(rig.model.loader_up());
    place_video(&rig);
    let stops = count_dispatched(&runtime, "Stop");

    assert!(rig.model.end_session());
    assert_eq!(count_dispatched(&runtime, "Stop"), stops + 1, "stopped");
    assert!(
        rig.model.loader_up(),
        "the followed launch is not cancelled"
    );
    assert!(rig.video.visible.get(), "the video is not hidden");
}

/// S09/S11: the video hides on Cancel and on End session.
#[test]
fn video_hides_on_cancel_and_on_end_session() {
    // S09: Cancel.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        signalling_launch(1),
    ));
    rig.model.tick();
    assert!(rig.model.loader_up());
    place_video(&rig);
    assert!(rig.model.cancel_launch());
    assert!(!rig.video.visible.get(), "hidden on cancel");

    // S11: End session.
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
    rig.clock.advance(Duration::from_millis(HANDOFF_MS));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    place_video(&rig);
    assert!(rig.model.end_session());
    assert!(!rig.video.visible.get(), "hidden on end");
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    assert_eq!(rig.model.life().state, State::Ended);
}

/// S20: there is no HUD session while the loader is up.
#[test]
fn no_hud_session_while_the_loader_is_up() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert_eq!(
        rig.model.hud_summon(),
        Err("no session on screen".to_owned()),
        "pending loader"
    );

    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        signalling_launch(1),
    ));
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert!(matches!(rig.model.screen(), Screen::Session(_)));
    assert_eq!(
        rig.model.hud_summon(),
        Err("no session on screen".to_owned()),
        "bound loader"
    );

    runtime.publish(loading_state(
        2,
        PlaybackPhase::Playing,
        all_signals_launch(1),
    ));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(rig.model.hud_summon(), Ok(()), "the HUD once revealed");
}

/// N8: a tile Play that succeeds clears the stale refused toast, so it does not come back after
/// that launch is cancelled.
#[test]
fn successful_tile_play_clears_the_stale_refused_toast() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));

    // A launch is out; the tile Play (⌘Return in the palette) on Rally Forever is refused.
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("rally");
    (rig.model.runtime_actions().unwrap().launch)(app_id(2));
    rig.model.palette_command(PaletteCommand::Play);
    assert!(rig.model.cancel_launch());
    let refused = toast_on(&rig).expect("the refusal toast");
    assert_eq!(refused.toast.variant, ToastVariant::Danger);
    assert_eq!(refused.toast.title, "Rally Forever didn't start");
    assert_eq!(refused.toast.body, "A launch is already out.");

    // A tile Play that goes through.
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("night");
    rig.model.palette_command(PaletteCommand::Play);
    // The toast is drawn on a frame screen, so it can only be read again once the loader goes.
    assert!(rig.model.loader_up(), "Night Train's Play went through");

    // Cancelled: the stale refusal does not come back.
    assert!(rig.model.cancel_launch());
    assert_eq!(toast_on(&rig), None);
    rig.model.tick();
    assert_eq!(toast_on(&rig), None);
}
