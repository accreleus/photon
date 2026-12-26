//! A window whose pointer rests on a text field stops asking for frames (issue #399): the
//! sign-in and add-server forms of a phone and of a tablet, drawn offscreen on gpui's headless
//! context.
//!
//! The toolkit lays a window out as "mobile" when it is narrow, and on iOS and Android whatever
//! its width. The phone's window here is narrow enough. For the tablet the test raises the
//! width below which the toolkit says "mobile", which is what a tablet gets on those systems.
//!
//! A touch leaves the pointer where the finger was, so after a tap on a field the pointer rests
//! there until the next touch. The forms then have to settle: once a step is done, nothing asks
//! for another frame. The headless context draws every frame that is asked for before it comes
//! back, so a window that does not settle never comes back from the step. Each case therefore
//! ends itself after `CASE_LIMIT` and says which step it was in; and a step that does come back
//! may have drawn `FRAMES` frames at most.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/keyboard.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, Edges,
    HeadlessAppContext, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Platform as _, PlatformInput, Point, Render, Window,
};
use photon::device::Form;
use photon::elements;
use photon::screens::{self, Actions, AddServer, AddStep, Chrome, Focus, Ring, Screen, SignIn, Ui};
use photon::theme::Layout;

/// A phone held upright. The kit lays a window this narrow out as "mobile" on every platform.
const PHONE: (f32, f32) = (390.0, 844.0);
/// A tablet held sideways.
const PAD: (f32, f32) = (1180.0, 820.0);
/// How much of the window a phone's keyboard covers.
const KEYBOARD: f32 = 336.0;
/// How many frames the window may draw for one step before it has settled.
const FRAMES: usize = 6;
/// How long one case may take. Each runs for well under a second.
const CASE_LIMIT: Duration = Duration::from_secs(10);
/// What the case is doing, for the report when it does not come back from it.
static DOING: Mutex<String> = Mutex::new(String::new());

struct View {
    screen: Screen,
    layout: Layout,
    ui: Ui,
    safe_area: Rc<Cell<Edges<Pixels>>>,
    frames: Rc<Cell<usize>>,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frames.set(self.frames.get() + 1);
        photon::theme::forget_placed();
        photon::theme::sync_layout(self.layout, window, cx);
        let mut ui = self.ui.clone();
        ui.chrome.safe_area = self.safe_area.get();
        screens::render(&self.screen, &ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    safe_area: Rc<Cell<Edges<Pixels>>>,
    frames: Rc<Cell<usize>>,
}

fn sign_in() -> Screen {
    Screen::SignIn(SignIn {
        server: "https://quasar.example:8443".into(),
        notice: None,
        email: "william.miller@example.com".to_owned(),
        password: photon::screens::Masked::default(),
        remember_password: false,
        signing_in: false,
        saved_elsewhere: false,
        not_remembered: false,
        problems: Vec::new(),
    })
}

fn add_server() -> Screen {
    Screen::AddServer(AddServer {
        address: "quasar.example".to_owned(),
        step: AddStep::Entry {
            error: None,
            detail: None,
            details_open: false,
        },
        has_saved_servers: false,
    })
}

fn safe(bottom: f32) -> Edges<Pixels> {
    Edges {
        top: px(0.0),
        right: px(0.0),
        bottom: px(bottom),
        left: px(0.0),
    }
}

/// `screen` on `form` in a window of `width` × `height`, drawn. `mobile_at_any_width`: the
/// toolkit lays the window out as "mobile" however wide it is, as on iOS and Android.
fn rig(form: Form, (width, height): (f32, f32), mobile_at_any_width: bool, screen: Screen) -> Rig {
    note("the form is opened and drawn");
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    let layout = Layout {
        scale: photon::design::applied_layout_scale(form, width, height),
        ..Layout::DESKTOP
    };
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(layout);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
    });
    let safe_area = Rc::new(Cell::new(safe(0.0)));
    let frames = Rc::new(Cell::new(0));
    let (area, drawn) = (Rc::clone(&safe_area), Rc::clone(&frames));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: Chrome {
                    title_inset: px(16.0),
                    safe_area: Edges::default(),
                    arrow_focus: false,
                    tap_blurs: true,
                    fold: Default::default(),
                },
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View {
                screen,
                layout,
                ui,
                safe_area: area,
                frames: drawn,
            })
        })
        .unwrap()
        .into();
    let mut rig = Rig {
        cx,
        window,
        safe_area,
        frames,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| window.activate_window())
        .unwrap();
    rig.frame();
    if mobile_at_any_width {
        // The frame above settled the kit's design for this layout (`theme::sync_layout`,
        // which sets it again only when the layout changes). The same design, with every
        // width "mobile".
        rig.cx.update(|app| {
            let mut design = photon::theme::kit_design_at(layout.scale);
            design.layout.vertical_threshold = f32::MAX;
            app.set_global(gpui_ui_kit::DesignSystemState::with_system(design));
        });
    }
    rig.frame();
    rig.frame();
    rig
}

/// Says what the case is about to do (`DOING`).
fn note(doing: impl Into<String>) {
    if let Ok(mut held) = DOING.lock() {
        *held = doing.into();
    }
}

