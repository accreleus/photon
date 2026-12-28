//! The signed-in frame's keyboard through the real screens, with simulated keystrokes on gpui's
//! headless context: ⌘1…⌘4 and ⌘K go to their destinations, ⌘[ and Escape go back, ⌘] goes
//! forward, the arrows move GPUI focus by the frame's focus map (`model::spatial`), Return and
//! Space press a bar item, and Tab walks the bar, then the page. Over a game page, the launch options panel keeps
//! the arrows and Tab inside itself, and Escape closes it (the frame's Back).
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/keyboard.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext, IntoElement,
    Keystroke, Platform as _, Render, SharedString, Window,
};
use gpui_ui_kit::Button;
use photon::elements;
use photon::model::nav::Route;
use photon::screens::{self, Actions, Focus, Frame, Page, Screen, Ui};

struct View {
    screen: Screen,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// The library with two of the fake server's apps (Rally Forever, a favourite, and Orbital
/// Garden; one row, Orbital Garden first), through the model's own rules.
fn frame() -> Screen {
    Screen::Frame(Frame {
        route: Route::Library,
        can_go_back: true,
        can_go_forward: true,
        account: "alex@example.com".to_owned(),
        server: "https://quasar.example".to_owned(),
        problem: None,
        not_remembered: None,
        page: Page::Library(std::sync::Arc::new(photon::fixtures::library_of(
            photon::fixtures::fake_items()[..2].to_vec(),
            None,
            Default::default(),
            false,
        ))),
        palette: None,
        toast: None,
        account_menu: false,
        couch_leave: false,
        summary: None,
    })
}

#[derive(Default, Clone)]
struct Seen {
    routes: Rc<RefCell<Vec<Route>>>,
    back: Rc<Cell<u32>>,
    forward: Rc<Cell<u32>>,
    palette: Rc<Cell<u32>>,
    queries: Rc<RefCell<Vec<String>>>,
    activated: Rc<RefCell<Vec<String>>>,
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    seen: Seen,
    screen: fn() -> Screen,
}

/// App 1's game page with the launch options open on the selection Play would send.
fn options() -> Screen {
    let game = photon::fixtures::game_of(
        photon::fixtures::fake_items_with_details(),
        photon::fixtures::fake_id(1),
        true,
        photon::fixtures::Panel::Open,
    );
    Screen::Frame(Frame {
        route: Route::Game(photon::fixtures::fake_id(1)),
        page: Page::Game(game),
        ..match frame() {
            Screen::Frame(frame) => frame,
            _ => unreachable!(),
        }
    })
}

fn rig() -> Rig {
    rig_on(frame)
}

fn rig_on(make: fn() -> Screen) -> Rig {
    rig_in(make, photon::device::Form::Mac, size(px(1120.0), px(700.0)))
}

/// [`rig_on`] on a device of `form`, in a window of `window`.
fn rig_in(
    make: fn() -> Screen,
    form: photon::device::Form,
    window: gpui::Size<gpui::Pixels>,
) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let seen = Seen::default();
    let s = seen.clone();
    let handle = cx
        .open_window(window, move |_, app: &mut App| {
            let screen = make();
            let mut actions = Actions::inert();
            let routes = Rc::clone(&s.routes);
            actions.navigate = Rc::new(move |route, _, _| routes.borrow_mut().push(route));
            let count = |cell: &Rc<Cell<u32>>| {
                let cell = Rc::clone(cell);
                Rc::new(move |_: &mut Window, _: &mut App| cell.set(cell.get() + 1))
            };
            actions.go_back = count(&s.back);
            actions.go_forward = count(&s.forward);
            let palette = Rc::clone(&s.palette);
            actions.palette = Rc::new(move |_, _, _| palette.set(palette.get() + 1));
            let activated = Rc::clone(&s.activated);
            actions.activate = Rc::new(move |id, _, _| activated.borrow_mut().push(id.to_owned()));
            let queries = Rc::clone(&s.queries);
            actions.library_query =
                Rc::new(move |text, _, _| queries.borrow_mut().push(text.to_owned()));
            // The view's own arrow handling, over this screen's map.
            let map = elements::focus_map(&screen);
            actions.move_focus = Rc::new(move |direction, window, app| {
                photon::view::move_focus(&map, direction, window, app);
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: screens::Chrome {
                    tap_blurs: form == photon::device::Form::Phone,
                    ..screens::Chrome::macos()
                },
                form,
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui })
        })
        .unwrap();
    let mut rig = Rig {
        cx,
        window: handle.into(),
        seen,
        screen: make,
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

    fn focus(&mut self, id: &str) {
        let id = SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, app| {
                let handle = Button::focus_handle_for(id, app);
                window.focus(&handle, app);
            })
            .unwrap();
        self.draw();
    }

    fn focused(&mut self) -> Option<String> {
        self.cx
            .update_window(self.window, |_, window, app| {
                photon::view::focused_in(&elements::focus_map(&(self.screen)()), window, app)
            })
            .unwrap()
    }

    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_keystroke(keystroke, app);
                })
                .unwrap();
            self.cx.run_until_parked();
            self.draw();
        }
    }

    /// A real click: the pointer pressed and let go at the centre of where `id` was laid out,
    /// through GPUI's hit test (`theme::placed`), as a person's click.
    fn click(&mut self, id: &str) {
        self.click_with(id, gpui::MouseButton::Left);
    }

    /// [`Self::click`] with `button`.
    fn click_with(&mut self, id: &str, button: gpui::MouseButton) {
        let at = photon::theme::placed(id)
            .unwrap_or_else(|| panic!("{id} was not drawn"))
            .center();
        self.click_at(at, button);
    }

    /// The wheel turned by `by` points at an explicit window position.
    fn wheel_at(&mut self, at: gpui::Point<gpui::Pixels>, by: f32) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(
                    gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                        position: at,
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(by))),
                        modifiers: gpui::Modifiers::default(),
                        touch_phase: gpui::TouchPhase::Moved,
                    }),
                    app,
                );
            })
            .unwrap();
        self.draw();
    }

    /// Click at an explicit window position.
    fn click_at(&mut self, at: gpui::Point<gpui::Pixels>, button: gpui::MouseButton) {
        let modifiers = gpui::Modifiers::default();
        for event in [
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers,
            }),
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button,
                position: at,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button,
                position: at,
                modifiers,
                click_count: 1,
            }),
        ] {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(event, app);
                })
                .unwrap();
            self.cx.run_until_parked();
            self.draw();
        }
    }

    /// Click 1.5 px inside each of the four edges of a ringed control's body (just past the
    /// `beam_ring` room), verifying that the press target covers the full button body and has not
    /// shrunk to its inner label.
    fn click_body_edges(&mut self, id: &str) {
        let bounds = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"));
        let inset =
            photon::theme::len(photon::theme::tokens::BEAM_OFFSET + photon::theme::tokens::BEAM_W)
                + px(1.5);
        let center = bounds.center();
        for at in [
            gpui::point(bounds.origin.x + inset, center.y),
            gpui::point(bounds.right() - inset, center.y),
            gpui::point(center.x, bounds.origin.y + inset),
            gpui::point(center.x, bounds.bottom() - inset),
        ] {
            self.click_at(at, gpui::MouseButton::Left);
        }
    }

    fn routes(&self) -> Vec<Route> {
        self.seen.routes.borrow().clone()
    }
}

/// The tile in drawn place `n` (1: Orbital Garden, 2: Rally Forever).
fn tile(n: u128) -> String {
    let fake = if n == 1 { 2 } else { 1 };
    elements::app_open(photon::fixtures::fake_id(fake))
}

fn shortcuts_go_to_their_destinations() {
    let mut rig = rig();
    rig.focus(&tile(1));
    rig.press("cmd-1 cmd-2 cmd-3 cmd-4");
    // ⌘3 is the strip's search field, not a route: it focuses the field and opens nothing.
    assert_eq!(rig.routes(), [Route::Home, Route::Library, Route::Account]);
    assert_eq!(rig.seen.palette.get(), 0, "⌘3 does not open the palette");
    assert_eq!(rig.focused().as_deref(), Some(elements::FRAME_SEARCH));
    rig.press("cmd-k");
    assert_eq!(rig.seen.palette.get(), 1, "⌘K asks for the palette");
}

/// A real click on the account menu's Account settings presses that item alone (owner review
/// 2026-11-26: the dismiss layer under the menu took the press, closed the menu and the item
/// never got its click, while the model-level e2e act passed).
fn a_click_on_an_account_menu_item_presses_it_alone() {
    let mut rig = rig_on(menu_open);
    rig.click(elements::FRAME_ACCOUNT_SETTINGS);
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT_SETTINGS],
        "the item's click, and no dismiss of the menu"
    );
    rig.click(elements::FRAME_SIGN_OUT);
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT_SETTINGS, elements::FRAME_SIGN_OUT],
        "Sign out by a click, still no dismiss"
    );
}

/// The open menu keeps to itself what happens on it beside its items: a press there closes nothing
/// and opens nothing under it, and the wheel does not scroll the page. The menu prepaints before
/// the page, to be read before it (#548), so no hitbox of its own keeps the page out.
fn what_happens_on_the_open_menu_stays_there() {
    // So low that the page scrolls.
    let mut rig = rig_in(
        menu_open,
        photon::device::Form::Mac,
        size(px(1120.0), px(360.0)),
    );
    let item = photon::theme::placed(elements::FRAME_ACCOUNT_SETTINGS).expect("the menu's item");
    // Over the first item is who is signed in, no control.
    let identity = gpui::point(item.center().x, item.top() - px(24.0));
    for button in [
        gpui::MouseButton::Left,
        gpui::MouseButton::Right,
        gpui::MouseButton::Middle,
    ] {
        rig.click_at(identity, button);
        assert!(
            rig.seen.activated.borrow().is_empty(),
            "a press on the menu: {button:?}"
        );
    }
    let first = tile(1);
    let place = || photon::theme::placed(&first).expect("the first tile");
    let at_rest = place();
    rig.wheel_at(identity, -40.0);
    assert_eq!(place(), at_rest, "the wheel over the menu");
    rig.wheel_at(at_rest.center(), -40.0);
    assert_ne!(place(), at_rest, "the wheel over the page still scrolls it");
    // The strip takes no press either, nor does the page one from the middle button.
    rig.click_at(place().center(), gpui::MouseButton::Middle);
    assert!(rig.seen.activated.borrow().is_empty(), "the middle button");
    rig.click(elements::FRAME_SEARCH);
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT],
        "a press on the strip closes the menu, and no more"
    );
}

/// The same with a finger on a phone, where a press first takes the focus away: the menu stays for
/// one beside its items, and an item gets its own.
fn a_finger_on_the_open_menu_presses_its_item() {
    let mut rig = rig_in(
        menu_open,
        photon::device::Form::Phone,
        size(px(390.0), px(844.0)),
    );
    let item = photon::theme::placed(elements::FRAME_ACCOUNT_SETTINGS).expect("the menu's item");
    let identity = gpui::point(item.center().x, item.top() - px(24.0));
    rig.click_at(identity, gpui::MouseButton::Left);
    assert!(rig.seen.activated.borrow().is_empty(), "beside the items");
    rig.click(elements::FRAME_ACCOUNT_SETTINGS);
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT_SETTINGS],
        "the item, and no dismiss of the menu"
    );
}

/// A press outside the open menu (on a tile under it), left or right, closes the menu and does
/// nothing else: the tile under the dismiss layer never gets it. Escape inside the menu is the
/// frame's Back, which closes the menu first (`AppModel::go_back`, model tests).
fn outside_the_menu_a_press_or_escape_closes_it() {
    let mut rig = rig_on(menu_open);
    rig.click(&tile(1));
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT],
        "the avatar's toggle closes the menu, and the tile is not opened"
    );
    rig.click_with(&tile(2), gpui::MouseButton::Right);
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::FRAME_ACCOUNT, elements::FRAME_ACCOUNT],
        "a right press closes it too"
    );
    rig.seen.activated.borrow_mut().clear();
    rig.focus(elements::FRAME_ACCOUNT_SETTINGS);
    rig.press("escape");
    assert_eq!(rig.seen.back.get(), 1, "Escape in the menu is Back");
    assert!(
        rig.seen.activated.borrow().is_empty(),
        "and presses nothing"
    );
}

/// [`frame`] on the Search page, whose field is the library's one search field (the Library
/// has none, owner review 2026-11-26).
fn search_page() -> Screen {
    let Screen::Frame(frame) = frame() else {
        unreachable!("frame() is the frame");
    };
    Screen::Frame(Frame {
        route: Route::Search,
        page: Page::Search(std::sync::Arc::new(photon::fixtures::library_of(
            photon::fixtures::fake_items()[..2].to_vec(),
            None,
            Default::default(),
            true,
        ))),
        ..frame
    })
}

/// In the search field the arrows Left and Right move the caret, not focus; Escape clears it.
fn the_search_field_keeps_its_arrows_and_escape_clears_it() {
    let mut rig = rig_on(search_page);
    rig.focus(elements::LIBRARY_SEARCH);
    assert_eq!(rig.focused().as_deref(), Some(elements::LIBRARY_SEARCH));
    rig.press("a left right");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::LIBRARY_SEARCH),
        "Left and Right stayed in the field"
    );
    rig.press("escape");
    assert_eq!(rig.seen.back.get(), 0, "Escape in the field is not Back");
    assert_eq!(
        rig.seen.queries.borrow().last().map(String::as_str),
        Some("")
    );
    rig.press("down");
    assert_eq!(
        rig.focused(),
        Some(tile(1)),
        "Down from the field to the grid"
    );
}

fn back_and_forward_from_anywhere_in_the_frame() {
    let mut rig = rig();
    rig.focus(elements::FRAME_SEARCH);
    rig.press("cmd-[ escape");
    assert_eq!(rig.seen.back.get(), 2);
    rig.focus(&tile(2));
    rig.press("cmd-]");
    assert_eq!(rig.seen.forward.get(), 1);
}

fn escape_goes_back_from_the_page_and_from_the_bar() {
    let mut rig = rig();
    rig.focus(&tile(1));
    rig.press("escape");
    assert_eq!(rig.seen.back.get(), 1, "Escape on a tile");
    rig.focus(elements::NAV_HOME);
    rig.press("escape");
    assert_eq!(rig.seen.back.get(), 2, "Escape on a nav item");
    assert!(rig.routes().is_empty(), "Escape navigated somewhere");
    assert!(
        rig.seen.activated.borrow().is_empty(),
        "Escape pressed something"
    );
}

fn arrows_move_focus_through_the_bar_and_the_page() {
    let mut rig = rig();
    rig.focus(elements::NAV_LIBRARY);
    rig.press("right");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::FRAME_SEARCH),
        "the strip: Home, Library, the search field, the avatar"
    );
    // The Library has no field (owner review 2026-11-26): down from the strip, its first kind.
    rig.press("left down");
    assert_eq!(rig.focused().as_deref(), Some("library.kind.all"));
    rig.press("down");
    assert_eq!(rig.focused(), Some(tile(1)), "the grid's first tile");
    rig.press("right");
    assert_eq!(rig.focused(), Some(tile(2)), "along the row");
    rig.press("left up up");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::NAV_LIBRARY),
        "Up from the page goes to the lit nav item"
    );
    // The library draws no Back (a top-level destination, council round 2): Home leads.
    rig.press("left left");
    assert_eq!(rig.focused().as_deref(), Some(elements::NAV_HOME));
    rig.press("left");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::NAV_HOME),
        "no wrap"
    );
}

fn return_and_space_press_a_bar_item_and_tab_walks_the_bar() {
    let mut rig = rig();
    rig.focus(elements::NAV_HOME);
    rig.press("enter");
    rig.focus(elements::NAV_LIBRARY);
    rig.press("space");
    assert_eq!(
        *rig.seen.activated.borrow(),
        [elements::NAV_HOME, elements::NAV_LIBRARY]
    );
    // The strip goes on to its search field and the account avatar.
    rig.press("tab");
    assert_eq!(rig.focused().as_deref(), Some(elements::FRAME_SEARCH));
    rig.press("tab");
    assert_eq!(rig.focused().as_deref(), Some(elements::FRAME_ACCOUNT));
}

/// Tab walks the strip, then the page, then the toast over it: the order they are seen and read
/// in (§6, #393). Shift-Tab walks the same lap back. One full lap from the strip's Home over the
/// library with an error toast, recording every stop. gpui inserts tab stops at paint, where the
/// strip comes after the page (it is painted over it), so without the strip's own tab group the
/// lap went from the avatar into the toast and only then the page.
fn tab_walks_the_strip_then_the_page_then_the_toast() {
    let strip = |id: &str| id.starts_with("nav") || id.starts_with("frame.");
    let toast = |id: &str| id.starts_with("toast.");
    let mut rig = rig_on(toast_over_library);
    rig.focus(elements::NAV_HOME);
    let mut lap = vec![rig.focused().expect("Home is focused")];
    for _ in 0..64 {
        rig.press("tab");
        let at = rig.focused().expect("Tab lands on a stop in the focus map");
        if at == lap[0] {
            break;
        }
        lap.push(at);
    }
    println!("Tab: {lap:?}");
    assert_eq!(
        lap[..4],
        [
            elements::NAV_HOME,
            elements::NAV_LIBRARY,
            elements::FRAME_SEARCH,
            elements::FRAME_ACCOUNT,
        ],
        "the strip, in its own order, first"
    );
    let page = lap[4..].iter().take_while(|id| !strip(id) && !toast(id));
    let pages = page.count();
    assert!(pages > 0, "then the page: {lap:?}");
    assert!(
        lap.len() > 4 + pages && lap[4 + pages..].iter().all(|id| toast(id)),
        "then the toast, last: {lap:?}"
    );
    let mut back = vec![lap[0].clone()];
    for _ in 1..lap.len() {
        rig.press("shift-tab");
        back.push(rig.focused().expect("Shift-Tab lands on a stop"));
    }
    back[1..].reverse();
    assert_eq!(back, lap, "Shift-Tab walks the same lap back");
}

/// The library with an error toast (Try again, Details, dismiss) over it: the snapshot fixture.
fn toast_over_library() -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "frame-toast")
        .expect("the frame-toast fixture")
        .screen
}

/// With the account menu open, Tab walks on from the avatar into Account settings, Change server
/// and Sign out. A case of its own, so its app is the process's only one: the kit keeps the
/// buttons' focus handles in a thread-local registry keyed by element id that no app clears
/// (`gpui_ui_kit::Button::focus_handle_for`), so a second app in one process gets the first
/// app's handles back for the ids both drew, with focus ids from the first app's map, which can
/// name another element's handle in the second's.
fn tab_walks_on_into_the_open_account_menu() {
    let mut rig = rig_on(menu_open);
    rig.focus(elements::FRAME_ACCOUNT);
    rig.press("tab");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::FRAME_ACCOUNT_SETTINGS)
    );
    rig.press("tab");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::FRAME_CHANGE_SERVER)
    );
    rig.press("tab");
    assert_eq!(rig.focused().as_deref(), Some(elements::FRAME_SIGN_OUT));
    rig.press("enter");
    assert_eq!(*rig.seen.activated.borrow(), [elements::FRAME_SIGN_OUT]);
    rig.press("shift-tab");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::FRAME_CHANGE_SERVER)
    );
}

/// [`frame`] with the strip's account menu open.
fn menu_open() -> Screen {
    let Screen::Frame(frame) = frame() else {
        unreachable!("frame() is the frame");
    };
    Screen::Frame(Frame {
        account_menu: true,
        ..frame
    })
}

fn the_launch_options_keep_tab_and_the_arrows_inside_and_escape_closes_them() {
    let mut rig = rig_on(options);
    rig.focus(elements::GAME_OPTIONS_LAUNCH);
    rig.press("tab");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::GAME_OPTIONS_CLOSE),
        "Tab wraps inside the panel, never to the bar"
    );
    rig.press("shift-tab");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::GAME_OPTIONS_LAUNCH)
    );
    rig.focus(elements::GAME_OPTIONS_CLOSE);
    rig.press("down");
    assert_eq!(rig.focused().as_deref(), Some("game.options.codec.auto"));
    rig.press("right");
    assert_eq!(rig.focused().as_deref(), Some("game.options.fps.30"));
    rig.press("right");
    assert_eq!(rig.focused().as_deref(), Some("game.options.res.1440"));
    rig.press("up");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::GAME_OPTIONS_CLOSE),
        "Up from the top row is Close, never the bar"
    );
    rig.press("escape");
    assert_eq!(
        rig.seen.back.get(),
        1,
        "Escape is the frame's Back: it closes the panel"
    );
}

/// Issue #100: with no GPUI element focused (for example after iOS's `tap_blurs` blurs the
/// palette's search field), Escape is dispatched at the window root, outside `PhotonPalette` and
/// `PhotonFrame`. The window-level fallback closes a visible palette and consumes the key, leaves
/// Escape unconsumed when no palette is visible, and never blocks `GoBack` or `KeyboardClose`.
fn escape_with_nothing_focused_closes_visible_palette_and_consumes_key() {
    use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
    use photon::model::fixture::{FixtureRuntimes, TableReviewer};
    use photon::model::library::PaletteCommand;
    use photon::model::platform::{
        Device, Host, Job, NoGameInput, Rect, SystemClock, VideoSurface,
    };
    use photon::model::{AppModel, Lifecycle, Platform};
    use photon::view::{self, ModelView};
    use quasar_client_core::media_candidate::NativeSurface;
    use quasar_client_core::storage::StoreError;
    use quasar_client_core::timing::Duration;
    use std::any::Any;

    const SERVER: &str = "https://quasar.example:8443";

    struct InlineHost;
    impl Host for InlineHost {
        fn background(&self, job: Job) {
            job();
        }
        fn after(&self, _: Duration, _: Job) {}
    }

    struct NoVideo;
    impl VideoSurface for NoVideo {
        fn set_visible(&self, _: bool) {}
        fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
            None
        }
        fn replace_layer(&self) -> Box<dyn Any> {
            Box::new(())
        }
        fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn Any> {
            Box::new(())
        }
    }

    struct Mac;
    impl Device for Mac {
        fn facts(&self) -> Option<DeviceFacts> {
            None
        }
        fn decoders(&self) -> Decoders {
            Decoders::VideoToolbox
        }
        fn pyrowave_decoder(&self) -> PyroWaveDecoder {
            PyroWaveDecoder::NotYet
        }
        fn form(&self) -> Form {
            Form::Mac
        }
    }

    struct LiveView {
        model: AppModel,
        focus: Focus,
        _palette_escape: gpui::Subscription,
    }

    impl ModelView for LiveView {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }

    impl Render for LiveView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome::macos(),
                form: self.model.form(),
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    let mut model = AppModel::new(
        Platform {
            host: Rc::new(InlineHost),
            clock: Arc::new(SystemClock),
            runtimes: Rc::new(FixtureRuntimes),
            reviewer: Arc::new(TableReviewer::default().offering(SERVER, 1)),
            video: Rc::new(NoVideo),
            input: Rc::new(NoGameInput),
            device: Rc::new(Mac),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: Arc::new(photon::model::audio::FakeAudio::default()),
            present: Default::default(),
        },
        Err(StoreError("no storage in this test".into())),
    );
    model.address_changed(SERVER);
    model.submit_address();
    model.drain();
    model.activate(elements::CERTIFICATE_TRUST).unwrap();
    model.drain();
    model.email_changed("alex@example.com");
    model.password_changed("correct horse");
    model.sign_in();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !matches!(
        model.screen(),
        Screen::Frame(ref frame)
            if matches!(&frame.page, screens::Page::Home(home) if home.has_foot())
    ) {
        assert!(std::time::Instant::now() < deadline, "timed out signing in");
        model.drain();
        model.tick();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let entity: Rc<RefCell<Option<gpui::Entity<LiveView>>>> = Default::default();
    let slot = Rc::clone(&entity);
    let handle = cx
        .open_window(size(px(1120.0), px(700.0)), move |window, app: &mut App| {
            let focus = Focus::new(app);
            let view = app.new(|cx| LiveView {
                _palette_escape: view::install_palette_escape(window, cx),
                model,
                focus,
            });
            *slot.borrow_mut() = Some(view.clone());
            view
        })
        .unwrap();
    let window: AnyWindowHandle = handle.into();
    let view = entity.borrow().clone().unwrap();

    let draw = |cx: &mut HeadlessAppContext| {
        cx.update_window(window, |_, window, app| {
            let _ = window.draw(app);
        })
        .unwrap();
    };
    let press_escape = |cx: &mut HeadlessAppContext| -> bool {
        let keystroke = Keystroke::parse("escape").unwrap();
        let consumed = cx
            .update_window(window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app)
            })
            .unwrap();
        cx.run_until_parked();
        draw(cx);
        consumed
    };

    draw(&mut cx);
    // Navigate to Library so GoBack has somewhere to go if Escape mistakenly reaches it.
    cx.update(|app| {
        view.update(app, |view, cx| {
            assert!(view.model.navigate(Route::Library));
            view.model.palette_command(PaletteCommand::Open);
            assert!(view.model.palette_open());
            cx.notify();
        });
    });
    draw(&mut cx);

    // Clear GPUI focus (as iOS `tap_blurs` does on a tap outside the palette's field).
    cx.update_window(window, |_, window, app| {
        window.blur(app);
        assert!(window.focused(app).is_none(), "nothing focused");
    })
    .unwrap();
    draw(&mut cx);

    // Escape closes the visible palette, consumes the key, and keeps the route.
    assert!(
        press_escape(&mut cx),
        "Escape with nothing focused must consume the key when it closes the palette"
    );
    cx.update(|app| {
        view.update(app, |view, _| {
            assert!(
                !view.model.palette_open(),
                "Escape with nothing focused must close the visible palette"
            );
            assert_eq!(view.model.route(), Route::Library);
        });
    });

    // With nothing focused and no palette visible, Escape is not consumed and does not go back.
    cx.update_window(window, |_, window, app| {
        window.blur(app);
        assert!(window.focused(app).is_none());
    })
    .unwrap();
    draw(&mut cx);
    assert!(
        !press_escape(&mut cx),
        "Escape with nothing focused and no palette must not consume the key"
    );
    cx.update(|app| {
        view.update(app, |view, _| {
            assert_eq!(view.model.route(), Route::Library);
        });
    });

    // Navigate Home -> Library -> Home so there are two routes in history and `HOME_OPEN_LIBRARY`
    // (a real `kit::button` carrying `ToolkitButton`) is drawn inside `PhotonFrame`.
    cx.update(|app| {
        view.update(app, |view, cx| {
            assert!(view.model.navigate(Route::Home));
            assert!(view.model.can_go_back());
            cx.notify();
        });
    });
    draw(&mut cx);
    cx.update_window(window, |_, window, app| {
        let handle = Button::focus_handle_for(elements::HOME_OPEN_LIBRARY, app);
        window.focus(&handle, app);
    })
    .unwrap();
    draw(&mut cx);
    cx.update_window(window, |_, window, _| {
        let stack = window.context_stack();
        assert!(
            stack.iter().any(|ctx| ctx.contains("PhotonFrame")),
            "expected PhotonFrame in context stack: {stack:?}"
        );
        assert!(
            stack.iter().any(|ctx| ctx.contains("ToolkitButton")),
            "expected real ToolkitButton in context stack: {stack:?}"
        );
    })
    .unwrap();
    assert!(press_escape(&mut cx), "GoBack consumes Escape");
    cx.update(|app| {
        view.update(app, |view, _| {
            assert_eq!(
                view.model.route(),
                Route::Library,
                "fallback must propagate to GoBack and move back exactly one route"
            );
            assert!(
                view.model.can_go_back(),
                "one Escape must not move back more than one route"
            );
        });
    });

    // With the on-screen keyboard open over the palette, Escape closes the keyboard, not the
    // palette.
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.model.pad_activate(elements::FRAME_SEARCH).unwrap();
            assert!(view.model.palette_open());
            assert!(view.model.keyboard_open());
            cx.notify();
        });
    });
    draw(&mut cx);
    cx.update_window(window, |_, window, app| {
        let dialog = view.read(app).focus.dialog.clone();
        window.focus(&dialog, app);
    })
    .unwrap();
    draw(&mut cx);
    assert!(press_escape(&mut cx), "KeyboardClose consumes Escape");
    cx.update(|app| {
        view.update(app, |view, _| {
            assert!(!view.model.keyboard_open(), "Escape closed the keyboard");
            assert!(
                view.model.palette_open(),
                "palette stays open when Escape closed the keyboard above it"
            );
        });
    });
}

/// A signed-in model with the palette open, a window whose view is a `PhotonDialog` around a
/// focusable `ToolkitButton` (the shape issue #100's review found), and the window-level Escape
/// fallback kept on that view, as the apps keep it.
mod palette_rig {
    use super::*;
    use gpui::{Entity, InteractiveElement as _, ParentElement as _, Subscription};
    use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
    use photon::model::fixture::{FixtureRuntimes, TableReviewer};
    use photon::model::library::PaletteCommand;
    use photon::model::platform::{
        Device, Host, Job, NoGameInput, Rect, RuntimeFactory, SystemClock, VideoSurface,
    };
    use photon::model::{AppModel, Lifecycle, Platform};
    use photon::view::{self, ModelView};
    use quasar_client_core::media_candidate::NativeSurface;
    use quasar_client_core::storage::StoreError;
    use quasar_client_core::timing::Duration;
    use std::any::Any;

    pub const SERVER: &str = "https://quasar.example:8443";

    struct InlineHost;
    impl Host for InlineHost {
        fn background(&self, job: Job) {
            job();
        }
        fn after(&self, _: Duration, _: Job) {}
    }

