//! The setup forms (sign-in, a server's address, the saved servers) in a window lower than they
//! are: a phone held sideways, with its keyboard open or not (#393). Every field and button is
//! reached by a finger and by a wheel, and pressed there; focus brings its control into view; a
//! form that fits stays where it is; and a form left alone draws no more frames, wherever the
//! pointer rests (#399). Through the real screens on gpui's headless context.
//!
//! What is on screen is read from where the controls were laid out, against the room between the
//! bar and the window's bottom, so that the cases say the same of any way the forms are drawn.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, as `tests/touch.rs` has it,
//! and one process for every single app: a case takes the number of its run. The kit keeps its
//! buttons' focus handles for the whole thread, so in a second app in the same process a button
//! would have a handle of the first one's, and the focus would read as being elsewhere.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, FocusHandle,
    HeadlessAppContext, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Platform as _, PlatformInput, PlatformTextSystem,
    PointerDevice, PointerEvent, PointerPhase, Render, ScrollDelta, ScrollWheelEvent, SharedString,
    TestAppContext, TestDispatcher, TouchEvent, TouchId, TouchPhase, Window,
};
use gpui_ui_kit::Button;
use photon::device::Form;
use photon::elements::{
    self, ADD_SERVER_ADDRESS, ADD_SERVER_DETAILS, ADD_SERVER_SUBMIT, ALERT_NOT_REMEMBERED_DISMISS,
    CERTIFICATE_BACK, CERTIFICATE_TRUST, LAN_ACCEPT, LAN_BACK, SERVERS_ADD, SIGN_IN_CHANGE_SERVER,
    SIGN_IN_EMAIL, SIGN_IN_PASSWORD, SIGN_IN_SUBMIT,
};
use photon::screens::{self, Actions, Chrome, Focus, Ring, Screen, Ui};
use photon::theme::{len, tokens, Layout};

/// The page's foot as `/play` draws it under the screens.
#[path = "../../photon-web/src/foot.rs"]
mod foot;

/// What `/play` has of a phone held sideways (844 × 390): the page's foot takes 40.
const SIDEWAYS: (f32, f32) = (844.0, 350.0);
/// The same with the phone's keyboard open.
const KEYBOARD: (f32, f32) = (844.0, 200.0);
/// Windows every form of these tests is lower than.
const LOW: [(f32, f32); 2] = [SIDEWAYS, KEYBOARD];

/// The person's text sizes: the usual one and the largest.
const TEXT: [f32; 2] = [1.0, tokens::TEXT_SCALE_LARGEST];

const NOTICE: &str = "You are signed out here. The server did not answer, so it may keep this \
                      sign-in until it expires. To be sure that it ends, change your password.";

/// More frames than any one act of these tests asks for: a form that goes on asking is stopped
/// here. (gpui's test context draws a window that wants a frame at once, so it would not return.)
const ENDLESS: u32 = 60;

struct View {
    screen: Rc<RefCell<Screen>>,
    layout: Layout,
    ui: Ui,
    /// The frames drawn since the last act.
    drawn: Rc<Cell<u32>>,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn.set(self.drawn.get() + 1);
        assert!(self.drawn.get() < ENDLESS, "frames without end");
        photon::theme::forget_placed();
        photon::theme::sync_layout(self.layout, window, cx);
        // A copy for every frame, as the app draws it.
        screens::render(&self.screen.borrow(), &self.ui.clone(), cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    focus: Focus,
    /// The buttons pressed, by element id.
    pressed: Rc<RefCell<Vec<String>>>,
    /// How often "Remember password" was changed.
    remembered: Rc<Cell<u32>>,
    drawn: Rc<Cell<u32>>,
    size: (f32, f32),
    /// What the bar and the window's edges leave: the form's top, and what is under it.
    top: f32,
    below: f32,
    touches: u64,
}

/// The first app of this process, and the text it draws: a second one is the rig's mistake (see
/// above).
fn text_system() -> Arc<dyn PlatformTextSystem> {
    static FIRST: AtomicBool = AtomicBool::new(true);
    assert!(FIRST.swap(false, Ordering::Relaxed), "one app per process");
    gpui_ui_kit::input::clear_all_input_states();
    gpui_macos::MacPlatform::new(true).text_system()
}

fn chrome_of(form: Form) -> Chrome {
    match form {
        Form::Tv => Chrome::couch(),
        // As the mobile shells have it: a finger that comes down moves no focus.
        Form::Phone => Chrome {
            tap_blurs: true,
            ..Chrome::macos()
        },
        _ => Chrome::macos(),
    }
}

fn rig(screen: Screen, form: Form, window: (f32, f32)) -> Rig {
    rig_at(screen, form, window, 1.0)
}

/// [`rig`] with text at `text` times its size.
fn rig_at(screen: Screen, form: Form, (width, height): (f32, f32), text: f32) -> Rig {
    let mut cx = HeadlessAppContext::with_platform(text_system(), Arc::new(()), || Ok(None));
    let layout = if form == Form::Tv {
        Layout::of(form, width, height)
    } else {
        Layout::DESKTOP
    }
    .with_text(text);
    let safe = cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(layout);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
        chrome_of(form).safe_area
    });
    let screen = Rc::new(RefCell::new(screen));
    let pressed: Rc<RefCell<Vec<String>>> = Default::default();
    let remembered: Rc<Cell<u32>> = Default::default();
    let drawn: Rc<Cell<u32>> = Default::default();
    let frames = Rc::clone(&drawn);
    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let (shown, kept) = (Rc::clone(&screen), Rc::clone(&slot));
    let (presses, changes) = (Rc::clone(&pressed), Rc::clone(&remembered));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                presses.borrow_mut().push(id.to_owned());
            });
            actions.remember_changed = Rc::new(move |_, _: &mut Window, _: &mut App| {
                changes.set(changes.get() + 1);
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: chrome_of(form),
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            *kept.borrow_mut() = Some(ui.focus.clone());
            app.new(|_| View {
                screen: shown,
                layout,
                ui,
                drawn: frames,
            })
        })
        .unwrap()
        .into();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        screen,
        focus,
        pressed,
        remembered,
        drawn,
        size: (width, height),
        top: f32::from(len(tokens::TOPBAR_H) + safe.top),
        below: f32::from(safe.bottom),
        touches: 0,
    };
    rig.draw();
    rig
}

