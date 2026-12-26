//! Capture through the real screens on gpui's headless context: click-to-capture, the release
//! chord, Cmd-Q, and that the UI keeps its shortcuts while released (the storage screens' too) and
//! loses the game's input while captured.
//!
//! The app's `NSEvent` monitor cannot run headless, so each simulated event goes the way the
//! monitor sends it: to `GameInput::route` first (the same code the monitor calls), and on to
//! GPUI only when that answers `PassToUi`. What differs from the app is only the NSEvent →
//! `RawInput` conversion (`macos_input::raw_input`), which this cannot exercise.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case,
//! for the reasons in `tests/keyboard.rs`.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, FocusHandle,
    HeadlessAppContext, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, Render, Window, WindowHandle,
};
use gpui_ui_kit::Button;
use photon::game_input::{GameInput, PointerLock};
use photon::screens::{self, Actions, Focus, Screen, ServerRow, Servers, Session, SignIn, Ui};
use quasar_client_core::input::{InputEvent, InputPlatform, RawInput};
use quasar_client_core::input_capture::{
    CaptureEvent, CaptureOutcome, CapturePolicy, CaptureState, Disposition, HeldInput, InputFlow,
    InputTarget,
};
use quasar_client_core::keymap::{
    MACOS_FLAG_COMMAND, MACOS_FLAG_CONTROL, MACOS_FLAG_OPTION, MACOS_FLAG_SHIFT,
};

/// `InputSink`'s gates (playback; capture for keyboard and mouse, but for the release of a held
/// press) and its record of what the host holds, recording what reaches the host.
#[derive(Default)]
struct Host {
    playing: bool,
    policy: RefCell<CapturePolicy>,
    held: RefCell<HeldInput>,
    sent: RefCell<Vec<InputEvent>>,
}

impl InputTarget for Host {
    fn send(&self, event: &InputEvent) -> Result<(), String> {
        let pad = matches!(event, InputEvent::Gamepad { .. });
        let open = pad
            || self.policy.borrow().state().forwards_keyboard_and_mouse()
            || self.held.borrow().releases_a_held_press(event);
        if self.playing && open {
            self.held.borrow_mut().observe(event);
            self.sent.borrow_mut().push(event.clone());
        }
        Ok(())
    }

    fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        let outcome = self.policy.borrow_mut().handle(event, self.playing);
        if outcome.release_held && self.playing {
            let mut held = self.held.borrow_mut();
            for event in held.release_burst() {
                self.sent.borrow_mut().push(event.clone());
                held.forget(&event);
            }
        }
        outcome
    }

    fn capture_state(&self) -> CaptureState {
        self.policy.borrow().state()
    }

    fn flow(&self) -> InputFlow {
        InputFlow {
            open: self.playing,
            session: self.playing.then(|| uuid::Uuid::from_u128(1)),
            releases: 0,
        }
    }

    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        read(&self.held.borrow())
    }
}

#[derive(Default, Clone)]
struct Lock {
    locks: Rc<Cell<u32>>,
    unlocks: Rc<Cell<u32>>,
    center: Rc<Cell<Option<(f64, f64)>>>,
}

impl PointerLock for Lock {
    fn lock(&mut self, center: Option<(f64, f64)>) {
        self.locks.set(self.locks.get() + 1);
        self.center.set(center);
    }

    fn unlock(&mut self) {
        self.unlocks.set(self.unlocks.get() + 1);
    }
}

type Input = Rc<RefCell<GameInput<Host>>>;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Session,
    SignIn,
    /// The saved servers with the remove confirmation open.
    Removing,
}

