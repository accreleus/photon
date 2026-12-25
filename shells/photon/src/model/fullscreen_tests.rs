//! "Launch in full screen" through the whole model (U11, `model::window::FullscreenFollow`): a
//! window that toggles as the view's do (native `toggle_fullscreen`, the page's
//! `toggleFullscreen`), driven frame by frame as the views drive it.

use super::*;
use crate::elements;
use crate::model::nav::Route;
use quasar_client_core::player::{LaunchProgress, PlaybackPhase, ServerSessionState};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];

/// The window's full screen as the views see it: a toggle asked of it lands when `land` is
/// called (the animation, the page's `fullscreenchange`), or never when refused.
#[derive(Default)]
struct Window {
    fullscreen: bool,
    landing: Option<bool>,
    asked: Vec<&'static str>,
}

impl Window {
    /// One frame of the view: the window's state in, then the follow's answer out.
    fn frame(&mut self, rig: &mut Rig) {
        rig.model.tick();
        rig.model.set_window_fullscreen(self.fullscreen);
        let session = rig.model.screen().is_session();
        if rig.model.follow_fullscreen(session) {
            // Both views toggle: the window's own state says which way.
            let want = !self.fullscreen;
            self.asked.push(if want { "enter" } else { "exit" });
            self.landing = Some(want);
        }
    }

    /// The change asked lands.
    fn land(&mut self) {
        if let Some(want) = self.landing.take() {
            self.fullscreen = want;
        }
    }

    /// A few frames with the change landing among them.
    fn settle(&mut self, rig: &mut Rig) {
        for _ in 0..3 {
            self.frame(rig);
            rig.clock.advance(Duration::from_millis(16));
        }
        self.land();
        for _ in 0..3 {
            self.frame(rig);
            rig.clock.advance(Duration::from_millis(16));
        }
    }

    /// The window leaves full screen by a route the model did not ask for (the green button, a
    /// long Escape, the browser's own exit, a script's `exitFullscreen`).
    fn leave_by_hand(&mut self) {
        self.fullscreen = false;
        self.landing = None;
    }

    fn take(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.asked)
    }
}

/// Home's state with `app`'s session in `phase`, every launch signal in.
fn session_state(app: u128, phase: PlaybackPhase, launch: u64) -> PlayerState {
    let mut state = home_state(&NAMES);
    let mut session = playing().session.expect("a session");
    session.app_id = uuid::Uuid::from_u128(app);
    session.id = Some(uuid::Uuid::from_u128(0x5e55 + u128::from(launch)));
    session.phase = phase;
    session.server_state = Some(ServerSessionState::Running);
    session.progress = LaunchProgress {
        launch,
        signaling_open: true,
        peer_connected: true,
        first_frame: true,
        input_open: true,
        host_assigned: true,
        server_running: true,
        app_presented: true,
        ..LaunchProgress::default()
    };
    state.session = Some(session);
    state
}

/// Play on app 2's page, its stream up and handed off.
fn play(rig: &mut Rig, runtime: &ScriptedRuntime, window: &mut Window, launch: u64) {
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    window.frame(rig);
    runtime.publish(session_state(2, PlaybackPhase::Playing, launch));
    rig.clock.advance(Duration::from_millis(400));
    window.settle(rig);
    assert!(rig.model.screen().is_session());
}

/// End session, and the session's end published.
fn end(rig: &mut Rig, runtime: &ScriptedRuntime, window: &mut Window, launch: u64) {
    assert!(rig.model.end_session());
    runtime.publish(session_state(2, PlaybackPhase::Stopped, launch));
    window.settle(rig);
    assert!(!rig.model.screen().is_session());
}

fn rig() -> (Rig, Rc<ScriptedRuntime>, Window) {
    let store = Store::new();
    let (rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.launch_fullscreen(), "on by default");
    (rig, runtime, Window::default())
}

/// Native today: the launch enters full screen, and the session's end leaves it.
#[test]
fn the_launch_enters_and_its_end_leaves() {
    let (mut rig, runtime, mut window) = rig();
    play(&mut rig, &runtime, &mut window, 1);
    assert_eq!(window.take(), ["enter"]);
    assert!(window.fullscreen);
    // The exit is asked at End session's own frame, not after the server's stop answers.
    assert!(rig.model.end_session());
    window.frame(&mut rig);
    assert_eq!(window.take(), ["exit"]);
    runtime.publish(session_state(2, PlaybackPhase::Stopped, 1));
    window.settle(&mut rig);
    assert!(!rig.model.screen().is_session());
    assert!(window.take().is_empty(), "asked once");
    assert!(!window.fullscreen);
}

