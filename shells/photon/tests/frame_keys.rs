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
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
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
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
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
                state.session = Some(session);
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

const CASES: &[(&str, fn())] = &[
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
        "the_launch_options_keep_tab_and_the_arrows_inside_and_escape_closes_them",
        the_launch_options_keep_tab_and_the_arrows_inside_and_escape_closes_them,
    ),
    (
        "a_click_on_an_account_menu_item_presses_it_alone",
        a_click_on_an_account_menu_item_presses_it_alone,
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
    ("palette_result_rows_pin", palette_result_rows_pin),
    ("game_pill_buttons_pin", game_pill_buttons_pin),
    ("play_buttons_pin", play_buttons_pin),
    ("toast_primary_compact_pin", toast_primary_compact_pin),
    ("account_picker_button_pin", account_picker_button_pin),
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