struct View {
    kind: Kind,
    input: Input,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // As in the app: after a key the ring is on what has the focus. End session takes a key
        // only under a ring that a key brought there (`screens::seen_ring`).
        let end = Button::focus_handle_for(photon::elements::SESSION_END, cx).is_focused(window);
        self.ui.ring = photon::screens::Ring {
            focused: end.then(|| photon::elements::SESSION_END.into()),
            visible: window.last_input_was_keyboard(),
            ..photon::screens::Ring::none()
        };
        let captured = self.input.borrow().capture_state() != CaptureState::Released;
        let screen = match self.kind {
            Kind::Session => Screen::Session(Session {
                app_id: uuid::Uuid::nil(),
                art: None,
                loader: None,
                failure: None,
                app_name: "Desktop".into(),
                phase: "playing".into(),
                detail: None,
                stream: None,
                problem: None,
                captured,
                // The HUD's pill at rest (bottom dock), hidden while captured.
                hud: Some({
                    let mut hud = photon::model::fixture::hud_view();
                    hud.captured = captured;
                    hud.level = if captured {
                        photon::model::hud::Level::Hidden
                    } else {
                        photon::model::hud::Level::Pill
                    };
                    hud
                }),
                cues: Default::default(),
                room: Default::default(),
                touch: None,
            }),
            Kind::SignIn => Screen::SignIn(SignIn {
                server: "https://quasar.example:8443".into(),
                notice: None,
                email: String::new(),
                password: photon::screens::Masked::default(),
                remember_password: false,
                signing_in: false,
                saved_elsewhere: false,
                not_remembered: false,
                problems: Vec::new(),
            }),
            Kind::Removing => {
                let row = ServerRow {
                    id: uuid::Uuid::from_u128(1),
                    name: "quasar.example:8443".into(),
                    url: "https://quasar.example:8443".into(),
                };
                Screen::Servers(Servers {
                    rows: vec![row.clone()],
                    confirm_remove: Some(row),
                    problem: None,
                    set_aside: Vec::new(),
                    set_aside_notice: None,
                })
            }
        };
        screens::render(&screen, &self.ui, cx)
    }
}

#[derive(Default, Clone)]
struct Counts {
    end_session: Rc<Cell<u32>>,
    sign_in: Rc<Cell<u32>>,
    quit: Rc<Cell<u32>>,
    remember: Rc<Cell<u32>>,
    confirm_remove: Rc<Cell<u32>>,
    cancel_remove: Rc<Cell<u32>>,
}

struct Rig {
    cx: HeadlessAppContext,
    window: WindowHandle<View>,
    input: Input,
    lock: Lock,
    focus: Focus,
    counts: Counts,
}

fn rig(kind: Kind, playing: bool) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = gpui::Platform::text_system(&platform);
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    let counts = Counts::default();
    let quit = Rc::clone(&counts.quit);
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
        app.on_action(move |_: &screens::Quit, _| quit.set(quit.get() + 1));
    });

    let lock = Lock::default();
    let host = Host {
        playing,
        ..Host::default()
    };
    let input: Input = Rc::new(RefCell::new(GameInput::new(host, Box::new(lock.clone()))));
    {
        let mut input = input.borrow_mut();
        input.set_window_key(true);
        if playing {
            // Engages on its own, as the app does when playback starts; released again so each
            // case starts from the click.
            input.follow_core();
            input.route(key(0x06, true, CHORD));
            input.route(key(0x06, false, CHORD));
        }
    }

    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let (c, s, i) = (counts.clone(), Rc::clone(&slot), Rc::clone(&input));
    let window = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            let count = |cell: &Rc<Cell<u32>>| {
                let cell = Rc::clone(cell);
                Rc::new(move |_: &mut Window, _: &mut App| cell.set(cell.get() + 1))
            };
            actions.end_session = count(&c.end_session);
            actions.sign_in = count(&c.sign_in);
            actions.cancel_remove = count(&c.cancel_remove);
            // The dialogs' and forms' buttons are kit buttons: a press reaches the model as its
            // element id, counted here as the callback it stands for.
            let pressed = c.clone();
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                let cell = match id {
                    photon::elements::SIGN_IN_SUBMIT => &pressed.sign_in,
                    photon::elements::REMOVE_CONFIRM => &pressed.confirm_remove,
                    photon::elements::REMOVE_CANCEL => &pressed.cancel_remove,
                    _ => return,
                };
                cell.set(cell.get() + 1);
            });
            let remember = Rc::clone(&c.remember);
            actions.remember_changed = Rc::new(move |_, _, _| remember.set(remember.get() + 1));
            let engage = Rc::clone(&i);
            actions.engage = Rc::new(move |_, _| engage.borrow_mut().engage());
            let focus = Focus::new(app);
            *s.borrow_mut() = Some(focus.clone());
            let ui = Ui {
                actions,
                focus,
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { kind, input: i, ui })
        })
        .unwrap();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        input,
        lock,
        focus,
        counts,
    };
    rig.draw();
    rig
}

const CHORD: u64 = MACOS_FLAG_CONTROL | MACOS_FLAG_OPTION | MACOS_FLAG_SHIFT;

fn key(keycode: u32, pressed: bool, flags: u64) -> RawInput {
    RawInput::Key {
        platform: InputPlatform::Macos,
        keycode,
        pressed,
        repeat: false,
        flags,
    }
}