    struct NoVideo;
    impl VideoSurface for NoVideo {
        fn set_visible(&self, _: bool) {}
        fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
            None
        }
        fn replace_layer(&self) -> Box<dyn Any> {
            Box::new(())
        }
        fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn Any> {
            Box::new(())
        }
    }

    struct Machine(Form);
    impl Device for Machine {
        fn facts(&self) -> Option<DeviceFacts> {
            None
        }
        fn decoders(&self) -> Decoders {
            Decoders::VideoToolbox
        }
        fn pyrowave_decoder(&self) -> PyroWaveDecoder {
            PyroWaveDecoder::NotYet
        }
        fn form(&self) -> Form {
            self.0
        }
    }

    pub struct DialogWithPaletteView {
        pub model: AppModel,
        pub button_focus: gpui::FocusHandle,
        canceled: Rc<Cell<usize>>,
        /// The fallback's subscription, as the apps keep it on their views (issue #121).
        pub palette_escape: Option<Subscription>,
    }

    impl ModelView for DialogWithPaletteView {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
    }

    impl Render for DialogWithPaletteView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let canceled = Rc::clone(&self.canceled);
            gpui::div()
                .key_context("PhotonDialog")
                .on_action(move |_: &screens::Cancel, _, _| {
                    canceled.set(canceled.get() + 1);
                })
                .child(
                    gpui::div()
                        .key_context("ToolkitButton")
                        .track_focus(&self.button_focus),
                )
        }
    }

    struct EmptyWindowView;
    impl Render for EmptyWindowView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div()
        }
    }

    /// The model's platform here, over `runtimes`.
    pub fn platform(runtimes: Rc<dyn RuntimeFactory>) -> Platform {
        Platform {
            host: Rc::new(InlineHost),
            clock: Arc::new(SystemClock),
            runtimes,
            reviewer: Arc::new(TableReviewer::default().offering(SERVER, 1)),
            video: Rc::new(NoVideo),
            input: Rc::new(NoGameInput),
            device: Rc::new(Machine(Form::Mac)),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: Arc::new(photon::model::audio::FakeAudio::default()),
            present: Default::default(),
        }
    }

    /// A model signed in to the fake server, on the frame.
    pub fn signed_in_model() -> AppModel {
        signed_in_on(platform(Rc::new(FixtureRuntimes)))
    }

    /// The same on `form`, over `runtimes`, with the model's host and its game input given: for
    /// a test that needs the hosts' own host and a controller.
    pub fn signed_in_with(
        runtimes: Rc<dyn RuntimeFactory>,
        form: Form,
        host: Rc<dyn Host>,
        input: Rc<dyn photon::model::platform::GameInput>,
    ) -> AppModel {
        signed_in_on(Platform {
            device: Rc::new(Machine(form)),
            host,
            input,
            ..platform(runtimes)
        })
    }

    /// The same on a tablet, over `runtimes`.
    pub fn signed_in_tablet(runtimes: Rc<dyn RuntimeFactory>) -> AppModel {
        signed_in_on(Platform {
            device: Rc::new(Machine(Form::Pad)),
            ..platform(runtimes)
        })
    }

    fn signed_in_on(platform: Platform) -> AppModel {
        let mut model = AppModel::new(platform, Err(StoreError("no storage in this test".into())));
        model.address_changed(SERVER);
        model.submit_address();
        model.drain();
        model.activate(elements::CERTIFICATE_TRUST).unwrap();
        model.drain();
        model.email_changed("alex@example.com");
        model.password_changed("correct horse");
        model.sign_in();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !matches!(
            model.screen(),
            Screen::Frame(ref frame)
                if matches!(&frame.page, screens::Page::Home(home) if home.has_foot())
        ) {
            assert!(std::time::Instant::now() < deadline, "timed out signing in");
            model.drain();
            model.tick();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        model
    }

    /// A model signed in to the fake server, on the frame, with the palette open.
    fn model_with_palette() -> AppModel {
        let mut model = signed_in_model();
        model.palette_command(PaletteCommand::Open);
        assert!(model.palette_visible());
        model
    }

    /// A headless app with the theme and the app's key bindings.
    pub fn app() -> HeadlessAppContext {
        gpui_ui_kit::input::clear_all_input_states();
        let platform = gpui_macos::MacPlatform::new(true);
        let text_system = platform.text_system();
        drop(platform);
        let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
        cx.update(|app| {
            photon::theme::install(app);
            screens::bind_keys(app);
        });
        cx
    }

    /// A window over a signed-in model with its palette open; its view keeps the fallback. Only
    /// the window holds the view: the caller gets a weak handle and the dialog's `Cancel` count.
    pub fn open_dialog_window(
        cx: &mut HeadlessAppContext,
    ) -> (
        AnyWindowHandle,
        gpui::WeakEntity<DialogWithPaletteView>,
        Rc<Cell<usize>>,
    ) {
        let model = model_with_palette();
        let canceled = Rc::new(Cell::new(0usize));
        let entity: Rc<RefCell<Option<gpui::WeakEntity<DialogWithPaletteView>>>> =
            Default::default();
        let slot = Rc::clone(&entity);
        let canceled_for_view = Rc::clone(&canceled);
        let win: AnyWindowHandle = cx
            .open_window(size(px(800.0), px(600.0)), move |window, app: &mut App| {
                let button_focus = app.focus_handle();
                let view = app.new(|cx| DialogWithPaletteView {
                    palette_escape: Some(view::install_palette_escape(window, cx)),
                    model,
                    button_focus,
                    canceled: canceled_for_view,
                });
                *slot.borrow_mut() = Some(view.downgrade());
                view
            })
            .unwrap()
            .into();
        let view = entity.borrow().clone().unwrap();
        draw(cx, win);
        (win, view, canceled)
    }

    pub fn open_empty_window(cx: &mut HeadlessAppContext) -> AnyWindowHandle {
        let win: AnyWindowHandle = cx
            .open_window(size(px(400.0), px(300.0)), |_, app: &mut App| {
                app.new(|_| EmptyWindowView)
            })
            .unwrap()
            .into();
        draw(cx, win);
        win
    }

    /// Draw `w`, and clear GPUI's element arena after it (the elements of a drawn frame hold its
    /// views: left uncleared, a closed window's view would outlive it).
    pub fn draw(cx: &mut HeadlessAppContext, w: AnyWindowHandle) {
        cx.update_window(w, |_, window, app| window.draw(app).clear(app))
            .unwrap();
    }

    /// `keys` pressed in `w`: whether GPUI reports the key consumed.
    pub fn press(cx: &mut HeadlessAppContext, w: AnyWindowHandle, keys: &str) -> bool {
        let keystroke = Keystroke::parse(keys).unwrap();
        let consumed = cx
            .update_window(w, |_, window, app| {
                window.dispatch_keystroke(keystroke, app)
            })
            .unwrap();
        cx.run_until_parked();
        draw(cx, w);
        consumed
    }

    /// Nothing in `w` has focus.
    pub fn blur(cx: &mut HeadlessAppContext, w: AnyWindowHandle) {
        cx.update_window(w, |_, window, app| {
            window.blur(app);
            assert!(window.focused(app).is_none(), "nothing focused");
        })
        .unwrap();
        draw(cx, w);
    }

    /// The view's `ToolkitButton` (inside `PhotonDialog`) has focus in `w`.
    pub fn focus_button(
        cx: &mut HeadlessAppContext,
        w: AnyWindowHandle,
        view: &gpui::WeakEntity<DialogWithPaletteView>,
    ) {
        let view: Entity<DialogWithPaletteView> = view.upgrade().unwrap();
        cx.update_window(w, |_, window, app| {
            let handle = view.read(app).button_focus.clone();
            window.focus(&handle, app);
        })
        .unwrap();
        draw(cx, w);
        cx.update_window(w, |_, window, app| {
            assert!(window.focused(app).is_some());
            let stack = window.context_stack();
            assert!(stack.iter().any(|ctx| ctx.contains("PhotonDialog")));
            assert!(stack.iter().any(|ctx| ctx.contains("ToolkitButton")));
        })
        .unwrap();
    }

    pub fn palette_open(
        cx: &mut HeadlessAppContext,
        view: &gpui::WeakEntity<DialogWithPaletteView>,
    ) -> bool {
        let view = view.upgrade().unwrap();
        cx.update(|app| view.read(app).model.palette_open())
    }

    pub fn open_palette(
        cx: &mut HeadlessAppContext,
        w: AnyWindowHandle,
        view: &gpui::WeakEntity<DialogWithPaletteView>,
    ) {
        let view = view.upgrade().unwrap();
        cx.update(|app| {
            view.update(app, |view, cx| {
                view.model.palette_command(PaletteCommand::Open);
                assert!(view.model.palette_visible());
                cx.notify();
            })
        });
        draw(cx, w);
    }
}

/// The real screens over a model whose runtime publishes what a case hands it (nothing runs on a
/// worker), with an Escape that no control used going to the model
/// (`view::UnclaimedEscape::Everything`).
mod unclaimed_rig {
    use super::*;
    use gpui::{Entity, Subscription};
    use photon::device::{Decoders, DeviceFacts};
    use photon::model::platform::RuntimeFactory;
    use photon::model::AppModel;
    use photon::runtime::{Published, Runtime, WorkerJob};
    use photon::view::{self, EscapePress, ModelView, UnclaimedEscape};
    use quasar_client_core::control_http::TransportFailure;
    use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
    use quasar_client_core::player::{
        Account, AccountResource, AccountStatus, AppProfiles, AuthenticationState, DeviceRecord,
        InputSink, LibraryItem, LibraryItemKind, LibraryState, PlayerAction, PlayerState,
        TokenExpiry,
    };
    use quasar_client_core::storage::StoreError;
    use quasar_client_core::timing::{Duration, Instant};
    use uuid::Uuid;

    /// The library's game whose page the cases open.
    pub const GAME: Uuid = Uuid::from_u128(1);

    /// The account's other device.
    pub const DEVICE: Uuid = Uuid::from_u128(3);

    /// A runtime that publishes the state it is given and does nothing with what it is asked. What
    /// it publishes is the answer to every launch sent before.
    pub struct Told {
        published: RefCell<Published>,
        starts_sent: std::cell::Cell<u64>,
    }

    impl Told {
        fn new() -> Self {
            Told {
                published: RefCell::new(Published {
                    state: Arc::new(PlayerState::default()),
                    publishes: 1,
                    changes: 1,
                    starts_finished: 0,
                    at: Instant::now(),
                    steps_at: Default::default(),
                    audio_holds: Default::default(),
                    advertised: None,
                }),
                starts_sent: Default::default(),
            }
        }

        fn publish(&self, state: PlayerState) {
            let mut published = self.published.borrow_mut();
            published.starts_finished = self.starts_sent.get();
            published.state = Arc::new(state);
            published.publishes += 1;
            published.changes += 1;
        }
    }

    impl Runtime for Told {
        fn base_url(&self) -> &str {
            palette_rig::SERVER
        }
        fn snapshot(&self) -> Published {
            self.published.borrow().clone()
        }
        fn starts_sent(&self) -> u64 {
            self.starts_sent.get()
        }
        fn dispatch(&self, action: PlayerAction) {
            self.starts_sent
                .set(self.starts_sent.get() + u64::from(action.starts_session()));
        }
        fn with_player(&self, _: WorkerJob) {}
        fn report_capabilities(&self, _: DeviceFacts, _: Decoders) {}
        fn last_transport_failure(&self) -> Option<TransportFailure> {
            None
        }
        fn take_input_sink(&self) -> Option<InputSink> {
            None
        }
        fn attach_surface(&self, _: NativeSurface) {}
        fn reconfigure_surface(&self, _: u32, _: u32, _: u64) {}
        fn set_present_pacing(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn present_tick(&self) -> Result<(), String> {
            Ok(())
        }
        fn cancel_launch(&self) {}
        fn begin_shutdown(&self) {}
        fn is_finished(&self) -> bool {
            true
        }
        fn wait_finished(&self, _: Duration) -> bool {
            true
        }
    }

    struct One(Rc<Told>);
    impl RuntimeFactory for One {
        fn open(
            &self,
            _: &str,
            _: TrustPolicy,
            _: Option<String>,
        ) -> Result<Rc<dyn Runtime>, String> {
            Ok(Rc::clone(&self.0) as Rc<dyn Runtime>)
        }
        fn media_engine(&self) -> bool {
            true
        }
    }

    /// Signed in, two games in the library, and [`GAME`]'s launch options answered.
    pub fn signed_in() -> PlayerState {
        let game = |id: Uuid, name: &str| LibraryItem {
            id,
            name: name.to_owned(),
            description: String::new(),
            cover_url: None,
            hero_url: None,
            logo_url: None,
            advertised_stream: None,
            favourite: false,
            kind: LibraryItemKind::Game,
            genres: Vec::new(),
            added_at_unix_ms: None,
            external_source: String::new(),
            parent_app_id: None,
            details: Default::default(),
        };
        let mut state = PlayerState {
            authentication: AuthenticationState::SignedIn {
                account: Account {
                    id: Uuid::nil(),
                    email: "alex@example.com".into(),
                    username: "alex".into(),
                },
                expires_at_unix_ms: None,
                expiry: TokenExpiry::Fresh,
            },
            library: LibraryState::Ready {
                items: vec![
                    game(GAME, "Rally Forever"),
                    game(Uuid::from_u128(2), "Orbital Garden"),
                ],
                loaded_at_unix_ms: 1,
            },
            ..PlayerState::default()
        };
        state.app_profiles.insert(
            GAME,
            AppProfiles {
                status: AccountStatus::Ready,
                profiles: Some(photon::fixtures::fake_profiles()),
                requested_at_unix_ms: 1,
                network_measured: Some(true),
            },
        );
        state.account.profile_preferences = AccountResource {
            status: AccountStatus::Ready,
            value: Some(Default::default()),
            failure: None,
        };
        state.account.devices = AccountResource {
            status: AccountStatus::Ready,
            value: Some(vec![DeviceRecord {
                id: DEVICE,
                name: Some("Tablet".to_owned()),
                device_key: None,
                current: false,
                trusted: false,
                first_seen_at_unix_ms: 0,
                last_seen_at_unix_ms: 0,
                active_session_id: None,
            }]),
            failure: None,
        };
        state
    }

    /// The Search page's field with "rally" in it and focus on it; the library is the page before.
    pub fn searching() -> Rig {
        let mut rig = Rig::signed_in().with_a_system_back();
        assert!(rig.model(|model| model.navigate(Route::Library)));
        assert!(rig.model(|model| model.navigate(Route::Search)));
        rig.model(|model| model.library_query_changed("rally"));
        rig.focus(elements::LIBRARY_SEARCH);
        assert_eq!(rig.focus_is(), (true, true), "the field is drawn");
        rig
    }

    /// What the search field holds.
    pub fn searched(rig: &mut Rig) -> String {
        rig.model(|model| model.library_choices().query.clone())
    }

    pub struct LiveView {
        model: AppModel,
        focus: Focus,
        /// The last frame drew the account menu.
        menu_drawn: bool,
        _unclaimed_escape: Subscription,
        _system_back: Option<Subscription>,
    }

    impl ModelView for LiveView {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }

    impl Render for LiveView {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            self.menu_drawn = self.model.account_menu_open();
            if self.menu_drawn {
                let ring = view::ring(&self.model, &screen, window, cx);
                view::menu_follows_focus(&mut self.model, &ring, window);
            }
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome::macos(),
                form: self.model.form(),
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    /// The view first: it has to go before the app that holds it.
    pub struct Rig {
        view: Entity<LiveView>,
        told: Rc<Told>,
        /// What the host says of the key being dispatched ([`Rig::back`]).
        pressed: Rc<Cell<Option<EscapePress>>>,
        /// How often the host was asked to leave the app.
        pub left: Rc<Cell<usize>>,
        pub cx: HeadlessAppContext,
        pub window: AnyWindowHandle,
    }

    impl Rig {
        /// The certificate dialog over the address form: the first screens, with no server yet.
        pub fn on_the_certificate_dialog() -> Self {
            let told = Rc::new(Told::new());
            let mut model = AppModel::new(
                palette_rig::platform(Rc::new(One(Rc::clone(&told)))),
                Err(StoreError("no storage in this test".into())),
            );
            model.address_changed(palette_rig::SERVER);
            model.submit_address();
            model.drain();
            let mut cx = palette_rig::app();
            let entity: Rc<RefCell<Option<Entity<LiveView>>>> = Default::default();
            let slot = Rc::clone(&entity);
            let window: AnyWindowHandle = cx
                .open_window(size(px(1120.0), px(700.0)), move |window, app: &mut App| {
                    let focus = Focus::new(app);
                    let view = app.new(|cx| LiveView {
                        _unclaimed_escape: view::install_unclaimed_escape(
                            UnclaimedEscape::Everything,
                            window,
                            cx,
                        ),
                        menu_drawn: false,
                        _system_back: None,
                        model,
                        focus,
                    });
                    *slot.borrow_mut() = Some(view.clone());
                    view
                })
                .unwrap()
                .into();
            let view = entity.borrow().clone().unwrap();
            palette_rig::draw(&mut cx, window);
            Rig {
                cx,
                window,
                view,
                told,
                pressed: Rc::default(),
                left: Rc::default(),
            }
        }

        /// The same window on a host whose system has a Back (`view::install_system_back`).
        pub fn with_a_system_back(mut self) -> Self {
            let (view, pressed) = (self.view.clone(), Rc::clone(&self.pressed));
            let left = Rc::clone(&self.left);
            self.cx.update(|app| {
                view.update(app, |view, cx| {
                    view._system_back = Some(view::install_system_back(
                        move || pressed.get(),
                        move || left.set(left.get() + 1),
                        cx,
                    ));
                });
            });
            self
        }

        /// One press of the system's Back, or a repeat of one that is `held`.
        pub fn back(&mut self, held: bool) {
            self.pressed.set(Some(EscapePress { back: true, held }));
            self.escape();
            self.pressed.set(None);
        }

        /// A repeat of a keyboard's Escape that is held down.
        pub fn held_escape(&mut self) {
            self.pressed.set(Some(EscapePress {
                back: false,
                held: true,
            }));
            self.escape();
            self.pressed.set(None);
        }

        /// The sign-in's e-mail field has focus.
        pub fn focus_email(&mut self) {
            let view = self.view.clone();
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = view.read(app).focus.email.clone();
                    window.focus(&handle, app);
                })
                .unwrap();
            palette_rig::draw(&mut self.cx, self.window);
        }

        /// The address form's field has focus.
        pub fn focus_address(&mut self) {
            let view = self.view.clone();
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = view.read(app).focus.address.clone();
                    window.focus(&handle, app);
                })
                .unwrap();
            palette_rig::draw(&mut self.cx, self.window);
        }

        /// Signed in, on Home.
        pub fn signed_in() -> Self {
            let mut rig = Self::on_the_certificate_dialog();
            rig.model(|model| {
                model.activate(elements::CERTIFICATE_TRUST).unwrap();
                model.drain();
            });
            rig.publish(signed_in());
            assert_eq!(rig.route(), Route::Home);
            assert!(matches!(rig.screen(), Screen::Frame(_)));
            rig
        }

        /// Do `act` to the model, then draw.
        pub fn model<R>(&mut self, act: impl FnOnce(&mut AppModel) -> R) -> R {
            let view = self.view.clone();
            let done = self.cx.update(|app| {
                view.update(app, |view, cx| {
                    let done = act(&mut view.model);
                    cx.notify();
                    done
                })
            });
            palette_rig::draw(&mut self.cx, self.window);
            done
        }

        pub fn publish(&mut self, state: PlayerState) {
            self.told.publish(state);
            self.model(|model| model.tick());
        }

        pub fn screen(&mut self) -> Screen {
            self.model(|model| model.screen())
        }

        pub fn route(&mut self) -> Route {
            self.model(|model| model.route())
        }

        /// Home, the library, [`GAME`]'s page and Account, in that order, Account on screen.
        pub fn visit_every_page(&mut self) {
            for route in [Route::Library, Route::Game(GAME), Route::Account] {
                assert!(self.model(|model| model.navigate(route)));
            }
        }

        /// Account's page on `section`.
        pub fn show_section(&mut self, section: photon::model::account::Section) {
            self.model(|model| model.activate(&section.id())).unwrap();
        }

        /// Nothing has focus, as after a tap outside every control.
        pub fn blur(&mut self) {
            palette_rig::blur(&mut self.cx, self.window);
        }

        /// The control `id` has focus.
        pub fn focus(&mut self, id: &str) {
            let id = SharedString::from(id.to_owned());
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = Button::focus_handle_for(id, app);
                    window.focus(&handle, app);
                })
                .unwrap();
            palette_rig::draw(&mut self.cx, self.window);
        }

        /// Whether GPUI has a focused control, and whether it is one inside a drawn screen's keys.
        pub fn focus_is(&mut self) -> (bool, bool) {
            self.cx
                .update_window(self.window, |_, window, app| {
                    (
                        window.focused(app).is_some(),
                        window
                            .context_stack()
                            .iter()
                            .any(|context| context.contains("PhotonFrame")),
                    )
                })
                .unwrap()
        }

        /// The platform's next frame comes, and nothing else happens. How many had asked for it.
        fn next_frame(&mut self) -> usize {
            let asked = self
                .cx
                .update_window(self.window, |_, window, app| {
                    window.simulate_next_frame(app)
                })
                .unwrap();
            self.cx.run_until_parked();
            asked
        }

        /// `keys` pressed when nothing moves and nobody waits for a frame, and no draw but those the
        /// app asks for. Whether the account menu is open, and whether it is in the picture: after
        /// the key, and after the platform's next frame.
        pub fn menu_after(&mut self, keys: &str) -> [(bool, bool); 2] {
            self.cx.update(|app| app.set_reduce_motion(true));
            palette_rig::draw(&mut self.cx, self.window);
            let mut frames = 0;
            while self.next_frame() > 0 {
                frames += 1;
                assert!(frames < 100, "something asks for every frame");
            }
            let keystroke = Keystroke::parse(keys).unwrap();
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_keystroke(keystroke, app)
                })
                .unwrap();
            self.cx.run_until_parked();
            let at_once = self.menu();
            self.next_frame();
            [at_once, self.menu()]
        }

        fn menu(&mut self) -> (bool, bool) {
            let view = self.view.clone();
            self.cx.update(|app| {
                let view = view.read(app);
                (view.model.account_menu_open(), view.menu_drawn)
            })
        }

        /// One Escape: whether anything used it.
        pub fn escape(&mut self) -> bool {
            palette_rig::press(&mut self.cx, self.window, "escape")
        }
    }
}

/// With nothing focused, an Escape that no control used goes back one page from Account, a game's
/// page and the library, exactly one per press, and is left unused where there is no page before.
/// One with a modifier, and one in another window, do nothing here.
fn an_unclaimed_escape_goes_back_one_page_with_nothing_focused() {
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in();
    let other = palette_rig::open_empty_window(&mut rig.cx);
    rig.visit_every_page();
    rig.blur();
    palette_rig::press(&mut rig.cx, other, "escape");
    let window = rig.window;
    palette_rig::press(&mut rig.cx, window, "shift-escape");
    assert_eq!(rig.route(), Route::Account);
    for route in [Route::Game(GAME), Route::Library, Route::Home] {
        rig.blur();
        assert!(rig.escape(), "the key is used");
        assert_eq!(rig.route(), route, "one page back");
    }
    rig.blur();
    assert!(!rig.escape(), "no page before: the key is left");
    assert_eq!(rig.route(), Route::Home);
}

/// What is open over the page closes first and the page behind it stays: the palette, the account
/// menu, the launch options, a dialog on Account.
fn an_unclaimed_escape_closes_the_top_layer_and_keeps_the_page() {
    use photon::model::account::Section;
    use unclaimed_rig::*;
    fn game_options_open(rig: &mut Rig) -> bool {
        matches!(
            rig.screen(),
            Screen::Frame(Frame { page: Page::Game(game), .. }) if game.options_open
        )
    }
    fn account_dialog_open(rig: &mut Rig) -> bool {
        matches!(
            rig.screen(),
            Screen::Frame(Frame { page: Page::Account(page), .. }) if page.dialog.is_some()
        )
    }
    fn palette_open(rig: &mut Rig) -> bool {
        rig.model(|model| model.palette_open())
    }
    fn account_menu_open(rig: &mut Rig) -> bool {
        rig.model(|model| model.account_menu_open())
    }
    type Open = fn(&mut Rig) -> bool;
    let layers: [(Route, &str, Open); 4] = [
        (Route::Library, elements::FRAME_SEARCH, palette_open),
        (Route::Library, elements::FRAME_ACCOUNT, account_menu_open),
        (
            Route::Game(GAME),
            elements::GAME_SETTINGS_CHANGE,
            game_options_open,
        ),
        (
            Route::Account,
            photon::model::account::STREAMING_DEFAULT,
            account_dialog_open,
        ),
    ];
    for (route, opener, open) in layers {
        let mut rig = Rig::signed_in();
        assert!(rig.model(|model| model.navigate(route)));
        if route == Route::Account {
            rig.show_section(Section::Streaming);
        }
        rig.model(|model| model.activate(opener)).unwrap();
        assert!(open(&mut rig), "{opener} opened it");
        rig.blur();
        assert!(rig.escape(), "{opener}");
        assert!(!open(&mut rig), "{opener}: closed");
        assert_eq!(rig.route(), route, "{opener}: the page stays");
        rig.blur();
        assert!(rig.escape(), "{opener}");
        assert_eq!(rig.route(), Route::Home, "{opener}: then the page before");
    }
}

/// The arrow keys stay in the open account menu, and go back to the avatar over it (#424): Down went
/// from any of its items to the page behind it. To the side of the avatar the focus leaves, and the
/// menu closes, as it does for Tab past its last item.
fn the_arrows_stay_in_the_open_account_menu() {
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in();
    let window = rig.window;
    rig.model(|model| model.activate(elements::FRAME_ACCOUNT))
        .unwrap();
    rig.focus(elements::FRAME_ACCOUNT_SETTINGS);
    let mut walk = |keys: &[(&str, &str)]| {
        for (index, (key, on)) in keys.iter().enumerate() {
            palette_rig::press(&mut rig.cx, window, key);
            assert!(
                touched::focused(&mut rig.cx, window, on),
                "press {index}, {key}: not on {on}"
            );
            assert!(rig.model(|model| model.account_menu_open()), "{key}");
        }
    };
    walk(&[
        ("down", elements::FRAME_CHANGE_SERVER),
        ("down", elements::FRAME_SIGN_OUT),
        ("down", elements::FRAME_SIGN_OUT),
        ("right", elements::FRAME_SIGN_OUT),
        ("up", elements::FRAME_CHANGE_SERVER),
        ("left", elements::FRAME_CHANGE_SERVER),
        ("up", elements::FRAME_ACCOUNT_SETTINGS),
        ("up", elements::FRAME_ACCOUNT),
        ("down", elements::FRAME_ACCOUNT_SETTINGS),
        ("up", elements::FRAME_ACCOUNT),
    ]);
    // The frame that sees the focus leave still draws the menu; the next one is without it, though
    // nothing else asks for that frame.
    assert_eq!(rig.menu_after("left"), [(false, true), (false, false)]);
    assert!(touched::focused(
        &mut rig.cx,
        window,
        elements::FRAME_SEARCH
    ));
}

/// The control that has focus may have gone with the page before, as a tile does once a tap on it
/// has opened its game: GPUI still names it as focused, and Escape goes back one page all the same.
fn an_unclaimed_escape_goes_back_from_a_control_no_longer_drawn() {
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in();
    assert!(rig.model(|model| model.navigate(Route::Library)));
    let tile = elements::app_open(GAME);
    rig.focus(&tile);
    assert_eq!(rig.focus_is(), (true, true), "the tile is drawn");
    rig.model(|model| model.activate(&tile)).unwrap();
    assert_eq!(rig.route(), Route::Game(GAME));
    assert_eq!(
        rig.focus_is(),
        (true, false),
        "focused still, and not drawn"
    );
    assert!(rig.escape());
    assert_eq!(rig.route(), Route::Library, "one page back");
}

/// A drawn control's own Escape takes the key, and the fallback adds no second step: one page back
/// from the bar, and in a dialog the dialog alone.
fn a_drawn_controls_escape_is_one_step_not_two() {
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in();
    rig.visit_every_page();
    for route in [Route::Game(GAME), Route::Library, Route::Home] {
        rig.focus(elements::NAV_HOME);
        assert_eq!(rig.focus_is(), (true, true));
        assert!(rig.escape());
        assert_eq!(rig.route(), route, "one page back");
    }

    let dialog = |rig: &mut Rig| match rig.screen() {
        Screen::Frame(Frame {
            page: Page::Account(page),
            ..
        }) => page.dialog,
        other => panic!("not Account: {other:?}"),
    };
    assert!(rig.model(|model| model.navigate(Route::Account)));
    rig.show_section(photon::model::account::Section::Streaming);
    rig.model(|model| model.activate(photon::model::account::STREAMING_DEFAULT))
        .unwrap();
    let inside = dialog(&mut rig).expect("the dialog").focus;
    rig.focus(&inside);
    assert_eq!(rig.focus_is(), (true, true), "{inside} is drawn");
    assert!(rig.escape());
    assert!(dialog(&mut rig).is_none(), "the dialog closed");
    assert_eq!(rig.route(), Route::Account, "and nothing behind it moved");
}

/// On a form and on the loader it is their own way back.
fn an_unclaimed_escape_on_a_form_and_on_the_loader() {
    use photon::screens::{AddServer, AddStep};
    use unclaimed_rig::*;
    let step = |rig: &mut Rig| match rig.screen() {
        Screen::AddServer(AddServer { step, .. }) => step,
        other => panic!("not the address form: {other:?}"),
    };
    let mut rig = Rig::on_the_certificate_dialog();
    assert!(matches!(step(&mut rig), AddStep::Review(_)));
    rig.blur();
    assert!(rig.escape());
    assert!(matches!(step(&mut rig), AddStep::Entry { .. }));
    rig.blur();
    assert!(!rig.escape(), "the first form: the key is left");
    assert!(matches!(step(&mut rig), AddStep::Entry { .. }));

    let mut rig = Rig::signed_in();
    assert!(rig.model(|model| model.navigate(Route::Library)));
    rig.model(|model| model.activate(&elements::app_launch(GAME)))
        .unwrap();
    assert!(matches!(rig.screen(), Screen::Session(session) if session.loader.is_some()));
    rig.blur();
    assert!(rig.escape());
    assert!(matches!(rig.screen(), Screen::Frame(_)), "cancelled");
    assert_eq!(rig.route(), Route::Library, "where it was pressed");
}

