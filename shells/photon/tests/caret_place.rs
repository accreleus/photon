//! A click on a letter of a text field puts the caret at that letter, with the Mac's real text
//! system and the app's own font (issue #326): the sign-in form's e-mail field, drawn offscreen
//! on gpui's headless context, at the person's text sizes.
//!
//! Where a letter is on screen is taken from what the field draws: the caret is walked through
//! the text with the arrow keys and looked at after each step. Then the test presses on the
//! left and on the right part of a narrow letter, a wide one and the "@", types a character and
//! reads the address the form was given.
//!
//! The caret is drawn where the piece of text before it ends, and gpui gives a piece of text a
//! whole number of device pixels, rounded up. So a boundary is where its caret was drawn or up
//! to a pixel left of that (`CARET_SLACK`), and the presses keep clear of a letter's middle by
//! that much.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/keyboard.rs` does and for the same reasons. A case that is not done after
//! `CASE_LIMIT`, or that takes more than `STEP_LIMIT` steps, fails and says where it was: a
//! window that never settles is a failure here, not a wait.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext,
    IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Platform as _, PlatformInput, Point, Render, Window,
};
use photon::device::Form;
use photon::elements;
use photon::screens::{self, Actions, Chrome, Focus, Ring, Screen, SignIn, Ui};
use photon::theme::Layout;

const EMAIL: &str = "william.miller@example.com";
/// The kit marks a field's caret with its id and this ending.
const CARET: &str = "sign-in.email-cursor";
/// How wide the font draws an "m" at the usual text size, up to a pixel.
const M: f32 = 12.0;
/// How far left of its drawn caret a boundary is taken to be: the middle of the pixel the
/// caret's place is rounded up by.
const CARET_SLACK: f32 = 0.5;

/// How long one case may take. Each runs for a few seconds; both together stay well within a
/// minute even when each of them reaches this.
const CASE_LIMIT: Duration = Duration::from_secs(15);
/// How many events and key presses one case may send. A case sends about a hundred.
const STEP_LIMIT: usize = 300;
/// What the case is doing, for the report when it does not come back from it.
static DOING: Mutex<String> = Mutex::new(String::new());

/// Ends the process with a message once `CASE_LIMIT` has passed. The window is driven on the
/// main thread, which cannot look at a clock while a frame that never settles is drawn again
/// and again; this thread can.
fn limit_the_case(name: &'static str) {
    std::thread::spawn(move || {
        std::thread::sleep(CASE_LIMIT);
        let doing = DOING.lock().map(|doing| doing.clone()).unwrap_or_default();
        eprintln!(
            "{name}: not done after {CASE_LIMIT:?}. It did not come back from: {doing}. A \
             window that is drawn again without end does this."
        );
        std::process::exit(124);
    });
}

struct View {
    screen: Rc<RefCell<Screen>>,
    layout: Layout,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        // As the app does at the top of every frame: the text size reaches the kit's fields.
        photon::theme::sync_layout(self.layout, window, cx);
        screens::render(&self.screen.borrow(), &self.ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    steps: usize,
}

fn sign_in() -> Screen {
    Screen::SignIn(SignIn {
        server: "https://quasar.example:8443".into(),
        notice: None,
        email: EMAIL.to_owned(),
        password: photon::screens::Masked::default(),
        remember_password: false,
        signing_in: false,
        saved_elsewhere: false,
        not_remembered: false,
        problems: Vec::new(),
    })
}

/// The sign-in form in a window of `width` × `height` points on `form`, with text at `text`
/// times its size, drawn. The form's owner keeps the address it is given, as the model does.
fn rig(form: Form, (width, height): (f32, f32), text: f32) -> Rig {
    note("the form is opened and drawn");
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    // The scale each shell applies to the form's frame.
    let layout = Layout {
        scale: photon::design::applied_layout_scale(form, width, height),
        ..Layout::DESKTOP
    }
    .with_text(text);
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(layout);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
    });
    let screen = Rc::new(RefCell::new(sign_in()));
    let (shown, kept) = (Rc::clone(&screen), Rc::clone(&screen));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.email_changed = Rc::new(move |text: &str, _: &mut Window, _: &mut App| {
                if let Screen::SignIn(form) = &mut *kept.borrow_mut() {
                    text.clone_into(&mut form.email);
                }
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome::macos(),
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View {
                screen: shown,
                layout,
                ui,
            })
        })
        .unwrap()
        .into();
    let mut rig = Rig {
        cx,
        window,
        screen,
        steps: 0,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| window.activate_window())
        .unwrap();
    rig.draw();
    rig
}

/// Says what the case is about to do (`DOING`).
fn note(doing: impl Into<String>) {
    if let Ok(mut held) = DOING.lock() {
        *held = doing.into();
    }
}

impl Rig {
    /// One more event or key press, named for the report; too many of them fail the case.
    fn step(&mut self, doing: String) {
        self.steps += 1;
        assert!(
            self.steps <= STEP_LIMIT,
            "more than {STEP_LIMIT} steps; the last one: {doing}"
        );
        note(doing);
    }

    fn draw(&mut self) {
        for _ in 0..2 {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.refresh();
                    let _ = window.draw(app);
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.step(format!("{event:?}, and the frames after it"));
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.draw();
    }

    /// The pointer moves to the place and is pressed there.
    fn click(&mut self, at: Point<Pixels>) {
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            modifiers,
            pressed_button: None,
        }));
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
        }));
    }

    fn press(&mut self, key: &str) {
        self.step(format!("the key {key:?}, and the frames after it"));
        let keystroke = Keystroke::parse(key).unwrap();
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.draw();
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(self.window, selector)
            .unwrap()
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    /// Where the caret is drawn.
    fn caret(&mut self) -> Pixels {
        self.bounds(CARET).left()
    }

    /// The address the form's owner holds.
    fn email(&self) -> String {
        match &*self.screen.borrow() {
            Screen::SignIn(form) => form.email.clone(),
            other => panic!("not the sign-in form: {other:?}"),
        }
    }
}