/// The macOS virtual keycode of a GPUI key name, for the keys these cases press.
fn vk(key: &str) -> u32 {
    match key {
        "a" => 0x00,
        "z" => 0x06,
        "q" => 0x0C,
        "tab" => 0x30,
        "enter" => 0x24,
        "escape" => 0x35,
        "space" => 0x31,
        other => panic!("no keycode for {other}"),
    }
}

/// A modifier's keycode, its device-dependent bit and its device-independent flag.
fn modifiers(m: &Modifiers) -> Vec<(u32, u64)> {
    let mut held = Vec::new();
    if m.control {
        held.push((0x3B, 0x01 | MACOS_FLAG_CONTROL));
    }
    if m.alt {
        held.push((0x3A, 0x20 | MACOS_FLAG_OPTION));
    }
    if m.shift {
        held.push((0x38, 0x02 | MACOS_FLAG_SHIFT));
    }
    if m.platform {
        held.push((0x37, 0x08 | MACOS_FLAG_COMMAND));
    }
    held
}

impl Rig {
    /// Run `f` in the window, outside any view update (drawing renders the view).
    fn in_window<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let any: AnyWindowHandle = self.window.into();
        self.cx
            .update_window(any, |_, window, app| f(window, app))
            .unwrap()
    }

    /// Redraw: the capture state lives outside GPUI, so the view is told it changed first.
    fn draw(&mut self) {
        self.window
            .update(&mut self.cx, |_, _, cx| cx.notify())
            .unwrap();
        self.in_window(|window, app| {
            let _ = window.draw(app);
        });
    }

    fn route(&mut self, raw: RawInput) -> Disposition {
        self.input.borrow_mut().route(raw)
    }

    /// One keystroke the way the monitor delivers it: modifier changes, the key down (on to GPUI
    /// when the router passes it), the key up, the modifiers released.
    fn press(&mut self, keys: &str) {
        for text in keys.split(' ') {
            let keystroke = Keystroke::parse(text).unwrap();
            let held = modifiers(&keystroke.modifiers);
            let mut flags = 0;
            for (code, bits) in &held {
                flags |= bits;
                self.route(RawInput::ModifierKey {
                    platform: InputPlatform::Macos,
                    keycode: *code,
                    flags,
                });
            }
            let code = vk(&keystroke.key);
            if self.route(key(code, true, flags)) == Disposition::PassToUi {
                let keystroke = keystroke.clone();
                self.in_window(|window, app| {
                    window.dispatch_keystroke(keystroke, app);
                });
                self.cx.run_until_parked();
            }
            self.route(key(code, false, flags));
            for (code, bits) in held.iter().rev() {
                flags &= !bits;
                self.route(RawInput::ModifierKey {
                    platform: InputPlatform::Macos,
                    keycode: *code,
                    flags,
                });
            }
            self.draw();
        }
    }

    /// A left click at `(x, y)`, monitor first.
    fn click(&mut self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        let button = |pressed| RawInput::Button {
            platform: InputPlatform::Macos,
            button: 0,
            pressed,
        };
        if self.route(button(true)) == Disposition::PassToUi {
            self.dispatch(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
        }
        if self.route(button(false)) == Disposition::PassToUi {
            self.dispatch(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        }
        self.draw();
    }

    fn dispatch(&mut self, event: PlatformInput) {
        self.in_window(|window, app| {
            window.dispatch_event(event, app);
        });
        self.cx.run_until_parked();
    }

    fn focus(&mut self, handle: &FocusHandle) {
        self.in_window(|window, app| window.focus(handle, app));
        self.draw();
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        let handle = handle.clone();
        self.in_window(|window, _| handle.is_focused(window))
    }

    fn button(&mut self, id: &'static str) -> FocusHandle {
        self.cx.update(|app| Button::focus_handle_for(id, app))
    }

    fn state(&self) -> CaptureState {
        self.input.borrow().capture_state()
    }

    fn sent(&self) -> Vec<InputEvent> {
        std::mem::take(&mut *self.input.borrow().router().target().sent.borrow_mut())
    }
}

/// A point on the picture clear of the overlay (bottom left, 360 wide).
const ON_PICTURE: (f32, f32) = (700.0, 200.0);

fn a_click_on_the_picture_captures_and_locks_the_pointer() {
    let mut rig = rig(Kind::Session, true);
    assert_eq!(rig.state(), CaptureState::Released);
    let locks = rig.lock.locks.get();
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    assert_eq!(
        rig.state(),
        CaptureState::PointerLocked,
        "the click captured"
    );
    assert_eq!(rig.lock.locks.get(), locks + 1, "the pointer was locked");
    assert!(
        rig.sent().is_empty(),
        "the engaging click reaches neither the game nor (its release) the host"
    );
}

fn a_click_does_not_capture_outside_playback() {
    let mut rig = rig(Kind::Session, false);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    assert_eq!(rig.state(), CaptureState::Released);
    assert_eq!(rig.lock.locks.get(), 0);
}

fn while_captured_keys_and_clicks_go_to_the_game_not_the_overlay() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    rig.sent();
    // Return on the focused End session button would end the session if the UI got it.
    let end = rig.button(photon::elements::SESSION_END);
    rig.focus(&end);
    rig.press("enter");
    rig.click(40.0, 650.0); // where the overlay sits when released
    assert_eq!(rig.counts.end_session.get(), 0, "the overlay got nothing");
    assert_eq!(
        rig.sent(),
        vec![
            InputEvent::Key {
                code: 28,
                pressed: true
            },
            InputEvent::Key {
                code: 28,
                pressed: false
            },
            InputEvent::MouseButton {
                button: 0x110,
                pressed: true
            },
            InputEvent::MouseButton {
                button: 0x110,
                pressed: false
            },
        ]
    );
}