/// In a session the key is left alone, with the HUD at rest and open: a host may give it a meaning
/// there in an observer of its own.
fn an_unclaimed_escape_in_a_session_is_left_alone() {
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in();
    assert!(rig.model(|model| model.navigate(Route::Library)));
    rig.model(|model| model.activate(&elements::app_launch(GAME)))
        .unwrap();
    let mut playing = signed_in();
    playing.session = Some(photon::model::fixture::active_session(GAME));
    rig.publish(playing);
    let hud = |rig: &mut Rig| match rig.screen() {
        Screen::Session(session) => session.hud.map(|hud| hud.level),
        other => panic!("not the session: {other:?}"),
    };
    let at_rest = hud(&mut rig);
    assert!(at_rest.is_some(), "past the loader");
    rig.blur();
    assert!(!rig.escape(), "the key is left");
    assert_eq!(hud(&mut rig), at_rest);

    rig.model(|model| model.hud_summon()).unwrap();
    let open = hud(&mut rig);
    assert_ne!(open, at_rest);
    rig.blur();
    assert!(!rig.escape(), "the key is left");
    assert_eq!(hud(&mut rig), open);
}

/// The system's Back in the search field: one page back, and the text is still there on the way
/// back to it.
fn a_system_back_in_the_search_field_goes_back_and_keeps_the_text() {
    use unclaimed_rig::*;
    let mut rig = searching();
    rig.back(false);
    assert_eq!(rig.route(), Route::Library, "one page back");
    assert_eq!(searched(&mut rig), "rally", "the text stays");
    assert!(!rig.focus_is().0, "the field let go of the focus");
    assert!(rig.model(|model| model.navigate(Route::Search)));
    assert_eq!(searched(&mut rig), "rally");
}

/// A keyboard's Escape in the search field clears it, as on every host, and the page stays.
fn a_keyboards_escape_in_the_search_field_clears_it_beside_a_system_back() {
    use unclaimed_rig::*;
    let mut rig = searching();
    assert!(rig.escape());
    assert_eq!(searched(&mut rig), "", "Escape clears the search");
    assert_eq!(rig.route(), Route::Search);
    assert_eq!(rig.left.get(), 0);
}

/// Held down, Back is one step: neither the pages before nor the way out of the app follow. The
/// next press is a step again.
fn a_system_back_held_down_is_one_step() {
    use unclaimed_rig::*;
    let mut rig = searching();
    rig.back(false);
    for _ in 0..3 {
        rig.back(true);
    }
    assert_eq!(rig.route(), Route::Library);
    rig.back(false);
    assert_eq!(rig.route(), Route::Home);
    rig.back(true);
    assert_eq!(rig.left.get(), 0, "held at Home it does not leave");
    rig.back(false);
    assert_eq!(rig.left.get(), 1, "a press of its own does");
    assert_eq!(rig.route(), Route::Home);
}

/// In a field over the page (the palette's, a dialog's on Account), and on a dialog's own control,
/// Back closes what is open, once, and the page behind it stays.
fn a_system_back_in_a_layers_field_closes_the_layer_alone() {
    use photon::model::account;
    use unclaimed_rig::*;
    let mut rig = Rig::signed_in().with_a_system_back();
    assert!(rig.model(|model| model.navigate(Route::Library)));
    rig.model(|model| model.activate(elements::FRAME_SEARCH))
        .unwrap();
    rig.model(|model| model.palette_query_changed("rally"));
    rig.focus(elements::PALETTE_SEARCH);
    rig.back(false);
    assert!(!rig.model(|model| model.palette_open()));
    assert_eq!(rig.route(), Route::Library);

    let dialog = |rig: &mut Rig| match rig.screen() {
        Screen::Frame(Frame {
            page: Page::Account(page),
            ..
        }) => page.dialog,
        other => panic!("not Account: {other:?}"),
    };
    assert!(rig.model(|model| model.navigate(Route::Account)));
    for (section, opener) in [
        (
            account::Section::Devices,
            account::device_id(DEVICE, "rename"),
        ),
        (
            account::Section::Streaming,
            account::STREAMING_DEFAULT.to_owned(),
        ),
    ] {
        rig.show_section(section);
        rig.model(|model| model.activate(&opener)).unwrap();
        let inside = dialog(&mut rig).expect("the dialog").focus;
        rig.focus(&inside);
        assert_eq!(rig.focus_is(), (true, true), "{inside} is drawn");
        rig.back(false);
        assert!(dialog(&mut rig).is_none(), "{opener}: closed");
        assert_eq!(rig.route(), Route::Account, "{opener}: the page stays");
    }
    assert_eq!(rig.left.get(), 0);
}

/// In the field of the first form there is nothing to go back to: Back leaves the app at once, not
/// first the field, and what was typed is there on the return.
fn a_system_back_in_the_first_forms_field_leaves_the_app() {
    use photon::screens::{AddServer, AddStep};
    use unclaimed_rig::*;
    let entry = |rig: &mut Rig| match rig.screen() {
        Screen::AddServer(AddServer {
            address,
            step: AddStep::Entry { .. },
            ..
        }) => address,
        other => panic!("not the address form: {other:?}"),
    };
    let mut rig = Rig::on_the_certificate_dialog().with_a_system_back();
    rig.blur();
    rig.back(false);
    let typed = entry(&mut rig);
    assert!(!typed.is_empty());
    rig.focus_address();
    rig.back(false);
    assert_eq!(rig.left.get(), 1, "the app is left with this press");
    assert_eq!(entry(&mut rig), typed, "the address stays");
}

/// A keyboard's Escape in the first form's field is the field's: the app stays, though it has
/// nothing to go back to. With no field focused it leaves, once however long it is held.
fn a_keyboards_escape_leaves_the_app_from_no_field_and_once() {
    use photon::screens::{AddServer, AddStep};
    use unclaimed_rig::*;
    let mut rig = Rig::on_the_certificate_dialog().with_a_system_back();
    rig.blur();
    rig.back(false);
    rig.focus_address();
    rig.escape();
    assert_eq!(rig.left.get(), 0, "it stays in the field");
    assert!(matches!(
        rig.screen(),
        Screen::AddServer(AddServer {
            step: AddStep::Entry { .. },
            ..
        })
    ));
    rig.blur();
    rig.escape();
    for _ in 0..3 {
        rig.held_escape();
    }
    assert_eq!(rig.left.get(), 1);

    // From a page further in it is one step, and never on out of the app.
    let mut rig = Rig::signed_in().with_a_system_back();
    assert!(rig.model(|model| model.navigate(Route::Library)));
    rig.blur();
    rig.escape();
    rig.held_escape();
    assert_eq!(rig.route(), Route::Home);
    assert_eq!(rig.left.get(), 0);
}

/// In a form's field Back is the form's own: not while a sign-in is in flight, then to the form
/// before, and from the first one out of the app. A keyboard's Escape in a field stays there.
fn a_system_back_in_a_form_field_is_the_forms_own() {
    use quasar_client_core::player::{AuthenticationState, PlayerState};
    use unclaimed_rig::*;
    let signing_in = |rig: &mut Rig| match rig.screen() {
        Screen::SignIn(sign_in) => Some(sign_in.signing_in),
        _ => None,
    };
    let at_the_sign_in = || {
        let mut rig = Rig::on_the_certificate_dialog().with_a_system_back();
        rig.model(|model| {
            model.activate(elements::CERTIFICATE_TRUST).unwrap();
            model.drain();
        });
        rig
    };
    let mut rig = at_the_sign_in();
    rig.focus_email();
    rig.escape();
    assert_eq!(signing_in(&mut rig), Some(false), "Escape is the field's");
    rig.focus_email();
    rig.back(false);
    assert!(matches!(rig.screen(), Screen::AddServer(_)));
    assert_eq!(rig.left.get(), 0);
    rig.back(false);
    assert_eq!(rig.left.get(), 1, "nothing before the first form");

    let mut rig = at_the_sign_in();
    rig.publish(PlayerState {
        authentication: AuthenticationState::SigningIn,
        ..PlayerState::default()
    });
    rig.focus_email();
    rig.back(false);
    assert_eq!(signing_in(&mut rig), Some(true), "it keeps its screen");
    assert!(!rig.focus_is().0, "the field let go of the focus");
    assert_eq!(rig.left.get(), 0);
}

/// Issue #100 review: the Escape fallback must (1) close a visible palette only when
/// `window.focused(cx)` is `None`, so it never preempts an enclosing context's Escape binding when
/// a `ToolkitButton` has focus, and (2) be scoped to the window it came from so Escape in another
/// window does not close this window's palette.
fn palette_escape_fallback_respects_focus_and_window_scope() {
    use palette_rig::*;
    let mut cx = app();
    let (win1, view, canceled) = open_dialog_window(&mut cx);
    let win2 = open_empty_window(&mut cx);

    // 1. Focus the `ToolkitButton` inside `PhotonDialog` while the palette is visible: the
    //    dialog's own `Cancel` runs, and the fallback leaves the palette alone.
    focus_button(&mut cx, win1, &view);
    assert!(press(&mut cx, win1, "escape"), "Cancel consumes Escape");
    assert_eq!(
        canceled.get(),
        1,
        "enclosing PhotonDialog's Cancel must run instead of the unfocused palette fallback"
    );
    assert!(
        palette_open(&mut cx, &view),
        "palette fallback must not close the palette while an element has focus"
    );

    // 2. Blur both windows: Escape in `win2` must not close `win1`'s visible palette.
    blur(&mut cx, win1);
    blur(&mut cx, win2);
    assert!(
        !press(&mut cx, win2, "escape"),
        "Escape in another window must not be consumed by win1's palette fallback"
    );
    assert!(
        palette_open(&mut cx, &view),
        "Escape in win2 must not close win1's palette"
    );

    // Escape in `win1` itself (unfocused) closes `win1`'s palette and consumes the key.
    assert!(
        press(&mut cx, win1, "escape"),
        "unfocused Escape in win1 closes its own palette"
    );
    assert!(!palette_open(&mut cx, &view));
}

/// Issue #121 (1): the fallback keeps no state between keystrokes. An unfocused Escape that
/// something else claims (here a keystroke interceptor that stops it, so GPUI skips action
/// dispatch) neither closes the palette nor leaves the fallback armed for a later, programmatic
/// `PaletteClose` dispatched while a control has focus. A modified Escape is not the fallback's.
fn palette_escape_fallback_keeps_no_stale_state() {
    use palette_rig::*;
    let mut cx = app();
    let (win, view, canceled) = open_dialog_window(&mut cx);

    let swallow = Rc::new(Cell::new(true));
    let swallowing = Rc::clone(&swallow);
    cx.update(|app| {
        app.intercept_keystrokes(move |event, _, cx| {
            if swallowing.get() && event.keystroke.key == "escape" {
                cx.stop_propagation();
            }
        })
        .detach();
    });

    // An unfocused Escape that the interceptor claims: GPUI dispatches no action and runs no
    // observer, so the palette stays open.
    blur(&mut cx, win);
    assert!(
        press(&mut cx, win, "escape"),
        "the interceptor consumes Escape"
    );
    assert!(
        palette_open(&mut cx, &view),
        "an Escape claimed before dispatch must not close the palette"
    );
    swallow.set(false);

    // Later, with a control focused, a programmatic `PaletteClose` from outside the palette finds
    // nothing armed: the palette stays open.
    focus_button(&mut cx, win, &view);
    cx.update_window(win, |_, window, app| {
        window.dispatch_action(Box::new(screens::PaletteClose), app);
    })
    .unwrap();
    cx.run_until_parked();
    draw(&mut cx, win);
    assert!(
        palette_open(&mut cx, &view),
        "a programmatic PaletteClose must not read state left by an earlier, skipped Escape"
    );
    assert_eq!(canceled.get(), 0, "PaletteClose is not the dialog's Cancel");

    // A modified Escape with nothing focused is not the fallback's.
    blur(&mut cx, win);
    assert!(
        !press(&mut cx, win, "shift-escape"),
        "Shift-Escape with nothing focused is not consumed"
    );
    assert!(
        palette_open(&mut cx, &view),
        "Shift-Escape leaves the palette"
    );

    // A plain unfocused Escape, claimed by nothing, still closes it.
    assert!(
        press(&mut cx, win, "escape"),
        "unfocused Escape closes the palette"
    );
    assert!(!palette_open(&mut cx, &view));
}

/// Issue #121 (2): the fallback lives on its view's subscription, not app-wide. Closing a window
/// releases its view (and the fallback with it); a window opened after it gets a working
/// fallback of its own; and with the subscription dropped, nothing else closes the palette.
fn palette_escape_fallback_drops_with_its_view() {
    use palette_rig::*;
    let mut cx = app();

    // Open and close a window: its view goes with it.
    let (old, old_view, _) = open_dialog_window(&mut cx);
    cx.update_window(old, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(
        old_view.upgrade().is_none(),
        "closing the window releases its view and the fallback it keeps"
    );

    // A window opened afterwards: its unfocused Escape closes its palette, once.
    let (win, view, _) = open_dialog_window(&mut cx);
    blur(&mut cx, win);
    assert!(
        press(&mut cx, win, "escape"),
        "unfocused Escape closes the palette"
    );
    assert!(!palette_open(&mut cx, &view));
    assert!(
        !press(&mut cx, win, "escape"),
        "with the palette closed, Escape is not consumed"
    );

    // Drop the view's subscription: no app-wide listener is left to close the palette.
    open_palette(&mut cx, win, &view);
    let strong = view.upgrade().unwrap();
    cx.update(|app| strong.update(app, |view, _| view.palette_escape = None));
    drop(strong);
    blur(&mut cx, win);
    assert!(
        !press(&mut cx, win, "escape"),
        "without the view's subscription, nothing consumes an unfocused Escape"
    );
    assert!(
        palette_open(&mut cx, &view),
        "without the view's subscription, nothing closes the palette"
    );
}

/// Site pin (`library_view::search_field` and `library_view::palette`): typing into
/// `LIBRARY_SEARCH` flows through the real view and `AppModel` to filter the Search page's items,
/// and Escape clears the filter back; typing into `PALETTE_SEARCH` flows through the real view
/// and `AppModel` to filter the palette's results, and Escape closes the palette (via
/// `PhotonPalette`) rather than clearing via `ClearSearch`.
fn search_queries_flow_into_library_and_palette_filters() {
    use photon::model::library::PaletteCommand;
    use photon::model::AppModel;
    use photon::view::{self, ModelView};

    struct LiveView {
        model: AppModel,
        focus: Focus,
    }
    impl ModelView for LiveView {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }
    impl Render for LiveView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome::macos(),
                form: self.model.form(),
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    let model = palette_rig::signed_in_model();
    let mut cx = palette_rig::app();
    let entity: Rc<RefCell<Option<gpui::Entity<LiveView>>>> = Default::default();
    let slot = Rc::clone(&entity);
    let window: AnyWindowHandle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let focus = Focus::new(app);
            let view = app.new(|_| LiveView { model, focus });
            *slot.borrow_mut() = Some(view.clone());
            view
        })
        .unwrap()
        .into();
    let view = entity.borrow().clone().unwrap();

    let press = |cx: &mut HeadlessAppContext, keys: &str| {
        for key in keys.split(' ') {
            palette_rig::press(cx, window, key);
        }
    };
    let focus_id = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(window, |_, window, app| {
            let handle = Button::focus_handle_for(SharedString::from(id), app);
            window.focus(&handle, app);
        })
        .unwrap();
        palette_rig::draw(cx, window);
    };

    // 1. Search page (`LIBRARY_SEARCH`): typing filters items; Escape clears the filter.
    cx.update(|app| {
        view.update(app, |view, cx| {
            assert!(view.model.navigate(Route::Search));
            cx.notify();
        });
    });
    palette_rig::draw(&mut cx, window);
    let all_count = cx.update(|app| {
        view.read(app)
            .model
            .screen()
            .library()
            .expect("search page")
            .items
            .len()
    });
    assert!(all_count > 1, "fixture library should have multiple games");

    focus_id(&mut cx, elements::LIBRARY_SEARCH);
    press(&mut cx, "r a l l y");
    let (query, names): (String, Vec<String>) = cx.update(|app| {
        let screen = view.read(app).model.screen();
        let lib = screen.library().expect("search page");
        (
            lib.query.clone(),
            lib.items.iter().map(|i| i.name.clone()).collect(),
        )
    });
    assert_eq!(query, "rally", "LIBRARY_SEARCH updates query in model");
    assert_eq!(
        names,
        vec!["Rally Forever"],
        "LIBRARY_SEARCH query filters the library items"
    );
    press(&mut cx, "escape");
    let (cleared_query, restored_count) = cx.update(|app| {
        let screen = view.read(app).model.screen();
        let lib = screen.library().expect("search page");
        (lib.query.clone(), lib.items.len())
    });
    assert_eq!(cleared_query, "", "Escape clears LIBRARY_SEARCH");
    assert_eq!(
        restored_count, all_count,
        "clearing LIBRARY_SEARCH restores all library items"
    );
    press(&mut cx, "escape");
    assert_eq!(
        cx.update(|app| view.read(app).model.route()),
        Route::Search,
        "Escape in an empty LIBRARY_SEARCH never leaves the page"
    );

    // 2. Command palette (`PALETTE_SEARCH`): typing filters palette rows; Escape closes palette.
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.model.palette_command(PaletteCommand::Open);
            assert!(view.model.palette_open());
            cx.notify();
        });
    });
    palette_rig::draw(&mut cx, window);
    focus_id(&mut cx, elements::PALETTE_SEARCH);
    press(&mut cx, "r a l l y");
    let (pal_query, pal_labels): (String, Vec<String>) = cx.update(|app| {
        let Screen::Frame(frame) = view.read(app).model.screen() else {
            panic!("expected frame");
        };
        let palette = frame.palette.expect("palette open");
        let labels = palette
            .groups
            .iter()
            .flat_map(|g| g.items.iter().map(|i| i.label.clone()))
            .collect();
        (palette.query, labels)
    });
    assert_eq!(pal_query, "rally", "PALETTE_SEARCH updates query in model");
    assert!(
        pal_labels.iter().any(|l| l == "Rally Forever"),
        "PALETTE_SEARCH includes matching game: {pal_labels:?}"
    );
    assert!(
        !pal_labels.iter().any(|l| l == "Orbital Garden"),
        "PALETTE_SEARCH filters out non-matching games: {pal_labels:?}"
    );
    press(&mut cx, "escape");
    let still_open = cx.update(|app| view.read(app).model.palette_open());
    assert!(
        !still_open,
        "Escape in PALETTE_SEARCH closes the palette rather than clearing via ClearSearch"
    );
}

fn fixture_screen(name: &str) -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("missing fixture {name}"))
        .screen
}

fn a11y_nodes(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
) -> Vec<gpui_ui_kit::AccessibilityNode> {
    cx.update(|app| app.set_global(gpui_ui_kit::AccessibilityTree::new()));
    cx.update_window(window, |_, w, app| {
        w.refresh();
        let _ = w.draw(app);
    })
    .unwrap();
    cx.update(|app| {
        app.global::<gpui_ui_kit::AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .cloned()
            .collect()
    })
}

fn assert_a11y_btn(
    nodes: &[gpui_ui_kit::AccessibilityNode],
    id: &str,
    label: &str,
    selected: bool,
    disabled: bool,
) {
    use gpui_ui_kit::{AriaRole, AriaState};
    let n = nodes
        .iter()
        .find(|n| matches!(&n.element_id, gpui::ElementId::Name(name) if name.as_ref() == id))
        .unwrap_or_else(|| panic!("missing a11y node {id}"));
    assert_eq!((n.props.role, n.label.as_ref()), (AriaRole::Button, label));
    assert_eq!(
        n.props.states.contains(&AriaState::Selected(true)),
        selected
    );
    assert_eq!(n.props.states.contains(&AriaState::Disabled), disabled);
}

/// Site pin (`account_view::section_row` and `account_view::back_row`): element ids, a11y role/name
/// and selected state across Split, compact List (drill), and compact Card (back row), Tab/Shift-Tab
/// order, and Enter / Space / pointer activation (with modified Enter left unhandled).
fn account_section_and_back_rows_pin() {
    use photon::model::account::{AccountLayout, ACCOUNT_BACK};
    fn layout_screen(layout: AccountLayout) -> Screen {
        let mut s = fixture_screen("account-profile");
        if let Screen::Frame(Frame {
            page: Page::Account(acc),
            ..
        }) = &mut s
        {
            acc.layout = layout;
        }
        s
    }
    fn split() -> Screen {
        fixture_screen("account-profile")
    }
    fn list() -> Screen {
        layout_screen(AccountLayout::List)
    }
    fn card() -> Screen {
        layout_screen(AccountLayout::Card)
    }

    // Split: section rows have button role, exact labels, selected only on Profile.
    let mut rig = rig_on(split);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, "account.section.profile", "Profile", true, false);
    assert_a11y_btn(
        &nodes,
        "account.section.streaming",
        "Stream quality",
        false,
        false,
    );
    rig.focus("account.section.profile");
    rig.press("tab");
    assert_eq!(rig.focused().as_deref(), Some("account.section.streaming"));
    rig.press("shift-tab");
    assert_eq!(rig.focused().as_deref(), Some("account.section.profile"));
    rig.focus("account.section.streaming");
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click("account.section.devices");
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [
            "account.section.streaming",
            "account.section.streaming",
            "account.section.devices"
        ]
    );

    // Compact List (drill): no section reports Selected(true); Enter activates.
    let mut rig = rig_on(list);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, "account.section.profile", "Profile", false, false);
    rig.focus("account.section.audio");
    rig.press("enter");
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        ["account.section.audio"]
    );

    // Compact Card: back_row carries ACCOUNT_BACK, "Back to Account", EnterPolicy::PlainOnly.
    let mut rig = rig_on(card);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, ACCOUNT_BACK, "Back to Account", false, false);
    rig.focus(ACCOUNT_BACK);
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click(ACCOUNT_BACK);
    assert_eq!(rig.seen.activated.borrow().as_slice(), [ACCOUNT_BACK; 3]);
    rig.focus(ACCOUNT_BACK);
    rig.press("tab");
    assert_ne!(rig.focused().as_deref(), Some(ACCOUNT_BACK));
}

/// Site pin (`account_view::dialog` picker list rows): a11y role/name/selected/disabled, modal
/// Tab/Shift-Tab cycle wrapping through rows and footer button, and Enter/cmd-Enter/Space/click.
fn account_picker_dialog_rows_pin() {
    use photon::model::account::{Dialog, Opt, CONFIRM_CANCEL};
    fn picker_screen() -> Screen {
        let cancel_btn = match fixture_screen("account-signout-confirm") {
            Screen::Frame(Frame {
                page: Page::Account(acc),
                ..
            }) => acc.dialog.expect("confirm dialog").buttons[0].clone(),
            _ => panic!("expected account-signout-confirm"),
        };
        let opt = |id: &str, label: &str, selected, enabled| Opt {
            id: id.into(),
            label: label.into(),
            selected,
            enabled,
        };
        let mut s = fixture_screen("account-region");
        if let Screen::Frame(Frame {
            page: Page::Account(acc),
            ..
        }) = &mut s
        {
            acc.dialog = Some(Dialog {
                title: "Time zone".into(),
                body: Vec::new(),
                field: None,
                list: vec![
                    opt("account.pick.0", "Europe/London", true, true),
                    opt("account.pick.1", "America/New_York", false, true),
                    opt("account.pick.2", "Unavailable", false, false),
                ],
                buttons: vec![cancel_btn],
                focus: "account.pick.0".into(),
            });
        }
        s
    }

    let mut rig = rig_on(picker_screen);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, "account.pick.0", "Europe/London", true, false);
    assert_a11y_btn(&nodes, "account.pick.1", "America/New_York", false, false);
    assert_a11y_btn(&nodes, "account.pick.2", "Unavailable", false, true);

    rig.focus("account.pick.0");
    for expected in ["account.pick.1", CONFIRM_CANCEL, "account.pick.0"] {
        rig.press("tab");
        assert_eq!(rig.focused().as_deref(), Some(expected));
    }
    rig.press("shift-tab");
    assert_eq!(rig.focused().as_deref(), Some(CONFIRM_CANCEL));

    rig.focus("account.pick.1");
    rig.press("enter cmd-enter space");
    rig.click("account.pick.0");
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [
            "account.pick.1",
            "account.pick.1",
            "account.pick.1",
            "account.pick.0"
        ]
    );
}

/// The beam's line round `id` lies inside the clip it is drawn in, on all four sides. `line` is
/// the beam's thickness (token points): `placed` is the box inside it.
fn assert_whole_ring(id: &str, line: f32, when: &str) {
    let ring = photon::theme::placed(id)
        .unwrap_or_else(|| panic!("{when}: {id} was not drawn"))
        .dilate(photon::theme::len(line));
    let clip = photon::theme::placed_clip(id).expect("placed with its clip");
    // Half a point for the pixel grid.
    let clip = clip.dilate(px(0.5));
    assert!(
        ring.left() >= clip.left()
            && ring.top() >= clip.top()
            && ring.right() <= clip.right()
            && ring.bottom() <= clip.bottom(),
        "{when}: the ring on {id} is cut: ring {ring:?}, clip {clip:?}"
    );
}

/// An unscrolled list of `first` to `last` is clipped `design::ring_line_reach` past its content
/// on each of its four sides. The ring alone does not show this at the right, where it ends short
/// of the content, nor at the bottom, where a scroll puts the last row flush with the clip.
fn assert_ring_room(first: &str, last: &str, line: f32, when: &str) {
    use photon::theme::{len, placed, placed_clip, tokens};
    let first_at = placed(first).unwrap_or_else(|| panic!("{when}: {first} was not drawn"));
    let last_at = placed(last).unwrap_or_else(|| panic!("{when}: {last} was not drawn"));
    let clip = placed_clip(first).expect("placed with its clip");
    // A row's body is `BEAM_OFFSET` inside its placed box. The ring's whole box is as wide as the
    // content (a full width, set to the left by its own margin).
    let offset = len(tokens::BEAM_OFFSET);
    let (left, top) = (first_at.left() + offset, first_at.top() + offset);
    let right = left + first_at.size.width + len(line) * 2.0;
    let bottom = last_at.bottom() - offset;
    let reach = len(photon::design::ring_line_reach());
    for (side, room) in [
        ("left", left - clip.left()),
        ("top", top - clip.top()),
        ("right", clip.right() - right),
        ("bottom", clip.bottom() - bottom),
    ] {
        // A point for the pixel grid.
        assert!(
            (room - reach).abs() <= px(1.0),
            "{when}: the list's clip leaves {room:?} at the {side}, not {reach:?}"
        );
    }
}

/// #223: a scrolling list draws the whole ring on its rows (the first, the last, and one a key
/// scrolled to): an Account picker's options, short and longer than the dialog, with either
/// contrast and on the TV layout, and the section list where it scrolls on its own.
fn scrolling_lists_draw_the_whole_ring() {
    use photon::model::account::{AccountLayout, Opt};
    use photon::theme::{tokens, Layout};
    const LONG: usize = 24;
    fn short() -> Screen {
        fixture_screen("account-picker")
    }
    fn long() -> Screen {
        let mut screen = short();
        let Screen::Frame(Frame {
            page: Page::Account(account),
            ..
        }) = &mut screen
        else {
            panic!("an Account page")
        };
        account.dialog.as_mut().expect("a picker").list = (0..LONG)
            .map(|index| Opt {
                id: format!("account.pick.{index}"),
                label: format!("Option {index}"),
                selected: index == 0,
                enabled: true,
            })
            .collect();
        screen
    }
    fn sections(layout: AccountLayout) -> Screen {
        let mut screen = fixture_screen("account-profile");
        if let Screen::Frame(Frame {
            page: Page::Account(account),
            ..
        }) = &mut screen
        {
            account.layout = layout;
        }
        screen
    }
    fn list() -> Screen {
        sections(AccountLayout::List)
    }
    fn beside() -> Screen {
        sections(AccountLayout::Beside {
            fold_left: 540.0,
            fold_right: 580.0,
        })
    }
    // The ring moves onto `id`, as a key's move does; a scroll it asks for is the next frame's.
    fn ring_on(rig: &mut Rig, id: &str, contrast: bool) {
        rig.cx
            .update_window(rig.window, |root, _, app| {
                root.downcast::<View>().unwrap().update(app, |view, cx| {
                    view.ui.ring = screens::Ring {
                        contrast,
                        ..screens::Ring::on(id.to_owned())
                    };
                    cx.notify();
                });
            })
            .unwrap();
        for _ in 0..3 {
            rig.draw();
        }
    }

    for (tv, layout) in [
        (false, Layout::DESKTOP),
        (true, Layout::of(photon::device::Form::Tv, 1120.0, 700.0)),
    ] {
        photon::theme::set_layout(layout);
        for (contrast, line) in [(false, tokens::BEAM_W), (true, tokens::BEAM_W_CONTRAST)] {
            let when = format!("tv {tv}, contrast {contrast}");
            let mut rig = rig_on(short);
            for id in ["account.pick.0", "account.pick.6"] {
                ring_on(&mut rig, id, contrast);
                assert_whole_ring(id, line, &when);
                assert_ring_room("account.pick.0", "account.pick.6", line, &when);
            }
            let mut rig = rig_on(long);
            // Down to the end, a row in the middle on the way back up, then the top.
            for index in [0, 12, LONG - 1, 9, 0] {
                let id = format!("account.pick.{index}");
                ring_on(&mut rig, &id, contrast);
                assert_whole_ring(&id, line, &when);
            }
        }
    }
    photon::theme::set_layout(Layout::DESKTOP);
    for (contrast, line) in [(false, tokens::BEAM_W), (true, tokens::BEAM_W_CONTRAST)] {
        for (name, screen) in [("list", list as fn() -> Screen), ("beside", beside)] {
            let mut rig = rig_on(screen);
            for id in ["account.section.profile", "account.section.sessions"] {
                ring_on(&mut rig, id, contrast);
                assert_whole_ring(id, line, name);
            }
        }
    }
}

