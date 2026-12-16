//! The library's tiles draw no Play when the model says the build cannot play
//! (`Library::can_launch`, core's `can_start_sessions`), and draw one a tap finds when it can; the
//! remote starts on the first tile either way: through the real screens on gpui's headless
//! context, at an iPhone's size.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/touch.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext,
    IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Platform as _, PlatformInput, Render, Window,
};
use gpui_ui_kit::Button;
use photon::model::nav::Route;
use photon::screens::{self, Actions, Chrome, Focus, Frame, Library, Page, Screen, Ui};

const WIDTH: f32 = 402.0;
const HEIGHT: f32 = 874.0;

struct View {
    screen: Screen,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// Two of the fake server's apps, through the model's own rules.
fn library(can_launch: bool) -> Library {
    let mut library = photon::fixtures::library_of(
        photon::fixtures::fake_items()[..2].to_vec(),
        None,
        Default::default(),
        false,
    );
    library.can_launch = can_launch;
    library.cannot_play = (!can_launch).then(|| "This build cannot play yet.".to_owned());
    library
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Screen,
    ui: Ui,
    launched: Rc<Cell<u32>>,
}

fn rig(can_launch: bool) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let launched = Rc::new(Cell::new(0));
    let screen = Screen::Frame(Frame {
        route: Route::Library,
        can_go_back: false,
        can_go_forward: false,
        account: "alex@example.com".to_owned(),
        server: "quasar.example".to_owned(),
        problem: None,
        not_remembered: None,
        page: Page::Library(std::sync::Arc::new(library(can_launch))),
        palette: None,
        toast: None,
        account_menu: false,
        couch_leave: false,
        summary: None,
    });
    let (shown, count) = (screen.clone(), Rc::clone(&launched));
    let ui_slot: Rc<std::cell::RefCell<Option<Ui>>> = Default::default();
    let slot = Rc::clone(&ui_slot);
    let handle = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            // A tile's Play is pressed through `activate`, by its element id.
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                if id.ends_with(".launch") {
                    count.set(count.get() + 1);
                }
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome {
                    title_inset: px(16.0),
                    safe_area: Default::default(),
                    arrow_focus: false,
                    tap_blurs: true,
                    fold: Default::default(),
                },
                form: photon::device::Form::Phone,
                // Touch draws a tile's Play only on the focused tile (no hover to reveal it): the
                // first tile holds the focus, as the remote starts there.
                ring: photon::screens::Ring::on(photon::elements::app_open(
                    photon::fixtures::fake_id(2),
                )),
                art: Default::default(),
                keyboard: None,
            };
            *slot.borrow_mut() = Some(ui.clone());
            app.new(|_| View { screen: shown, ui })
        })
        .unwrap();
    let ui = ui_slot.borrow_mut().take().unwrap();
    let mut rig = Rig {
        cx,
        window: handle.into(),
        screen,
        ui,
        launched,
    };
    rig.draw();
    rig
}

impl Rig {
    fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                let _ = window.draw(app);
            })
            .unwrap();
    }

    /// A tap as gpui-ios sends one: a move to the point, then down and up together.
    fn tap(&mut self, x: f32, y: f32) {
        let position = point(px(x), px(y));
        for input in [
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers: Modifiers::default(),
                pressed_button: None,
            }),
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(input, app);
                })
                .unwrap();
            self.cx.run_until_parked();
            self.draw();
        }
    }

    /// How many Play taps landed after tapping across the window, from under the head down past
    /// the first row of tiles (each tile's Play sits over the middle of its art).
    fn launches_by_sweeping_the_rows(&mut self) -> u32 {
        let mut y = 100.0;
        while y < 760.0 {
            let mut x = 8.0;
            while x < WIDTH - 4.0 {
                self.tap(x, y);
                x += 16.0;
            }
            y += 8.0;
        }
        self.launched.get()
    }

    fn initial_focus_is(&mut self, button: impl Into<gpui::ElementId>) -> bool {
        let screen = self.screen.clone();
        let ui = self.ui.clone();
        self.cx.update(|app| {
            let want = Button::focus_handle_for(button, app);
            screens::initial_focus(&screen, &ui, app) == Some(want)
        })
    }
}

/// The first tile in drawn order (A–Z inside the Steam group: Orbital Garden).
fn first_tile() -> gpui::SharedString {
    gpui::SharedString::from(photon::elements::app_open(photon::fixtures::fake_id(2)))
}

/// A build that can play draws a Play the sweep finds on the focused tile (the control for the
/// next case: the sweep can see a Play when there is one), and the remote starts on the first
/// tile. On touch only the focused tile has one: a tap on a bare cover opens the game's page.
fn a_build_that_can_play_draws_launch_and_focuses_it() {
    let mut rig = rig(true);
    assert!(
        rig.launches_by_sweeping_the_rows() > 0,
        "no tap found a Play: the sweep cannot see one"
    );
    assert!(
        rig.initial_focus_is(first_tile()),
        "the first tile has no initial focus"
    );
}

/// A build that cannot play draws no Play; the remote still starts on the first tile (it opens
/// the game's page).
fn a_build_that_cannot_play_draws_no_launch_and_focuses_none() {
    let mut rig = rig(false);
    assert_eq!(
        rig.launches_by_sweeping_the_rows(),
        0,
        "a Play was drawn on a build that cannot play"
    );
    assert!(
        rig.initial_focus_is(first_tile()),
        "initial focus is not on the first tile"
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "a_build_that_can_play_draws_launch_and_focuses_it",
        a_build_that_can_play_draws_launch_and_focuses_it,
    ),
    (
        "a_build_that_cannot_play_draws_no_launch_and_focuses_none",
        a_build_that_cannot_play_draws_no_launch_and_focuses_none,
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