fn the_release_chord_releases_and_the_overlay_is_reachable_again() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    let unlocks = rig.lock.unlocks.get();
    rig.press("ctrl-alt-shift-z");
    assert_eq!(rig.state(), CaptureState::Released);
    assert_eq!(rig.lock.unlocks.get(), unlocks + 1, "the pointer was freed");
    let sent = rig.sent();
    assert!(
        !sent
            .iter()
            .any(|e| matches!(e, InputEvent::Key { code: 44, .. })),
        "Z never reaches the game: {sent:?}"
    );
    // To End session with a key, as a person gets there (from the Menu button beside it, one step
    // back): under the ring that brings, one Return ends the session.
    let menu = rig.button(photon::elements::HUD_MENU);
    rig.focus(&menu);
    rig.press("shift-tab");
    let end = rig.button(photon::elements::SESSION_END);
    assert!(rig.focused(&end), "one step back from Menu is End session");
    rig.press("enter");
    assert_eq!(rig.counts.end_session.get(), 1, "End session works again");
    assert!(rig.sent().is_empty());
}

/// End session on the released HUD pill, where the live window draws it (bottom dock).
const ON_END_SESSION: (f32, f32) = (706.0, 670.0);

fn a_click_on_end_session_ends_it_and_does_not_capture() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    rig.press("ctrl-alt-shift-z");
    assert_eq!(rig.state(), CaptureState::Released);
    rig.sent();
    let locks = rig.lock.locks.get();
    rig.click(ON_END_SESSION.0, ON_END_SESSION.1);
    assert_eq!(
        rig.counts.end_session.get(),
        1,
        "the click ended the session"
    );
    assert_eq!(
        rig.state(),
        CaptureState::Released,
        "a click on the overlay is not a click on the picture"
    );
    assert_eq!(rig.lock.locks.get(), locks, "the pointer was not locked");
    assert!(rig.sent().is_empty(), "nothing reached the game");
}

fn escape_goes_to_the_game_while_captured() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    rig.sent();
    rig.press("escape");
    assert_eq!(
        rig.state(),
        CaptureState::PointerLocked,
        "Escape does not release"
    );
    assert_eq!(
        rig.sent(),
        vec![
            InputEvent::Key {
                code: 1,
                pressed: true
            },
            InputEvent::Key {
                code: 1,
                pressed: false
            },
        ]
    );
}

fn cmd_q_quits_while_captured_and_is_not_sent() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    rig.sent();
    rig.press("cmd-q");
    assert_eq!(rig.counts.quit.get(), 1, "Cmd-Q reaches the app's Quit");
    let sent = rig.sent();
    assert!(
        !sent
            .iter()
            .any(|e| matches!(e, InputEvent::Key { code: 16, .. })),
        "Q is not sent: {sent:?}"
    );
}