/// Site pin (`hud_view::info_row`): the Microphone info row is non-interactive, while its
/// below-row `HUD_MIC_SETTINGS` button keeps its a11y role/name and activates on Enter and click.
fn hud_info_row_pin() {
    fn hud_mic_denied() -> Screen {
        fixture_screen("hud-mic-denied")
    }
    let mut rig = rig_on(hud_mic_denied);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert!(!nodes.iter().any(|n| n.label.as_ref() == "Microphone"));
    assert_a11y_btn(
        &nodes,
        elements::HUD_MIC_SETTINGS,
        photon::model::audio::OPEN_SETTINGS,
        false,
        false,
    );
    rig.focus(elements::HUD_MIC_SETTINGS);
    rig.press("enter");
    rig.click(elements::HUD_MIC_SETTINGS);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::HUD_MIC_SETTINGS; 2]
    );

    fn hud_sound_taken() -> Screen {
        fixture_screen("hud-sound-taken")
    }
    let mut rig = rig_on(hud_sound_taken);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::HUD_SOUND_HERE,
        photon::model::audio::SOUND_HERE,
        false,
        false,
    );
    rig.focus(elements::HUD_SOUND_HERE);
    rig.press("enter");
    rig.click(elements::HUD_SOUND_HERE);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::HUD_SOUND_HERE; 2]
    );
}

/// The sound's button comes first in Controller & input as it is drawn, and the arrows, which a
/// controller's d-pad shares, go the same way.
fn hud_sound_comes_first() {
    let mut rig = rig_on(|| fixture_screen("hud-sound-taken"));
    let (button, switch) = sound_and_switch();
    assert!(button.right() <= switch.left(), "{button:?} {switch:?}");
    down_and_up_from_the_sound(&mut rig);
}

/// [`hud_sound_comes_first`] on a phone held upright, with the shelf as deep as it may be there: the
/// button is whole above its lower edge and the fade there, without a scroll (#537).
fn hud_sound_is_in_sight_on_an_upright_phone() {
    fn upright() -> Screen {
        let mut screen = fixture_screen("hud-sound-taken-w411");
        // Deeper than its share: the shelf is cut there, as on the phone.
        photon::fixtures::fit_shelf(&mut screen, 1_000.0);
        screen
    }
    let window = size(px(411.0), px(700.0));
    let mut rig = rig_in(upright, photon::device::Form::Phone, window);
    let (button, switch) = sound_and_switch();
    assert!(button.bottom() <= switch.top(), "{button:?} {switch:?}");
    let shelf = photon::theme::placed_clip(elements::HUD_SOUND_HERE).expect("the shelf's edges");
    let in_sight = shelf.bottom() - px(photon::theme::hud::SHELF_FADE);
    assert!(
        switch.bottom() > shelf.bottom(),
        "the shelf is cut: {switch:?} in {shelf:?}"
    );
    assert!(
        button.top() >= shelf.top() && button.bottom() <= in_sight,
        "{button:?} in {shelf:?}"
    );
    down_and_up_from_the_sound(&mut rig);
}

/// Where the sound's button and the A/B switch were drawn last.
fn sound_and_switch() -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
    let placed = |id| photon::theme::placed(id).expect("it is drawn");
    (
        placed(elements::HUD_SOUND_HERE),
        placed(elements::HUD_INPUT_SWAP_AB),
    )
}

fn down_and_up_from_the_sound(rig: &mut Rig) {
    rig.focus(elements::HUD_SOUND_HERE);
    rig.press("down");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::HUD_INPUT_SWAP_AB),
        "down"
    );
    rig.press("up");
    assert_eq!(
        rig.focused().as_deref(),
        Some(elements::HUD_SOUND_HERE),
        "up"
    );
}

/// Site pin (`library_view::palette` result rows): a11y role/name/selected, arrow navigation moves
/// selection, Enter runs the selected row, click and Space activate exact item ids, and the beam
/// ring follows `ring.visible && focused == PALETTE_SEARCH`.
fn palette_result_rows_pin() {
    use photon::model::library::PaletteCommand;
    use photon::model::AppModel;
    use photon::view::{self, ModelView};
    struct LiveView {
        model: AppModel,
        focus: Focus,
        ring: screens::Ring,
    }
    impl ModelView for LiveView {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }
    impl Render for LiveView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome::macos(),
                form: self.model.form(),
                ring: self.ring.clone(),
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    let mut model = palette_rig::signed_in_model();
    model.palette_command(PaletteCommand::Open);
    model.palette_query_changed("ra");
    let mut cx = palette_rig::app();
    let slot: Rc<RefCell<Option<gpui::Entity<LiveView>>>> = Default::default();
    let s = Rc::clone(&slot);
    let window: AnyWindowHandle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let focus = Focus::new(app);
            let ring = screens::Ring {
                focused: Some(SharedString::from(elements::PALETTE_SEARCH)),
                visible: true,
                ..screens::Ring::none()
            };
            let v = app.new(|_| LiveView { model, focus, ring });
            *s.borrow_mut() = Some(v.clone());
            v
        })
        .unwrap()
        .into();
    let view = slot.borrow().clone().unwrap();
    let focus_id = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(window, |_, w, app| {
            w.focus(&Button::focus_handle_for(SharedString::from(id), app), app);
        })
        .unwrap();
        palette_rig::draw(cx, window);
    };
    let state = |cx: &mut HeadlessAppContext| {
        cx.update(|app| {
            (
                view.read(app).model.palette_open(),
                view.read(app).model.route(),
            )
        })
    };

    // 1. Initial a11y + beam ring on palette.item.0 while PALETTE_SEARCH is focused.
    let _ = photon::theme::take_rings();
    let nodes = a11y_nodes(&mut cx, window);
    let rings = photon::theme::take_rings();
    assert!(rings.contains("palette.item.0") && !rings.contains("palette.item.1"));
    assert_a11y_btn(&nodes, "palette.item.0", "Rally Forever", true, false);
    assert_a11y_btn(&nodes, "palette.item.1", "Go to Library", false, false);

    // 2. Down moves selection & ring to palette.item.1; Enter runs it.
    focus_id(&mut cx, elements::PALETTE_SEARCH);
    palette_rig::press(&mut cx, window, "down");
    let _ = photon::theme::take_rings();
    let nodes = a11y_nodes(&mut cx, window);
    let rings = photon::theme::take_rings();
    assert_a11y_btn(&nodes, "palette.item.0", "Rally Forever", false, false);
    assert_a11y_btn(&nodes, "palette.item.1", "Go to Library", true, false);
    assert!(rings.contains("palette.item.1") && !rings.contains("palette.item.0"));
    palette_rig::press(&mut cx, window, "enter");
    assert_eq!(state(&mut cx), (false, Route::Library));

    // 3. Re-open with "ra"; pointer click on palette.item.0 opens Rally Forever.
    cx.update(|app| {
        view.update(app, |v, cx| {
            v.model.palette_command(PaletteCommand::Open);
            v.model.palette_query_changed("ra");
            cx.notify();
        });
    });
    cx.update_window(window, |_, w, app| {
        let _ = w.draw(app);
    })
    .unwrap();
    // 1.5 px inside the row's left edge: the margin and the ring band are part of the press
    // target, as they always were (#201 review), not only the body's centre.
    let bounds = photon::theme::placed("palette.item.0").expect("placed");
    let at = gpui::point(bounds.origin.x + gpui::px(1.5), bounds.center().y);
    let modifiers = gpui::Modifiers::default();
    for event in [
        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position: at,
            pressed_button: None,
            modifiers,
        }),
        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
        }),
    ] {
        cx.update_window(window, |_, w, app| {
            w.dispatch_event(event, app);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, app| {
            let _ = w.draw(app);
        })
        .unwrap();
    }
    let (open, route) = state(&mut cx);
    assert!(!open && matches!(route, Route::Game(_)));

    // 4. Re-open with ring.visible = false: no beam ring, Space on focused palette.item.1 runs it.
    cx.update(|app| {
        view.update(app, |v, cx| {
            v.ring.visible = false;
            v.model.palette_command(PaletteCommand::Open);
            v.model.palette_query_changed("ra");
            cx.notify();
        });
    });
    let _ = photon::theme::take_rings();
    palette_rig::draw(&mut cx, window);
    assert!(!photon::theme::take_rings().contains("palette.item.0"));
    focus_id(&mut cx, "palette.item.1");
    palette_rig::press(&mut cx, window, "space");
    assert_eq!(state(&mut cx), (false, Route::Library));
}

/// Site pin (`game_view::pill`): element ids (`GAME_FAVOURITE`, `GAME_SETTINGS_CHANGE`), a11y
/// role/name/disabled, `EnterPolicy::PlainOnly`, Space, centre and near-edge clicks, and disabled
/// state suppression.
fn game_pill_buttons_pin() {
    fn game_loaded() -> Screen {
        fixture_screen("game-loaded")
    }
    fn game_pills_disabled() -> Screen {
        let mut s = fixture_screen("game-loaded");
        if let Screen::Frame(Frame {
            page: Page::Game(game),
            ..
        }) = &mut s
        {
            game.options_open = true;
        }
        s
    }

    let mut rig = rig_on(game_loaded);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::GAME_FAVOURITE,
        "Remove Rally Forever from favourites",
        false,
        false,
    );
    assert_a11y_btn(
        &nodes,
        elements::GAME_SETTINGS_CHANGE,
        "Change stream settings",
        false,
        false,
    );

    for id in [elements::GAME_FAVOURITE, elements::GAME_SETTINGS_CHANGE] {
        rig.seen.activated.borrow_mut().clear();
        rig.focus(id);
        rig.press("cmd-enter");
        assert!(
            rig.seen.activated.borrow().is_empty(),
            "{id} uses EnterPolicy::PlainOnly"
        );
        rig.press("enter space");
        rig.click(id);
        rig.click_body_edges(id);
        assert_eq!(
            rig.seen.activated.borrow().as_slice(),
            [id; 7],
            "{id} activates on Enter, Space, centre click and all four near-edge clicks"
        );
    }

    let mut rig = rig_on(game_pills_disabled);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::GAME_FAVOURITE,
        "Remove Rally Forever from favourites",
        false,
        true,
    );
    assert_a11y_btn(
        &nodes,
        elements::GAME_SETTINGS_CHANGE,
        "Change stream settings",
        false,
        true,
    );
    rig.click(elements::GAME_FAVOURITE);
    rig.click(elements::GAME_SETTINGS_CHANGE);
    assert!(rig.seen.activated.borrow().is_empty());
}

/// Site pin (`play_view::play` and `play_view::play_body` via `game_view::play_now`): element ids
/// (`HOME_HERO_LAUNCH`, `GAME_LAUNCH`, `GAME_OPTIONS_LAUNCH`), a11y role/name/disabled, press
/// policies (`PlainOnly` on page vs `Any` in modal options panel), Space, centre and near-edge
/// clicks, and Busy/Off disabled states.
fn play_buttons_pin() {
    fn home_loaded() -> Screen {
        fixture_screen("home-loaded")
    }
    fn game_loaded() -> Screen {
        fixture_screen("game-loaded")
    }
    fn game_play_busy() -> Screen {
        let mut s = fixture_screen("game-loaded");
        if let Screen::Frame(Frame {
            page: Page::Game(game),
            ..
        }) = &mut s
        {
            game.play_enabled = false;
            game.play_busy = true;
            game.play_label = "Starting…".into();
        }
        s
    }
    fn game_play_off() -> Screen {
        let mut s = fixture_screen("game-loaded");
        if let Screen::Frame(Frame {
            page: Page::Game(game),
            ..
        }) = &mut s
        {
            game.play_enabled = false;
            game.play_busy = false;
        }
        s
    }
    fn options_default() -> Screen {
        fixture_screen("options-default")
    }

    // Home hero Play (`HOME_HERO_LAUNCH`).
    let mut rig = rig_on(home_loaded);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::HOME_HERO_LAUNCH,
        "Play Rally Forever",
        false,
        false,
    );
    rig.focus(elements::HOME_HERO_LAUNCH);
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click(elements::HOME_HERO_LAUNCH);
    rig.click_body_edges(elements::HOME_HERO_LAUNCH);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::HOME_HERO_LAUNCH; 7]
    );

    // Game hero Play (`GAME_LAUNCH`).
    let mut rig = rig_on(game_loaded);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::GAME_LAUNCH,
        "Play Rally Forever",
        false,
        false,
    );
    rig.focus(elements::GAME_LAUNCH);
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click(elements::GAME_LAUNCH);
    rig.click_body_edges(elements::GAME_LAUNCH);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::GAME_LAUNCH; 7]
    );

    // Busy and Off states are disabled and do not activate.
    for (make, label) in [
        (game_play_busy as fn() -> Screen, "Starting… Rally Forever"),
        (game_play_off as fn() -> Screen, "Play Rally Forever"),
    ] {
        let mut rig = rig_on(make);
        let nodes = a11y_nodes(&mut rig.cx, rig.window);
        assert_a11y_btn(&nodes, elements::GAME_LAUNCH, label, false, true);
        rig.click(elements::GAME_LAUNCH);
        assert!(rig.seen.activated.borrow().is_empty());
    }

    // Launch options modal Play now (`GAME_OPTIONS_LAUNCH`): modal `EnterPolicy::Any`.
    let mut rig = rig_on(options_default);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(
        &nodes,
        elements::GAME_OPTIONS_LAUNCH,
        "Play now",
        false,
        false,
    );
    rig.focus(elements::GAME_OPTIONS_LAUNCH);
    rig.press("enter cmd-enter space");
    rig.click(elements::GAME_OPTIONS_LAUNCH);
    rig.click_body_edges(elements::GAME_OPTIONS_LAUNCH);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::GAME_OPTIONS_LAUNCH; 8]
    );
}

/// Site pin (`play_view::primary_compact`): element id (`TOAST_ACTION`), a11y role/name,
/// `EnterPolicy::PlainOnly`, Space, centre click and near-edge clicks on the compact toast button.
fn toast_primary_compact_pin() {
    fn frame_toast() -> Screen {
        fixture_screen("frame-toast")
    }
    let mut rig = rig_on(frame_toast);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, elements::TOAST_ACTION, "Try again", false, false);

    rig.focus(elements::TOAST_ACTION);
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click(elements::TOAST_ACTION);
    rig.click_body_edges(elements::TOAST_ACTION);
    assert_eq!(
        rig.seen.activated.borrow().as_slice(),
        [elements::TOAST_ACTION; 7]
    );
}

/// Site pin (`account_view` `Block::Picker`): element id, a11y role/name/disabled,
/// `EnterPolicy::PlainOnly`, Space, centre and near-edge clicks, and disabled suppression.
fn account_picker_button_pin() {
    const TZ: &str = "account.described.region_input.region.timezone";
    fn region() -> Screen {
        fixture_screen("account-region")
    }
    fn region_disabled() -> Screen {
        let mut s = fixture_screen("account-region");
        if let Screen::Frame(Frame {
            page: Page::Account(acc),
            ..
        }) = &mut s
        {
            for block in &mut acc.card.blocks {
                if let photon::model::account::Block::Picker { id, enabled, .. } = block {
                    if id == TZ {
                        *enabled = false;
                    }
                }
            }
        }
        s
    }

    let mut rig = rig_on(region);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    let expected_label = "Timezone: London (Europe/London)";
    assert_a11y_btn(&nodes, TZ, expected_label, false, false);

    rig.focus(TZ);
    rig.press("cmd-enter");
    assert!(rig.seen.activated.borrow().is_empty());
    rig.press("enter space");
    rig.click(TZ);
    rig.click_body_edges(TZ);
    assert_eq!(rig.seen.activated.borrow().as_slice(), [TZ; 7]);

    let mut rig = rig_on(region_disabled);
    let nodes = a11y_nodes(&mut rig.cx, rig.window);
    assert_a11y_btn(&nodes, TZ, expected_label, false, true);
    rig.click(TZ);
    assert!(rig.seen.activated.borrow().is_empty());
}

/// A view as the hosts have it whose focus follows touch, and what the cases ask of its window.
mod touched {
    use super::palette_rig::{blur, draw};
    use super::*;
    use photon::model::AppModel;
    use photon::view::{self, ModelView};

    pub struct Touched {
        pub model: AppModel,
        pub focus: Focus,
        _keys: gpui::Subscription,
    }
    impl ModelView for Touched {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }
    impl Render for Touched {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            // As the touch hosts do.
            if let Some(target) = self
                .model
                .take_focus()
                .filter(|target| view::touch_takes_focus(target, window))
            {
                let handle = view::focus_handle(&self.focus, target, cx);
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome {
                    tap_blurs: true,
                    ..screens::Chrome::macos()
                },
                form: self.model.form(),
                ring: screens::Ring::none(),
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }
    pub fn open(
        cx: &mut HeadlessAppContext,
        model: AppModel,
    ) -> (AnyWindowHandle, gpui::WeakEntity<Touched>) {
        let slot: Rc<RefCell<Option<gpui::WeakEntity<Touched>>>> = Default::default();
        let kept = Rc::clone(&slot);
        let window: AnyWindowHandle = cx
            .open_window(size(px(1120.0), px(700.0)), move |window, app: &mut App| {
                let focus = Focus::new(app);
                let view = app.new(|cx| Touched {
                    _keys: view::install_keys_without_focus(window, cx),
                    model,
                    focus,
                });
                *kept.borrow_mut() = Some(view.downgrade());
                view
            })
            .unwrap()
            .into();
        draw(cx, window);
        blur(cx, window);
        let view = slot.borrow().clone().unwrap();
        (window, view)
    }

    pub fn focused(cx: &mut HeadlessAppContext, window: AnyWindowHandle, id: &str) -> bool {
        let id = SharedString::from(id.to_owned());
        cx.update_window(window, |_, window, app| {
            Button::focus_handle_for(id, app).is_focused(window)
        })
        .unwrap()
    }

    pub fn nothing(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> bool {
        cx.update_window(window, |_, window, app| window.focused(app).is_none())
            .unwrap()
    }
}

/// A hardware keyboard on a phone or a tablet, where nothing has the focus until something is touched
/// (#367): Tab shows the lit navigation item, an arrow and a shortcut go on from it, and every key the frame
/// does not bind does nothing. What lies over the page keeps its keys, the palette a key opened has them
/// at once, and a form's Tab finds its first control.
fn keys_with_nothing_focused_start_at_the_lit_navigation_item() {
    use palette_rig::{app, blur, draw, platform, press, signed_in_model, SERVER};
    use photon::model::fixture::FixtureRuntimes;
    use photon::model::library::PaletteCommand;
    use photon::model::AppModel;
    use touched::{focused, nothing, open};

    let mut cx = app();
    // The first input there is.
    let (window, _view) = open(&mut cx, signed_in_model());
    press(&mut cx, window, "cmd-k");
    assert!(focused(&mut cx, window, elements::PALETTE_SEARCH));

    let (window, view) = open(&mut cx, signed_in_model());
    let home = elements::nav_item(photon::model::nav::Destination::Home);
    for key in [
        "enter",
        "space",
        "f",
        "escape",
        "cmd-space",
        "ctrl-space",
        "ctrl-tab",
        "alt-tab",
        "cmd-j",
        "cmd-c",
        "alt-up",
    ] {
        assert!(!press(&mut cx, window, key), "{key} is not used");
        assert!(nothing(&mut cx, window), "{key} does nothing");
    }
    // Bound with no context, so they need no focus.
    for key in ["cmd-q", "ctrl-cmd-c", "ctrl-cmd-f"] {
        press(&mut cx, window, key);
        assert!(nothing(&mut cx, window), "{key} moves no focus");
    }
    // Space as the mobile platforms name it.
    cx.update_window(window, |_, window, app| {
        let mut space = Keystroke::parse("cmd-space").unwrap();
        space.key = " ".into();
        assert!(!window.dispatch_keystroke(space, app));
        assert!(window.focused(app).is_none());
    })
    .unwrap();
    assert!(press(&mut cx, window, "tab"), "the key is used");
    assert!(focused(&mut cx, window, home), "Tab: the lit item");
    press(&mut cx, window, "tab");
    assert!(!focused(&mut cx, window, home), "and on from there");

    let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
        cx.update(|app| {
            view.update(app, |view, cx| {
                act(&mut view.model);
                cx.notify();
            })
            .unwrap();
        });
        draw(cx, window);
    };
    blur(&mut cx, window);
    press(&mut cx, window, "right");
    let library = elements::nav_item(photon::model::nav::Destination::Library);
    assert!(
        focused(&mut cx, window, library),
        "an arrow goes on from it"
    );

    // A shortcut, Apple's and Android's: the palette opens, what is typed next is its field's, and Return
    // its row's.
    cx.update(|app| {
        app.bind_keys(screens::key_bindings(photon::platform::keys::Os::Linux));
    });
    for chord in ["cmd-k", "ctrl-k"] {
        model(&mut cx, &|model| {
            model.navigate(Route::Home);
        });
        blur(&mut cx, window);
        press(&mut cx, window, chord);
        assert!(focused(&mut cx, window, elements::PALETTE_SEARCH));
        for key in ["r", "a", "l", "l", "y"] {
            press(&mut cx, window, key);
        }
        model(&mut cx, &|model| {
            let Screen::Frame(frame) = model.screen() else {
                panic!("the frame")
            };
            let palette = frame.palette.expect("a shortcut opens it");
            assert_eq!(palette.query, "rally", "{chord}");
        });
        press(&mut cx, window, "enter");
        model(&mut cx, &|model| {
            assert!(!model.palette_open());
            assert!(matches!(model.route(), Route::Game(_)), "{chord}: the row");
        });
    }
    model(&mut cx, &|model| {
        model.navigate(Route::Home);
    });
    blur(&mut cx, window);
    for key in ["cmd-space", "ctrl-space", "ctrl-tab", "alt-tab"] {
        assert!(!press(&mut cx, window, key), "{key} is not used");
        assert!(nothing(&mut cx, window), "{key} does nothing");
    }
    press(&mut cx, window, "ctrl-k");
    // A tap in it takes that focus, and Tab stays out of the page behind it.
    blur(&mut cx, window);
    press(&mut cx, window, "tab");
    assert!(nothing(&mut cx, window), "nothing behind the palette");
    model(&mut cx, &|model| {
        model.palette_command(PaletteCommand::Close)
    });

    // Opened by a tap, its field has no focus: the software keyboard would come unasked.
    blur(&mut cx, window);
    let search = photon::theme::placed(elements::FRAME_SEARCH)
        .expect("the strip's search")
        .center();
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    for event in [
        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
            button,
            position: search,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
            button,
            position: search,
            modifiers,
            click_count: 1,
        }),
    ] {
        cx.update_window(window, |_, window, app| window.dispatch_event(event, app))
            .unwrap();
        draw(&mut cx, window);
    }
    model(&mut cx, &|model| assert!(model.palette_open(), "a tap"));
    assert!(!focused(&mut cx, window, elements::PALETTE_SEARCH));
    model(&mut cx, &|model| {
        model.palette_command(PaletteCommand::Close)
    });

    // The account menu has keys of its own.
    model(&mut cx, &|model| {
        model.activate(elements::FRAME_ACCOUNT).unwrap()
    });
    blur(&mut cx, window);
    press(&mut cx, window, "tab");
    assert!(nothing(&mut cx, window), "nothing behind the menu");
    model(&mut cx, &|model| assert!(model.close_account_menu()));

    // A tile that opened its game's page has gone with the page before, and is focused still.
    model(&mut cx, &|model| assert!(model.navigate(Route::Library)));
    let first = "photon-test.gone";
    cx.update_window(window, |_, window, app| {
        let handle = Button::focus_handle_for(first, app);
        window.focus(&handle, app);
    })
    .unwrap();
    draw(&mut cx, window);
    press(&mut cx, window, "tab");
    assert!(focused(&mut cx, window, library), "not from what is gone");

    let mut form = AppModel::new(
        platform(Rc::new(FixtureRuntimes)),
        Err(quasar_client_core::storage::StoreError(
            "no storage in this test".into(),
        )),
    );
    form.address_changed(SERVER);
    let (window, view) = open(&mut cx, form);
    press(&mut cx, window, "down");
    assert!(nothing(&mut cx, window), "a form has no arrows");
    // A controller's on-screen keyboard is modal.
    let mut form = |act: &dyn Fn(&mut AppModel)| {
        cx.update(|app| {
            view.update(app, |view, cx| {
                act(&mut view.model);
                cx.notify();
            })
            .unwrap();
        });
        draw(&mut cx, window);
    };
    form(&|model| model.pad_activate(elements::ADD_SERVER_ADDRESS).unwrap());
    form(&|model| assert!(model.keyboard_open()));
    blur(&mut cx, window);
    press(&mut cx, window, "tab");
    assert!(nothing(&mut cx, window), "nothing behind the keyboard");
    cx.update(|app| {
        view.update(app, |view, cx| {
            view.model
                .keyboard_input(photon::model::keyboard::Input::Close);
            assert!(!view.model.keyboard_open());
            cx.notify();
        })
        .unwrap();
    });
    draw(&mut cx, window);
    blur(&mut cx, window);
    press(&mut cx, window, "tab");
    let address = cx
        .update_window(window, |_, window, app| {
            view.upgrade()
                .unwrap()
                .read(app)
                .focus
                .address
                .is_focused(window)
        })
        .unwrap();
    assert!(address, "a form's first control");
    blur(&mut cx, window);
    press(&mut cx, window, "shift-tab");
    assert!(!nothing(&mut cx, window), "and its last");
}

/// The same in a session, once its menu is open: the keys are not the game's then, and a chord, an arrow
/// and Tab start at the first control there is. At rest no control takes a key.
fn keys_with_nothing_focused_in_a_session_start_at_its_first_control() {
    use palette_rig::{app, blur, draw, press, signed_in_tablet};
    use photon::model::hud::HudTab;
    use photon::model::AppModel;
    use photon::platform::keys::{keystroke, Chord, Os};
    use quasar_client_core::player::PlaybackPhase;
    use touched::{focused, nothing, open};

    let host = Rc::new(playing::Host::default());
    let mut cx = app();
    let model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
    let (window, view) = open(&mut cx, model);
    let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
        cx.update(|app| {
            view.update(app, |view, cx| {
                act(&mut view.model);
                cx.notify();
            })
            .unwrap();
        });
        draw(cx, window);
    };
    host.session.set(Some((PlaybackPhase::Playing, 0)));
    model(&mut cx, &|model| {
        model.tick();
        assert!(matches!(model.screen(), Screen::Session(_)));
    });
    // At rest no control takes a key: what the host does not hand to the game does nothing.
    let nobodys = |cx: &mut HeadlessAppContext| {
        blur(cx, window);
        for key in [
            "tab", "right", "up", "enter", "space", "w", "escape", "cmd-1", "cmd-k",
        ] {
            assert!(!press(cx, window, key), "{key} is not used");
            assert!(nothing(cx, window), "{key} does nothing");
        }
    };
    nobodys(&mut cx);

    model(&mut cx, &|model| model.hud_summon().unwrap());
    let games = elements::hud_tab(HudTab::Games);
    let open_menu = |model: &mut AppModel| match model.screen() {
        Screen::Session(session) => session.hud.is_some_and(|hud| hud.level.name() == "bar"),
        _ => panic!("the session"),
    };
    model(&mut cx, &|model| assert!(open_menu(model)));

    blur(&mut cx, window);
    for key in ["escape", "enter", "f", "cmd-j"] {
        assert!(!press(&mut cx, window, key), "{key} is not used");
        assert!(nothing(&mut cx, window), "{key} does nothing");
    }
    assert!(press(&mut cx, window, "tab"));
    assert!(focused(&mut cx, window, &games), "Tab: the first control");
    blur(&mut cx, window);
    press(&mut cx, window, "right");
    assert!(!nothing(&mut cx, window), "an arrow goes on from it");
    assert!(
        !focused(&mut cx, window, &games),
        "an arrow goes on from it"
    );
    blur(&mut cx, window);
    let summon = keystroke(Chord::HudSummon, Os::MacOs).unwrap();
    assert!(press(&mut cx, window, &summon));
    model(&mut cx, &|model| assert!(!open_menu(model), "the chord"));

    // The chord at rest opens the menu, and Tab goes on in it.
    blur(&mut cx, window);
    assert!(press(&mut cx, window, &summon));
    model(&mut cx, &|model| assert!(open_menu(model), "the chord"));
    assert!(focused(&mut cx, window, &games), "the menu has the keys");
    press(&mut cx, window, "tab");
    assert!(!nothing(&mut cx, window) && !focused(&mut cx, window, &games));
    // Closed from End session, that has them no longer: Return would end the session.
    cx.update_window(window, |_, window, app| {
        let end = Button::focus_handle_for(elements::HUD_EXIT, app);
        window.focus(&end, app);
    })
    .unwrap();
    draw(&mut cx, window);
    press(&mut cx, window, "escape");
    model(&mut cx, &|model| assert!(!open_menu(model), "Escape"));
    assert!(focused(&mut cx, window, elements::SESSION_VIDEO));
    for key in ["enter", "space", "tab", "right"] {
        press(&mut cx, window, key);
        assert!(focused(&mut cx, window, elements::SESSION_VIDEO), "{key}");
    }
    // An iPad's Escape opens it, also with nothing focused.
    cx.update(|app| app.bind_keys(screens::key_bindings(Os::IOs)));
    blur(&mut cx, window);
    assert!(press(&mut cx, window, "escape"));
    model(&mut cx, &|model| assert!(open_menu(model), "Escape"));
    assert!(focused(&mut cx, window, &games));
}