fn at(id: &str) -> Bounds<Pixels> {
    photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"))
}

/// The same place, but for rounding.
fn same(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.5
}

fn top_of(id: &str) -> f32 {
    f32::from(at(id).top())
}

impl Rig {
    /// `act` on the window, and whatever it sets off.
    fn act<R>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.drawn.set(0);
        let window = self.window;
        let done = self
            .cx
            .update_window(window, |_, window, app| act(window, app))
            .unwrap();
        self.cx.run_until_parked();
        done
    }

    /// Two frames, as the platform gives them: what was put off to the next one is done first, and a
    /// scroll asked for while one is built shows in the next.
    fn draw(&mut self) {
        for _ in 0..2 {
            self.act(|window, app| {
                window.simulate_next_frame(app);
                window.refresh();
                let _ = window.draw(app);
            });
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.act(|window, app| {
            window.dispatch_event(event, app);
        });
        self.draw();
    }

    /// The frames `events` ask for, one after the other, until the form asks for no other.
    fn frames_until_rest(&mut self, events: Vec<PlatformInput>) -> u32 {
        let mut frames = 0;
        for event in events {
            self.act(|window, app| {
                window.dispatch_event(event, app);
            });
            frames += self.drawn.get();
        }
        for _ in 0..ENDLESS {
            let asked = self.act(|window, app| window.simulate_next_frame(app));
            if asked == 0 && self.drawn.get() == 0 {
                return frames;
            }
            frames += self.drawn.get();
        }
        panic!("{:?}: a frame is asked for in every frame", self.size);
    }

    fn show(&mut self, screen: Screen) {
        *self.screen.borrow_mut() = screen;
        self.draw();
    }

    fn resize(&mut self, (width, height): (f32, f32)) {
        self.drawn.set(0);
        self.cx
            .simulate_window_resize(self.window, size(px(width), px(height)));
        self.size = (width, height);
        self.draw();
    }

    /// Whether `id` with `room` round it lies between the bar and the window's bottom.
    fn shows_with(&self, id: &str, room: f32) -> bool {
        let control = at(id).dilate(px(room));
        px(self.top) <= control.top() && control.bottom() <= px(self.size.1 - self.below)
    }

    fn shows(&self, id: &str) -> bool {
        self.shows_with(id, 0.0)
    }

    /// A wheel or a trackpad moves the form up by `by` points.
    fn wheel(&mut self, by: f32) {
        self.wheel_at(self.size.0 / 2.0, by);
    }

    /// [`Rig::wheel`] with the pointer `x` points from the window's left side.
    fn wheel_at(&mut self, x: f32, by: f32) {
        let middle = (self.top + self.size.1) / 2.0;
        let position = point(px(x), px(middle));
        let modifiers = Modifiers::default();
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }));
        self.send(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-by))),
            modifiers,
            touch_phase: TouchPhase::Moved,
        }));
    }

    fn touch(&mut self, phase: TouchPhase, (x, y): (f32, f32)) {
        self.send(PlatformInput::Touch(TouchEvent {
            id: TouchId(self.touches),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
        }));
    }

    /// A finger put down at `from` moves up by `by` points, stops, and is lifted.
    fn finger(&mut self, from: (f32, f32), by: f32) {
        self.touches += 1;
        self.touch(TouchPhase::Started, from);
        for part in [0.25, 0.5, 0.75, 1.0] {
            self.touch(TouchPhase::Moved, (from.0, from.1 - by * part));
        }
        // Longer than gpui takes a finger for still moving (40 ms): lifted sooner, it flings.
        std::thread::sleep(std::time::Duration::from_millis(80));
        self.touch(TouchPhase::Ended, (from.0, from.1 - by));
    }

    fn tap(&mut self, (x, y): (f32, f32)) {
        self.touches += 1;
        self.touch(TouchPhase::Started, (x, y));
        self.touch(TouchPhase::Ended, (x, y));
    }

    /// `id` brought into view by `hand` alone, from wherever the form stands.
    fn reach(&mut self, hand: Hand, id: &str) {
        for _ in 0..40 {
            if self.shows(id) {
                return;
            }
            let down = at(id).bottom() > px(self.size.1);
            let by = if down { 48.0 } else { -48.0 };
            match hand {
                Hand::Wheel => self.wheel(by),
                Hand::Finger => {
                    let middle = (self.top + self.size.1) / 2.0;
                    self.finger((self.size.0 / 2.0, middle + by / 2.0), by);
                }
            }
        }
        panic!("{:?}, {hand:?}: {id} cannot be reached", self.size);
    }

    /// `id`, on screen, takes a finger's tap.
    fn press(&mut self, id: &str) {
        assert!(self.shows(id), "{:?}: {id} is on screen", self.size);
        self.pressed.borrow_mut().clear();
        let middle = at(id).center();
        self.tap((f32::from(middle.x), f32::from(middle.y)));
        assert_eq!(*self.pressed.borrow(), [id], "{:?}", self.size);
    }

    fn key(&mut self, key: &str) {
        let key = Keystroke::parse(key).unwrap();
        self.act(|window, app| {
            window.dispatch_keystroke(key, app);
        });
        self.draw();
    }

    fn button(&mut self, id: &str) -> FocusHandle {
        let id = SharedString::from(id.to_owned());
        self.cx.update(|app| Button::focus_handle_for(id, app))
    }

    /// The mouse button goes down (`true`) or up at `position`.
    fn mouse(position: (f32, f32), down: bool, button: MouseButton) -> PlatformInput {
        let position = point(px(position.0), px(position.1));
        let modifiers = Modifiers::default();
        if down {
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            })
        } else {
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            })
        }
    }

    /// A finger as the mobile shells tell of it before they make a click of it.
    fn pointer(position: (f32, f32), phase: PointerPhase) -> PlatformInput {
        PlatformInput::Pointer(PointerEvent {
            phase,
            device: PointerDevice::Touch,
            pointer_id: 1,
            timestamp_ns: 0,
            position: point(px(position.0), px(position.1)),
            pressure: None,
            buttons: Vec::new(),
            modifiers: Modifiers::default(),
        })
    }

    fn hover(position: (f32, f32)) -> PlatformInput {
        PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(position.0), px(position.1)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        })
    }

    /// Focus given to a control with no key pressed, as a screen reader gives it.
    fn give_focus(&mut self, to: &FocusHandle) {
        self.act(|window, app| window.focus(to, app));
        self.draw();
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        self.act(|window, _| handle.is_focused(window))
    }
}