/// In the form drawn as `rig` says: a press on the left part of a letter puts the caret before
/// it, and one on its right part behind it.
fn letters_take_their_clicks(form: Form, window: (f32, f32), text: f32) {
    let mut rig = rig(form, window, text);
    let field = rig.bounds(elements::SIGN_IN_EMAIL);
    let row = field.center().y;
    let case = format!("{form:?} {window:?}, text at {text}");

    // Into the field, behind its text; then the caret is walked to the start and through
    // every letter, and looked at where it is drawn.
    let behind = point(field.right() - px(6.0), row);
    rig.click(behind);
    for _ in 0..EMAIL.len() + 2 {
        rig.press("left");
    }
    let mut drawn = vec![rig.caret()];
    for _ in 0..EMAIL.len() {
        rig.press("right");
        drawn.push(rig.caret());
    }
    assert!(
        drawn.windows(2).all(|pair| pair[0] < pair[1]),
        "{case}: the caret moves on with every letter: {drawn:?}"
    );
    assert!(
        *drawn.last().unwrap() < field.right() - px(6.0),
        "{case}: the address fits in its field"
    );
    assert_eq!(
        rig.email(),
        EMAIL,
        "{case}: walking the caret changed nothing"
    );
    let width = |letter: char| {
        let at = EMAIL.find(letter).unwrap();
        drawn[at + 1] - drawn[at]
    };
    println!(
        "{case}: the field is at {field:?}; the i is drawn {:?} wide, the m {:?}, the @ {:?}; \
         the carets: {drawn:?}",
        width('i'),
        width('m'),
        width('@')
    );
    assert!(
        width('m') > width('i') && width('@') > width('i'),
        "{case}: the font is a real one: an m and an @ are wider than an i ({:?}, {:?}, {:?})",
        width('m'),
        width('@'),
        width('i')
    );

    // At 135 % the letters did not grow before #391, and this case said nothing of it.
    assert!(
        (width('m') - px(M * text)).abs() < px(1.1),
        "{case}: the m is {:?} wide, and {M} at the usual size",
        width('m')
    );

    for letter in ['i', 'm', '@'] {
        let at = EMAIL.find(letter).unwrap();
        // The letter's two boundaries, each taken half a pixel left of its caret: a caret
        // is drawn at its boundary or up to a pixel right of it (the module's note). A letter
        // more than two pixels wide then has a quarter and three quarters of its width that
        // are on its left and on its right half wherever in that pixel the boundaries are.
        let (left, right) = (drawn[at] - px(CARET_SLACK), drawn[at + 1] - px(CARET_SLACK));
        assert!(
            right - left > px(2.0),
            "{case}: the {letter:?} is wide enough to tell its halves apart ({left:?} to \
             {right:?})"
        );
        for (part, caret) in [(0.25, at), (0.75, at + 1)] {
            // The caret goes behind the text first. The text after a caret is drawn a caret's
            // width further right, so the letters are where the walk found them only while
            // the caret is not before them.
            rig.click(behind);
            let press = point(left + (right - left) * part, row);
            rig.click(press);
            rig.press("0");
            let mut wanted = EMAIL.to_owned();
            wanted.insert(caret, '0');
            assert_eq!(
                rig.email(),
                wanted,
                "{case}: a press at {press:?}, {part} of the way into the {letter:?}, whose \
                 carets are drawn at {:?} and {:?}",
                drawn[at],
                drawn[at + 1]
            );
            // The character is taken out again, as a person would.
            rig.press("backspace");
            assert_eq!(rig.email(), EMAIL, "{case}: the character is deleted again");
        }
    }
}

fn a_click_on_a_letter_of_the_email_goes_to_that_letter() {
    letters_take_their_clicks(Form::Mac, (1120.0, 700.0), 1.0);
}

fn a_click_on_a_letter_of_the_email_goes_to_that_letter_at_135_percent() {
    letters_take_their_clicks(Form::Mac, (1120.0, 700.0), 1.35);
}

const CASES: &[(&str, fn())] = &[
    (
        "a_click_on_a_letter_of_the_email_goes_to_that_letter",
        a_click_on_a_letter_of_the_email_goes_to_that_letter,
    ),
    (
        "a_click_on_a_letter_of_the_email_goes_to_that_letter_at_135_percent",
        a_click_on_a_letter_of_the_email_goes_to_that_letter_at_135_percent,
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
        limit_the_case(case.0);
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for (name, _) in CASES {
        let passed = ran_within_its_limit(&exe, name);
        println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
        failed += u32::from(!passed);
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}

/// Runs the case `name` in a process of its own and says whether it passed. The case ends
/// itself at `CASE_LIMIT`; one that is still there a little later is ended from here.
fn ran_within_its_limit(exe: &std::path::Path, name: &str) -> bool {
    let mut case = std::process::Command::new(exe).arg(name).spawn().unwrap();
    let until = Instant::now() + CASE_LIMIT + Duration::from_secs(5);
    loop {
        match case.try_wait().unwrap() {
            Some(status) => return status.success(),
            None if Instant::now() >= until => {
                eprintln!("{name}: still running after its limit; ended.");
                let _ = case.kill();
                let _ = case.wait();
                return false;
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