/// Whatever closes a session's menu, no control of it gets the next key: Return on End session would end
/// the session that plays on, or the next one.
fn a_closed_menus_controls_get_no_key() {
    use palette_rig::{app, draw, press, signed_in_tablet};
    use photon::model::ui_input::UiInput;
    use photon::model::AppModel;
    use photon::platform::keys::{keystroke, Chord, Os};
    use quasar_client_core::player::PlaybackPhase::Playing;
    use touched::{focused, open};

    let summon = keystroke(Chord::HudSummon, Os::MacOs).unwrap();
    for way in [
        "the chord",
        "Escape",
        "its button",
        "the menu item",
        "B",
        "a swap",
        "the end",
    ] {
        let host = Rc::new(playing::Host::default());
        let mut cx = app();
        let model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
        let (window, view) = open(&mut cx, model);
        let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
            cx.update(|app| {
                view.update(app, |view, cx| {
                    act(&mut view.model);
                    cx.notify();
                })
                .unwrap();
            });
            draw(cx, window);
            draw(cx, window);
        };
        let open_menu = |model: &AppModel| match model.screen() {
            Screen::Session(session) => session.hud.is_some_and(|hud| hud.level.name() == "bar"),
            _ => false,
        };
        let no_key = |cx: &mut HeadlessAppContext| {
            for key in ["enter", "space"] {
                press(cx, window, key);
                assert_eq!(host.ends.get(), 0, "{way}: {key} ends the session");
            }
            model(cx, &|model| {
                // On Home, after the end, A is Home's.
                if matches!(model.screen(), Screen::Session(_)) {
                    model.ui_input(UiInput::Activate);
                    assert!(!model.has_ui_commands(), "{way}: A");
                }
                assert!(!open_menu(model), "{way}: closed");
            });
        };

        host.session.set(Some((Playing, 0)));
        model(&mut cx, &|model| {
            model.tick();
            model.hud_summon().unwrap();
            assert!(open_menu(model), "{way}");
        });
        cx.update_window(window, |_, window, app| {
            let end = Button::focus_handle_for(elements::HUD_EXIT, app);
            window.focus(&end, app);
        })
        .unwrap();
        draw(&mut cx, window);
        match way {
            "the chord" => assert!(press(&mut cx, window, &summon)),
            "Escape" => assert!(press(&mut cx, window, "escape")),
            "its button" => model(&mut cx, &|model| {
                model.pad_activate(elements::HUD_CLOSE).unwrap()
            }),
            "the menu item" => model(&mut cx, &|model| model.hud_summon().unwrap()),
            "B" => model(&mut cx, &|model| model.ui_input(UiInput::Back)),
            "a swap" => host.session.set(Some((Playing, 1))),
            "the end" => host.session.set(None),
            _ => unreachable!(),
        }
        model(&mut cx, &|model| {
            model.tick();
            assert!(!open_menu(model), "{way} closes it");
        });
        no_key(&mut cx);
        if way == "the end" {
            // The next session, with nothing touched in between.
            host.session.set(Some((Playing, 1)));
            model(&mut cx, &|model| {
                model.tick();
            });
            no_key(&mut cx);
        }
        assert!(
            focused(&mut cx, window, elements::SESSION_VIDEO),
            "{way}: the picture has the keys"
        );
    }
}

/// Return right after the key that closed the menu, with no frame drawn in between: the focus is still
/// at End session, and the session plays on. The same where it stayed there for longer.
fn a_key_before_the_closed_menus_frame_ends_nothing() {
    use palette_rig::{app, draw, signed_in_tablet};
    use photon::model::AppModel;
    use quasar_client_core::player::PlaybackPhase::Playing;
    use touched::{focused, open};

    for (close, key) in [
        (Some("escape"), "enter"),
        (Some("escape"), "space"),
        (None, "enter"),
        (None, "space"),
        (None, "tab"),
    ] {
        let host = Rc::new(playing::Host::default());
        let mut cx = app();
        let model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
        let (window, view) = open(&mut cx, model);
        let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
            cx.update(|app| {
                view.update(app, |view, cx| {
                    act(&mut view.model);
                    cx.notify();
                })
                .unwrap();
            });
            draw(cx, window);
            draw(cx, window);
        };
        host.session.set(Some((Playing, 0)));
        model(&mut cx, &|model| {
            model.tick();
            if close.is_some() {
                model.hud_summon().unwrap();
            }
        });
        cx.update_window(window, |_, window, app| {
            let end = Button::focus_handle_for(elements::HUD_EXIT, app);
            window.focus(&end, app);
        })
        .unwrap();
        draw(&mut cx, window);
        cx.update_window(window, |_, window, app| {
            assert!(!window.context_stack().is_empty(), "End session is drawn");
            for key in close.into_iter().chain([key]) {
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), app);
            }
        })
        .unwrap();
        cx.run_until_parked();
        draw(&mut cx, window);
        assert_eq!(host.ends.get(), 0, "{close:?}, {key}: the session plays on");
        assert!(
            focused(&mut cx, window, elements::SESSION_VIDEO),
            "{close:?}, {key}: the picture has the keys"
        );
    }
}

/// A tap on an empty place of the open menu takes the ring away, and the focus with it, and a scroll takes
/// End session's: Return and Space then press nothing. With the menu closed, a shortcut of every screen works with a button focused.
fn a_tap_beside_the_menus_buttons_leaves_none_to_press() {
    use palette_rig::{app, draw, press, signed_in_tablet};
    use photon::model::hud::HudTab;
    use photon::model::AppModel;
    use photon::platform::keys::{keystroke, Chord, Os};
    use quasar_client_core::player::PlaybackPhase::Playing;
    use touched::{focused, nothing, open};

    let couch = keystroke(Chord::Couch, Os::MacOs).unwrap();
    let host = Rc::new(playing::Host::default());
    let mut cx = app();
    let model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
    let (window, view) = open(&mut cx, model);
    let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
        cx.update(|app| {
            view.update(app, |view, cx| {
                act(&mut view.model);
                cx.notify();
            })
            .unwrap();
        });
        draw(cx, window);
        draw(cx, window);
    };
    let choose_end = |cx: &mut HeadlessAppContext| {
        cx.update_window(window, |_, window, app| {
            let end = Button::focus_handle_for(elements::HUD_EXIT, app);
            window.focus(&end, app);
        })
        .unwrap();
        draw(cx, window);
    };
    let open_menu = |model: &AppModel| match model.screen() {
        Screen::Session(session) => session.hud.is_some_and(|hud| hud.level.name() == "bar"),
        _ => false,
    };
    host.session.set(Some((Playing, 0)));
    model(&mut cx, &|model| {
        model.tick();
        model.hud_summon().unwrap();
    });
    choose_end(&mut cx);
    // Until the bar or a section has come in.
    let settle = |cx: &mut HeadlessAppContext| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let moving = Cell::new(true);
        while moving.get() {
            assert!(std::time::Instant::now() < deadline, "the menu stands");
            std::thread::sleep(std::time::Duration::from_millis(20));
            model(cx, &|model| {
                model.tick();
                if let Screen::Session(session) = model.screen() {
                    moving.set(session.room.frame.moving);
                }
            });
        }
    };
    settle(&mut cx);
    let tap = |cx: &mut HeadlessAppContext, position: gpui::Point<gpui::Pixels>| {
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.update_window(window, |_, window, app| {
            window.dispatch_event(
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }),
                app,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                }),
                app,
            );
        })
        .unwrap();
        cx.run_until_parked();
    };
    // Everywhere on the screen but on a button, with the bar alone and with a section open.
    for section in [None, Some(HudTab::Games), Some(HudTab::Stats)] {
        if let Some(tab) = section {
            model(&mut cx, &|model| {
                model.activate(&elements::hud_tab(tab)).unwrap();
            });
            settle(&mut cx);
        }
        let mut buttons = Vec::new();
        cx.update(|app| {
            view.update(app, |view, _| {
                for element in elements::elements(&view.model.screen()) {
                    buttons.push(element.id);
                }
            })
            .unwrap();
        });
        let mut on_the_menu = 0;
        // From below the strip that drags a Mac's window.
        for (x, y) in (70..700)
            .step_by(14)
            .flat_map(|y| (4..1120).step_by(56).map(move |x| (x, y)))
        {
            let position = gpui::point(px(x as f32), px(y as f32));
            // Where the buttons are now, with the room around what is drawn that a finger has as well.
            choose_end(&mut cx);
            if buttons
                .iter()
                .filter_map(|id| photon::theme::placed(id))
                .any(|at| at.dilate(px(12.0)).contains(&position))
            {
                continue;
            }
            tap(&mut cx, position);
            assert!(
                !focused(&mut cx, window, elements::HUD_EXIT),
                "{section:?}: a tap at {position:?} leaves End session to the next Return"
            );
            on_the_menu += u32::from(nothing(&mut cx, window));
        }
        assert!(on_the_menu > 5, "{section:?}: some taps were on the menu");
    }
    assert_eq!(host.ends.get(), 0);
    model(&mut cx, &|model| {
        model.activate(&elements::hud_tab(HudTab::Stats)).unwrap();
    });
    model(&mut cx, &|model| {
        assert!(open_menu(model), "the menu is still open")
    });

    // A finger's scroll: a pointer that moves, and no tap. End session loses the focus, another button not.
    for (id, keeps) in [
        (elements::HUD_EXIT.to_owned(), false),
        (elements::hud_tab(HudTab::Games), true),
    ] {
        cx.update_window(window, |_, window, app| {
            let chosen = Button::focus_handle_for(SharedString::from(id.clone()), app);
            window.focus(&chosen, app);
        })
        .unwrap();
        draw(&mut cx, window);
        for y in [650.0, 640.0] {
            cx.update_window(window, |_, window, app| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: gpui::point(px(500.0), px(y)),
                        pressed_button: None,
                        modifiers: gpui::Modifiers::default(),
                    }),
                    app,
                );
            })
            .unwrap();
        }
        assert_eq!(focused(&mut cx, window, &id), keeps, "{id} after a scroll");
        draw(&mut cx, window);
        // With a key the person finds the way back: to the first button, or on from the one that is left.
        press(&mut cx, window, "tab");
        let next = if keeps { HudTab::Input } else { HudTab::Games };
        assert!(
            focused(&mut cx, window, &elements::hud_tab(next)),
            "Tab after a scroll from {id}"
        );
    }
    // A finger that comes down on End session and slides off is no press, and gives it no focus.
    cx.update_window(window, |_, window, app| window.blur(app))
        .unwrap();
    draw(&mut cx, window);
    let end = photon::theme::placed(elements::HUD_EXIT)
        .expect("End session is drawn")
        .center();
    cx.update_window(window, |_, window, app| {
        window.dispatch_event(
            gpui::PlatformInput::Pointer(gpui::PointerEvent {
                phase: gpui::PointerPhase::Down,
                device: gpui::PointerDevice::Touch,
                pointer_id: 0,
                timestamp_ns: 0,
                position: end,
                pressure: None,
                buttons: Vec::new(),
                modifiers: gpui::Modifiers::default(),
            }),
            app,
        );
    })
    .unwrap();
    assert!(
        nothing(&mut cx, window),
        "a finger came down on End session"
    );

    // A tap on a button presses it and gives it the focus, and Escape goes on from there.
    choose_end(&mut cx);
    let input = elements::hud_tab(HudTab::Input);
    let at = photon::theme::placed(&input).expect("the button is drawn");
    tap(&mut cx, at.center());
    draw(&mut cx, window);
    model(&mut cx, &|model| {
        assert!(!open_menu(model), "the section is open");
    });
    assert!(focused(&mut cx, window, &input));
    press(&mut cx, window, "escape");
    model(&mut cx, &|model| {
        assert!(open_menu(model), "back to the bar")
    });
    press(&mut cx, window, "escape");
    model(&mut cx, &|model| assert!(!open_menu(model), "closed"));
    assert!(focused(&mut cx, window, elements::SESSION_VIDEO));

    choose_end(&mut cx);
    press(&mut cx, window, &couch);
    assert!(
        focused(&mut cx, window, elements::HUD_EXIT),
        "a shortcut of every screen is not taken away"
    );
    press(&mut cx, window, "ctrl-tab");
    assert!(focused(&mut cx, window, elements::SESSION_VIDEO), "Tab");
}