fn ui_shortcuts_work_while_released() {
    // Signed in, no session: the monitor passes everything to the UI.
    let mut rig = rig(Kind::SignIn, false);
    let (email, password) = (rig.focus.email.clone(), rig.focus.password.clone());
    rig.focus(&email);
    rig.press("tab");
    assert!(rig.focused(&password), "Tab moves focus");
    rig.press("enter");
    assert_eq!(rig.counts.sign_in.get(), 1, "Return submits");
    rig.press("cmd-q");
    assert_eq!(rig.counts.quit.get(), 1, "Cmd-Q quits");
    assert!(rig.sent().is_empty());
}

/// The storage screens' keys (`tests/keyboard.rs`) with the event monitor in front, as in the app:
/// a runtime's game input exists on every screen it is installed for, released and with core's
/// gate closed outside a session, and must leave Tab, Space and Escape to the UI. The sign-in form.
fn remember_password_keeps_its_keys_while_released() {
    let mut rig = rig(Kind::SignIn, false);
    let (password, remember) = (rig.focus.password.clone(), rig.focus.remember.clone());
    rig.focus(&password);
    rig.press("tab");
    assert!(rig.focused(&remember), "password -> Remember password");
    rig.press("space");
    assert_eq!(rig.counts.remember.get(), 1, "Space toggles it");
    assert_eq!(rig.counts.sign_in.get(), 0, "and does not sign in");
    assert!(rig.sent().is_empty());
}

/// As above, the remove confirmation.
fn the_remove_dialog_keeps_its_keys_while_released() {
    let mut rig = rig(Kind::Removing, false);
    let dialog = rig.focus.dialog.clone();
    rig.focus(&dialog);
    rig.press("escape");
    assert_eq!(
        rig.counts.cancel_remove.get(),
        1,
        "Escape cancels the removal"
    );
    rig.press("tab");
    let confirm = rig.button(photon::elements::REMOVE_CONFIRM);
    assert!(rig.focused(&confirm), "Tab stays in the dialog");
    rig.press("escape");
    assert_eq!(rig.counts.cancel_remove.get(), 2);
    assert_eq!(rig.counts.confirm_remove.get(), 0, "Escape never removes");
    assert_eq!(rig.state(), CaptureState::Released);
    assert!(rig.sent().is_empty());
}

fn tab_is_the_game_s_while_captured() {
    let mut rig = rig(Kind::Session, true);
    rig.click(ON_PICTURE.0, ON_PICTURE.1);
    rig.sent();
    let end = rig.button(photon::elements::SESSION_END);
    rig.focus(&end);
    rig.press("tab");
    assert!(rig.focused(&end), "focus did not move");
    assert_eq!(
        rig.sent(),
        vec![
            InputEvent::Key {
                code: 15,
                pressed: true
            },
            InputEvent::Key {
                code: 15,
                pressed: false
            },
        ]
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "a_click_on_the_picture_captures_and_locks_the_pointer",
        a_click_on_the_picture_captures_and_locks_the_pointer,
    ),
    (
        "a_click_does_not_capture_outside_playback",
        a_click_does_not_capture_outside_playback,
    ),
    (
        "while_captured_keys_and_clicks_go_to_the_game_not_the_overlay",
        while_captured_keys_and_clicks_go_to_the_game_not_the_overlay,
    ),
    (
        "the_release_chord_releases_and_the_overlay_is_reachable_again",
        the_release_chord_releases_and_the_overlay_is_reachable_again,
    ),
    (
        "a_click_on_end_session_ends_it_and_does_not_capture",
        a_click_on_end_session_ends_it_and_does_not_capture,
    ),
    (
        "escape_goes_to_the_game_while_captured",
        escape_goes_to_the_game_while_captured,
    ),
    (
        "cmd_q_quits_while_captured_and_is_not_sent",
        cmd_q_quits_while_captured_and_is_not_sent,
    ),
    (
        "ui_shortcuts_work_while_released",
        ui_shortcuts_work_while_released,
    ),
    (
        "tab_is_the_game_s_while_captured",
        tab_is_the_game_s_while_captured,
    ),
    (
        "remember_password_keeps_its_keys_while_released",
        remember_password_keeps_its_keys_while_released,
    ),
    (
        "the_remove_dialog_keeps_its_keys_while_released",
        the_remove_dialog_keeps_its_keys_while_released,
    ),
];

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for (name, _) in CASES {
        let status = std::process::Command::new(&exe).arg(name).status().unwrap();
        println!(
            "test {name} ... {}",
            if status.success() { "ok" } else { "FAILED" }
        );
        failed += u32::from(!status.success());
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
