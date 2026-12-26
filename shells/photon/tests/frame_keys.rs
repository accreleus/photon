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
        page: Page::Library(photon::fixtures::library_of(
            photon::fixtures::fake_items()[..2].to_vec(),
            None,
            Default::default(),
            false,
        )),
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
    sign_out: Rc<Cell<u32>>,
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
            actions.sign_out = count(&s.sign_out);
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
    assert_eq!(rig.seen.sign_out.get(), 1, "Sign out by a click");
    assert_eq!(rig.seen.activated.borrow().len(), 1, "still no dismiss");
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
        page: Page::Search(photon::fixtures::library_of(
            photon::fixtures::fake_items()[..2].to_vec(),
            None,
            Default::default(),
            true,
        )),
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
    assert_eq!(rig.routes(), [Route::Home, Route::Library]);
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
    assert_eq!(rig.seen.sign_out.get(), 1);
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

    /// A model signed in to the fake server, on the frame, with the palette open.
    fn model_with_palette() -> AppModel {
        let mut model = signed_in(Rc::new(FixtureRuntimes));
        model.palette_command(PaletteCommand::Open);
        assert!(model.palette_visible());
        model
    }

    /// A model signed in to the fake server over `runtimes`, on the frame.
    pub fn signed_in(runtimes: Rc<dyn RuntimeFactory>) -> AppModel {
        let mut model = AppModel::new(
            Platform {
                host: Rc::new(InlineHost),
                clock: Arc::new(SystemClock),
                runtimes,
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
        while !matches!(model.screen(), Screen::Frame(_)) {
            assert!(std::time::Instant::now() < deadline, "timed out signing in");
            model.drain();
            model.tick();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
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

/// A session that plays, over a real model in a window drawn as the hosts draw it: what the model
/// asks of the focus is carried out after the frame, and the ring is asked for in every frame
/// (`view::ring`). The fake server counts how often the model asked it to end the session.
mod session_menu {
    use super::palette_rig::{app, draw, signed_in};
    use super::*;
    use photon::device::{Decoders, DeviceFacts};
    use photon::model::fixture::{active_session, FixtureRuntimes};
    use photon::model::platform::RuntimeFactory;
    use photon::model::AppModel;
    use photon::runtime::{Published, Runtime, WorkerJob};
    use photon::view::{self, ModelView};
    use quasar_client_core::control_http::TransportFailure;
    use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
    use quasar_client_core::player::{InputSink, PlayerAction};
    use quasar_client_core::timing::Duration;

    /// What the fake server says on top of the fixture's own.
    #[derive(Default)]
    struct Server {
        /// A session plays the library's first game.
        plays: Cell<bool>,
        /// How often the model asked for the session's end.
        ends: Cell<u32>,
    }

    struct Runtimes(Rc<Server>);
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

    struct Playing(Rc<dyn Runtime>, Rc<Server>);
    impl Runtime for Playing {
        fn base_url(&self) -> &str {
            self.0.base_url()
        }
        fn snapshot(&self) -> Published {
            let mut published = self.0.snapshot();
            if self.1.plays.get() {
                // One of the fixture server's own apps, whether its library has come yet or not.
                let app = photon::model::fixture::APPS[0].0.parse().expect("an id");
                Arc::make_mut(&mut published.state).session = Some(active_session(app));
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

    struct Shell {
        model: AppModel,
        focus: Focus,
    }
    impl ModelView for Shell {
        fn model(&mut self) -> &mut AppModel {
            &mut self.model
        }
        fn focus(&self) -> Option<&Focus> {
            Some(&self.focus)
        }
    }
    impl Render for Shell {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::theme::forget_placed();
            let screen = Rc::new(self.model.screen());
            if let Some(target) = self.model.take_focus() {
                let handle = view::focus_handle(&self.focus, target, cx);
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
            let ring = view::ring(&self.model, &screen, window, cx);
            let ui = Ui {
                actions: view::actions(&self.model, &screen, cx),
                focus: self.focus.clone(),
                chrome: screens::Chrome::macos(),
                form: self.model.form(),
                ring,
                art: Default::default(),
                keyboard: self.model.keyboard_view(),
            };
            screens::render(&screen, &ui, cx)
        }
    }

    /// The window, the session on its server, and what the tests do to them.
    pub struct Session {
        cx: HeadlessAppContext,
        window: AnyWindowHandle,
        view: gpui::WeakEntity<Shell>,
        server: Rc<Server>,
    }

    impl Session {
        /// A session that plays on the Mac form, its menu open and at rest.
        pub fn open() -> Self {
            let server = Rc::new(Server::default());
            let mut cx = app();
            let model = signed_in(Rc::new(Runtimes(Rc::clone(&server))));
            let slot: Rc<RefCell<Option<gpui::WeakEntity<Shell>>>> = Default::default();
            let kept = Rc::clone(&slot);
            let window: AnyWindowHandle = cx
                .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
                    let focus = Focus::new(app);
                    let view = app.new(|_| Shell { model, focus });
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
                server,
            };
            session.server.plays.set(true);
            session.model(&|model| {
                model.tick();
                assert!(matches!(model.screen(), Screen::Session(_)), "a session");
                model.hud_summon().unwrap();
            });
            session.rest();
            assert!(session.menu_open(), "the menu is open");
            session
        }

        /// `act` on the model, and the frames that follow.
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

        /// The frames after an input: what a frame asks of the focus is in the next one.
        pub fn frames(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                draw(&mut self.cx, self.window);
            }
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

        /// The session's menu is open: its bar, or a section.
        pub fn menu_open(&mut self) -> bool {
            let view = self.view.clone();
            let screen = self
                .cx
                .update(|app| view.update(app, |view, _| view.model.screen()))
                .unwrap();
            match screen {
                Screen::Session(session) => session
                    .hud
                    .is_some_and(|hud| matches!(hud.level.name(), "bar" | "shelf")),
                _ => false,
            }
        }

        /// How often the model asked the server to end the session.
        pub fn ends(&self) -> u32 {
            self.server.ends.get()
        }

        pub fn has_the_focus(&mut self, id: &'static str) -> bool {
            self.cx
                .update_window(self.window, |_, window, app| {
                    Button::focus_handle_for(id, app).is_focused(window)
                })
                .unwrap()
        }

        fn input(&mut self, event: gpui::PlatformInput) {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(event, app);
                })
                .unwrap();
        }

        fn down(key: &str) -> gpui::PlatformInput {
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            })
        }

        fn up(&mut self, key: &str) {
            self.input(gpui::PlatformInput::KeyUp(gpui::KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            }));
            self.frames();
        }

        /// `key` pressed and let go, with the frames that follow each.
        pub fn key(&mut self, key: &str) {
            self.input(Self::down(key));
            self.frames();
            self.up(key);
        }

        /// The model changes and `key` goes down with no frame and nothing else between them, as
        /// a pilot sends them: the frame the key meets is the one drawn for it.
        pub fn at_once(&mut self, act: &dyn Fn(&mut AppModel), key: &str) {
            let view = self.view.clone();
            let down = Self::down(key);
            self.cx
                .update_window(self.window, |_, window, app| {
                    view.update(app, |view, cx| {
                        act(&mut view.model);
                        cx.notify();
                    })
                    .unwrap();
                    window.dispatch_event(down, app);
                })
                .unwrap();
            self.frames();
            self.up(key);
        }

        /// The pointer goes to the button `id` and clicks it.
        pub fn click_on(&mut self, id: &str) {
            let place = |id: &str| {
                photon::theme::placed(id)
                    .unwrap_or_else(|| panic!("{id} is drawn"))
                    .center()
            };
            let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
            self.input(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: place(id),
                pressed_button: None,
                modifiers,
            }));
            self.frames();
            let position = place(id);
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
    }
}