/// A loader that comes over the picture while that has the focus, as after a session: Tab goes to its
/// Cancel, and Return then presses it.
fn a_loader_over_the_picture_has_the_keys() {
    use palette_rig::{app, draw, press, signed_in_tablet};
    use photon::model::AppModel;
    use quasar_client_core::player::PlaybackPhase::Playing;
    use touched::{focused, open};

    let host = Rc::new(playing::Host::default());
    let mut cx = app();
    let model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
    let (window, view) = open(&mut cx, model);
    let model = |cx: &mut HeadlessAppContext, act: &dyn Fn(&mut AppModel)| {
        cx.update(|app| {
            view.update(app, |view, cx| {
                act(&mut view.model);
                cx.notify();
            })
            .unwrap();
        });
        draw(cx, window);
        draw(cx, window);
    };
    let loader = |model: &AppModel| matches!(model.screen(), Screen::Session(session) if session.loader.is_some());
    host.session.set(Some((Playing, 0)));
    model(&mut cx, &|model| {
        model.tick();
    });
    assert!(focused(&mut cx, window, elements::SESSION_VIDEO));
    host.session.set(None);
    model(&mut cx, &|model| {
        model.tick();
        model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        assert!(loader(model), "the press's loader");
    });
    // Until the launch is out the loader is alone on the screen; then it lies over the picture.
    let over = |cx: &mut HeadlessAppContext| {
        cx.update_window(window, |_, window, _| !window.context_stack().is_empty())
            .unwrap()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !over(&mut cx) {
        assert!(std::time::Instant::now() < deadline, "the picture is drawn");
        std::thread::sleep(std::time::Duration::from_millis(5));
        model(&mut cx, &|model| {
            model.tick();
            assert!(loader(model), "the loader stays");
        });
    }
    assert!(focused(&mut cx, window, elements::SESSION_VIDEO));
    assert!(press(&mut cx, window, "tab"));
    assert!(focused(&mut cx, window, elements::LOADER_CANCEL), "Tab");
    press(&mut cx, window, "enter");
    model(&mut cx, &|model| assert!(!loader(model), "cancelled"));
}

/// The Android host's Back in a session (`android/src/back.rs`), asked at once after the model has
/// changed, with no frame between: it opens and closes the menu, does nothing while the game is switched,
/// and is the app's step back as soon as the session is over.
fn androids_back_goes_by_the_model_and_leaves_a_switch_alone() {
    use palette_rig::signed_in_tablet;
    use photon::model::hud::HudTab;
    use photon::model::AppModel;
    use quasar_client_core::player::PlaybackPhase::Playing;

    /// Whether the press was used, and whether it asked for the menu.
    fn back(model: &mut AppModel) -> (bool, bool) {
        let mut summoned = false;
        let used = android_back::step(model, || summoned = true);
        (used, summoned)
    }
    let hud = |model: &AppModel| match model.screen() {
        Screen::Session(session) => session.hud.expect("past the loader"),
        _ => panic!("the session"),
    };
    let host = Rc::new(playing::Host::default());
    let mut model = signed_in_tablet(Rc::new(playing::Runtimes(Rc::clone(&host))));
    model.tick();
    assert!(model.navigate(Route::Library));

    host.session.set(Some((Playing, 0)));
    model.tick();
    assert_eq!(back(&mut model), (true, true), "the menu, not a page back");

    model.hud_summon().unwrap();
    model.activate(&elements::hud_tab(HudTab::Games)).unwrap();
    assert_eq!(back(&mut model), (true, false));
    assert_eq!(hud(&model).level.name(), "bar", "the section closes first");

    model.activate(&elements::hud_tab(HudTab::Games)).unwrap();
    let games: Vec<_> = hud(&model).games.iter().map(|game| game.id()).collect();
    assert!(
        games.iter().any(|game| model.activate(game).is_ok()),
        "one that is not playing"
    );
    for _ in 0..2 {
        assert!(hud(&model).swap.is_some(), "the switch");
        assert_eq!(back(&mut model), (true, false), "nothing, and not the menu");
    }
    host.session.set(Some((Playing, 1)));
    model.tick();
    let level = hud(&model).level.name();
    assert!(
        level != "bar" && level != "shelf",
        "{level}: no menu is left"
    );
    assert_eq!(host.ends.get(), 0, "and the session plays on");

    host.session.set(None);
    model.tick();
    assert_eq!(back(&mut model), (true, false));
    assert_eq!(model.route(), Route::Home, "one page back");
}

#[path = "../android/src/back.rs"]
mod android_back;

/// The fixture's runtimes, with the session that [`playing::Host`] names.
mod playing {
    use photon::device::{Decoders, DeviceFacts};
    use photon::model::fixture::{active_session, FixtureRuntimes};
    use photon::model::platform::RuntimeFactory;
    use photon::runtime::{Published, Runtime, WorkerJob};
    use quasar_client_core::control_http::TransportFailure;
    use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
    use quasar_client_core::player::{InputSink, LibraryState, PlaybackPhase, PlayerAction};
    use quasar_client_core::timing::Duration;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;

    /// The session on the server (its phase, and which of the library's games it plays), and how often
    /// the model asked for its end.
    #[derive(Default)]
    pub struct Host {
        pub session: Cell<Option<(PlaybackPhase, usize)>>,
        pub ends: Cell<u32>,
        /// The account's bar shows only when summoned.
        pub bar_hidden_at_rest: Cell<bool>,
        /// The picture cannot keep up: the model raises its banner after a while.
        pub struggles: Cell<bool>,
        /// The session plays this app from now on, the same session as before: a game switch
        /// that the server has carried out.
        pub switched_to: Cell<Option<uuid::Uuid>>,
    }

    pub struct Runtimes(pub Rc<Host>);
    impl RuntimeFactory for Runtimes {
        fn open(
            &self,
            server: &str,
            trust: TrustPolicy,
            key: Option<String>,
        ) -> Result<Rc<dyn Runtime>, String> {
            let inner = FixtureRuntimes.open(server, trust, key)?;
            Ok(Rc::new(Playing(inner, Rc::clone(&self.0))))
        }
        fn media_engine(&self) -> bool {
            true
        }
    }

    struct Playing(Rc<dyn Runtime>, Rc<Host>);
    impl Runtime for Playing {
        fn base_url(&self) -> &str {
            self.0.base_url()
        }
        fn snapshot(&self) -> Published {
            let mut published = self.0.snapshot();
            if let Some((phase, game)) = self.1.session.get() {
                let state = Arc::make_mut(&mut published.state);
                let LibraryState::Ready { items, .. } = &state.library else {
                    panic!("the library is there")
                };
                let mut session = active_session(items[game].id);
                session.id = Some(uuid::Uuid::from_u128(0x5e55 + game as u128));
                session.phase = phase;
                if let Some(app) = self.1.switched_to.get() {
                    session.app_id = app;
                }
                if self.1.struggles.get() {
                    use quasar_client_core::health::{ClientHealth, HealthResult};
                    session.stream_health.health = Some(HealthResult {
                        class: ClientHealth::PresentationDegrading,
                        reason: String::new(),
                    });
                }
                state.session = Some(session);
                if self.1.bar_hidden_at_rest.get() {
                    use quasar_client_core::player::{
                        SessionOverlayPreferences, StripAutoHide, UiPreferences,
                    };
                    state.account.ui_preferences.value = Some(UiPreferences {
                        session_overlay: SessionOverlayPreferences {
                            strip_auto_hide: Some(StripAutoHide::NeverVisible),
                            ..Default::default()
                        },
                    });
                }
                published.publishes += 1_000;
                published.changes += 1_000;
            }
            published
        }
        fn dispatch(&self, action: PlayerAction) {
            if matches!(action, PlayerAction::Stop) {
                self.1.ends.set(self.1.ends.get() + 1);
            }
            self.0.dispatch(action);
        }
        fn starts_sent(&self) -> u64 {
            self.0.starts_sent()
        }
        fn with_player(&self, job: WorkerJob) {
            self.0.with_player(job);
        }
        fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders) {
            self.0.report_capabilities(facts, decoders);
        }
        fn last_transport_failure(&self) -> Option<TransportFailure> {
            self.0.last_transport_failure()
        }
        fn take_input_sink(&self) -> Option<InputSink> {
            None
        }
        fn attach_surface(&self, _: NativeSurface) {}
        fn reconfigure_surface(&self, _: u32, _: u32, _: u64) {}
        fn set_present_pacing(&self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn present_tick(&self) -> Result<(), String> {
            Ok(())
        }
        fn cancel_launch(&self) {
            self.0.cancel_launch();
        }
        fn begin_shutdown(&self) {
            self.0.begin_shutdown();
        }
        fn is_finished(&self) -> bool {
            self.0.is_finished()
        }
        fn wait_finished(&self, limit: Duration) -> bool {
            self.0.wait_finished(limit)
        }
    }
}

/// A session with its menu open, in a window that draws the ring as every host does (`view::ring`),
/// with the model on the hosts' own `GpuiHost::in_window` and a controller its poll reads, for End
/// session's rule: a key or a controller's button presses it only where the person saw the ring on
/// it and chose it.
mod end_ring {
    use super::palette_rig::{app, draw, signed_in_with};
    use super::*;
    use photon::device::Form;
    use photon::game_input::{self, KeyRepeats, PointerLock};
    use photon::model::platform::{GameInput, Host, Job, Rect};
    use photon::model::spatial::FocusMap;
    use photon::model::ui_input::UiInput;
    use photon::model::AppModel;
    use photon::view::{self, ModelView};
    use quasar_client_core::input::{
        GamepadButton, GamepadSnapshot, InputEvent, InputPlatform, RawInput,
    };
    use quasar_client_core::input_capture::{
        CaptureEvent, CaptureOutcome, CapturePolicy, CaptureState, Disposition, HeldInput,
        InputFlow, InputTarget,
    };
    use quasar_client_core::player::InputSink;
    use quasar_client_core::player::PlaybackPhase::Playing;
    use quasar_client_core::timing::Duration;

    /// What core's router sends to while a session plays: core's own capture rule, and nothing
    /// reaches a server.
    #[derive(Default)]
    pub struct Gate {
        policy: RefCell<CapturePolicy>,
        held: RefCell<HeldInput>,
    }
    impl InputTarget for Gate {
        fn send(&self, event: &InputEvent) -> Result<(), String> {
            if self.capture_state().forwards_keyboard_and_mouse() {
                self.held.borrow_mut().observe(event);
            }
            Ok(())
        }
        fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
            self.policy.borrow_mut().handle(event, true)
        }
        fn capture_state(&self) -> CaptureState {
            self.policy.borrow().state()
        }
        fn flow(&self) -> InputFlow {
            InputFlow {
                open: true,
                session: Some(uuid::Uuid::from_u128(1)),
                releases: 0,
            }
        }
        fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
            read(&self.held.borrow())
        }
    }

    struct NoLock;
    impl PointerLock for NoLock {
        fn lock(&mut self, _: Option<(f64, f64)>) {}
        fn unlock(&mut self) {}
    }

    /// The way a key takes to the UI, by host.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WayIn {
        /// The event monitor hears each key, repeats marked, just before GPUI does.
        Mac,
        /// So does the page's listener.
        Browser,
        /// The seat hears the press and the release. GPUI makes the repeats itself, and each gets
        /// the answer that the press got (`platform::linux`, `KeyDispositions`).
        Linux,
    }

    /// A shortcut: GPUI's name of it, the Mac's key code and flags, and evdev's code with core's
    /// Linux flags.
    #[derive(Debug, Clone, Copy)]
    pub struct Shortcut {
        keys: &'static str,
        mac: (u32, u64),
        linux: (u32, u64),
    }
    impl Shortcut {
        pub const MENU: Shortcut = Shortcut {
            keys: "ctrl-alt-shift-q",
            mac: (12, 0b111 << 17),
            linux: (16, 0b10101),
        };
        pub const INPUT: Shortcut = Shortcut {
            keys: "ctrl-alt-shift-z",
            mac: (6, 0b111 << 17),
            linux: (44, 0b10101),
        };
        pub const STATS: Shortcut = Shortcut {
            keys: "shift-s",
            mac: (1, 1 << 17),
            linux: (31, 0b100),
        };
        /// The bindings of this test are the Mac's, whatever the way in.
        pub const PALETTE: Shortcut = Shortcut {
            keys: "cmd-k",
            mac: (40, 1 << 20),
            linux: (37, 0b1),
        };
        pub const DOWN: Shortcut = Shortcut {
            keys: "down",
            mac: (125, 0),
            linux: (108, 0),
        };

        fn raw(self, by: WayIn, pressed: bool, repeat: bool) -> RawInput {
            let (platform, (keycode, flags)) = match by {
                WayIn::Mac => (InputPlatform::Macos, self.mac),
                WayIn::Browser | WayIn::Linux => (InputPlatform::Linux, self.linux),
            };
            RawInput::Key {
                platform,
                keycode,
                pressed,
                repeat,
                flags,
            }
        }
    }

    /// What differs between the hosts for the ring.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        /// The Mac, Linux and the browser: a pointer, and the focus stays where it was after a click.
        Desktop,
        /// A phone or a tablet: focus follows touch.
        Touch,
        /// A TV: the ring is always drawn.
        Tv,
    }

    /// The model's host: the hosts' own `GpuiHost::in_window` once the window is there, with every
    /// wait held back until the test lets it pass (`Session::poll`). What the model asks to run in
    /// the background runs at once, as in this file's other rigs.
    #[derive(Default)]
    pub struct Polls {
        real: RefCell<Option<view::GpuiHost<Shell>>>,
        waiting: RefCell<Vec<Job>>,
    }
    impl Host for Polls {
        fn background(&self, job: Job) {
            job();
        }
        fn after(&self, _: Duration, job: Job) {
            self.waiting.borrow_mut().push(job);
        }
    }

    /// One controller, as the model's poll reads it for the UI, and whether the game has the
    /// input captured.
    pub struct Pads {
        pad: RefCell<GamepadSnapshot>,
        captured: Cell<bool>,
        /// Game input asked for the menu, as core's router does for the shortcut while it has the
        /// input: taken once.
        hud_request: Cell<bool>,
        /// How often the model asked for the input to go to the game.
        engages: Cell<u32>,
        /// Core's router in the place of the three above, from `Session::route_keys` on.
        router: RefCell<Option<game_input::GameInput<Gate>>>,
        /// What the host says of the key that GPUI gets: the marks it heard, or on Linux what it
        /// found out itself.
        repeats: KeyRepeats,
        found_repeat: Cell<bool>,
        /// The router's answer for the press of the key that is held.
        answer: Cell<Option<Disposition>>,
    }
    impl Pads {
        fn routed<R>(&self, act: impl FnOnce(&mut game_input::GameInput<Gate>) -> R) -> Option<R> {
            self.router.borrow_mut().as_mut().map(act)
        }
    }
    impl GameInput for Pads {
        fn on_attached(&self, _: Rc<dyn Fn()>) {}
        fn install(&self, _: InputSink) {}
        fn detach(&self) {}
        fn video_placed(&self, _: Rect, _: f64) {}
        fn set_window_key(&self, _: bool) {}
        fn follow_core(&self, _: Option<(u32, u32)>) {}
        fn engage(&self) {
            self.engages.set(self.engages.get() + 1);
            self.routed(|router| router.engage());
        }
        fn captured(&self) -> bool {
            self.routed(|router| router.capture_state() != CaptureState::Released)
                .unwrap_or(self.captured.get())
        }
        fn release(&self) {
            self.routed(|router| router.release());
            self.captured.set(false);
        }
        // Core's summon: it gives the input back and leaves its request for the menu.
        fn summon_hud(&self) {
            if self.routed(|router| router.summon_hud()).is_none() {
                self.captured.set(false);
                self.hud_request.set(true);
            }
        }
        fn take_hud_request(&self) -> bool {
            self.routed(|router| router.take_hud_request())
                .unwrap_or_else(|| self.hud_request.take())
        }
        fn poll_interval(&self) -> Option<Duration> {
            None
        }
        fn poll_gamepads(&self) -> Option<Duration> {
            None
        }
        fn reads_ui_pads(&self) -> bool {
            true
        }
        fn read_ui_pads(&self) -> Vec<GamepadSnapshot> {
            vec![*self.pad.borrow()]
        }
    }

    pub struct Shell {
        model: AppModel,
        focus: Focus,
        kind: Kind,
        /// The ring the last frame drew, and how many frames were drawn.
        ring: screens::Ring,
        frames: u32,
        /// Frames after which a controller's command was still waiting: carried out after the
        /// frame, not as the poll's events were drained.
        late: u32,
        /// The window is not the active one (a headless window never says it is).
        away: bool,
        /// The frames draw nothing at all: no control is there to take the focus.
        blank: bool,
        drawn: Option<Arc<FocusMap>>,
        _keys: Option<gpui::Subscription>,
        _held_shortcuts: gpui::Subscription,
    }
    impl ModelView for Shell {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
        fn drawn_map(&self) -> Option<&FocusMap> {
            self.drawn.as_deref()
        }
    }
    impl Render for Shell {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            let touch = self.kind == Kind::Touch;
            if let Some(target) = self
                .model
                .take_focus()
                .filter(|target| !touch || view::touch_takes_focus(target, window))
            {
                let handle = view::focus_handle(&self.focus, target, cx);
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
            // As the hosts do: what a controller asked for and the drain could not carry out is
            // carried out after this frame.
            self.drawn = Some(self.model.focus_map(&screen));
            if self.model.has_ui_commands() {
                self.late += 1;
                cx.defer_in(window, |view, window, cx| {
                    view::apply_ui_commands(view, window, cx)
                });
            }
            let mut ring = view::ring(&self.model, &screen, window, cx);
            if self.kind == Kind::Tv {
                ring.visible = true;
            }
            ring.inactive = self.away;
            self.ring = ring.clone();
            self.frames += 1;
            if self.blank {
                return gpui::div().into_any_element();
            }
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome {
                    tap_blurs: touch,
                    ..screens::Chrome::macos()
                },
                form: self.model.form(),
                ring,
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    /// The window, the session on its server and what the tests do to them.
    pub struct Session {
        cx: HeadlessAppContext,
        window: AnyWindowHandle,
        view: gpui::WeakEntity<Shell>,
        host: Rc<playing::Host>,
        polls: Rc<Polls>,
        pads: Rc<Pads>,
    }

    impl Session {
        /// A session that plays, with its menu open and at rest, and nothing pressed yet.
        pub fn open(kind: Kind) -> Self {
            let mut session = Self::before(kind);
            session.play(0);
            session
        }

        /// A session that has just come on screen, its menu closed, with nothing pressed in it
        /// and nothing asked of its menu. The focus was on the frame's lit navigation item,
        /// which the session's screen does not draw.
        pub fn started(kind: Kind) -> Self {
            let mut session = Self::before(kind);
            let lit = session.view(|view| match view.model.screen() {
                Screen::Frame(frame) => elements::nav_item(frame.route.destination()),
                _ => panic!("the frame"),
            });
            session.focus_given_to(lit);
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(lit),
                "on the frame"
            );
            session.host.session.set(Some((Playing, 0)));
            session.follow();
            assert_eq!(
                session.level(),
                "pill",
                "the session plays, its menu closed"
            );
            session
        }

        /// A session launched with the focus on the frame's Play button: its loader lies over the
        /// picture until the session plays, with the focus still on that button, which the
        /// session's screen does not draw. Nothing was pressed in the session, and nothing asked
        /// of its menu.
        pub fn launched(kind: Kind) -> Self {
            let mut session = Self::before(kind);
            // The library comes in: Home has a game to play.
            session.follow();
            session.frames();
            session.focus_given_to(elements::HOME_HERO_LAUNCH);
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::HOME_HERO_LAUNCH),
                "on the frame's Play button, of {:?}",
                session.ids_with("")
            );
            session.model(&|model| model.activate(elements::HOME_HERO_LAUNCH).unwrap());
            assert!(session.under_a_loader(), "the press's loader");
            assert_eq!(
                session.focus_drawn_on(),
                None,
                "under the loader nothing is given the focus"
            );
            session.host.session.set(Some((Playing, 0)));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while session.under_a_loader() {
                assert!(std::time::Instant::now() < deadline, "the session plays");
                std::thread::sleep(std::time::Duration::from_millis(20));
                session.follow();
                session.frames();
            }
            session.rest();
            assert_eq!(
                session.level(),
                "pill",
                "the session plays, its menu closed"
            );
            session
        }

        /// A loader lies over the session's picture, or stands alone before it.
        pub fn under_a_loader(&mut self) -> bool {
            self.view(|view| {
                matches!(view.model.screen(), Screen::Session(session) if session.loader.is_some())
            })
        }

        /// The window on the frame, before any session.
        pub fn before(kind: Kind) -> Self {
            let host = Rc::new(playing::Host::default());
            let polls = Rc::new(Polls::default());
            let pads = Rc::new(Pads {
                pad: RefCell::new(GamepadSnapshot::new(1)),
                captured: Cell::new(false),
                hud_request: Cell::new(false),
                engages: Cell::new(0),
                router: RefCell::default(),
                repeats: KeyRepeats::default(),
                found_repeat: Cell::new(false),
                answer: Cell::new(None),
            });
            let heard = Rc::clone(&pads);
            let mut cx = app();
            let model = signed_in_with(
                Rc::new(playing::Runtimes(Rc::clone(&host))),
                match kind {
                    Kind::Desktop => Form::Mac,
                    Kind::Touch | Kind::Tv => Form::Pad,
                },
                Rc::clone(&polls) as Rc<dyn Host>,
                Rc::clone(&pads) as Rc<dyn GameInput>,
            );
            let slot: Rc<RefCell<Option<gpui::WeakEntity<Shell>>>> = Default::default();
            let kept = Rc::clone(&slot);
            let real = Rc::clone(&polls);
            let window: AnyWindowHandle = cx
                .open_window(size(px(1120.0), px(700.0)), move |window, app: &mut App| {
                    let focus = Focus::new(app);
                    let view = app.new(|cx| {
                        *real.real.borrow_mut() = Some(view::GpuiHost::in_window(window, cx));
                        Shell {
                            _keys: (kind == Kind::Touch)
                                .then(|| view::install_keys_without_focus(window, cx)),
                            _held_shortcuts: view::install_held_shortcuts(
                                move || heard.repeats.now() || heard.found_repeat.get(),
                                cx,
                            ),
                            model,
                            focus,
                            kind,
                            ring: screens::Ring::none(),
                            frames: 0,
                            late: 0,
                            away: false,
                            blank: false,
                            drawn: None,
                        }
                    });
                    *kept.borrow_mut() = Some(view.downgrade());
                    view
                })
                .unwrap()
                .into();
            draw(&mut cx, window);
            let view = slot.borrow().clone().unwrap();
            let mut session = Session {
                cx,
                window,
                view,
                host,
                polls,
                pads,
            };
            // The window is the key one: the model's poll reads the controller for the UI.
            session.model(&|model| model.window_key_changed(true));
            session
        }

        /// The server's session plays game `game`, and its menu is opened and comes to rest.
        pub fn play(&mut self, game: usize) {
            self.host.session.set(Some((Playing, game)));
            self.model(&|model| {
                model.tick();
                assert!(matches!(model.screen(), Screen::Session(_)), "a session");
                model.hud_summon().unwrap();
            });
            self.rest();
            assert!(self.menu_open(), "the menu is open");
            // The menu has the controller from here: its first reading finds it at rest.
            self.poll();
        }

        /// Until the menu has come in or gone.
        pub fn rest(&mut self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let moving = Cell::new(true);
            while moving.get() {
                assert!(std::time::Instant::now() < deadline, "the menu stands");
                std::thread::sleep(std::time::Duration::from_millis(20));
                self.model(&|model| {
                    model.tick();
                    if let Screen::Session(session) = model.screen() {
                        moving.set(session.room.frame.moving);
                    }
                });
            }
        }

        /// The game takes the input, or gives it back: the session's bar is hidden meanwhile.
        pub fn capture(&mut self, on: bool) {
            self.pads.captured.set(on);
            self.follow();
        }

        /// The game takes the input, and the model has not looked since: no refresh has seen it.
        /// A click on the picture does this in the app, where the capture is core's.
        pub fn capture_unseen(&mut self) {
            self.pads.captured.set(true);
        }

        /// Stream > Show Stats, which gives the input back if the game has it.
        pub fn show_stats(&mut self) {
            self.model(&|model| model.activate(elements::HUD_SHOW_STATS).unwrap());
        }

        /// Game input asks for the menu while the game has the input, as core's router does for
        /// the menu's shortcut: it gives the input back and leaves a request, which the host's
        /// frame takes to the model.
        pub fn the_game_asks_for_the_menu(&mut self) {
            assert!(self.pads.captured.get(), "the game has the input");
            self.pads.summon_hud();
            self.model(&|model| {
                assert!(model.take_hud_request(), "the request is taken");
            });
        }

        /// The server has another session in this one's place, with no screen between them.
        pub fn replaced_by(&mut self, game: usize) {
            self.host.session.set(Some((Playing, game)));
            self.follow();
        }

        /// The model looks at the server and at the game input, and the frames that follow.
        fn follow(&mut self) {
            for _ in 0..3 {
                self.model(&|model| {
                    model.tick();
                });
            }
        }

        /// The session's menu, open, is closed with Escape: the focus rests on its Menu button.
        pub fn close_menu(&mut self) {
            self.key("escape");
            self.rest();
            assert!(!self.menu_open(), "Escape closes the menu");
            assert!(self.has_the_focus(elements::HUD_MENU));
        }

        /// The server's session is over, and the model has seen it.
        pub fn over(&mut self) {
            self.host.session.set(None);
            self.model(&|model| {
                model.tick();
            });
            self.model(&|model| assert!(!matches!(model.screen(), Screen::Session(_))));
        }

        pub fn model(&mut self, act: &dyn Fn(&mut AppModel)) {
            let view = self.view.clone();
            self.cx.update(|app| {
                view.update(app, |view, cx| {
                    act(&mut view.model);
                    cx.notify();
                })
                .unwrap();
            });
            self.frames();
        }

        fn view<T>(&mut self, read: impl FnOnce(&mut Shell) -> T) -> T {
            let view = self.view.clone();
            self.cx
                .update(|app| view.update(app, |view, _| read(view)))
                .unwrap()
        }

        /// A frame, if anything asks for one, as a display draws it.
        pub fn frames(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                draw(&mut self.cx, self.window);
            }
        }

        /// How many frames were drawn so far.
        pub fn frames_drawn(&mut self) -> u32 {
            self.view(|view| view.frames)
        }

        /// How often a controller's command waited for the frame instead of being carried out as
        /// the poll's events were drained.
        pub fn carried_out_late(&mut self) -> u32 {
            self.view(|view| view.late)
        }

        /// The session's menu is open: its bar, or a section.
        pub fn menu_open(&mut self) -> bool {
            self.view(|view| match view.model.screen() {
                Screen::Session(session) => session
                    .hud
                    .is_some_and(|hud| matches!(hud.level.name(), "bar" | "shelf")),
                _ => false,
            })
        }

        /// The control of this screen that has the focus, if the screen draws it.
        pub fn focus_drawn_on(&mut self) -> Option<String> {
            let ids: Vec<String> = self.view(|view| {
                elements::elements(&view.model.screen())
                    .into_iter()
                    .map(|element| element.id)
                    .collect()
            });
            ids.into_iter().find(|id| self.has_the_focus(id.clone()))
        }

        /// The ids of this screen's controls that begin with `prefix`.
        pub fn ids_with(&mut self, prefix: &str) -> Vec<String> {
            self.view(|view| {
                elements::elements(&view.model.screen())
                    .into_iter()
                    .map(|element| element.id)
                    .filter(|id| id.starts_with(prefix))
                    .collect()
            })
        }

        /// A game switch shows its scene over the picture.
        pub fn switching(&mut self) -> bool {
            self.view(|view| match view.model.screen() {
                Screen::Session(session) => session.hud.is_some_and(|hud| hud.swap.is_some()),
                _ => false,
            })
        }

        /// The server has carried the switch out: the session plays `app`. Then the model follows
        /// it until the switch's scene is over.
        pub fn switched_to(&mut self, app: uuid::Uuid) {
            self.host.switched_to.set(Some(app));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            self.follow();
            while self.switching() {
                assert!(std::time::Instant::now() < deadline, "the scene ends");
                std::thread::sleep(std::time::Duration::from_millis(100));
                self.follow();
            }
        }

        /// Whether the screen draws the control `id`.
        pub fn draws(&mut self, id: &str) -> bool {
            self.view(|view| {
                elements::elements(&view.model.screen())
                    .iter()
                    .any(|element| element.id == id)
            })
        }

        /// The picture cannot keep up, for as long as the model takes to say so in its banner.
        pub fn raise_the_banner(&mut self) {
            self.host.struggles.set(true);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !self.draws(elements::HUD_ALERT_DISMISS) {
                assert!(std::time::Instant::now() < deadline, "the banner shows");
                std::thread::sleep(std::time::Duration::from_millis(100));
                self.follow();
            }
        }

        /// The focus goes to `id` by code, whether the screen draws it or not, and the frames
        /// that follow are drawn.
        pub fn focus_given_to(&mut self, id: impl Into<SharedString>) {
            let id: SharedString = id.into();
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = Button::focus_handle_for(id, app);
                    window.focus(&handle, app);
                })
                .unwrap();
            self.frames();
        }

        /// The focus goes to `id` by code and no frame is drawn after it.
        pub fn cx_focus_without_a_frame(&mut self, id: &'static str) {
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = Button::focus_handle_for(id, app);
                    window.focus(&handle, app);
                })
                .unwrap();
        }

        /// The window asks a question of its own, drawn in the window by the toolkit: the prompt
        /// takes the focus, and none of its elements has a key context. The window may draw a frame
        /// for it by itself.
        pub fn prompt(&mut self) {
            self.cx
                .update(|app| app.set_prompt_builder(gpui::fallback_prompt_renderer));
            self.cx
                .update_window(self.window, |_, window, app| {
                    let answers = [
                        gpui::PromptButton::ok("Leave"),
                        gpui::PromptButton::cancel("Stay"),
                    ];
                    // Nobody answers it here.
                    drop(window.prompt(gpui::PromptLevel::Info, "Leave?", None, &answers, app));
                })
                .unwrap();
        }

        /// The window shows a prompt that the toolkit draws in it.
        pub fn prompt_is_up(&mut self) -> bool {
            self.cx
                .update_window(self.window, |_, window, _| window.has_active_prompt())
                .unwrap()
        }

        /// From now on the frames draw nothing at all.
        pub fn draw_nothing(&mut self) {
            let view = self.view.clone();
            self.cx.update(|app| {
                view.update(app, |view, cx| {
                    view.blank = true;
                    cx.notify();
                })
                .unwrap();
            });
            self.frames();
        }

        /// How many frames the window drew since it had drawn `since` of them, with none asked for:
        /// it is left to itself, and then a key that nothing binds goes down, before which a
        /// window draws whatever has changed.
        pub fn frames_since(&mut self, since: u32) -> u32 {
            self.cx.run_until_parked();
            self.input_alone(gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: Keystroke::parse("f9").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
            self.frames_drawn() - since
        }

        /// The account's bar shows only when summoned, from now on.
        pub fn hide_the_bar_at_rest(&mut self) {
            self.host.bar_hidden_at_rest.set(true);
            self.follow();
        }

        /// The menu's level: "pill" at rest, "bar", "shelf" with a section open, "hidden".
        pub fn level(&mut self) -> &'static str {
            self.view(|view| match view.model.screen() {
                Screen::Session(session) => session.hud.map_or("none", |hud| hud.level.name()),
                _ => "none",
            })
        }

        /// The model changes and `key` goes down with no frame and nothing else between them, as
        /// a pilot sends them: the frame the key meets is the one drawn for it.
        pub fn at_once(&mut self, act: &dyn Fn(&mut AppModel), key: &str) {
            let view = self.view.clone();
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window, |_, window, app| {
                    view.update(app, |view, cx| {
                        act(&mut view.model);
                        cx.notify();
                    })
                    .unwrap();
                    window.dispatch_event(
                        gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                            keystroke,
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        app,
                    );
                })
                .unwrap();
            self.frames();
            self.up(key);
        }

        /// The model changes, and no frame is drawn after it yet.
        pub fn model_alone(&mut self, act: &dyn Fn(&mut AppModel)) {
            let view = self.view.clone();
            self.cx.update(|app| {
                view.update(app, |view, cx| {
                    act(&mut view.model);
                    cx.notify();
                })
                .unwrap();
            });
        }

        /// An input with no frame asked for after it.
        pub fn input_alone(&mut self, event: gpui::PlatformInput) {
            self.input(event);
        }

        /// One frame, as a display draws the next one.
        pub fn one_frame(&mut self) {
            self.cx.run_until_parked();
            draw(&mut self.cx, self.window);
            self.cx.run_until_parked();
        }

        /// How often the model asked the server to end the session.
        pub fn ends(&self) -> u32 {
            self.host.ends.get()
        }

        /// Core's router is the game input from here on, with the input given to the game, as a
        /// session begins, or given back again.
        pub fn route_keys(&mut self, captured: bool) {
            let router =
                game_input::GameInput::attach(Gate::default(), Box::new(NoLock), true, None);
            *self.pads.router.borrow_mut() = Some(router);
            self.follow();
            assert!(
                self.captured(),
                "a session begins with the input given to the game"
            );
            if !captured {
                self.pads.release();
                self.follow();
            }
            self.rest();
        }

        pub fn captured(&self) -> bool {
            GameInput::captured(&*self.pads)
        }

        /// The shortcut's key goes down, is let go or repeats while it is held, as a host hears it
        /// and hands it on.
        fn hear(&mut self, by: WayIn, shortcut: Shortcut, pressed: bool, repeat: bool) {
            let raw = shortcut.raw(by, pressed, repeat);
            let answer = if by == WayIn::Linux && repeat {
                self.pads.found_repeat.set(true);
                self.pads.answer.get()
            } else {
                self.pads.found_repeat.set(false);
                if by != WayIn::Linux {
                    self.pads.repeats.heard(&raw);
                }
                let answer = self.pads.routed(|router| router.route(raw));
                if pressed {
                    self.pads.answer.set(answer);
                }
                answer
            };
            if answer != Some(Disposition::Swallow) {
                let keystroke = Keystroke::parse(shortcut.keys).unwrap();
                self.input(if pressed {
                    gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke,
                        is_held: repeat,
                        prefer_character_input: false,
                    })
                } else {
                    gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke })
                });
            }
            // The host's next frame.
            self.model(&|model| {
                model.take_hud_request();
                model.tick();
            });
        }

        pub fn press(&mut self, by: WayIn, shortcut: Shortcut) {
            self.hear(by, shortcut, true, false);
        }

        pub fn repeat(&mut self, by: WayIn, shortcut: Shortcut) {
            self.hear(by, shortcut, true, true);
        }

        pub fn let_go(&mut self, by: WayIn, shortcut: Shortcut) {
            self.hear(by, shortcut, false, false);
        }

        /// Whether the window takes the platform's repeat of `shortcut`, whose press it never got.
        pub fn takes_a_repeat(&mut self, shortcut: Shortcut) -> bool {
            self.pads
                .repeats
                .heard(&shortcut.raw(WayIn::Mac, true, true));
            let taken = self
                .cx
                .update_window(self.window, |_, window, app| {
                    let event = gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: Keystroke::parse(shortcut.keys).unwrap(),
                        is_held: true,
                        prefer_character_input: false,
                    });
                    !window.dispatch_event(event, app).propagate
                })
                .unwrap();
            // Let go, or the mark would stand for a host that marks nothing (`WayIn::Linux`).
            self.pads
                .repeats
                .heard(&shortcut.raw(WayIn::Mac, false, false));
            self.frames();
            taken
        }

        /// The palette over the frame: how often a key moved its selection, if it is open.
        pub fn palette_moves(&mut self) -> Option<u64> {
            self.view(|view| match view.model.screen() {
                Screen::Frame(frame) => frame.palette.map(|palette| palette.moves),
                _ => None,
            })
        }

        /// How often the input was asked for the game.
        pub fn engages(&self) -> u32 {
            self.pads.engages.get()
        }

        pub fn has_the_focus(&mut self, id: impl Into<SharedString>) -> bool {
            let id: SharedString = id.into();
            self.cx
                .update_window(self.window, |_, window, app| {
                    Button::focus_handle_for(id, app).is_focused(window)
                })
                .unwrap()
        }

        pub fn end_has_the_focus(&mut self) -> bool {
            self.has_the_focus(elements::HUD_EXIT)
        }

        /// The ring the last frame drew.
        pub fn ring(&mut self) -> screens::Ring {
            self.view(|view| view.ring.clone())
        }

        /// The last frame drew the ring on `id`.
        pub fn ring_on(&mut self, id: &str) -> bool {
            let ring = self.ring();
            ring.visible && ring.focused.as_deref() == Some(id)
        }

        /// The last frame drew the ring on End session.
        pub fn ring_on_end(&mut self) -> bool {
            self.ring_on(elements::HUD_EXIT)
        }

        fn input(&mut self, event: gpui::PlatformInput) {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(event, app);
                })
                .unwrap();
            self.cx.run_until_parked();
        }

        /// `key` goes down; `repeat`: as the platform's repeat of a key that is held.
        pub fn down(&mut self, key: &str, repeat: bool) {
            self.input(gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: repeat,
                prefer_character_input: false,
            }));
            self.frames();
        }

        /// `key` is let go.
        pub fn up(&mut self, key: &str) {
            self.input(gpui::PlatformInput::KeyUp(gpui::KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            }));
            self.frames();
        }

        /// `key` pressed and let go.
        pub fn key(&mut self, key: &str) {
            self.down(key, false);
            self.up(key);
        }

        /// The window stops being the active one, with whatever key is down, and comes back.
        pub fn window_leaves_and_comes_back(&mut self) {
            for away in [true, false] {
                let view = self.view.clone();
                self.cx.update(|app| {
                    view.update(app, |view, cx| {
                        view.away = away;
                        cx.notify();
                    })
                    .unwrap();
                });
                self.frames();
            }
        }

        /// The model's waits pass, through the hosts' own `GpuiHost`: its poll reads the controller,
        /// and what that asks of the UI is carried out as the events are drained, before any
        /// frame. No frame is drawn here.
        pub fn poll(&mut self) {
            let waiting: Vec<Job> = self.polls.waiting.borrow_mut().drain(..).collect();
            assert!(!waiting.is_empty(), "the model's poll runs");
            for job in waiting {
                self.polls
                    .real
                    .borrow()
                    .as_ref()
                    .expect("the window's host")
                    .after(Duration::ZERO, job);
            }
            self.cx.run_until_parked();
        }

        /// The controller's `button` goes down and is let go: one reading for each, with the one
        /// frame the press asks for drawn in between.
        pub fn pad(&mut self, button: GamepadButton) {
            self.pads.pad.borrow_mut().buttons[button as usize] = 1.0;
            self.poll();
            self.frames();
            *self.pads.pad.borrow_mut() = GamepadSnapshot::new(1);
            self.poll();
            self.frames();
        }

        /// A controller's input given to the model with no poll, and carried out after the next
        /// frame: the way a command takes when the screen has changed under it.
        pub fn pad_after_the_frame(&mut self, input: UiInput) {
            self.model(&|model| {
                model.ui_input(input);
                assert!(model.has_ui_commands(), "the menu has the controller");
            });
        }

        /// A mouse button, or a finger, down and up at `position`.
        pub fn click(&mut self, position: gpui::Point<gpui::Pixels>) {
            let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
            self.input(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
            self.input(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }));
            self.frames();
        }

        /// The pointer moves a little, over the picture's lower part.
        pub fn pointer_moves(&mut self) {
            for y in [650.0, 640.0] {
                self.pointer_to(gpui::point(px(500.0), px(y)));
            }
        }

        /// The pointer moves to `position`.
        pub fn pointer_to(&mut self, position: gpui::Point<gpui::Pixels>) {
            self.input(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: gpui::Modifiers::default(),
            }));
            self.frames();
        }

        /// The pointer goes to the button `id` and clicks it.
        pub fn click_on(&mut self, id: &str) {
            let place = |id: &str| {
                photon::theme::placed(id)
                    .unwrap_or_else(|| panic!("{id} is drawn"))
                    .center()
            };
            self.pointer_to(place(id));
            // The Mac's bar names the chosen button beside the others, which stand elsewhere once
            // the ring has gone with the pointer's move.
            self.click(place(id));
        }

        /// `id` gets the focus with no input at all: what a screen reader's cursor asks of the
        /// toolkit (`Action::Focus`), and what any code may do.
        pub fn focus_with_no_input(&mut self, id: &'static str) {
            self.cx
                .update_window(self.window, |_, window, app| {
                    let handle = Button::focus_handle_for(id, app);
                    window.focus(&handle, app);
                })
                .unwrap();
            self.frames();
            assert!(self.has_the_focus(id));
        }

        pub fn focus_end_with_no_input(&mut self) {
            self.focus_with_no_input(elements::HUD_EXIT);
        }

        /// Tab until End session has the focus: the ring is on it then.
        pub fn tab_to_end(&mut self) {
            for _ in 0..40 {
                if self.end_has_the_focus() {
                    break;
                }
                self.key("tab");
            }
            assert!(self.end_has_the_focus(), "Tab gets to End session");
            assert!(
                self.ring_on_end(),
                "and the ring is on it: {:?}",
                self.ring()
            );
        }

        /// The controller's d-pad until End session has the focus.
        pub fn stick_to_end(&mut self) {
            for button in [GamepadButton::DpadRight, GamepadButton::DpadLeft] {
                for _ in 0..20 {
                    if self.end_has_the_focus() {
                        break;
                    }
                    self.pad(button);
                }
            }
            assert!(self.end_has_the_focus(), "the d-pad gets to End session");
            assert!(
                self.ring_on_end(),
                "and the ring is on it: {:?}",
                self.ring()
            );
        }

        /// Where the last frame drew End session.
        pub fn end_place(&mut self) -> gpui::Bounds<gpui::Pixels> {
            photon::theme::placed(elements::HUD_EXIT).expect("End session is drawn")
        }

        /// The places beside the menu's buttons, nearest to End session first: inside the box around
        /// all of them, and a little around it.
        pub fn places_beside_the_buttons(&mut self) -> Vec<gpui::Point<gpui::Pixels>> {
            let ids: Vec<String> = self.view(|view| {
                elements::elements(&view.model.screen())
                    .into_iter()
                    .map(|element| element.id)
                    .collect()
            });
            let buttons: Vec<gpui::Bounds<gpui::Pixels>> = ids
                .iter()
                .filter(|id| id.starts_with("hud.") || id.as_str() == elements::HUD_EXIT)
                .filter_map(|id| photon::theme::placed(id))
                .collect();
            let end = self.end_place();
            let around = buttons
                .iter()
                .fold(end, |all, button| all.union(button))
                .dilate(px(6.0));
            let (left, top) = (f32::from(around.left()), f32::from(around.top()));
            let (right, bottom) = (f32::from(around.right()), f32::from(around.bottom()));
            let mut places = Vec::new();
            let mut y = top;
            while y <= bottom {
                let mut x = left;
                while x <= right {
                    let place = gpui::point(px(x), px(y));
                    if !buttons
                        .iter()
                        .any(|button| button.dilate(px(2.0)).contains(&place))
                    {
                        places.push(place);
                    }
                    x += 3.0;
                }
                y += 3.0;
            }
            let far = |place: &gpui::Point<gpui::Pixels>| {
                let (dx, dy) = (
                    f32::from(place.x - end.center().x),
                    f32::from(place.y - end.center().y),
                );
                dx * dx + dy * dy
            };
            places.sort_by(|a, b| far(a).total_cmp(&far(b)));
            places
        }
    }

    /// `case` for each of `items`, every one tried and each in a process of its own. The kit keeps a
    /// button's focus handle for the whole process (`BUTTON_FOCUS_HANDLES`), so a second app in it
    /// is handed the first one's, and `view::ring` then finds no focused button: a test that opens
    /// two apps in one process cannot see a ring. `name` is the case as `CASES` lists it. The ones
    /// that failed, named together.
    pub fn each<T: std::fmt::Debug>(name: &str, items: &[T], case: impl Fn(&T)) {
        const ITEM: &str = "PHOTON_FRAME_KEYS_ITEM";
        if let Ok(chosen) = std::env::var(ITEM) {
            let index: usize = chosen.parse().expect("an index");
            return case(&items[index]);
        }
        let exe = std::env::current_exe().unwrap();
        let failed: Vec<&T> = items
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                let status = std::process::Command::new(&exe)
                    .arg(name)
                    .env(ITEM, index.to_string())
                    .status()
                    .unwrap();
                !status.success()
            })
            .map(|(_, item)| item)
            .collect();
        assert!(failed.is_empty(), "{name} failed for {failed:?}");
    }

    /// The ways into the fault: End session has the focus and the last frame drew no ring on it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Way {
        /// A screen reader's cursor on a touch screen.
        ReadersCursor,
        /// The focus given by code, with nothing pressed since the window opened.
        NoInput,
        /// Tab to it, then a click on an empty place of the menu.
        ClickBeside,
        /// Tab to it, then a pointer that moves.
        PointerMoves,
    }

    impl Way {
        pub const ALL: [Way; 4] = [
            Way::ReadersCursor,
            Way::NoInput,
            Way::ClickBeside,
            Way::PointerMoves,
        ];

        /// A session in which End session has the focus, unseen.
        pub fn session(self) -> Session {
            let mut session = Session::open(match self {
                Way::ReadersCursor => Kind::Touch,
                _ => Kind::Desktop,
            });
            match self {
                Way::ReadersCursor | Way::NoInput => session.focus_end_with_no_input(),
                Way::ClickBeside => {
                    session.tab_to_end();
                    let places = session.places_beside_the_buttons();
                    assert!(!places.is_empty(), "there is room beside the buttons");
                    let mut found = false;
                    for place in places.into_iter().take(400) {
                        session.click(place);
                        if !session.menu_open() {
                            break;
                        }
                        if session.end_has_the_focus() && !session.ring_on_end() {
                            found = true;
                            break;
                        }
                        // Not a place that leaves it so: back under the ring, and on.
                        session.tab_to_end();
                    }
                    assert!(
                        found,
                        "a click beside the buttons hides the ring and leaves the focus"
                    );
                }
                Way::PointerMoves => {
                    session.tab_to_end();
                    session.pointer_moves();
                }
            }
            assert!(session.menu_open(), "{self:?}: the menu is open");
            assert!(session.end_has_the_focus(), "{self:?}: the focus is there");
            assert!(!session.ring_on_end(), "{self:?}: no ring shows it");
            assert_eq!(session.ends(), 0);
            session
        }
    }
}

/// End session has the focus and nothing shows it: Return and Space show the ring and end nothing,
/// and the next press ends the session. By each way into it.
fn a_key_on_an_unseen_end_session_shows_the_ring_first() {
    use end_ring::{each, Way};
    let cases: Vec<(Way, &str)> = Way::ALL
        .into_iter()
        .flat_map(|way| ["enter", "space"].map(|key| (way, key)))
        .collect();
    each(
        "a_key_on_an_unseen_end_session_shows_the_ring_first",
        &cases,
        |&(way, key)| {
            let mut session = way.session();
            session.key(key);
            assert_eq!(session.ends(), 0, "{way:?}: {key} ends nothing");
            assert!(session.end_has_the_focus(), "{way:?}, {key}: it is chosen");
            assert!(
                session.ring_on_end(),
                "{way:?}, {key}: and the ring says so"
            );
            session.key(key);
            assert_eq!(session.ends(), 1, "{way:?}: the second {key} ends it");
        },
    );
}

/// The same for a controller's A, read by the model's poll on the hosts' own host: the press is
/// carried out as the poll's events are drained, before the frame that shows its ring, and with
/// that one frame between them the second press ends the session.
fn a_controllers_press_on_an_unseen_end_session_shows_the_ring_first() {
    use end_ring::{each, Way};
    use quasar_client_core::input::GamepadButton::South;
    each(
        "a_controllers_press_on_an_unseen_end_session_shows_the_ring_first",
        &Way::ALL,
        |&way| {
            let mut session = way.session();
            let frames = session.frames_drawn();
            session.pad(South);
            assert_eq!(session.ends(), 0, "{way:?}: A ends nothing");
            assert!(session.end_has_the_focus(), "{way:?}: it is chosen");
            assert!(session.ring_on_end(), "{way:?}: and the ring says so");
            assert_eq!(
                session.frames_drawn(),
                frames + 1,
                "{way:?}: one frame, the one that shows the ring"
            );
            session.pad(South);
            assert_eq!(session.ends(), 1, "{way:?}: the second A ends it");
            assert_eq!(
                session.carried_out_late(),
                0,
                "{way:?}: both were carried out as the poll was drained"
            );
        },
    );
}

/// A controller's press that is carried out after the frame, as when the screen changed under it:
/// the same two presses.
fn a_controllers_press_after_its_frame_shows_the_ring_first() {
    use end_ring::{each, Way};
    use photon::model::ui_input::UiInput;
    each(
        "a_controllers_press_after_its_frame_shows_the_ring_first",
        &[Way::NoInput, Way::ReadersCursor],
        |&way| {
            let mut session = way.session();
            session.pad_after_the_frame(UiInput::Activate);
            assert_eq!(session.ends(), 0, "{way:?}: A ends nothing");
            assert!(session.ring_on_end(), "{way:?}: and the ring says so");
            session.pad_after_the_frame(UiInput::Activate);
            assert_eq!(session.ends(), 1, "{way:?}: the second A ends it");
            assert!(session.carried_out_late() >= 2, "after the frame");
        },
    );
}

