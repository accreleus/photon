//! The library's tiles draw no Play when the model says the build cannot play
//! (`Library::can_launch`, core's `can_start_sessions`), and draw one a tap finds when it can; the
//! remote starts on the first tile either way: through the real screens on gpui's headless
//! context, at an iPhone's size. It also pins the press policy of the tile's own sites: ⌘Return
//! is Play, not Open (`EnterPolicy::PlainOnly`), and a click on the heart or the cover's Play
//! does not open the tile (`PointerPolicy::ClickStopPropagation`). An empty heart takes a press
//! only where it can be seen (#324).
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/touch.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext,
    IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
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
    /// Every element id pressed through `activate`, in order.
    activated: Rc<RefCell<Vec<String>>>,
}

fn rig(can_launch: bool) -> Rig {
    rig_on(can_launch, photon::device::Form::Phone)
}

/// [`rig`] on `form`: on the Mac's (a pointer hovers) every tile draws its Play.
fn rig_on(can_launch: bool, form: photon::device::Form) -> Rig {
    // Touch draws a tile's Play only on the focused tile (no hover to reveal it): the first tile
    // holds the focus, as the remote starts there.
    rig_with(can_launch, form, photon::screens::Ring::on(first_tile()))
}

/// [`rig_on`] with the focus ring where `ring` says.
fn rig_with(can_launch: bool, form: photon::device::Form, ring: photon::screens::Ring) -> Rig {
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
    let activated: Rc<RefCell<Vec<String>>> = Default::default();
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
    let (shown, count, seen) = (screen.clone(), Rc::clone(&launched), Rc::clone(&activated));
    let ui_slot: Rc<std::cell::RefCell<Option<Ui>>> = Default::default();
    let slot = Rc::clone(&ui_slot);
    let handle = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            // A tile's Play is pressed through `activate`, by its element id.
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                seen.borrow_mut().push(id.to_owned());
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
                form,
                ring,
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
        activated,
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

    /// A click as a Mac sends one: a move to the point, then down and up (as [`Self::tap`]).
    fn click(&mut self, x: f32, y: f32) {
        self.tap(x, y);
    }

    /// A finger's tap as the browser's host sends one: the press said to be a finger's, then a
    /// click made of it.
    fn finger(&mut self, x: f32, y: f32) {
        photon::screens::kit::press_by_finger(true);
        self.tap(x, y);
        photon::screens::kit::press_by_finger(false);
    }

    fn focus(&mut self, id: gpui::SharedString) {
        self.cx
            .update_window(self.window, |_, window, app| {
                let handle = Button::focus_handle_for(id, app);
                window.focus(&handle, app);
            })
            .unwrap();
        self.draw();
    }

    fn press(&mut self, keys: &str) {
        let keystroke = Keystroke::parse(keys).unwrap();
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.draw();
    }

    fn take_activated(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.activated.borrow_mut())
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

/// Site pin (`library_view::control_expanded`, `EnterPolicy::PlainOnly`): ⌘Return on a focused
/// tile is Play (`tile_keys`), and does not also open the tile; plain Return opens it. With
/// `EnterPolicy::Any` the tile's own press would take ⌘Return first. (Ctrl+Return is Linux's
/// primary modifier; this harness is macOS's.)
fn command_return_on_a_tile_plays_and_does_not_open_it() {
    let mut rig = rig_on(true, photon::device::Form::Mac);
    let tile = first_tile();
    let id = photon::fixtures::fake_id(2);
    rig.focus(tile.clone());
    rig.press("cmd-enter");
    assert_eq!(
        rig.take_activated(),
        [photon::elements::app_launch(id)],
        "⌘Return on a tile is Play alone"
    );
    rig.press("enter");
    assert_eq!(
        rig.take_activated(),
        [tile.to_string()],
        "plain Return opens the tile"
    );
}

/// Site pins (`library_view::heart` and `cover_play`, `PointerPolicy::ClickStopPropagation`): a
/// click on a tile's heart or on its cover's Play presses that alone, never the tile under it as
/// well. Clicks sweep the first tile; the sweep must land on both.
fn a_click_on_the_heart_or_play_does_not_open_the_tile() {
    let mut rig = rig_on(true, photon::device::Form::Mac);
    let id = photon::fixtures::fake_id(2);
    let (heart, play) = (
        photon::elements::app_favourite(id),
        photon::elements::app_launch(id),
    );
    let bounds = photon::theme::placed(&first_tile()).expect("the first tile was drawn");
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (mut hearts, mut plays) = (0, 0);
    let mut y = top + 2.0;
    while y < top + height - 2.0 {
        let mut x = left + 2.0;
        while x < left + width - 2.0 {
            rig.click(x, y);
            let pressed = rig.take_activated();
            for (what, count) in [(&heart, &mut hearts), (&play, &mut plays)] {
                if pressed.contains(what) {
                    *count += 1;
                    assert_eq!(
                        pressed.as_slice(),
                        std::slice::from_ref(what),
                        "a click at ({x}, {y}) on {what} pressed the tile too"
                    );
                }
            }
            x += 6.0;
        }
        y += 6.0;
    }
    assert!(hearts > 0, "the sweep never found the heart");
    assert!(plays > 0, "the sweep never found Play");
}

/// A finger cannot hover, so the Play disc of a tile that has no focus is not on screen for it: its
/// tap there opens the game's page (#186), as anywhere on the cover. The pointer's click plays.
fn a_fingers_tap_on_an_unseen_play_opens_the_tile() {
    let mut rig = rig_on(true, photon::device::Form::Desktop);
    let id = photon::fixtures::fake_items()[0].id;
    let (tile, play) = (
        photon::elements::app_open(id),
        photon::elements::app_launch(id),
    );
    assert_ne!(tile, first_tile().to_string(), "a tile without the ring");
    // The disc is centred on the cover (`tile-play-at`).
    let bounds = photon::theme::placed(&tile).expect("the tile was drawn");
    let (x, y) = (f32::from(bounds.center().x), f32::from(bounds.center().y));
    rig.finger(x, y);
    assert_eq!(rig.take_activated(), [tile]);
    rig.click(x, y);
    assert_eq!(rig.take_activated(), [play]);
}

/// What taps in the top right corner of game `n`'s cover press, where its heart goes.
fn corner_presses(rig: &mut Rig, n: u128) -> std::collections::BTreeSet<String> {
    let open = photon::elements::app_open(photon::fixtures::fake_id(n));
    let bounds = photon::theme::placed(&open).expect("the tile was drawn");
    let (right, top) = (f32::from(bounds.right()), f32::from(bounds.origin.y));
    rig.take_activated();
    for down in 1..=10 {
        for across in 1..=10 {
            rig.tap(right - 6.0 * across as f32, top + 6.0 * down as f32);
        }
    }
    rig.take_activated().into_iter().collect()
}

/// #324: an empty heart takes presses only where it can be seen. On touch with no focus a tap in
/// a cover's corner opens the game; a favourite's heart always shows, so it can be tapped; the
/// focused tile (a keyboard, a pad, a remote) and every tile under a hovering pointer have theirs.
fn an_empty_heart_is_pressed_only_where_it_shows() {
    use photon::device::Form;
    use photon::elements::{app_favourite, app_open};
    use photon::fixtures::{fake_id, fake_items};
    use photon::screens::Ring;
    let (plain, liked) = (2, 1);
    for (n, favourite) in [(plain, false), (liked, true)] {
        let item = fake_items().into_iter().find(|item| item.id == fake_id(n));
        assert_eq!(item.map(|item| item.favourite), Some(favourite), "game {n}");
    }
    let ring = || Ring::on(app_open(fake_id(plain)));
    let elsewhere = || Ring::on(app_open(fake_id(liked)));
    for (form, ring, shown) in [
        (Form::Phone, Ring::none(), false),
        (Form::Pad, Ring::none(), false),
        (Form::Phone, elsewhere(), false),
        (Form::Pad, elsewhere(), false),
        (Form::Phone, ring(), true),
        (Form::Pad, ring(), true),
        (Form::Mac, Ring::none(), true),
    ] {
        let at = format!("{form:?}, focused {:?}", ring.focused);
        let mut rig = rig_with(true, form, ring);
        let pressed = corner_presses(&mut rig, plain);
        assert_eq!(
            pressed.contains(&app_favourite(fake_id(plain))),
            shown,
            "{at}: the empty heart"
        );
        assert!(
            pressed.contains(&app_open(fake_id(plain))),
            "{at}: the cover round it opens the game"
        );
        assert!(
            corner_presses(&mut rig, liked).contains(&app_favourite(fake_id(liked))),
            "{at}: a favourite's heart"
        );
    }
}

/// `F` on the focused tile toggles its favourite on touch too: the key does not need the heart.
fn f_on_a_tile_toggles_its_favourite_on_touch() {
    let mut rig = rig(true);
    rig.focus(first_tile());
    rig.press("f");
    assert_eq!(
        rig.take_activated(),
        [photon::elements::app_favourite(photon::fixtures::fake_id(
            2
        ))]
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "a_fingers_tap_on_an_unseen_play_opens_the_tile",
        a_fingers_tap_on_an_unseen_play_opens_the_tile,
    ),
    (
        "an_empty_heart_is_pressed_only_where_it_shows",
        an_empty_heart_is_pressed_only_where_it_shows,
    ),
    (
        "f_on_a_tile_toggles_its_favourite_on_touch",
        f_on_a_tile_toggles_its_favourite_on_touch,
    ),
    (
        "command_return_on_a_tile_plays_and_does_not_open_it",
        command_return_on_a_tile_plays_and_does_not_open_it,
    ),
    (
        "a_click_on_the_heart_or_play_does_not_open_the_tile",
        a_click_on_the_heart_or_play_does_not_open_the_tile,
    ),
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