#[derive(Debug, Clone, Copy)]
enum Hand {
    Wheel,
    Finger,
}

fn fixture(name: &str) -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .screen
}

/// The sign-in form, with the notice of a sign-out the server did not confirm or without.
fn sign_in(notice: bool) -> Screen {
    let mut screen = fixture("sign-in-empty");
    let Screen::SignIn(form) = &mut screen else {
        panic!("not the sign-in form");
    };
    if notice {
        form.problems = vec![NOTICE.to_owned()];
    }
    screen
}

/// The saved servers, more than a phone held upright shows, and the last one's id.
fn many_servers() -> (Screen, uuid::Uuid) {
    let mut screen = fixture("servers-list");
    let Screen::Servers(servers) = &mut screen else {
        panic!("not the saved servers");
    };
    let row = servers.rows[0].clone();
    servers.rows = (1..=12)
        .map(|n| {
            let mut row = row.clone();
            row.id = uuid::Uuid::from_u128(n);
            row
        })
        .collect();
    (screen, uuid::Uuid::from_u128(12))
}

/// Run `run` in a window of [`LOW`], with a notice or without, by finger or wheel, with text at its
/// usual size and at 135 % (#391).
fn every_control_of_the_sign_in_form_is_reached_and_pressed(run: usize) {
    let window = LOW[run % 2];
    let notice = run / 2 % 2 == 1;
    let hand = [Hand::Finger, Hand::Wheel][run / 4 % 2];
    let text = TEXT[run / 8];
    let mut rig = rig_at(sign_in(notice), Form::Desktop, window, text);
    for id in [SIGN_IN_SUBMIT, SIGN_IN_CHANGE_SERVER] {
        rig.reach(hand, id);
        rig.press(id);
    }
    rig.reach(hand, SIGN_IN_PASSWORD);
    let password = rig.focus.password.clone();
    let middle = at(SIGN_IN_PASSWORD).center();
    rig.tap((f32::from(middle.x), f32::from(middle.y)));
    assert!(rig.focused(&password), "{window:?}: the password's field");

    // "Remember password" has no mark of its own: it is under the password's field. It is on
    // screen with the button, but for the keyboard's window with a notice between the two: not
    // tried there.
    rig.reach(hand, SIGN_IN_SUBMIT);
    let field = at(SIGN_IN_PASSWORD);
    let box_y = f32::from(field.bottom()) + tokens::S4 + 8.0;
    if !notice || window == SIDEWAYS {
        assert!(box_y > rig.top, "{window:?}: the box is on screen");
        rig.tap((f32::from(field.left()) + 8.0, box_y));
        assert_eq!(rig.remembered.get(), 1, "{window:?}: the box");
    }

    rig.reach(hand, SIGN_IN_EMAIL);
    let email = rig.focus.email.clone();
    let middle = at(SIGN_IN_EMAIL).center();
    rig.tap((f32::from(middle.x), f32::from(middle.y)));
    assert!(rig.focused(&email), "{window:?}: the email's field");
}

/// On the title, on a field and beside the panel: a finger scrolls the form from each.
fn a_finger_scrolls_the_form_from_anywhere_on_it(_: usize) {
    let mut rig = rig(sign_in(true), Form::Desktop, SIDEWAYS);
    let field = at(SIGN_IN_PASSWORD).center();
    let beside = (40.0, 300.0);
    let title = (f32::from(at(SIGN_IN_EMAIL).left()) + 30.0, 105.0);
    for from in [title, (f32::from(field.x), f32::from(field.y)), beside] {
        let before = top_of(SIGN_IN_EMAIL);
        rig.finger(from, 40.0);
        assert!(same(top_of(SIGN_IN_EMAIL), before - 40.0), "from {from:?}");
        rig.draw();
        assert!(
            same(top_of(SIGN_IN_EMAIL), before - 40.0),
            "the next frames leave it there"
        );
        rig.finger((from.0, 200.0), -40.0);
        assert!(same(top_of(SIGN_IN_EMAIL), before), "and back");
    }
}