/// With the ring on End session, and brought there by a move, one press ends the session, as before:
/// after Tab, after the controller's d-pad (also where the ring was hidden until that move), and on
/// a TV, where the ring is always drawn.
fn under_the_ring_one_press_ends_the_session() {
    use end_ring::{each, Kind, Session};
    use quasar_client_core::input::GamepadButton::{DpadRight, South};
    let cases = [
        "Return after Tab",
        "Space after Tab",
        "Return after the d-pad",
        "A after the d-pad",
        "A after one move with the ring hidden",
        "Return on a TV",
    ];
    each(
        "under_the_ring_one_press_ends_the_session",
        &cases,
        |&case| {
            let mut session = Session::open(match case {
                "Return on a TV" => Kind::Tv,
                _ => Kind::Desktop,
            });
            match case {
                "Return after Tab" | "Space after Tab" => session.tab_to_end(),
                "Return after the d-pad" | "A after the d-pad" => session.stick_to_end(),
                // The button before End session has the focus and nothing shows it; the d-pad's
                // one step is carried out before the frame that first draws the ring, on End.
                "A after one move with the ring hidden" => {
                    session.focus_with_no_input(elements::HUD_FULLSCREEN);
                    assert!(!session.ring().visible, "no ring yet");
                    let frames = session.frames_drawn();
                    session.pad(DpadRight);
                    assert!(session.end_has_the_focus(), "one step to End session");
                    assert!(session.ring_on_end(), "and the ring is on it");
                    assert_eq!(session.frames_drawn(), frames + 1, "in one frame");
                    assert_eq!(session.carried_out_late(), 0, "as the poll was drained");
                }
                // A remote's first step, from the picture, which wears no ring.
                "Return on a TV" => {
                    session.focus_with_no_input(elements::SESSION_VIDEO);
                    session.focus_end_with_no_input();
                    assert!(session.ring_on_end(), "a TV draws the ring with no key");
                }
                _ => unreachable!(),
            }
            assert_eq!(session.ends(), 0);
            match case {
                "Space after Tab" => session.key("space"),
                "A after the d-pad" | "A after one move with the ring hidden" => session.pad(South),
                _ => session.key("enter"),
            }
            assert_eq!(session.ends(), 1, "{case}: one press");
        },
    );
}

/// A key that presses nothing shows the ring where the focus was left, and does not make the next
/// press count: W for the game, then Space, ends nothing.
fn a_key_for_the_game_does_not_arm_end_session() {
    use end_ring::{each, Way};
    each(
        "a_key_for_the_game_does_not_arm_end_session",
        &Way::ALL,
        |&way| {
            let mut session = way.session();
            session.key("w");
            assert!(session.ring_on_end(), "{way:?}: W shows where the focus is");
            assert_eq!(session.ends(), 0);
            // The game goes on, and frames with it.
            for _ in 0..3 {
                session.model(&|model| {
                    model.tick();
                });
            }
            session.key("space");
            assert_eq!(session.ends(), 0, "{way:?}: Space after W ends nothing");
            session.key("space");
            assert_eq!(session.ends(), 1, "{way:?}: the second Space does");
        },
    );
}

/// The menu closed, by Escape or by the mouse on its Close button: the focus rests on the bar's
/// Menu button, not on End session, and the keys that come next for the game end nothing.
fn a_closed_menu_leaves_the_next_keys_nothing_to_end() {
    use end_ring::{each, Kind, Session};
    each(
        "a_closed_menu_leaves_the_next_keys_nothing_to_end",
        &["Escape", "the mouse"],
        |&way| {
            let mut session = Session::open(Kind::Desktop);
            match way {
                "Escape" => session.key("escape"),
                _ => session.click_on(elements::HUD_CLOSE),
            }
            session.rest();
            assert!(!session.menu_open(), "{way}: the menu is closed");
            assert!(
                session.has_the_focus(elements::HUD_MENU),
                "{way}: the focus rests on the Menu button"
            );
            assert!(!session.end_has_the_focus());
            for key in ["w", "space", "enter", "space"] {
                session.key(key);
                session.rest();
                assert_eq!(session.ends(), 0, "{way}: {key} ends nothing");
            }
        },
    );
}

/// End session keeps the focus only while it is drawn, and only for its own session. Out of sight
/// (the input captured) or with another session in its place, the focus goes to the picture, on
/// every form, and the keys that come next for the game end nothing.
fn end_session_out_of_sight_gives_up_the_focus() {
    use end_ring::{each, Kind, Session};
    let cases = [
        (Kind::Desktop, "captured and released"),
        (Kind::Desktop, "another session, the menu closed"),
        (Kind::Desktop, "another session, the menu open"),
        (Kind::Touch, "captured and released"),
        (Kind::Touch, "another session, the menu open"),
    ];
    each(
        "end_session_out_of_sight_gives_up_the_focus",
        &cases,
        |&(kind, case)| {
            let mut session = Session::open(kind);
            // On the picture on every form: the game took the input, or the session is another.
            let rest = elements::SESSION_VIDEO;
            // End session has the focus, chosen under the ring: in the open menu, or on the bar
            // at rest, one step back from its Menu button.
            if kind == Kind::Desktop && case != "another session, the menu open" {
                session.close_menu();
                session.key("shift-tab");
                assert!(session.end_has_the_focus(), "one step back from Menu");
                assert!(session.ring_on_end());
            } else {
                session.tab_to_end();
            }
            match case {
                "captured and released" => {
                    session.capture(true);
                    assert!(
                        !session.ring_on_end(),
                        "{kind:?}, {case}: the bar is hidden"
                    );
                    assert!(
                        session.has_the_focus(rest),
                        "{kind:?}, {case}: out of sight the focus goes to the picture"
                    );
                    session.capture(false);
                }
                _ => session.replaced_by(1),
            }
            assert!(
                !session.end_has_the_focus(),
                "{kind:?}, {case}: the focus is not on End session"
            );
            assert!(
                session.has_the_focus(rest),
                "{kind:?}, {case}: it is on the picture"
            );
            assert!(!session.ring_on_end());
            for key in ["space", "enter", "space"] {
                session.key(key);
                session.rest();
                assert_eq!(session.ends(), 0, "{kind:?}, {case}: {key} ends nothing");
            }
        },
    );
}

/// A key that arrives before the next frame is drawn, right after the menu opened or closed, as a
/// pilot sends it: the frame is drawn for that key, and the focus that rested on the bar's chevron
/// (Menu at rest, Close while open: one button with two names) is still on it, so the key has the
/// session's menu around it. The plan's own steps: summon, a section, Escape, Escape.
fn a_key_with_no_frame_after_the_menu_changes_still_counts() {
    use end_ring::{each, Kind, Session};
    use photon::model::hud::HudTab;
    each(
        "a_key_with_no_frame_after_the_menu_changes_still_counts",
        &["the menu opens, Escape", "the menu closes, Space"],
        |&case| {
            let mut session = Session::open(Kind::Desktop);
            match case {
                "the menu opens, Escape" => {
                    session.close_menu();
                    let stats = elements::hud_tab(HudTab::Stats);
                    session.at_once(
                        &|model| {
                            model.hud_summon().unwrap();
                            model.activate(&stats).unwrap();
                            assert!(matches!(model.screen(), Screen::Session(_)));
                        },
                        "escape",
                    );
                    session.rest();
                    assert_eq!(session.level(), "bar", "the first Escape: shelf to bar");
                    session.key("escape");
                    session.rest();
                    assert_eq!(session.level(), "pill", "the second: bar to rest");
                    assert_eq!(session.ends(), 0);
                }
                _ => {
                    session.focus_with_no_input(elements::HUD_CLOSE);
                    session.at_once(&|model| model.hud_summon().unwrap(), "space");
                    session.rest();
                    assert!(
                        session.menu_open(),
                        "Space on the chevron, now Menu, opens the menu again"
                    );
                    assert_eq!(session.ends(), 0);
                }
            }
        },
    );
}

/// A KNOWN FAULT, #511: the menu opens and a key follows before the next frame, as a pilot sends them,
/// while the focus is on the picture, where it rests once the game has had the input. The key is
/// lost: Escape closes nothing, and an arrow or Tab leaves the focus on the menu's first control,
/// where the host puts it after that frame. The case passes while that is so, and fails when a key
/// counts, so that nobody forgets to turn it round.
///
/// With one frame between them the same steps count, which is what `photon-e2e`'s `hud` scenario
/// waits for.
fn a_key_in_the_frame_that_opens_the_menu_is_lost_a_known_fault() {
    use end_ring::{each, Kind, Session};
    use photon::model::hud::HudTab;
    let cases = [
        ("the menu", "escape"),
        ("the menu", "right"),
        ("the menu", "tab"),
        ("its Stats section", "escape"),
        ("its Stats section, one frame before the key", "escape"),
    ];
    each(
        "a_key_in_the_frame_that_opens_the_menu_is_lost_a_known_fault",
        &cases,
        |&(opens, key)| {
            let mut session = Session::open(Kind::Desktop);
            session.close_menu();
            session.capture(true);
            session.capture(false);
            session.rest();
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::SESSION_VIDEO),
                "the focus rests on the picture"
            );
            let stats = elements::hud_tab(HudTab::Stats);
            let open = |model: &mut photon::model::AppModel| {
                model.hud_summon().unwrap();
                if opens != "the menu" {
                    model.activate(&stats).unwrap();
                }
            };
            if opens.ends_with("one frame before the key") {
                session.model_alone(&open);
                session.one_frame();
                assert_eq!(session.level(), "shelf");
                for level in ["bar", "pill"] {
                    session.key(key);
                    session.rest();
                    assert_eq!(
                        session.level(),
                        level,
                        "with a frame between, Escape counts"
                    );
                }
                return;
            }
            session.at_once(&open, key);
            session.rest();
            let (level, focus) = (session.level(), session.focus_drawn_on());
            println!("{opens}, {key}: {level}, the focus on {focus:?}");
            let opened = if opens == "the menu" { "bar" } else { "shelf" };
            let first = elements::hud_tab(HudTab::Games);
            let lost = level == opened && (key == "escape" || focus.as_deref() == Some(&*first));
            assert!(
                lost,
                "THE KNOWN FAULT #511 IS GONE, or has changed: {key} in the frame that opens {opens} \
                 counted ({level}, the focus on {focus:?}). If it is repaired, say here that the \
                 key counts, drop \"a known fault\" from the name, take the wait before the first \
                 Escape out of `hud_escape` in `e2e/src/worker.rs`, and let the stand-in in \
                 `e2e/src/worker_escape_tests.rs` count a key before a frame has shown the menu."
            );
            assert_eq!(session.ends(), 0);
        },
    );
}

/// A person's key, one frame after the menu opened by its shortcut or by a click on Menu: Escape,
/// an arrow and Tab all count.
fn a_key_one_frame_after_the_menu_opens_counts() {
    use end_ring::{each, Kind, Session};
    use photon::model::hud::HudTab;
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases: Vec<(&str, &str)> = ["the shortcut", "a click on Menu"]
        .into_iter()
        .flat_map(|way| ["escape", "right", "tab"].map(|key| (way, key)))
        .collect();
    each(
        "a_key_one_frame_after_the_menu_opens_counts",
        &cases,
        |&(way, key)| {
            let mut session = Session::open(Kind::Desktop);
            session.close_menu();
            let frames = session.frames_drawn();
            let down = |keystroke: Keystroke| {
                gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                })
            };
            match way {
                "the shortcut" => {
                    let chord = keystroke(Chord::HudSummon, Os::MacOs).unwrap();
                    session.input_alone(down(Keystroke::parse(&chord).unwrap()));
                }
                // A mouse gets to the button before it clicks; the ring goes as it moves, and the
                // Mac's bar, which names the chosen button, stands differently then.
                _ => {
                    let place = || {
                        photon::theme::placed(elements::HUD_MENU)
                            .expect("Menu is drawn")
                            .center()
                    };
                    session.pointer_to(place());
                    let at = place();
                    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
                    session.input_alone(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }));
                    session.input_alone(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                        button,
                        position: at,
                        modifiers,
                        click_count: 1,
                    }));
                }
            }
            session.one_frame();
            assert!(session.menu_open(), "{way}: the menu is open");
            let between = session.frames_drawn() - frames;
            println!("{way}, {key}: {between} frame(s) between the summon and the key");
            let games = elements::hud_tab(HudTab::Games);
            assert!(
                session.has_the_focus(games.clone()),
                "{way}: the focus is on the first section"
            );
            session.input_alone(down(Keystroke::parse(key).unwrap()));
            session.rest();
            match key {
                "escape" => assert_eq!(session.level(), "pill", "{way}: Escape closes the bar"),
                _ => {
                    assert!(session.menu_open(), "{way}: {key} leaves the menu open");
                    assert!(
                        !session.has_the_focus(games),
                        "{way}: {key} moves the focus on from the first section"
                    );
                }
            }
        },
    );
}

/// A section closes back to the bar while a control inside it has the focus: the focus goes to the
/// section's own button, and the keys that follow have a place. Escape closes the bar, an arrow and
/// Tab go on from that button. By Escape, by a press on the section's button, and by a
/// controller's B.
fn a_section_that_closes_leaves_the_keys_a_place() {
    use end_ring::{each, Kind, Session};
    use photon::model::hud::HudTab;
    use quasar_client_core::input::GamepadButton;
    let cases = [
        (Kind::Desktop, "Escape", "escape"),
        (Kind::Desktop, "Escape", "right"),
        (Kind::Desktop, "Escape", "tab"),
        (Kind::Touch, "Escape", "escape"),
        (Kind::Tv, "Escape", "right"),
        (Kind::Desktop, "its button pressed", "escape"),
        (Kind::Desktop, "a controller's B", "escape"),
    ];
    each(
        "a_section_that_closes_leaves_the_keys_a_place",
        &cases,
        |&(kind, way, key)| {
            let mut session = Session::open(kind);
            let stats = elements::hud_tab(HudTab::Stats);
            session.model(&|model| model.activate(&stats).unwrap());
            session.rest();
            assert_eq!(session.level(), "shelf", "the section is open");
            assert!(session.has_the_focus(stats.clone()), "on its button");
            session.key("down");
            let inside = session.focus_drawn_on();
            assert!(
                inside.as_ref().is_some_and(|id| *id != stats),
                "{kind:?}: Down goes to a control inside the section: {inside:?}"
            );
            match way {
                "Escape" => session.key("escape"),
                "its button pressed" => session.model(&|model| model.activate(&stats).unwrap()),
                _ => session.pad(GamepadButton::East),
            }
            session.rest();
            assert_eq!(
                session.level(),
                "bar",
                "{kind:?}, {way}: the section is closed"
            );
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(stats.as_str()),
                "{kind:?}, {way}: the focus is on the section's button"
            );
            session.key(key);
            session.rest();
            if key != "escape" {
                assert!(
                    session.has_the_focus(elements::hud_tab(HudTab::Display)),
                    "{kind:?}, {way}: {key} goes on to the next section's button"
                );
            }
            if key == "escape" {
                assert!(!session.menu_open(), "{kind:?}, {way}: the menu is closed");
            }
        },
    );
}

/// The bar hidden at rest (the account shows it only when summoned): the focus the closed menu
/// asked for is on a button no frame draws. The picture takes it, and the summon shortcut opens the
/// menu.
fn the_summon_shortcut_opens_a_bar_that_is_hidden_at_rest() {
    use end_ring::{Kind, Session};
    use photon::model::hud::HudTab;
    use photon::platform::keys::{keystroke, Chord, Os};
    let mut session = Session::open(Kind::Desktop);
    session.hide_the_bar_at_rest();
    session.key("escape");
    session.rest();
    assert!(!session.menu_open(), "Escape closes the menu");
    assert_eq!(
        session.level(),
        "hidden",
        "nothing of the bar is drawn at rest"
    );
    assert_eq!(
        session.focus_drawn_on().as_deref(),
        Some(elements::SESSION_VIDEO),
        "at rest the focus is on the picture"
    );
    session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
    session.rest();
    assert!(session.menu_open(), "the shortcut opens the menu");
    assert!(
        session.has_the_focus(elements::hud_tab(HudTab::Games)),
        "and the menu's first button has the focus, as the model asked"
    );
}

/// A control goes while it has the focus: a banner that is pressed away (by a click, which gives
/// it the focus as it goes, or with the focus given to it first), or what had the focus on the
/// frame as a session starts. The keys have a place in the frames that follow: the open menu's
/// first button; at rest the picture, not the bar's Menu button, though that is drawn. Space and
/// Return do nothing there and end nothing, and the shortcut opens the menu, by the keyboard
/// alone from the session's first frame. Where the host finds a key its place as the key comes
/// (a touch screen), no control is given the focus unasked, and the shortcut opens the menu all
/// the same.
fn a_control_that_goes_leaves_the_keys_a_place() {
    use end_ring::{each, Kind, Session};
    use photon::model::hud::HudTab;
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        (Kind::Desktop, "a banner clicked", "at rest"),
        (Kind::Desktop, "a banner", "at rest"),
        (Kind::Desktop, "a banner", "the menu open"),
        (Kind::Tv, "a banner", "the menu open"),
        (Kind::Touch, "a banner", "at rest"),
        (Kind::Desktop, "a session that starts", "at rest"),
    ];
    each(
        "a_control_that_goes_leaves_the_keys_a_place",
        &cases,
        |&(kind, way, menu)| {
            let rest = menu == "at rest";
            let banner = way != "a session that starts";
            let mut session = if banner {
                Session::open(kind)
            } else {
                Session::started(kind)
            };
            if rest && banner {
                session.key("escape");
                session.rest();
                assert!(!session.menu_open(), "Escape closes the menu");
            }
            if banner {
                session.raise_the_banner();
                if way == "a banner clicked" {
                    session.click_on(elements::HUD_ALERT_DISMISS);
                } else {
                    session.focus_with_no_input(elements::HUD_ALERT_DISMISS);
                    session.model(&|model| model.activate(elements::HUD_ALERT_DISMISS).unwrap());
                }
                session.rest();
                assert!(
                    !session.draws(elements::HUD_ALERT_DISMISS),
                    "the banner is gone"
                );
            }
            let games = elements::hud_tab(HudTab::Games);
            let place = session.focus_drawn_on();
            println!("{kind:?}, {way}, {menu}: the focus is drawn on {place:?}");
            match (kind, rest) {
                (Kind::Touch, _) => assert_eq!(place, None, "no control is chosen unasked"),
                (_, true) => {
                    assert!(session.draws(elements::HUD_MENU), "the bar's Menu is drawn");
                    assert_eq!(place.as_deref(), Some(elements::SESSION_VIDEO));
                }
                (_, false) => assert_eq!(place.as_deref(), Some(games.as_str())),
            }
            match (kind, rest) {
                (Kind::Touch, _) => {
                    session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
                    session.rest();
                    assert!(session.menu_open(), "{way}: the shortcut opens the menu");
                }
                (_, true) => {
                    for key in ["space", "enter"] {
                        session.key(key);
                        session.rest();
                        assert!(
                            !session.menu_open(),
                            "{kind:?}, {way}: {key} is no one's on the picture"
                        );
                        assert_eq!(session.ends(), 0, "{kind:?}, {way}: {key} ends nothing");
                    }
                    session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
                    session.rest();
                    assert!(
                        session.menu_open(),
                        "{kind:?}, {way}: the shortcut opens the menu"
                    );
                }
                (_, false) => {
                    session.key("right");
                    let next = session.focus_drawn_on();
                    assert!(
                        next.as_ref().is_some_and(|id| *id != games),
                        "{kind:?}, {way}: the arrow goes on from the first button: {next:?}"
                    );
                    session.key("escape");
                    session.rest();
                    assert!(
                        !session.menu_open(),
                        "{kind:?}, {way}: Escape closes the menu"
                    );
                }
            }
        },
    );
}

/// A session whose menu nobody opened, and the input comes back to the person with no click (the
/// window was left and come back to). The keys that walk from the bar's Menu button to End session
/// and press it are meant for the game: Shift+Tab, Space and Return end nothing and open nothing,
/// since the focus that was lost is on the picture. The shortcut opens the menu all the same.
///
/// The control has the focus on Menu, where the menu's own closing rests it: there the same keys
/// do end the session, so the count is one that rises.
fn keys_meant_for_the_game_end_no_session_that_was_left_alone() {
    use end_ring::{each, Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        "a session that starts",
        "a session launched under its loader",
        "the control: the focus on Menu",
    ];
    each(
        "keys_meant_for_the_game_end_no_session_that_was_left_alone",
        &cases,
        |&way| {
            let control = way == "the control: the focus on Menu";
            let mut session = if way == "a session launched under its loader" {
                Session::launched(Kind::Desktop)
            } else {
                Session::started(Kind::Desktop)
            };
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::SESSION_VIDEO),
                "{way}: on the picture from the first frame"
            );
            session.capture(true);
            assert!(
                !session.draws(elements::HUD_MENU),
                "{way}: captured, no bar"
            );
            session.capture(false);
            session.rest();
            assert!(session.draws(elements::HUD_MENU), "{way}: the bar is back");
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::SESSION_VIDEO),
                "{way}: given back, the focus is on the picture"
            );
            if control {
                session.focus_with_no_input(elements::HUD_MENU);
            }
            for key in ["shift-tab", "space", "enter"] {
                session.key(key);
                if control {
                    // Its session may be over by now.
                    continue;
                }
                session.rest();
                assert_eq!(session.ends(), 0, "{way}: {key} ends nothing");
                assert!(!session.menu_open(), "{way}: {key} opens nothing");
                assert_eq!(
                    session.focus_drawn_on().as_deref(),
                    Some(elements::SESSION_VIDEO),
                    "{way}: {key} moves nothing"
                );
            }
            if control {
                assert!(
                    session.ends() > 0,
                    "from Menu the same keys end the session"
                );
                return;
            }
            session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
            session.rest();
            assert!(session.menu_open(), "{way}: the shortcut opens the menu");
            assert_eq!(session.ends(), 0, "{way}");
        },
    );
}

/// The focus is on the bar, where the model put it or a person's own keys did: on Menu after the
/// menu was opened and closed once, on End session one step back from there, or in the open menu.
/// Then the game takes the input, and it comes back with no click (the window was left and come
/// back to). Shift+Tab, Space and Return, meant for the game, end nothing and open nothing: as
/// the game took the input the focus went to the picture. The shortcut opens the menu.
///
/// The control never gives the game the input: the focus stays on Menu, Space opens the menu, and
/// Shift+Tab and Space end the session, by a person's own keys.
fn keys_meant_for_the_game_end_no_session_after_the_game_had_the_input() {
    use end_ring::{each, Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        "the menu closed once",
        "End session had the focus",
        "the menu open as the game takes the input",
        "the control: the game never takes the input",
    ];
    each(
        "keys_meant_for_the_game_end_no_session_after_the_game_had_the_input",
        &cases,
        |&way| {
            let control = way == "the control: the game never takes the input";
            let mut session = Session::open(Kind::Desktop);
            match way {
                "the menu open as the game takes the input" => {}
                "End session had the focus" => {
                    session.close_menu();
                    session.key("shift-tab");
                    assert!(session.end_has_the_focus(), "one step back from Menu");
                }
                _ => session.close_menu(),
            }
            if control {
                session.key("space");
                session.rest();
                assert!(session.menu_open(), "Space on Menu opens the menu");
                session.close_menu();
                session.key("shift-tab");
                session.key("space");
                assert_eq!(session.ends(), 1, "a person's own two keys end it");
                return;
            }
            session.capture(true);
            assert!(
                !session.draws(elements::HUD_MENU),
                "{way}: captured, no bar"
            );
            assert!(!session.menu_open(), "{way}: captured, no menu");
            assert!(
                session.has_the_focus(elements::SESSION_VIDEO),
                "{way}: the game has the input, and the focus is on the picture"
            );
            session.capture(false);
            session.rest();
            assert!(session.draws(elements::HUD_MENU), "{way}: the bar is back");
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::SESSION_VIDEO),
                "{way}: given back, the focus is on the picture"
            );
            for key in ["shift-tab", "space", "enter"] {
                session.key(key);
                session.rest();
                assert_eq!(session.ends(), 0, "{way}: {key} ends nothing");
                assert!(!session.menu_open(), "{way}: {key} opens nothing");
                assert_eq!(
                    session.focus_drawn_on().as_deref(),
                    Some(elements::SESSION_VIDEO),
                    "{way}: {key} moves nothing"
                );
            }
            session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
            session.rest();
            assert!(session.menu_open(), "{way}: the shortcut opens the menu");
            assert_eq!(session.ends(), 0, "{way}");
        },
    );
}

/// A session that takes another's place with no screen between them (a resume that starts again
/// behind its loader): nobody opened its menu, and the focus is on the picture, wherever it was in
/// the old one. Shift+Tab, Space and Return, meant for the game, end
/// nothing and open nothing, at once and after the game had the input and gave it back with no
/// click. The shortcut opens the menu.
fn keys_meant_for_the_game_end_no_session_that_took_anothers_place() {
    use end_ring::{each, Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        ("the focus was on Menu", "at once"),
        ("the focus was on Menu", "after the game had the input"),
        ("the focus was on the picture", "at once"),
        (
            "the focus was on the picture",
            "after the game had the input",
        ),
    ];
    each(
        "keys_meant_for_the_game_end_no_session_that_took_anothers_place",
        &cases,
        |&(before, then)| {
            let mut session = if before == "the focus was on Menu" {
                let mut session = Session::open(Kind::Desktop);
                session.close_menu();
                session
            } else {
                Session::started(Kind::Desktop)
            };
            session.replaced_by(1);
            session.rest();
            assert_eq!(
                session.focus_drawn_on().as_deref(),
                Some(elements::SESSION_VIDEO),
                "{before}: the new session has the focus on its picture"
            );
            if then == "after the game had the input" {
                session.capture(true);
                session.capture(false);
                session.rest();
            }
            assert!(
                session.draws(elements::HUD_MENU),
                "{before}, {then}: the bar"
            );
            for key in ["shift-tab", "space", "enter"] {
                session.key(key);
                session.rest();
                assert_eq!(session.ends(), 0, "{before}, {then}: {key} ends nothing");
                assert!(
                    !session.menu_open(),
                    "{before}, {then}: {key} opens nothing"
                );
                assert_eq!(
                    session.focus_drawn_on().as_deref(),
                    Some(elements::SESSION_VIDEO),
                    "{before}, {then}: {key} moves nothing"
                );
            }
            session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
            session.rest();
            assert!(
                session.menu_open(),
                "{before}, {then}: the shortcut opens the menu"
            );
        },
    );
}

/// Once the game has had the input in a session, a menu that closes rests the focus on the picture,
/// not on the bar's Menu button, however it was opened and however often: Shift+Tab, Space and
/// Return, meant for the game, end nothing and open nothing, and the shortcut opens the menu
/// again. The game had the input where the model saw the capture, and where the menu's shortcut,
/// game input's own request or Show Stats gave the input back before any refresh had seen it.
///
/// The control is a session the game never had: its closing menu rests the focus on Menu, each
/// time, and Space opens the menu from there.
fn a_closing_menu_rests_the_focus_on_the_picture_once_the_game_had_the_input() {
    use end_ring::{each, Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        "the game had the input and gave it back: the menu opened and closed twice",
        "the shortcut while the game has the input",
        "the shortcut before the model saw the capture",
        "the game's own request",
        "the game's own request before the model saw the capture",
        "the game's own request with the menu open, before the model saw the capture",
        "Show Stats before the model saw the capture",
        "the control: a session the game never had",
    ];
    each(
        "a_closing_menu_rests_the_focus_on_the_picture_once_the_game_had_the_input",
        &cases,
        |&way| {
            let summon = keystroke(Chord::HudSummon, Os::MacOs).unwrap();
            let mut session = Session::open(Kind::Desktop);
            if way != "the game's own request with the menu open, before the model saw the capture"
            {
                session.close_menu();
            }
            // How the menu is closed, by turns.
            let mut closings = ["the shortcut", "Escape"].into_iter().cycle();
            let mut close = |session: &mut Session| {
                assert!(session.menu_open(), "{way}: the menu is open");
                let by = closings.next().unwrap();
                while session.menu_open() {
                    match by {
                        "Escape" => session.key("escape"),
                        _ => session.key(&summon),
                    }
                    session.rest();
                }
                by
            };
            if way == "the control: a session the game never had" {
                for _ in 0..2 {
                    session.key(&summon);
                    session.rest();
                    let by = close(&mut session);
                    assert_eq!(
                        session.focus_drawn_on().as_deref(),
                        Some(elements::HUD_MENU),
                        "closed by {by}: the focus rests on Menu"
                    );
                }
                session.key("space");
                session.rest();
                assert!(session.menu_open(), "Space on Menu opens the menu");
                return;
            }
            match way {
                "the game had the input and gave it back: the menu opened and closed twice" => {
                    session.capture(true);
                    session.capture(false);
                    session.rest();
                    session.key(&summon);
                }
                "the shortcut while the game has the input" => {
                    session.capture(true);
                    session.key(&summon);
                }
                "the shortcut before the model saw the capture" => {
                    session.capture_unseen();
                    session.key(&summon);
                }
                "the game's own request" => {
                    session.capture(true);
                    session.the_game_asks_for_the_menu();
                }
                "Show Stats before the model saw the capture" => {
                    session.capture_unseen();
                    session.show_stats();
                }
                _ => {
                    session.capture_unseen();
                    session.the_game_asks_for_the_menu();
                }
            }
            session.rest();
            // Twice: the second menu is opened with the input released and no click between.
            for time in ["the first time", "the second time"] {
                let by = close(&mut session);
                assert_eq!(
                    session.focus_drawn_on().as_deref(),
                    Some(elements::SESSION_VIDEO),
                    "{way}, closed by {by} {time}: the focus rests on the picture"
                );
                for key in ["shift-tab", "space", "enter"] {
                    session.key(key);
                    session.rest();
                    assert_eq!(session.ends(), 0, "{way}, {time}: {key} ends nothing");
                    assert!(!session.menu_open(), "{way}, {time}: {key} opens nothing");
                }
                session.key(&summon);
                session.rest();
                assert!(
                    session.menu_open(),
                    "{way}, {time}: the shortcut opens the menu"
                );
            }
            assert_eq!(session.ends(), 0);
        },
    );
}