/// Native today: the HUD's button leaves and enters again, the person's each time; the
/// session's end then leaves the window as the person put it.
#[test]
fn the_huds_toggle_goes_both_ways_and_the_end_keeps_it() {
    let (mut rig, runtime, mut window) = rig();
    play(&mut rig, &runtime, &mut window, 1);
    assert_eq!(window.take(), ["enter"]);
    rig.model.hud_fullscreen();
    window.settle(&mut rig);
    assert_eq!(window.take(), ["exit"]);
    rig.model.hud_fullscreen();
    window.settle(&mut rig);
    assert_eq!(window.take(), ["enter"]);
    assert!(window.fullscreen);
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty(), "the person's full screen stays");
    assert!(window.fullscreen);
}

/// The setting off: nothing entered, nothing left.
#[test]
fn the_setting_off_leaves_the_window_alone() {
    let (mut rig, runtime, mut window) = rig();
    rig.model.toggle_launch_fullscreen();
    play(&mut rig, &runtime, &mut window, 1);
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty());
}

/// #105: the launch's full screen left by hand is the person's choice for that session: nothing
/// asks to enter again, the end leaves nothing, and the next launch enters again.
#[test]
fn a_launch_full_screen_left_by_hand_stays_left() {
    let (mut rig, runtime, mut window) = rig();
    play(&mut rig, &runtime, &mut window, 1);
    assert_eq!(window.take(), ["enter"]);
    window.leave_by_hand();
    for _ in 0..4 {
        window.settle(&mut rig);
        rig.clock.advance(Duration::from_millis(1_000));
    }
    assert!(window.take().is_empty(), "nothing asked to enter again");
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty());
    play(&mut rig, &runtime, &mut window, 2);
    assert_eq!(
        window.take(),
        ["enter"],
        "the next launch honours the setting"
    );
}

/// #105: a full screen the HUD's button entered, left by hand: nothing asks to enter again.
#[test]
fn a_hud_full_screen_left_by_hand_stays_left() {
    let (mut rig, runtime, mut window) = rig();
    play(&mut rig, &runtime, &mut window, 1);
    rig.model.hud_fullscreen();
    window.settle(&mut rig);
    rig.model.hud_fullscreen();
    window.settle(&mut rig);
    assert_eq!(window.take(), ["enter", "exit", "enter"]);
    assert!(
        window.fullscreen,
        "the HUD's enter landed before the exit by hand"
    );
    window.leave_by_hand();
    for _ in 0..4 {
        window.settle(&mut rig);
        rig.clock.advance(Duration::from_millis(1_000));
    }
    assert!(window.take().is_empty(), "nothing asked to enter again");
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty());
}

/// A page reloaded in a session, up to that session playing again on its own.
fn reloaded() -> (Rig, Rc<ScriptedRuntime>, Window) {
    use crate::model::platform::Clock as _;
    let (mut rig, runtime, mut window) = rig();
    let left = rig.clock.unix_ms() - 2_000;
    let (session, app) = (uuid::Uuid::from_u128(0x5e55 + 1), uuid::Uuid::from_u128(2));
    rig.model.resume_after_reload(session, app, left);
    window.frame(&mut rig);
    assert_eq!(
        count_dispatched(&runtime, &format!("RejoinTo({session})")),
        1
    );
    assert!(rig.model.screen().is_session(), "the rejoin's loader");
    runtime.publish(session_state(2, PlaybackPhase::Playing, 1));
    rig.clock.advance(Duration::from_millis(400));
    window.settle(&mut rig);
    assert!(rig.model.screen().is_session());
    (rig, runtime, window)
}

/// #189: a reload's rejoin is not a launch: nothing asks for full screen, from its loader to its
/// end, and the launch after it honours the setting again.
#[test]
fn a_reloads_rejoin_asks_for_no_full_screen() {
    let (mut rig, runtime, mut window) = reloaded();
    assert!(window.take().is_empty(), "a rejoin is not a launch");
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty());
    play(&mut rig, &runtime, &mut window, 2);
    assert_eq!(window.take(), ["enter"], "the next launch is one");
}

/// #189: the HUD's button still works in a rejoined session, and what it did is the person's.
#[test]
fn the_huds_button_works_in_a_rejoined_session() {
    let (mut rig, runtime, mut window) = reloaded();
    rig.model.hud_fullscreen();
    window.settle(&mut rig);
    assert_eq!(window.take(), ["enter"]);
    end(&mut rig, &runtime, &mut window, 1);
    assert!(window.take().is_empty(), "the person's full screen stays");
    assert!(window.fullscreen);
}

/// #189: Continue playing is a press that puts a session on screen, as Play is (and in a browser
/// it carries the user activation full screen needs): it follows the setting.
#[test]
fn continue_playing_enters_full_screen_as_a_launch_does() {
    let store = Store::new();
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![super::life_tests::live_record(3)];
    let (mut rig, runtime) = playing_home_rig(&store, state);
    let mut window = Window::default();
    window.settle(&mut rig);
    assert!(window.take().is_empty());
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
    window.settle(&mut rig);
    assert!(rig.model.screen().is_session());
    assert_eq!(window.take(), ["enter"]);
}