impl Rig {
    /// The whole window is drawn once more, as when anything in it changed.
    fn frame(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.refresh();
                let _ = window.draw(app);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn send(&mut self, event: PlatformInput) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(self.window, selector)
            .unwrap()
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    /// One step: `act`, which has to come back, and may have drawn `FRAMES` frames at most.
    /// Returns how many it drew.
    fn step(&mut self, what: &str, act: impl FnOnce(&mut Rig)) -> usize {
        note(what);
        let before = self.frames.get();
        act(self);
        let drawn = self.frames.get() - before;
        assert!(
            drawn <= FRAMES,
            "{what}: the window drew {drawn} frames, more than {FRAMES}"
        );
        drawn
    }

    /// Whether the toolkit lays this window out as "mobile".
    fn is_mobile(&mut self) -> bool {
        self.cx
            .update_window(self.window, |_, window, app| {
                gpui_ui_kit::mobile::is_mobile(window, app)
            })
            .unwrap()
    }
}

fn moved(to: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: to,
        modifiers: Modifiers::default(),
        pressed_button: None,
    })
}

fn down(at: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    })
}

fn up(at: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::default(),
        click_count: 1,
    })
}

/// The pointer comes to rest on the field `selector` of `screen`: by a move, by a tap, and
/// when the keyboard has opened and closed and the form is back under it. After each the
/// window settles, and so it does for every frame drawn afterwards.
fn the_window_settles(
    form: Form,
    window: (f32, f32),
    mobile_at_any_width: bool,
    screen: Screen,
    selector: &'static str,
) {
    let mut rig = rig(form, window, mobile_at_any_width, screen);
    // What this test is about happens in a window the toolkit calls mobile: there the form's
    // card scrolls its content.
    assert!(
        rig.is_mobile(),
        "{form:?} {window:?}: the toolkit lays the window out as mobile"
    );
    let field = rig.bounds(selector);
    let at = point(field.right() - px(6.0), field.center().y);

    // The field is told that it is hovered, and is drawn so: at least one frame.
    let drawn = rig.step("the pointer moves over the field", |rig| {
        rig.send(moved(at));
    });
    assert!(
        drawn >= 1,
        "the pointer came onto the field, and no frame was drawn for it"
    );
    rig.step("a frame after the pointer came to rest", Rig::frame);

    rig.step("a finger goes down on the field", |rig| rig.send(down(at)));
    rig.step("the finger lifts", |rig| rig.send(up(at)));
    for nth in 1..=3 {
        rig.step(&format!("frame {nth} after the tap"), Rig::frame);
    }

    rig.step("the keyboard opens", |rig| {
        rig.safe_area.set(safe(KEYBOARD));
        rig.frame();
    });
    rig.step("a frame with the keyboard open", Rig::frame);
    rig.step("the keyboard closes", |rig| {
        rig.safe_area.set(safe(0.0));
        rig.frame();
    });
    for nth in 1..=3 {
        rig.step(
            &format!("frame {nth} after the keyboard closed"),
            Rig::frame,
        );
    }

    // The steps above were about a pointer on the field: it still is.
    let field = rig.bounds(selector);
    assert!(
        field.contains(&at),
        "the pointer at {at:?} is on the field again, which is at {field:?}"
    );
}

fn a_phones_sign_in_form_settles_with_the_pointer_on_a_field() {
    the_window_settles(
        Form::Phone,
        PHONE,
        false,
        sign_in(),
        elements::SIGN_IN_EMAIL,
    );
}

fn a_phones_add_server_form_settles_with_the_pointer_on_a_field() {
    the_window_settles(
        Form::Phone,
        PHONE,
        false,
        add_server(),
        elements::ADD_SERVER_ADDRESS,
    );
}

fn a_tablets_sign_in_form_settles_with_the_pointer_on_a_field() {
    the_window_settles(Form::Pad, PAD, true, sign_in(), elements::SIGN_IN_EMAIL);
}

fn a_tablets_add_server_form_settles_with_the_pointer_on_a_field() {
    the_window_settles(
        Form::Pad,
        PAD,
        true,
        add_server(),
        elements::ADD_SERVER_ADDRESS,
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "a_phones_sign_in_form_settles_with_the_pointer_on_a_field",
        a_phones_sign_in_form_settles_with_the_pointer_on_a_field,
    ),
    (
        "a_phones_add_server_form_settles_with_the_pointer_on_a_field",
        a_phones_add_server_form_settles_with_the_pointer_on_a_field,
    ),
    (
        "a_tablets_sign_in_form_settles_with_the_pointer_on_a_field",
        a_tablets_sign_in_form_settles_with_the_pointer_on_a_field,
    ),
    (
        "a_tablets_add_server_form_settles_with_the_pointer_on_a_field",
        a_tablets_add_server_form_settles_with_the_pointer_on_a_field,
    ),
];

/// Ends the process with a message once `CASE_LIMIT` has passed. The window is driven on the
/// main thread, which cannot look at a clock while frames are drawn without end; this thread
/// can.
fn limit_the_case(name: &'static str) {
    std::thread::spawn(move || {
        std::thread::sleep(CASE_LIMIT);
        let doing = DOING.lock().map(|doing| doing.clone()).unwrap_or_default();
        eprintln!(
            "{name}: not done after {CASE_LIMIT:?}. The window did not settle at: {doing}. It \
             asks for a new frame every time one is drawn."
        );
        std::process::exit(124);
    });
}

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