/// After playing, with the focus on the picture: Tab or Shift+Tab, once to three times, and then
/// Space and Return, all meant for the game, end nothing, open nothing and leave the focus where it
/// is. The session's shortcuts work after each of them: the one for the input asks for it, and the
/// menu's opens the menu and closes it. (In a browser the page keeps its own focus on the app
/// meanwhile: `keepTabInSession`, `shells/photon-web/web/startup.js`.)
fn the_sessions_shortcuts_work_after_tab_from_the_picture() {
    use end_ring::{each, Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let cases = [
        ("tab", 1),
        ("tab", 2),
        ("tab", 3),
        ("shift-tab", 1),
        ("shift-tab", 2),
        ("shift-tab", 3),
    ];
    each(
        "the_sessions_shortcuts_work_after_tab_from_the_picture",
        &cases,
        |&(tab, times)| {
            let summon = keystroke(Chord::HudSummon, Os::MacOs).unwrap();
            let release = keystroke(Chord::Release, Os::MacOs).unwrap();
            let mut session = Session::open(Kind::Desktop);
            session.close_menu();
            session.capture(true);
            session.capture(false);
            session.rest();
            // What is pressed after the Tabs, before the shortcuts are tried.
            for then in [&[][..], &["space"], &["enter"], &["space", "enter"]] {
                let at = format!("{tab} {times} times, then {then:?}");
                for key in std::iter::repeat_n(tab, times).chain(then.iter().copied()) {
                    session.key(key);
                    session.rest();
                    assert_eq!(session.ends(), 0, "{at}: {key} ends nothing");
                    assert!(!session.menu_open(), "{at}: {key} opens nothing");
                    assert_eq!(
                        session.focus_drawn_on().as_deref(),
                        Some(elements::SESSION_VIDEO),
                        "{at}: {key} moves nothing"
                    );
                }
                let asked = session.engages();
                session.key(&release);
                session.rest();
                assert_eq!(session.engages(), asked + 1, "{at}: the input is asked for");
                session.key(&summon);
                session.rest();
                assert!(session.menu_open(), "{at}: the shortcut opens the menu");
                session.key(&summon);
                session.rest();
                assert!(!session.menu_open(), "{at}: and closes it");
            }
            assert_eq!(session.ends(), 0);
        },
    );
}

/// One press of a session's shortcut is one action, however long the key is held (#497), on each
/// host's way to the UI. The case in the middle: the game has the input, so the press goes to core's
/// router, which gives the input back, and the repeats that follow are the UI's. The next press acts
/// at once, also where the release before it was not seen. Repeats whose press went to another
/// program do nothing, and the press after them acts.
fn a_held_shortcut_of_the_session_is_one_action() {
    use end_ring::{each, Kind, Session, Shortcut, WayIn};
    let cases = [
        (WayIn::Mac, true),
        (WayIn::Mac, false),
        (WayIn::Browser, true),
        (WayIn::Browser, false),
        (WayIn::Linux, true),
        (WayIn::Linux, false),
    ];
    each(
        "a_held_shortcut_of_the_session_is_one_action",
        &cases,
        |&(by, captured)| {
            let at = format!("{by:?}, the game has the input: {captured}");
            let mut session = Session::open(Kind::Desktop);
            session.close_menu();
            session.route_keys(captured);
            // How often each key repeats: an even and an odd number of actions would show.
            let held = 1..=5;

            if !captured && by != WayIn::Linux {
                for shortcut in [Shortcut::MENU, Shortcut::INPUT, Shortcut::STATS] {
                    session.repeat(by, shortcut);
                    assert!(
                        !session.menu_open(),
                        "{at}: {shortcut:?} held from elsewhere"
                    );
                    assert!(
                        !session.captured(),
                        "{at}: {shortcut:?} held from elsewhere"
                    );
                }
            }

            // The menu: pressed and let go, pressed with the release not seen, pressed again.
            for (time, open, seen) in [(1, true, true), (2, false, false), (3, true, true)] {
                session.press(by, Shortcut::MENU);
                assert_eq!(session.menu_open(), open, "{at}: press {time}");
                assert!(
                    !session.captured(),
                    "{at}: press {time} gives the input back"
                );
                for repeat in held.clone() {
                    session.repeat(by, Shortcut::MENU);
                    assert_eq!(
                        session.menu_open(),
                        open,
                        "{at}: press {time}, repeat {repeat}"
                    );
                }
                if seen {
                    session.let_go(by, Shortcut::MENU);
                    assert_eq!(session.menu_open(), open, "{at}: press {time}, let go");
                }
            }

            // Stats: the section, and back to the bar. The input: to the game, and back.
            for (time, level) in [(1, "shelf"), (2, "bar")] {
                session.press(by, Shortcut::STATS);
                assert_eq!(session.level(), level, "{at}: Stats, press {time}");
                for repeat in held.clone() {
                    session.repeat(by, Shortcut::STATS);
                    assert_eq!(
                        session.level(),
                        level,
                        "{at}: Stats, press {time}, repeat {repeat}"
                    );
                }
                session.let_go(by, Shortcut::STATS);
            }
            for (time, game, seen) in [(1, true, true), (2, false, false), (3, true, true)] {
                session.press(by, Shortcut::INPUT);
                assert_eq!(session.captured(), game, "{at}: the input, press {time}");
                for repeat in held.clone() {
                    session.repeat(by, Shortcut::INPUT);
                    assert_eq!(
                        session.captured(),
                        game,
                        "{at}: the input, press {time}, repeat {repeat}"
                    );
                }
                if seen {
                    session.let_go(by, Shortcut::INPUT);
                }
            }
            assert_eq!(session.ends(), 0);
        },
    );
}

/// ⌘K held opens the palette, or closes it, once. An arrow held in it goes on moving, and a
/// session's shortcut is nothing special on another screen, where its keys may mean something else.
fn a_held_palette_shortcut_is_one_action_and_an_arrow_repeats() {
    use end_ring::{each, Kind, Session, Shortcut, WayIn};
    use photon::model::nav::Destination;
    each(
        "a_held_palette_shortcut_is_one_action_and_an_arrow_repeats",
        &[WayIn::Mac, WayIn::Browser, WayIn::Linux],
        |&by| {
            let mut session = Session::before(Kind::Desktop);
            session.focus_given_to(elements::nav_item(Destination::Library));
            assert!(session.takes_a_repeat(Shortcut::PALETTE));
            assert_eq!(session.palette_moves(), None, "{by:?}: held from elsewhere");
            assert!(
                !session.takes_a_repeat(Shortcut::STATS),
                "{by:?}: the session's shortcut is an ordinary key outside a session"
            );
            session.press(by, Shortcut::PALETTE);
            assert_eq!(session.palette_moves(), Some(0), "{by:?}: open");
            for repeat in 1..=5 {
                session.repeat(by, Shortcut::PALETTE);
                assert!(session.palette_moves().is_some(), "{by:?}: repeat {repeat}");
            }
            session.let_go(by, Shortcut::PALETTE);
            session.press(by, Shortcut::DOWN);
            for moves in 2..=4 {
                session.repeat(by, Shortcut::DOWN);
                assert_eq!(session.palette_moves(), Some(moves), "{by:?}: the arrow");
            }
            session.let_go(by, Shortcut::DOWN);
            session.press(by, Shortcut::PALETTE);
            for repeat in 1..=5 {
                assert_eq!(session.palette_moves(), None, "{by:?}: closed, {repeat}");
                session.repeat(by, Shortcut::PALETTE);
            }
            assert_eq!(session.palette_moves(), None, "{by:?}: closed");
        },
    );
}

/// While the game has the input no key is the UI's, and nothing of the bar is drawn. A focus that
/// rested on the bar's Menu button goes to the picture as the game takes the input, and is there
/// when the input is given back: the bar is drawn again with nothing on it that a key presses. A
/// click on the picture, which is the game's, does not move the focus by itself.
fn the_focus_goes_to_the_picture_when_the_game_takes_the_input() {
    use end_ring::{Kind, Session};
    let mut session = Session::open(Kind::Desktop);
    session.close_menu();
    session.click(gpui::point(px(560.0), px(350.0)));
    session.frames();
    assert!(
        session.has_the_focus(elements::HUD_MENU),
        "a click on the picture leaves the focus on Menu"
    );
    session.capture(true);
    assert!(!session.draws(elements::HUD_MENU), "captured: no bar");
    assert!(
        session.has_the_focus(elements::SESSION_VIDEO),
        "captured: the focus is on the picture"
    );
    session.capture(false);
    session.rest();
    assert!(session.draws(elements::HUD_MENU), "given back: the bar");
    assert_eq!(
        session.focus_drawn_on().as_deref(),
        Some(elements::SESSION_VIDEO),
        "given back: the focus is on the picture, not on Menu"
    );
}

/// The picture's focus stands on a place of no size in it on the desktop, so that the session's
/// shortcuts work from there. A click on the picture is still the game's: it asks the game input
/// to take the input and moves no focus, at rest and with the menu open. After the game had the
/// input and gave it back with no click, the menu's shortcut opens the menu. (From 0.6.9, where
/// this case came with the place itself.)
fn a_click_on_the_picture_is_the_games_and_the_shortcut_works_after_a_release() {
    use end_ring::{Kind, Session};
    use photon::platform::keys::{keystroke, Chord, Os};
    let picture = gpui::point(px(560.0), px(350.0));
    let mut session = Session::open(Kind::Desktop);
    session.close_menu();
    let asked = session.engages();
    session.click(picture);
    session.frames();
    assert_eq!(
        session.engages(),
        asked + 1,
        "the click asks the game to take the input"
    );
    assert!(
        session.has_the_focus(elements::HUD_MENU),
        "and leaves the focus on Menu"
    );
    session.capture(true);
    assert!(
        session.has_the_focus(elements::SESSION_VIDEO),
        "the game has the input: the focus is on the picture"
    );
    session.capture(false);
    session.rest();
    assert_eq!(
        session.focus_drawn_on().as_deref(),
        Some(elements::SESSION_VIDEO),
        "given back with no click: the focus is on the picture"
    );
    session.key(&keystroke(Chord::HudSummon, Os::MacOs).unwrap());
    session.rest();
    assert!(session.menu_open(), "the shortcut opens the menu");
    let first = session.focus_drawn_on();
    assert!(first.is_some(), "a control of the menu has the focus");
    session.click(picture);
    session.frames();
    assert_eq!(
        session.engages(),
        asked + 2,
        "a click on the picture is the game's again"
    );
    assert_eq!(
        session.focus_drawn_on(),
        first,
        "and the focus stays in the menu"
    );
    assert_eq!(session.ends(), 0);
}

/// A game switch asked for with the keyboard. Its scene hides the bar, and the focus that the
/// switch asked for waits on the Menu button, which no frame draws meanwhile: nothing else is
/// given it. When the scene is over the focus is on Menu, and Space opens the menu.
fn a_game_switch_leaves_the_focus_on_menu() {
    use end_ring::{Kind, Session};
    use photon::model::hud::HudTab;
    let mut session = Session::open(Kind::Desktop);
    assert!(session.has_the_focus(elements::hud_tab(HudTab::Games)));
    session.key("enter");
    session.rest();
    assert_eq!(session.level(), "shelf", "Return opens the games");
    let rows = session.ids_with("hud.games.");
    assert!(!rows.is_empty(), "the games are listed");
    // Return on a game's row; the row of the game that plays asks for nothing.
    let mut asked = None;
    for row in rows {
        session.focus_given_to(row.clone());
        session.key("enter");
        if session.switching() {
            asked = Some(row);
            break;
        }
    }
    let row = asked.expect("Return on another game's row asks for the switch");
    let app = uuid::Uuid::parse_str(row.trim_start_matches("hud.games.")).expect("its id");
    session.frames();
    assert!(
        !session.draws(elements::HUD_MENU),
        "the scene hides the bar"
    );
    assert!(
        session.has_the_focus(elements::HUD_MENU),
        "the focus the switch asked for waits on Menu"
    );
    session.switched_to(app);
    session.rest();
    assert!(!session.menu_open());
    assert_eq!(
        session.focus_drawn_on().as_deref(),
        Some(elements::HUD_MENU),
        "the scene is over: the focus is on Menu"
    );
    session.key("space");
    session.rest();
    assert!(session.menu_open(), "Space on Menu opens the menu");
}

/// A prompt that the toolkit draws in the window has the focus on an element with no key context,
/// as a control that no frame draws has. The keys are the prompt's: the focus is not taken from
/// it for the picture, nor for the Menu button it was on, in no later frame either.
fn a_prompt_of_the_window_keeps_the_focus() {
    use end_ring::{Kind, Session};
    let mut session = Session::open(Kind::Desktop);
    session.close_menu();
    assert_eq!(
        session.focus_drawn_on().as_deref(),
        Some(elements::HUD_MENU),
        "at rest the focus is on Menu"
    );
    session.prompt();
    assert!(session.prompt_is_up());
    assert!(
        !session.has_the_focus(elements::HUD_MENU),
        "the prompt has the focus, not Menu"
    );
    assert!(
        !session.has_the_focus(elements::SESSION_VIDEO),
        "nor the picture, where a lost focus goes"
    );
    session.frames();
    session.rest();
    session.frames();
    assert!(session.prompt_is_up());
    assert!(
        !session.has_the_focus(elements::HUD_MENU)
            && !session.has_the_focus(elements::SESSION_VIDEO),
        "and keeps it in the frames that follow"
    );
    assert!(
        session.draws(elements::HUD_MENU),
        "the bar is drawn under it"
    );
}

/// A frame that draws nothing: no control is there to take the focus. The place the keys would have
/// is asked for once, and no frame follows that: left to itself, and when the next key comes, the
/// window has nothing to draw. (A focus that moves is seen by this test: the window draws for
/// it.)
fn a_frame_that_draws_nothing_asks_for_the_focus_once() {
    use end_ring::{Kind, Session};
    let mut session = Session::open(Kind::Desktop);
    session.close_menu();
    // The keyboard is the last input from here on: a key changes nothing the window draws by.
    session.key("f8");
    session.draw_nothing();
    // The focus is on a control of another screen: the place is asked for, though no frame
    // draws it.
    session.cx_focus_without_a_frame(elements::LOADER_CANCEL);
    session.frames();
    assert!(
        session.has_the_focus(elements::SESSION_VIDEO),
        "the place was asked for: the picture, which no frame draws either"
    );
    let drawn = session.frames_drawn();
    assert_eq!(
        session.frames_since(drawn),
        0,
        "and nothing changed after that"
    );
    for _ in 0..5 {
        session.one_frame();
    }
    let drawn = session.frames_drawn();
    assert_eq!(session.frames_since(drawn), 0, "nor in later frames");
    // The control: a focus that moves leaves a frame to draw.
    session.cx_focus_without_a_frame(elements::LOADER_CANCEL);
    let moved = session.frames_since(drawn);
    println!("a focus that moved: {moved} frames drawn for it");
    assert!(moved > 0, "a focus that moved is seen");
    session.frames();
    assert!(session.has_the_focus(elements::SESSION_VIDEO));
    let drawn = session.frames_drawn();
    assert_eq!(session.frames_since(drawn), 0, "settled again");
}

/// The press that shows the ring is not its own second press: its repeats, marked by the platform
/// or not, end nothing until that key is let go; another key let go does not count for it, and
/// letting Space go ends nothing either. A window that was left with the key down does not wait.
fn the_press_that_shows_the_ring_is_not_the_second_one() {
    use end_ring::{each, Way};
    let cases = [
        ("enter", "held"),
        ("space", "held"),
        ("enter", "another key let go"),
        ("enter", "the window left"),
        ("enter", "no key-up comes"),
    ];
    each(
        "the_press_that_shows_the_ring_is_not_the_second_one",
        &cases,
        |&(key, case)| {
            // A TV remote's Select goes down and never up: nothing there waits for it.
            if case == "no key-up comes" {
                screens::kit::SpacePolicy::set_hud_os(photon::platform::keys::Os::TvOs);
            }
            let mut session = Way::NoInput.session();
            session.down(key, false);
            assert_eq!(session.ends(), 0, "{key}: the ring first");
            match case {
                "no key-up comes" => {}
                "held" => {
                    for marked in [true, true, false, false] {
                        session.down(key, marked);
                        assert_eq!(session.ends(), 0, "{key} held, a repeat (marked: {marked})");
                    }
                    session.up(key);
                    assert_eq!(session.ends(), 0, "{key} let go");
                    assert!(session.ring_on_end() && session.end_has_the_focus());
                    session.down(key, true);
                    assert_eq!(session.ends(), 0, "a marked repeat never presses");
                }
                "another key let go" => {
                    session.key("w");
                    session.up("space");
                    session.down(key, false);
                    assert_eq!(session.ends(), 0, "{key} is still down");
                    session.up(key);
                }
                "the window left" => {
                    session.window_leaves_and_comes_back();
                    assert!(session.ring_on_end() && session.end_has_the_focus());
                }
                _ => unreachable!(),
            }
            session.down(key, false);
            assert_eq!(session.ends(), 1, "{key} pressed again, {case}");
        },
    );
}

/// A click and a tap end the session at once, ring or no ring. So does a screen reader's press, which
/// the button answers itself (`kit::pressable`) and no click stands for; it is not tried here.
fn a_click_on_end_session_needs_no_ring() {
    use end_ring::{each, Kind, Session};
    let cases = [
        (Kind::Desktop, false),
        (Kind::Desktop, true),
        (Kind::Touch, false),
        (Kind::Touch, true),
    ];
    each(
        "a_click_on_end_session_needs_no_ring",
        &cases,
        |&(kind, after_a_key)| {
            let mut session = Session::open(kind);
            if after_a_key {
                session.focus_end_with_no_input();
                session.key("enter");
                assert_eq!(session.ends(), 0, "{kind:?}: the ring first");
            } else {
                assert!(!session.ring_on_end());
            }
            // A mouse gets there before it clicks; a finger does not.
            if kind == Kind::Desktop {
                session.click_on(elements::HUD_EXIT);
            } else {
                let end = session.end_place().center();
                session.click(end);
            }
            assert_eq!(
                session.ends(),
                1,
                "{kind:?}: a click, after a key: {after_a_key}"
            );
        },
    );
}

/// What one session showed does not count in the next: End session pressed under its ring, a new
/// game, its menu opened with no key, and the first Return there ends nothing.
fn the_ring_of_one_session_is_not_the_next_ones() {
    use end_ring::{each, Kind, Session};
    each(
        "the_ring_of_one_session_is_not_the_next_ones",
        &[Kind::Desktop, Kind::Touch],
        |&kind| {
            let mut session = Session::open(kind);
            session.tab_to_end();
            session.key("enter");
            assert_eq!(session.ends(), 1, "{kind:?}: the first session");
            session.over();
            // The pointer, then the next game: its menu opens with no key pressed.
            session.pointer_moves();
            session.play(1);
            session.focus_end_with_no_input();
            assert!(!session.ring_on_end(), "{kind:?}: nothing shows it");
            session.key("enter");
            assert_eq!(session.ends(), 1, "{kind:?}: Return ends nothing there");
            assert!(session.ring_on_end());
            session.key("enter");
            assert_eq!(session.ends(), 2, "{kind:?}: the second does");
        },
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "androids_back_goes_by_the_model_and_leaves_a_switch_alone",
        androids_back_goes_by_the_model_and_leaves_a_switch_alone,
    ),
    (
        "a_tap_beside_the_menus_buttons_leaves_none_to_press",
        a_tap_beside_the_menus_buttons_leaves_none_to_press,
    ),
    (
        "a_key_before_the_closed_menus_frame_ends_nothing",
        a_key_before_the_closed_menus_frame_ends_nothing,
    ),
    (
        "a_loader_over_the_picture_has_the_keys",
        a_loader_over_the_picture_has_the_keys,
    ),
    (
        "a_closed_menus_controls_get_no_key",
        a_closed_menus_controls_get_no_key,
    ),
    (
        "keys_with_nothing_focused_in_a_session_start_at_its_first_control",
        keys_with_nothing_focused_in_a_session_start_at_its_first_control,
    ),
    (
        "keys_with_nothing_focused_start_at_the_lit_navigation_item",
        keys_with_nothing_focused_start_at_the_lit_navigation_item,
    ),
    (
        "escape_with_nothing_focused_closes_visible_palette_and_consumes_key",
        escape_with_nothing_focused_closes_visible_palette_and_consumes_key,
    ),
    (
        "palette_escape_fallback_respects_focus_and_window_scope",
        palette_escape_fallback_respects_focus_and_window_scope,
    ),
    (
        "palette_escape_fallback_keeps_no_stale_state",
        palette_escape_fallback_keeps_no_stale_state,
    ),
    (
        "palette_escape_fallback_drops_with_its_view",
        palette_escape_fallback_drops_with_its_view,
    ),
    (
        "an_unclaimed_escape_goes_back_one_page_with_nothing_focused",
        an_unclaimed_escape_goes_back_one_page_with_nothing_focused,
    ),
    (
        "an_unclaimed_escape_closes_the_top_layer_and_keeps_the_page",
        an_unclaimed_escape_closes_the_top_layer_and_keeps_the_page,
    ),
    (
        "the_arrows_stay_in_the_open_account_menu",
        the_arrows_stay_in_the_open_account_menu,
    ),
    (
        "an_unclaimed_escape_goes_back_from_a_control_no_longer_drawn",
        an_unclaimed_escape_goes_back_from_a_control_no_longer_drawn,
    ),
    (
        "a_drawn_controls_escape_is_one_step_not_two",
        a_drawn_controls_escape_is_one_step_not_two,
    ),
    (
        "an_unclaimed_escape_on_a_form_and_on_the_loader",
        an_unclaimed_escape_on_a_form_and_on_the_loader,
    ),
    (
        "an_unclaimed_escape_in_a_session_is_left_alone",
        an_unclaimed_escape_in_a_session_is_left_alone,
    ),
    (
        "a_system_back_in_the_search_field_goes_back_and_keeps_the_text",
        a_system_back_in_the_search_field_goes_back_and_keeps_the_text,
    ),
    (
        "a_keyboards_escape_in_the_search_field_clears_it_beside_a_system_back",
        a_keyboards_escape_in_the_search_field_clears_it_beside_a_system_back,
    ),
    (
        "a_system_back_held_down_is_one_step",
        a_system_back_held_down_is_one_step,
    ),
    (
        "a_system_back_in_a_layers_field_closes_the_layer_alone",
        a_system_back_in_a_layers_field_closes_the_layer_alone,
    ),
    (
        "a_system_back_in_the_first_forms_field_leaves_the_app",
        a_system_back_in_the_first_forms_field_leaves_the_app,
    ),
    (
        "a_keyboards_escape_leaves_the_app_from_no_field_and_once",
        a_keyboards_escape_leaves_the_app_from_no_field_and_once,
    ),
    (
        "a_system_back_in_a_form_field_is_the_forms_own",
        a_system_back_in_a_form_field_is_the_forms_own,
    ),
    (
        "the_launch_options_keep_tab_and_the_arrows_inside_and_escape_closes_them",
        the_launch_options_keep_tab_and_the_arrows_inside_and_escape_closes_them,
    ),
    (
        "a_click_on_an_account_menu_item_presses_it_alone",
        a_click_on_an_account_menu_item_presses_it_alone,
    ),
    (
        "what_happens_on_the_open_menu_stays_there",
        what_happens_on_the_open_menu_stays_there,
    ),
    (
        "a_finger_on_the_open_menu_presses_its_item",
        a_finger_on_the_open_menu_presses_its_item,
    ),
    (
        "outside_the_menu_a_press_or_escape_closes_it",
        outside_the_menu_a_press_or_escape_closes_it,
    ),
    (
        "shortcuts_go_to_their_destinations",
        shortcuts_go_to_their_destinations,
    ),
    (
        "the_search_field_keeps_its_arrows_and_escape_clears_it",
        the_search_field_keeps_its_arrows_and_escape_clears_it,
    ),
    (
        "back_and_forward_from_anywhere_in_the_frame",
        back_and_forward_from_anywhere_in_the_frame,
    ),
    (
        "escape_goes_back_from_the_page_and_from_the_bar",
        escape_goes_back_from_the_page_and_from_the_bar,
    ),
    (
        "arrows_move_focus_through_the_bar_and_the_page",
        arrows_move_focus_through_the_bar_and_the_page,
    ),
    (
        "return_and_space_press_a_bar_item_and_tab_walks_the_bar",
        return_and_space_press_a_bar_item_and_tab_walks_the_bar,
    ),
    (
        "tab_walks_the_strip_then_the_page_then_the_toast",
        tab_walks_the_strip_then_the_page_then_the_toast,
    ),
    (
        "tab_walks_on_into_the_open_account_menu",
        tab_walks_on_into_the_open_account_menu,
    ),
    (
        "search_queries_flow_into_library_and_palette_filters",
        search_queries_flow_into_library_and_palette_filters,
    ),
    (
        "account_section_and_back_rows_pin",
        account_section_and_back_rows_pin,
    ),
    (
        "account_picker_dialog_rows_pin",
        account_picker_dialog_rows_pin,
    ),
    (
        "scrolling_lists_draw_the_whole_ring",
        scrolling_lists_draw_the_whole_ring,
    ),
    ("hud_info_row_pin", hud_info_row_pin),
    ("hud_sound_comes_first", hud_sound_comes_first),
    (
        "hud_sound_is_in_sight_on_an_upright_phone",
        hud_sound_is_in_sight_on_an_upright_phone,
    ),
    ("palette_result_rows_pin", palette_result_rows_pin),
    ("game_pill_buttons_pin", game_pill_buttons_pin),
    ("play_buttons_pin", play_buttons_pin),
    ("toast_primary_compact_pin", toast_primary_compact_pin),
    ("account_picker_button_pin", account_picker_button_pin),
    (
        "a_key_on_an_unseen_end_session_shows_the_ring_first",
        a_key_on_an_unseen_end_session_shows_the_ring_first,
    ),
    (
        "a_controllers_press_on_an_unseen_end_session_shows_the_ring_first",
        a_controllers_press_on_an_unseen_end_session_shows_the_ring_first,
    ),
    (
        "a_controllers_press_after_its_frame_shows_the_ring_first",
        a_controllers_press_after_its_frame_shows_the_ring_first,
    ),
    (
        "under_the_ring_one_press_ends_the_session",
        under_the_ring_one_press_ends_the_session,
    ),
    (
        "a_key_for_the_game_does_not_arm_end_session",
        a_key_for_the_game_does_not_arm_end_session,
    ),
    (
        "a_closed_menu_leaves_the_next_keys_nothing_to_end",
        a_closed_menu_leaves_the_next_keys_nothing_to_end,
    ),
    (
        "end_session_out_of_sight_gives_up_the_focus",
        end_session_out_of_sight_gives_up_the_focus,
    ),
    (
        "a_key_with_no_frame_after_the_menu_changes_still_counts",
        a_key_with_no_frame_after_the_menu_changes_still_counts,
    ),
    (
        "a_key_in_the_frame_that_opens_the_menu_is_lost_a_known_fault",
        a_key_in_the_frame_that_opens_the_menu_is_lost_a_known_fault,
    ),
    (
        "a_key_one_frame_after_the_menu_opens_counts",
        a_key_one_frame_after_the_menu_opens_counts,
    ),
    (
        "a_section_that_closes_leaves_the_keys_a_place",
        a_section_that_closes_leaves_the_keys_a_place,
    ),
    (
        "the_summon_shortcut_opens_a_bar_that_is_hidden_at_rest",
        the_summon_shortcut_opens_a_bar_that_is_hidden_at_rest,
    ),
    (
        "a_control_that_goes_leaves_the_keys_a_place",
        a_control_that_goes_leaves_the_keys_a_place,
    ),
    (
        "keys_meant_for_the_game_end_no_session_that_was_left_alone",
        keys_meant_for_the_game_end_no_session_that_was_left_alone,
    ),
    (
        "keys_meant_for_the_game_end_no_session_after_the_game_had_the_input",
        keys_meant_for_the_game_end_no_session_after_the_game_had_the_input,
    ),
    (
        "keys_meant_for_the_game_end_no_session_that_took_anothers_place",
        keys_meant_for_the_game_end_no_session_that_took_anothers_place,
    ),
    (
        "a_closing_menu_rests_the_focus_on_the_picture_once_the_game_had_the_input",
        a_closing_menu_rests_the_focus_on_the_picture_once_the_game_had_the_input,
    ),
    (
        "the_sessions_shortcuts_work_after_tab_from_the_picture",
        the_sessions_shortcuts_work_after_tab_from_the_picture,
    ),
    (
        "a_held_shortcut_of_the_session_is_one_action",
        a_held_shortcut_of_the_session_is_one_action,
    ),
    (
        "a_held_palette_shortcut_is_one_action_and_an_arrow_repeats",
        a_held_palette_shortcut_is_one_action_and_an_arrow_repeats,
    ),
    (
        "the_focus_goes_to_the_picture_when_the_game_takes_the_input",
        the_focus_goes_to_the_picture_when_the_game_takes_the_input,
    ),
    (
        "a_click_on_the_picture_is_the_games_and_the_shortcut_works_after_a_release",
        a_click_on_the_picture_is_the_games_and_the_shortcut_works_after_a_release,
    ),
    (
        "a_game_switch_leaves_the_focus_on_menu",
        a_game_switch_leaves_the_focus_on_menu,
    ),
    (
        "a_prompt_of_the_window_keeps_the_focus",
        a_prompt_of_the_window_keeps_the_focus,
    ),
    (
        "a_frame_that_draws_nothing_asks_for_the_focus_once",
        a_frame_that_draws_nothing_asks_for_the_focus_once,
    ),
    (
        "the_press_that_shows_the_ring_is_not_the_second_one",
        the_press_that_shows_the_ring_is_not_the_second_one,
    ),
    (
        "a_click_on_end_session_needs_no_ring",
        a_click_on_end_session_needs_no_ring,
    ),
    (
        "the_ring_of_one_session_is_not_the_next_ones",
        the_ring_of_one_session_is_not_the_next_ones,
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