/// Tab and Shift-Tab, on a desktop form and on a phone's: each control is shown with its ring,
/// and a wheel moves the form away from a focus that stays.
fn tab_brings_each_control_into_view(run: usize) {
    let window = LOW[run % 2];
    let form = [Form::Desktop, Form::Phone][run / 2];
    let mut rig = rig(sign_in(true), form, window);
    let email = rig.focus.email.clone();
    rig.give_focus(&email);
    assert!(rig.shows(SIGN_IN_EMAIL), "{form:?} {window:?}: the first");
    rig.key("tab");
    assert!(rig.shows_with(SIGN_IN_PASSWORD, 3.0), "{form:?} {window:?}");
    // The box between the password and the buttons has no mark.
    rig.key("tab");
    let remember = rig.focus.remember.clone();
    assert!(rig.focused(&remember), "the box has the focus");
    for id in [SIGN_IN_SUBMIT, SIGN_IN_CHANGE_SERVER] {
        rig.key("tab");
        let handle = rig.button(id);
        assert!(rig.focused(&handle), "{id} has the focus");
        assert!(rig.shows_with(id, 3.0), "{form:?} {window:?}: {id}");
    }
    rig.wheel(-10_000.0);
    assert!(
        !rig.shows(SIGN_IN_CHANGE_SERVER),
        "{form:?} {window:?}: a focus that stays does not hold the form"
    );
    for _ in 0..3 {
        rig.key("shift-tab");
    }
    assert!(
        rig.shows_with(SIGN_IN_PASSWORD, 3.0),
        "{form:?} {window:?}: back up"
    );
}

/// The arrow keys of a remote or of Couch mode, on the TV layout, down a list longer than the
/// screen: each server's two buttons, then Add.
fn the_arrows_bring_each_control_into_view_on_a_tv(_: usize) {
    let (servers, _) = many_servers();
    let mut ids: Vec<String> = (1..=12)
        .map(uuid::Uuid::from_u128)
        .flat_map(|id| [elements::server_open(id), elements::server_remove(id)])
        .collect();
    ids.push(SERVERS_ADD.to_owned());
    let mut rig = rig(servers, Form::Tv, (1280.0, 720.0));
    assert!(!rig.shows(SERVERS_ADD), "the last one is out of sight");
    let first = rig.button(&ids[0]);
    rig.give_focus(&first);
    for id in &ids {
        let handle = rig.button(id);
        assert!(rig.focused(&handle), "{id} has the focus");
        assert!(rig.shows(id), "{id} is shown");
        rig.key("down");
    }
    assert!(rig.focused(&first), "round to the first");
    assert!(rig.shows(&ids[0]), "which is shown again");
}

/// The Close button of a notice above the fields, and the buttons on a server's card.
fn a_focus_on_a_notice_or_on_a_card_shows_it(run: usize) {
    let (servers, last) = many_servers();
    let (screen, id) = [
        (
            fixture("sign-in-not-remembered"),
            ALERT_NOT_REMEMBERED_DISMISS.to_owned(),
        ),
        (servers.clone(), elements::server_open(last)),
        (servers, elements::server_remove(last)),
    ][run]
        .clone();
    let mut rig = rig(screen, Form::Desktop, SIDEWAYS);
    // From the other end of the form.
    rig.wheel(if run == 0 { 10_000.0 } else { -10_000.0 });
    assert!(!rig.shows(&id), "{id} is out of sight");
    let handle = rig.button(&id);
    rig.give_focus(&handle);
    assert!(rig.shows_with(&id, 3.0), "{id} is shown");
}

/// A focus no key and no pointer moved, as a screen reader gives it where the platform passes it on,
/// and the same one given again once the form was scrolled.
fn a_focus_from_elsewhere_brings_the_control_into_view(_: usize) {
    let mut rig = rig(sign_in(true), Form::Desktop, SIDEWAYS);
    let change = rig.button(SIGN_IN_CHANGE_SERVER);
    rig.wheel(0.0);
    for turn in ["the first time", "again"] {
        assert!(!rig.shows(SIGN_IN_CHANGE_SERVER), "{turn}: out of sight");
        rig.give_focus(&change);
        assert!(rig.shows_with(SIGN_IN_CHANGE_SERVER, 3.0), "{turn}: shown");
        rig.act(|window, app| window.blur(app));
        rig.draw();
        rig.wheel(-10_000.0);
    }
}

/// The phone's keyboard opens over the field that has the focus: the field is shown above it, and
/// the form still scrolls to the button.
fn the_field_in_use_stays_in_view_when_the_keyboard_opens(run: usize) {
    // On a phone held upright the form has no margin above it until the keyboard opens.
    let (window, keyboard) = if run == 2 {
        ((390.0, 844.0), (390.0, 260.0))
    } else {
        (SIDEWAYS, KEYBOARD)
    };
    let mut rig = rig(sign_in(run == 1), Form::Desktop, window);
    let middle = at(SIGN_IN_PASSWORD).center();
    rig.tap((f32::from(middle.x), f32::from(middle.y)));
    let password = rig.focus.password.clone();
    assert!(rig.focused(&password));
    rig.resize(keyboard);
    assert!(rig.shows(SIGN_IN_PASSWORD), "above the keyboard");
    rig.reach(Hand::Finger, SIGN_IN_SUBMIT);
    rig.press(SIGN_IN_SUBMIT);
}

