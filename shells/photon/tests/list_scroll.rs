//! A list that outgrows its room scrolls, stays where it was left, and follows a key's or a
//! controller's move: the palette's results (#338). Through the real screens on gpui's headless
//! context, in windows too low for the list.
//!
//! Each frame is drawn from a copy of the [`Ui`], as the app draws it (`focus: self.focus.clone()`
//! in `app.rs`, `linux_app.rs` and the browser's `live.rs`): a value that a view keeps from frame
//! to frame has to be shared between the copies.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/touch.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext,
    IntoElement, Modifiers, MouseMoveEvent, Platform as _, PlatformInput, Render, ScrollDelta,
    ScrollHandle, ScrollWheelEvent, TouchPhase, Window,
};
use photon::device::Form;
use photon::elements;
use photon::screens::{self, Actions, Chrome, Focus, Palette, Ring, Screen, Ui};

struct View {
    screen: Rc<RefCell<Screen>>,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        let ui = self.ui.clone();
        screens::render(&self.screen.borrow(), &ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    focus: Focus,
}

fn rig(screen: Screen, form: Form, (width, height): (f32, f32)) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
    });
    let screen = Rc::new(RefCell::new(screen));
    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let (shown, kept) = (Rc::clone(&screen), Rc::clone(&slot));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: Chrome::macos(),
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            *kept.borrow_mut() = Some(ui.focus.clone());
            app.new(|_| View { screen: shown, ui })
        })
        .unwrap()
        .into();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        screen,
        focus,
    };
    rig.draw();
    rig
}

impl Rig {
    /// Two frames: a scroll asked for while one is built may show in the next.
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
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.draw();
    }

    /// A wheel, a trackpad or a finger moves the content of `list` up by `by` points: they all
    /// reach the views as this event.
    fn scroll(&mut self, list: &ScrollHandle, by: f32) {
        let position = list.bounds().center();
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

    /// Change the open palette, as the model does, and draw.
    fn palette(&mut self, change: impl FnOnce(&mut Palette)) {
        match &mut *self.screen.borrow_mut() {
            Screen::Frame(frame) => change(frame.palette.as_mut().expect("the palette is open")),
            _ => panic!("not a frame"),
        }
        self.draw();
    }

    /// The palette opened or closed.
    fn set_palette(&mut self, palette: Option<Palette>) {
        match &mut *self.screen.borrow_mut() {
            Screen::Frame(frame) => frame.palette = palette,
            _ => panic!("not a frame"),
        }
        self.draw();
    }
}

fn offset(list: &ScrollHandle) -> f32 {
    f32::from(list.offset().y)
}

/// Whether the middle of the element `id` lies inside `list`'s view.
fn in_view(list: &ScrollHandle, id: &str) -> bool {
    let row = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"));
    let (view, middle) = (list.bounds(), row.center().y);
    view.top() < middle && middle < view.bottom()
}

/// The windows the palette is tried in: a phone held sideways, and a low window on a desktop.
const LOW: [(Form, (f32, f32)); 2] = [(Form::Phone, (900.0, 412.0)), (Form::Mac, (1120.0, 420.0))];

const RESULTS: usize = 12;

/// The library under an open palette with [`RESULTS`] rows, the first one selected.
fn long_palette() -> Screen {
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "library-palette")
        .expect("the palette's fixture")
        .screen;
    let Screen::Frame(frame) = &mut screen else {
        panic!("not a frame");
    };
    let palette = frame.palette.as_mut().expect("the palette is open");
    let row = palette.groups[0].items[0].clone();
    palette.groups.truncate(1);
    palette.groups[0].items = vec![row; RESULTS];
    select(palette, 0);
    screen
}

fn select(palette: &mut Palette, index: usize) {
    for (n, row) in palette.groups[0].items.iter_mut().enumerate() {
        row.selected = n == index;
    }
}

/// The rig on [`long_palette`], and its list, which outgrows its room.
fn palette_rig((form, window): (Form, (f32, f32))) -> (Rig, ScrollHandle) {
    let rig = rig(long_palette(), form, window);
    let list = rig.focus.palette_scroll.clone();
    let last = elements::palette_item(RESULTS - 1);
    assert!(
        f32::from(list.max_offset().y) > 100.0,
        "{form:?}: room to scroll"
    );
    assert!(
        in_view(&list, &elements::palette_item(0)),
        "{form:?}: at the top"
    );
    assert!(
        !in_view(&list, &last),
        "{form:?}: the last row is out of sight"
    );
    (rig, list)
}

fn the_palettes_results_scroll_and_stay_there() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled");
        rig.draw();
        assert_eq!(
            offset(&list),
            -60.0,
            "{low:?}: the next frames leave it there"
        );
        rig.scroll(&list, 10_000.0);
        let last = elements::palette_item(RESULTS - 1);
        assert!(
            in_view(&list, &last),
            "{low:?}: the last row can be reached"
        );
    }
}

fn the_palettes_list_follows_the_selection() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        for to in (1..RESULTS).chain((0..RESULTS - 1).rev()) {
            rig.palette(|palette| {
                select(palette, to);
                palette.moves += 1;
            });
            let row = elements::palette_item(to);
            assert!(
                in_view(&list, &row),
                "{low:?}: row {to} is selected and shown"
            );
        }
        // The first row brings its group's title back to the list's edge: all that is left above
        // it is the list's own padding (`s2`) and hairline.
        let left = -offset(&list);
        assert!((0.0..10.0).contains(&left), "{low:?}: {left} above");
    }
}

fn a_new_query_and_a_new_opening_start_at_the_top() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled");
        rig.palette(|palette| palette.query.push('x'));
        assert_eq!(offset(&list), 0.0, "{low:?}: a new query");

        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled again");
        let Screen::Frame(frame) = long_palette() else {
            panic!("not a frame");
        };
        // The query it had when it was closed: only the closing says that this is a new opening.
        let mut reopened = frame.palette.expect("the palette is open");
        reopened.query.push('x');
        rig.set_palette(None);
        rig.set_palette(Some(reopened));
        assert_eq!(offset(&list), 0.0, "{low:?}: a new opening");
    }
}

const CASES: &[(&str, fn())] = &[
    (
        "the_palettes_results_scroll_and_stay_there",
        the_palettes_results_scroll_and_stay_there,
    ),
    (
        "the_palettes_list_follows_the_selection",
        the_palettes_list_follows_the_selection,
    ),
    (
        "a_new_query_and_a_new_opening_start_at_the_top",
        a_new_query_and_a_new_opening_start_at_the_top,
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