/// The menu closed, by Escape or by the mouse on its chevron: the keys that come next are meant for
/// the game, and none of them ends the session. W, Space, Return, Space. One way in a process: the
/// kit keeps its focus handles across apps.
fn a_closed_menu_leaves_the_next_keys_nothing_to_end(way: &str) {
    let mut session = session_menu::Session::open();
    match way {
        "Escape" => session.key("escape"),
        _ => session.click_on(elements::HUD_CLOSE),
    }
    session.rest();
    assert!(!session.menu_open(), "{way}: the menu is closed");
    assert!(
        !session.has_the_focus(elements::HUD_EXIT),
        "{way}: the focus is not on End session"
    );
    for key in ["w", "space", "enter", "space"] {
        session.key(key);
        session.rest();
        assert_eq!(session.ends(), 0, "{way}: {key} ends nothing");
    }
}

/// A key with no frame after the menu opens still counts. The focus rests on the Menu button; the
/// menu is summoned and Escape goes down before any frame is drawn: the frame drawn for the key
/// has Close where Menu was, the focus is on it, and Escape closes the menu.
fn a_key_with_no_frame_after_the_menu_opens_still_counts() {
    let mut session = session_menu::Session::open();
    session.key("escape");
    session.rest();
    assert!(!session.menu_open(), "Escape closes the menu");
    assert!(
        session.has_the_focus(elements::HUD_MENU),
        "at rest the focus is on Menu"
    );
    session.at_once(&|model| model.hud_summon().unwrap(), "escape");
    session.rest();
    assert!(
        !session.menu_open(),
        "Escape with no frame after the summon closes the menu"
    );
}

fn a_menu_closed_by_escape_leaves_the_next_keys_nothing_to_end() {
    a_closed_menu_leaves_the_next_keys_nothing_to_end("Escape");
}

fn a_menu_closed_by_the_mouse_leaves_the_next_keys_nothing_to_end() {
    a_closed_menu_leaves_the_next_keys_nothing_to_end("the mouse");
}

const CASES: &[(&str, fn())] = &[
    (
        "a_key_with_no_frame_after_the_menu_opens_still_counts",
        a_key_with_no_frame_after_the_menu_opens_still_counts,
    ),
    (
        "a_menu_closed_by_escape_leaves_the_next_keys_nothing_to_end",
        a_menu_closed_by_escape_leaves_the_next_keys_nothing_to_end,
    ),
    (
        "a_menu_closed_by_the_mouse_leaves_the_next_keys_nothing_to_end",
        a_menu_closed_by_the_mouse_leaves_the_next_keys_nothing_to_end,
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