/// An answer to what was sent comes up out of sight, under the field in use: it is shown, the
/// focus stays, and the form can be scrolled away from it.
fn a_new_notice_is_brought_into_view(_: usize) {
    let mut rig = rig(sign_in(false), Form::Desktop, KEYBOARD);
    let password = rig.focus.password.clone();
    rig.give_focus(&password);
    assert!(rig.shows(SIGN_IN_PASSWORD));
    rig.show(sign_in(true));
    // The notice has no mark: it ends `s4` above the buttons, whose mark is 4 larger for the ring.
    let ends = |id: &str| top_of(id) + 4.0 - tokens::S4;
    let end = ends(SIGN_IN_SUBMIT);
    assert!(
        rig.top + 40.0 < end && end <= rig.size.1,
        "the notice ends at {end}"
    );
    assert!(rig.focused(&password), "the focus stays");
    rig.wheel(-10_000.0);
    assert!(
        ends(SIGN_IN_SUBMIT) > rig.size.1,
        "it does not hold the form"
    );
}

/// A press on the edge of a button that is mostly out of sight, with frames drawn while it is held:
/// by a mouse; by a finger as the mobile shells send it, the click only at the end; with all that
/// comes between the finger's end and the click; and as iOS sends it, with a move right after the
/// finger has come down as well. The button has not moved away.
fn a_press_on_a_half_hidden_button_is_not_lost(run: usize) {
    let mut rig = rig(sign_in(false), Form::Desktop, SIDEWAYS);
    let hidden = top_of(SIGN_IN_SUBMIT) - (SIDEWAYS.1 - 10.0);
    rig.wheel(hidden);
    let button = at(SIGN_IN_SUBMIT);
    assert!(same(f32::from(button.top()), SIDEWAYS.1 - 10.0));
    let place = (f32::from(button.center().x), f32::from(button.top()) + 7.0);
    let left = MouseButton::Left;
    let (first, rest) = match run {
        0 => (Rig::mouse(place, true, left), Vec::new()),
        1 => (
            Rig::pointer(place, PointerPhase::Down),
            vec![Rig::mouse(place, true, left)],
        ),
        _ => (
            Rig::pointer(place, PointerPhase::Down),
            vec![
                Rig::pointer(place, PointerPhase::Up),
                Rig::hover(place),
                Rig::mouse(place, true, left),
            ],
        ),
    };
    rig.send(Rig::hover(place));
    rig.act(|window, app| {
        window.dispatch_event(first, app);
        if run == 3 {
            window.dispatch_event(Rig::hover(place), app);
        }
    });
    rig.draw();
    // In one turn, as the mobile shells send them: no frame is drawn between them. (gpui's test
    // context would draw one after every act.)
    rig.act(|window, app| {
        for event in rest.into_iter().chain([Rig::mouse(place, false, left)]) {
            window.dispatch_event(event, app);
        }
    });
    assert_eq!(*rig.pressed.borrow(), [SIGN_IN_SUBMIT]);
    rig.draw();
    assert!(rig.shows(SIGN_IN_SUBMIT), "then the button is shown whole");
}

/// On a mobile shell, where a finger that comes down moves no focus: the keyboard begins to close while
/// one is held on "Sign in", with the field in use scrolled out of sight. The field is not brought back
/// under the finger, and the click moves the focus to the button.
fn a_button_stays_under_a_finger_while_the_keyboard_closes(_: usize) {
    let mut rig = rig(sign_in(true), Form::Phone, KEYBOARD);
    let password = rig.focus.password.clone();
    rig.give_focus(&password);
    rig.wheel(10_000.0);
    // Not at the form's end, or the end would come down with the window's bottom.
    let top = KEYBOARD.1 - 20.0;
    rig.wheel(top_of(SIGN_IN_SUBMIT) - top);
    assert!(same(top_of(SIGN_IN_SUBMIT), top));
    assert!(!rig.shows(SIGN_IN_PASSWORD), "the field is out of sight");
    let place = (f32::from(at(SIGN_IN_SUBMIT).center().x), top + 10.0);
    rig.act(|window, app| {
        window.dispatch_event(Rig::pointer(place, PointerPhase::Down), app);
        window.dispatch_event(Rig::hover(place), app);
    });
    rig.draw();
    assert!(rig.focused(&password), "the finger moves no focus");
    rig.resize((KEYBOARD.0, KEYBOARD.1 + 10.0));
    assert!(same(top_of(SIGN_IN_SUBMIT), top), "the button stays");
    rig.act(|window, app| {
        for event in [
            Rig::pointer(place, PointerPhase::Up),
            Rig::mouse(place, true, MouseButton::Left),
            Rig::mouse(place, false, MouseButton::Left),
        ] {
            window.dispatch_event(event, app);
        }
    });
    assert_eq!(*rig.pressed.borrow(), [SIGN_IN_SUBMIT]);
}

/// A press whose release never comes does not keep the next focus out of sight: a browser took the
/// pointer away and it moves on with no button down; somebody types; the press was on the bar.
fn a_press_that_never_ends_is_forgotten(run: usize) {
    let mut rig = rig(sign_in(true), Form::Desktop, SIDEWAYS);
    let email = rig.focus.email.clone();
    rig.give_focus(&email);
    let beside = (8.0, 200.0);
    match run {
        0 => {
            rig.send(Rig::mouse(beside, true, MouseButton::Left));
            rig.send(Rig::hover((12.0, 210.0)));
        }
        1 => rig.send(Rig::mouse(beside, true, MouseButton::Left)),
        // The right button: the left one would drag gpui's test window, which cannot.
        _ => rig.send(Rig::mouse((400.0, 20.0), true, MouseButton::Right)),
    }
    if run == 1 {
        for _ in 0..4 {
            rig.key("tab");
        }
    } else {
        let change = rig.button(SIGN_IN_CHANGE_SERVER);
        rig.give_focus(&change);
    }
    assert!(rig.shows_with(SIGN_IN_CHANGE_SERVER, 3.0));
}

/// A phone held upright and a desktop's window: the form fits, and nothing moves it. Nor the saved
/// servers that fit the window, but not with a margin above and below.
fn a_form_that_fits_does_not_scroll(run: usize) {
    if run == 6 {
        let mut rig = rig(fixture("servers-set-aside"), Form::Desktop, (1120.0, 700.0));
        let before = top_of(SERVERS_ADD);
        assert!(rig.shows(SERVERS_ADD));
        for by in [60.0, -60.0] {
            rig.wheel_at(8.0, by);
            assert_eq!(top_of(SERVERS_ADD), before, "the servers");
        }
        return;
    }
    let window = [(390.0, 804.0), (390.0, 844.0), (1120.0, 700.0)][run / 2];
    let notice = run % 2 == 1;
    let mut rig = rig(sign_in(notice), Form::Desktop, window);
    assert!(rig.shows(SIGN_IN_EMAIL), "{window:?}");
    assert!(rig.shows(SIGN_IN_CHANGE_SERVER), "{window:?}");
    let before = (at(SIGN_IN_EMAIL), at(SIGN_IN_CHANGE_SERVER));
    // Beside the panel: what a pointer over a field does is another case's.
    rig.wheel_at(8.0, 60.0);
    rig.wheel_at(8.0, -60.0);
    rig.finger((8.0, window.1 / 2.0), 60.0);
    let email = rig.focus.email.clone();
    rig.give_focus(&email);
    for _ in 0..4 {
        rig.key("tab");
    }
    let after = (at(SIGN_IN_EMAIL), at(SIGN_IN_CHANGE_SERVER));
    assert_eq!(before, after, "{window:?}, a notice: {notice}");
}

/// The server's address with an error and its details, the plain-HTTP warning, the saved servers:
/// what is last on each is reached and pressed, with text at its usual size and at 135 %.
fn the_other_setup_forms_scroll_too(run: usize) {
    let (servers, last) = many_servers();
    let remove = elements::server_remove(last);
    let address = fixture("add-server-unreachable-details");
    let plain_http = fixture("add-server-lan-http");
    let cases: [(Screen, (f32, f32), Vec<&str>); 5] = [
        (address.clone(), SIDEWAYS, vec![ADD_SERVER_SUBMIT]),
        (
            address,
            KEYBOARD,
            vec![ADD_SERVER_DETAILS, ADD_SERVER_SUBMIT],
        ),
        (plain_http, KEYBOARD, vec![LAN_ACCEPT, LAN_BACK]),
        (
            servers.clone(),
            SIDEWAYS,
            vec![remove.as_str(), SERVERS_ADD],
        ),
        (servers, (1120.0, 700.0), vec![remove.as_str(), SERVERS_ADD]),
    ];
    let (screen, window, ids) = cases[run / 2 % 5].clone();
    let hand = [Hand::Finger, Hand::Wheel][run % 2];
    let mut rig = rig_at(screen, Form::Desktop, window, TEXT[run / 10]);
    let last = ids.last().unwrap();
    assert!(!rig.shows(last), "{window:?}: {last} is out of sight");
    for id in &ids {
        rig.reach(hand, id);
        rig.press(id);
    }
}

fn another_form_opens_at_its_top(_: usize) {
    let mut rig = rig(sign_in(true), Form::Desktop, SIDEWAYS);
    let top = top_of(SIGN_IN_EMAIL);
    rig.wheel(10_000.0);
    assert!(rig.shows(SIGN_IN_CHANGE_SERVER), "scrolled down");
    rig.show(fixture("add-server-unreachable-details"));
    assert!(rig.shows(ADD_SERVER_ADDRESS), "the address is on screen");
    rig.show(sign_in(true));
    assert!(same(top_of(SIGN_IN_EMAIL), top), "at the top again");
}

/// The pointer resting over a field, then a finger's tap on it, which leaves the pointer there and
/// the focus in the field, then the keyboard opened and closed under both: each time the form is
/// drawn a few times and no more. (The field's caret does not blink.)
fn a_form_left_alone_comes_to_rest(run: usize) {
    let (screen, field) = [
        (sign_in(false), SIGN_IN_EMAIL),
        (sign_in(true), SIGN_IN_PASSWORD),
        (fixture("add-server-empty"), ADD_SERVER_ADDRESS),
    ][run % 3]
        .clone();
    let form = [Form::Desktop, Form::Phone][run / 3 % 2];
    let window = [(1120.0, 700.0), (390.0, 844.0), SIDEWAYS][run / 6];
    let mut rig = rig(screen, form, window);
    let position = at(field).center();
    let few = |frames: u32, when: &str| {
        assert!(
            frames <= 10,
            "{form:?} {window:?}, {field}, {when}: {frames} frames"
        );
    };
    let over = Rig::hover((f32::from(position.x), f32::from(position.y)));
    few(rig.frames_until_rest(vec![over]), "the pointer over it");
    rig.touches += 1;
    let id = TouchId(rig.touches);
    let tap = [TouchPhase::Started, TouchPhase::Ended].map(|phase| {
        PlatformInput::Touch(TouchEvent {
            id,
            phase,
            position,
            predicted_position: None,
            force: None,
        })
    });
    few(rig.frames_until_rest(tap.to_vec()), "after a tap");
    for height in [200.0, window.1] {
        rig.resize((window.0, height));
        few(rig.frames_until_rest(Vec::new()), "the keyboard");
    }
}

/// The window's height goes to and fro over the edge where the form gets its margin: each time the
/// form comes to rest.
fn the_margin_settles_at_its_edge(_: usize) {
    let mut rig = rig(sign_in(false), Form::Desktop, (1120.0, 700.0));
    // The form stands in the middle. It ends 16 and a hairline under its buttons, whose mark is 4
    // larger for the ring.
    let end = f32::from(at(SIGN_IN_SUBMIT).bottom()) - 4.0 + tokens::S4 + 1.0;
    let edge = rig.top + 2.0 * (end - (rig.top + 700.0) / 2.0);
    let steps = [
        -3.0, -2.0, -1.5, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0, 31.0, 32.0, 33.0,
    ];
    for by in steps.iter().chain(steps.iter().rev()) {
        rig.resize((1120.0, edge + by));
        let frames = rig.frames_until_rest(Vec::new());
        assert!(frames <= 10, "{by} from the edge: {frames} frames");
    }
}

/// The certificate's review is a dialog, whose details scroll between its title and its buttons:
/// it was in reach before, and stays so.
fn the_certificates_buttons_are_in_reach(_: usize) {
    let certificate = fixture("add-server-untrusted-certificate");
    let mut rig = rig(certificate, Form::Desktop, SIDEWAYS);
    for id in [CERTIFICATE_TRUST, CERTIFICATE_BACK] {
        rig.press(id);
    }
}

/// `/play`'s page: a screen over the page's foot.
struct Page {
    screen: Screen,
    ui: Ui,
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        let hidden = foot::out_of_sight(&self.screen, window);
        foot::above(screens::render(&self.screen, &self.ui, cx), false, hidden)
    }
}

/// On a phone held sideways the browser leaves the page its size and says what is visible of it:
/// above the keyboard; moved up under it, a part of the way or to its end; or zoomed in with two
/// fingers. The field in use is in what is visible, and so are the first field and the last button
/// once scrolled to. With the page at its end the first field would lie above that, where the form
/// cannot scroll to, if the form did not begin lower. A page zoomed in stays as it was, and so does
/// a screen that is no setup form.
fn plays_form_lies_in_what_is_visible_of_the_page(run: usize) {
    let mut cx =
        TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system());
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(Layout::DESKTOP);
        photon::theme::set_viewport(size(px(844.0), px(390.0)), app);
        screens::bind_keys(app);
    });
    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let kept = Rc::clone(&slot);
    let screen = if run == 3 {
        fixture("library-loaded")
    } else {
        sign_in(true)
    };
    let window: AnyWindowHandle = cx
        .open_window(size(px(844.0), px(390.0)), move |_, cx| {
            let focus = Focus::new(cx);
            *kept.borrow_mut() = Some(focus.clone());
            Page {
                screen,
                ui: Ui {
                    actions: Actions::inert(),
                    focus,
                    chrome: Chrome::macos(),
                    form: Form::Desktop,
                    ring: Ring::none(),
                    art: Default::default(),
                    keyboard: None,
                },
            }
        })
        .into();
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..2 {
            cx.update_window(window, |_, window, app| {
                window.simulate_next_frame(app);
                window.refresh();
                let _ = window.draw(app);
            })
            .unwrap();
            cx.run_until_parked();
        }
    };
    draw(&mut cx);
    if run == 3 {
        let search = elements::FRAME_ACCOUNT;
        let before = at(search);
        let visible = Bounds::new(point(px(0.0), px(150.0)), size(px(844.0), px(180.0)));
        cx.simulate_window_visual_viewport_change(window, visible);
        draw(&mut cx);
        assert_eq!(at(search), before, "the library does not move");
        return;
    }
    let focus = slot.borrow().clone().unwrap();
    cx.update_window(window, |_, window, app| window.focus(&focus.password, app))
        .unwrap();
    draw(&mut cx);
    let before = at(SIGN_IN_PASSWORD);
    let (visible, top) = [
        ((0.0, 0.0, 844.0, 180.0), tokens::TOPBAR_H),
        ((0.0, 150.0, 844.0, 180.0), 150.0),
        ((100.0, 50.0, 422.0, 195.0), 0.0),
        // Run 3 is the library's.
        ((0.0, 0.0, 844.0, 390.0), tokens::TOPBAR_H),
        ((0.0, 250.0, 844.0, 140.0), 250.0),
    ][run];
    let bottom = visible.1 + visible.3;
    let bounds = Bounds::new(
        point(px(visible.0), px(visible.1)),
        size(px(visible.2), px(visible.3)),
    );
    cx.simulate_window_visual_viewport_change(window, bounds);
    draw(&mut cx);
    if run == 2 {
        assert_eq!(at(SIGN_IN_PASSWORD), before, "zoomed in: nothing moves");
        return;
    }
    let shows = |id: &str| {
        let control = at(id);
        px(top) <= control.top() && control.bottom() <= px(bottom)
    };
    assert!(shows(SIGN_IN_PASSWORD), "the field in use");
    for (id, by) in [(SIGN_IN_EMAIL, 24.0), (SIGN_IN_CHANGE_SERVER, -24.0)] {
        for _ in 0..40 {
            if shows(id) {
                break;
            }
            let position = point(px(422.0), px((top + bottom) / 2.0));
            for event in [
                Rig::hover((422.0, (top + bottom) / 2.0)),
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.0), px(by))),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                }),
            ] {
                cx.update_window(window, |_, window, app| {
                    window.dispatch_event(event, app);
                })
                .unwrap();
            }
            draw(&mut cx);
        }
        assert!(shows(id), "{id} can be scrolled to, from {top} to {bottom}");
    }
}

/// A case: its name, how many runs it has, each in a process of its own, and what one does.
type Case = (&'static str, usize, fn(usize));

const CASES: &[Case] = &[
    (
        "every_control_of_the_sign_in_form_is_reached_and_pressed",
        16,
        every_control_of_the_sign_in_form_is_reached_and_pressed,
    ),
    (
        "a_finger_scrolls_the_form_from_anywhere_on_it",
        1,
        a_finger_scrolls_the_form_from_anywhere_on_it,
    ),
    (
        "tab_brings_each_control_into_view",
        4,
        tab_brings_each_control_into_view,
    ),
    (
        "the_arrows_bring_each_control_into_view_on_a_tv",
        1,
        the_arrows_bring_each_control_into_view_on_a_tv,
    ),
    (
        "a_focus_on_a_notice_or_on_a_card_shows_it",
        3,
        a_focus_on_a_notice_or_on_a_card_shows_it,
    ),
    (
        "a_focus_from_elsewhere_brings_the_control_into_view",
        1,
        a_focus_from_elsewhere_brings_the_control_into_view,
    ),
    (
        "the_field_in_use_stays_in_view_when_the_keyboard_opens",
        3,
        the_field_in_use_stays_in_view_when_the_keyboard_opens,
    ),
    (
        "plays_form_lies_in_what_is_visible_of_the_page",
        5,
        plays_form_lies_in_what_is_visible_of_the_page,
    ),
    (
        "a_new_notice_is_brought_into_view",
        1,
        a_new_notice_is_brought_into_view,
    ),
    (
        "a_press_on_a_half_hidden_button_is_not_lost",
        4,
        a_press_on_a_half_hidden_button_is_not_lost,
    ),
    (
        "a_button_stays_under_a_finger_while_the_keyboard_closes",
        1,
        a_button_stays_under_a_finger_while_the_keyboard_closes,
    ),
    (
        "a_press_that_never_ends_is_forgotten",
        3,
        a_press_that_never_ends_is_forgotten,
    ),
    (
        "a_form_that_fits_does_not_scroll",
        7,
        a_form_that_fits_does_not_scroll,
    ),
    (
        "the_other_setup_forms_scroll_too",
        20,
        the_other_setup_forms_scroll_too,
    ),
    (
        "another_form_opens_at_its_top",
        1,
        another_form_opens_at_its_top,
    ),
    (
        "a_form_left_alone_comes_to_rest",
        18,
        a_form_left_alone_comes_to_rest,
    ),
    (
        "the_margin_settles_at_its_edge",
        1,
        the_margin_settles_at_its_edge,
    ),
    (
        "the_certificates_buttons_are_in_reach",
        1,
        the_certificates_buttons_are_in_reach,
    ),
];

/// How many runs go at once: each is a process of its own, and spends its time laying out text.
const AT_ONCE: usize = 4;

/// Every case, or the one named; with a number after the name, that run of it in this process.
fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    let name = args.next();
    let cases: Vec<&Case> = CASES
        .iter()
        .filter(|(n, ..)| name.as_deref().is_none_or(|name| name == *n))
        .collect();
    assert!(!cases.is_empty(), "unknown case");
    if let Some(run) = args.next() {
        (cases[0].2)(run.parse().expect("a number"));
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let runs: Vec<(&str, usize)> = cases
        .iter()
        .flat_map(|(name, runs, _)| (0..*runs).map(move |run| (*name, run)))
        .collect();
    let next = AtomicUsize::new(0);
    // The runs that failed, with what they said.
    let lost: Mutex<Vec<(&str, usize, String)>> = Mutex::default();
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                while let Some((name, run)) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let output = std::process::Command::new(&exe)
                        .args([name.to_string(), run.to_string()])
                        .output()
                        .unwrap();
                    if !output.status.success() {
                        let said = String::from_utf8_lossy(&output.stderr).into_owned();
                        lost.lock().unwrap().push((*name, *run, said));
                    }
                }
            });
        }
    });
    let mut lost = lost.into_inner().unwrap();
    lost.sort();
    let mut failed = 0;
    for (name, runs, _) in &cases {
        let mut numbers = Vec::new();
        for (_, run, said) in lost.iter().filter(|(n, ..)| n == name) {
            eprint!("{said}");
            numbers.push(run);
        }
        if numbers.is_empty() {
            println!("test {name} ... ok");
        } else {
            println!("test {name} ... FAILED (runs {numbers:?} of {runs})");
            failed += 1;
        }
    }
    println!("\n{} passed; {failed} failed", cases.len() - failed);
    std::process::exit(i32::from(failed > 0));
}
