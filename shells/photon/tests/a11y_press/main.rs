//! A press asked for through accessibility (VoiceOver's, a switch's, UI automation's) acts on the
//! control it names (#274): once, whatever is drawn over that control's middle. gpui answers a
//! press no element handles with a mouse click at the node's centre, and a game tile has its Play
//! there, so a press on the tile launched the game. Nor does a press reach past a modal: a screen
//! reader can still name what a dialog covers for the pointer.
//!
//! The request goes in where every platform's adapter puts it (`platform.rs`), through gpui's own
//! handling, to the real library screen and to `kit::pressable`.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/pressable.rs`.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

mod live;
mod platform;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    div, point, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Application,
    ApplicationHandle, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, Platform as _, PlatformHeadlessRenderer as _, PlatformInput,
    Render, SharedString, TestDispatcher, Window, WindowBounds, WindowOptions,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;
use gpui_ui_kit::Button;
use photon::elements;
use photon::fixtures;
use photon::model::account::AUDIO_OUTPUT;
use photon::model::keyboard::Input;
use photon::model::library::PaletteCommand;
use photon::model::nav::Route;
use photon::model::AppModel;
use photon::screens::kit::{self, PointerPolicy, PressA11y, PressPolicy, TabPolicy};
use photon::screens::{self, Actions, Cb, Chrome, Focus, Screen, Ui};
use uuid::Uuid;

use live::LiveView;
use platform::{Accessibility, OffscreenPlatform};

type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct View {
    build: Build,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.build)(window, cx)
    }
}

/// A window with a screen reader connected.
struct Rig {
    app: ApplicationHandle,
    window: AnyWindowHandle,
    dispatcher: TestDispatcher,
    accessibility: Rc<Accessibility>,
}

fn rig(build: impl FnOnce(&mut App) -> Build + 'static) -> Rig {
    rig_of(|app| View { build: build(app) }).0
}

/// [`rig`] over any view, and the view.
fn rig_of<V: Render>(view: impl FnOnce(&mut App) -> V + 'static) -> (Rig, Entity<V>) {
    gpui_ui_kit::input::clear_all_input_states();
    let text = gpui_macos::MacPlatform::new(true).text_system();
    let atlas = MetalHeadlessRenderer::try_new()
        .expect("a Metal device")
        .sprite_atlas();
    let dispatcher = TestDispatcher::new(0);
    let accessibility = Rc::new(Accessibility::default());
    let platform = OffscreenPlatform::new(&dispatcher, text, atlas, Rc::clone(&accessibility));
    let app = Application::with_platform(Rc::new(platform)).run_embedded(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let (window, view) = app.update(|app| {
        let view = view(app);
        let view = app.new(|_| view);
        let root = view.clone();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1120.0), px(700.0)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let window = app
            .open_window(options, move |_, _| root)
            .expect("open the window");
        (AnyWindowHandle::from(window), view)
    });
    accessibility.connect();
    let rig = Rig {
        app,
        window,
        dispatcher,
        accessibility,
    };
    rig.settle();
    (rig, view)
}

impl Rig {
    fn window<R>(&self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.app
            .update(|app| app.update_window(self.window, |_, window, app| f(window, app)))
            .expect("the window")
    }

    fn settle(&self) {
        self.dispatcher.run_until_parked();
        self.window(|window, app| {
            window.refresh();
            window.draw(app).clear(app);
        });
    }

    /// A press asked for by a screen reader.
    fn press(&self, id: &str) {
        self.accessibility.request_press(id);
        self.settle();
    }

    /// A mouse click at the middle of the element.
    fn click(&self, id: &str) {
        let bounds = self.accessibility.node(id).1.bounds().expect("bounds");
        let center = bounds.origin() + bounds.size().to_vec2() / 2.0;
        let position = point(px(center.x as f32), px(center.y as f32));
        self.window(|window, app| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                app,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                app,
            );
        });
        self.settle();
    }

    fn has_focus(&self, id: &str) -> bool {
        let id = SharedString::from(id.to_owned());
        self.window(|window, app| Button::focus_handle_for(id, app).is_focused(window))
    }
}

/// The library on a Mac, where every tile has its Play over the middle of its cover, and every
/// element id pressed on it, in order.
fn library() -> (Rig, Rc<RefCell<Vec<String>>>) {
    let pressed: Rc<RefCell<Vec<String>>> = Default::default();
    let seen = Rc::clone(&pressed);
    let screen: Screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "library-loaded")
        .expect("the fixture")
        .screen;
    let rig = rig(move |app| {
        photon::theme::sync(app, photon::design::Appearance::Dark, false);
        let mut actions = Actions::inert();
        actions.activate = Rc::new(move |id, _, _| seen.borrow_mut().push(id.to_owned()));
        let ui = Ui {
            actions,
            focus: Focus::new(app),
            chrome: Chrome::macos(),
            form: photon::device::Form::Mac,
            ring: photon::screens::Ring::none(),
            art: Default::default(),
            keyboard: None,
        };
        Box::new(move |_, cx| screens::render(&screen, &ui, cx))
    });
    (rig, pressed)
}

/// "Copper Knights", in the grid's first row.
const TILE: u128 = 4;

fn a_press_on_a_tile_opens_its_page_and_does_not_play() {
    let (rig, pressed) = library();
    let app = photon::fixtures::fake_id(TILE);
    let (open, play) = (elements::app_open(app), elements::app_launch(app));

    // What makes this case say something: Play is over the tile's middle, and a mouse click there
    // is Play's.
    rig.click(&open);
    assert_eq!(pressed.take(), [play], "Play is over the middle");

    rig.press(&open);
    assert_eq!(pressed.take(), [open], "the tile's own press, once");
}

fn a_tiles_play_and_heart_press_themselves() {
    let (rig, pressed) = library();
    let app = photon::fixtures::fake_id(TILE);
    for id in [elements::app_launch(app), elements::app_favourite(app)] {
        rig.press(&id);
        assert_eq!(
            pressed.take(),
            [id],
            "its own press, once, and not the tile's"
        );
    }
}

/// A `pressable` 100 pt square, counting its presses.
fn control(
    id: &'static str,
    count: &Rc<Cell<u32>>,
    policy: PressPolicy,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let count = Rc::clone(count);
    let press: Cb = Rc::new(move |_, _| count.set(count.get() + 1));
    let body = div().w(px(100.0)).h(px(100.0));
    kit::pressable(body, id, PressA11y::button(id), Some(press), policy, cx)
}

fn one_press_is_one_press_whatever_the_pointer_does() {
    for pointer in [
        PointerPolicy::Click,
        PointerPolicy::ClickStopPropagation,
        PointerPolicy::HoverClickStopPropagation,
        PointerPolicy::MouseDownStopPropagation,
        PointerPolicy::None,
    ] {
        let count = Rc::new(Cell::new(0));
        let counted = Rc::clone(&count);
        let rig = rig(move |_| {
            Box::new(move |_, cx| {
                let policy = PressPolicy::default().pointer(pointer);
                control("one", &counted, policy, cx).into_any_element()
            })
        });
        assert!(rig.accessibility.offers_press("one"), "{pointer:?}");
        rig.press("one");
        assert_eq!(count.get(), 1, "{pointer:?}");
        assert!(
            rig.has_focus("one"),
            "a tab stop takes the focus: {pointer:?}"
        );
    }
}

fn a_disabled_control_offers_no_press_and_does_nothing() {
    let count = Rc::new(Cell::new(0));
    let counted = Rc::clone(&count);
    let rig = rig(move |_| {
        Box::new(move |_, cx| {
            let policy = PressPolicy::default().enabled(false);
            control("off", &counted, policy, cx).into_any_element()
        })
    });
    assert!(!rig.accessibility.offers_press("off"));
    rig.press("off");
    assert_eq!(count.get(), 0);
}

fn a_control_with_no_tab_stop_leaves_the_focus_where_it_is() {
    let count = Rc::new(Cell::new(0));
    let counted = Rc::clone(&count);
    let rig = rig(move |_| {
        Box::new(move |_, cx| {
            let policy = PressPolicy::default().tab(TabPolicy::None);
            div()
                .child(control("held", &counted, PressPolicy::default(), cx))
                .child(control("pill", &counted, policy, cx))
                .into_any_element()
        })
    });
    rig.press("held");
    rig.press("pill");
    assert_eq!(count.get(), 2);
    assert!(rig.has_focus("held"));
}

/// The app signed in to the fixture server.
struct Live {
    rig: Rig,
    view: Entity<LiveView>,
}

impl Live {
    fn new() -> Live {
        Live::on(live::signed_in())
    }

    fn on(model: AppModel) -> Live {
        let (rig, view) = rig_of(move |app| LiveView {
            model,
            focus: Focus::new(app),
        });
        Live { rig, view }
    }

    fn model<R>(&self, f: impl FnOnce(&mut AppModel) -> R) -> R {
        let answer = self.rig.app.update(|app| {
            self.view.update(app, |view, cx| {
                cx.notify();
                f(&mut view.model)
            })
        });
        self.rig.settle();
        answer
    }

    fn route(&self) -> Route {
        self.model(|model| model.route())
    }

    /// One of the fixture server's apps.
    fn game() -> Uuid {
        photon::model::fixture::APPS[0].0.parse().expect("an id")
    }
}

/// What can be used now: a modal's own controls while one is open.
fn usable(live: &Live) -> Vec<String> {
    let screen = live.model(|model| model.screen());
    elements::elements(&screen)
        .into_iter()
        .map(|element| element.id)
        .collect()
}

/// With what `open` opens over `route`, presses on the strip behind it leave both as they were.
/// One modal a process: the kit keeps its focus handles across apps.
fn presses_behind(route: Route, open: impl FnOnce(&mut AppModel)) {
    let live = Live::new();
    live.model(|model| model.navigate(route));
    live.model(open);
    let before = usable(&live);
    assert!(
        !before.iter().any(|id| id == elements::NAV_HOME),
        "it is modal"
    );
    let back = matches!(route, Route::Game(_)).then_some(elements::NAV_BACK);
    for id in [elements::NAV_HOME, elements::NAV_LIBRARY]
        .into_iter()
        .chain(back)
    {
        live.rig.press(id);
        assert_eq!(live.route(), route, "the route, after a press on {id}");
        assert_eq!(usable(&live), before, "the modal, after a press on {id}");
    }
}

fn a_press_behind_the_palette_changes_nothing() {
    presses_behind(Route::Library, |model| {
        model.palette_command(PaletteCommand::Open);
    });
}

fn a_press_behind_the_launch_options_changes_nothing() {
    presses_behind(Route::Game(Live::game()), |model| {
        live::wait(model, |model| model.open_launch_options(Live::game()).ok());
    });
}

fn a_press_behind_an_account_dialog_changes_nothing() {
    presses_behind(Route::Account, |model| {
        model
            .activate("account.section.audio")
            .expect("the section");
        model.activate(AUDIO_OUTPUT).expect("the sound outputs");
    });
}

/// The on-screen keyboard covers the screen, the strip too: a press behind it does no more than a
/// mouse click there, which is nothing. Closed again, the same press goes where it says.
fn a_press_behind_the_on_screen_keyboard_changes_nothing() {
    let live = Live::new();
    live.model(|model| {
        model.navigate(Route::Search);
        model
            .pad_activate(elements::LIBRARY_SEARCH)
            .expect("a controller's press on the field");
    });
    assert!(live.model(|model| model.keyboard_open()));
    for by in [Rig::press as fn(&Rig, &str), Rig::click] {
        for id in [elements::NAV_LIBRARY, elements::FRAME_ACCOUNT] {
            by(&live.rig, id);
            assert_eq!(live.route(), Route::Search, "the route, after {id}");
            assert!(live.model(|model| model.keyboard_open()), "after {id}");
            assert!(!live.model(|model| model.account_menu_open()), "{id}");
            assert!(!live.rig.has_focus(id), "the focus stays off {id}");
        }
    }
    live.model(|model| model.keyboard_input(Input::Close));
    live.rig.press(elements::NAV_LIBRARY);
    assert_eq!(live.route(), Route::Library, "the keyboard is closed");
}

/// "Remember password" on the sign-in form, the toolkit's own control: changes counted, without
/// the on-screen keyboard over the form or with it.
fn remember_changes(keyboard: bool) -> u32 {
    let changes = Rc::new(Cell::new(0));
    let counted = Rc::clone(&changes);
    let rig = rig(move |app| {
        let mut actions = Actions::inert();
        actions.remember_changed = Rc::new(move |_, _, _| counted.set(counted.get() + 1));
        let name = "sign-in-keyboard";
        let screen: Screen = fixtures::all()
            .into_iter()
            .find(|fixture| fixture.name == name)
            .expect("the fixture")
            .screen;
        let ui = Ui {
            actions,
            focus: Focus::new(app),
            chrome: Chrome::macos(),
            form: photon::device::Form::Mac,
            ring: photon::screens::Ring::none(),
            art: Default::default(),
            keyboard: fixtures::keyboard(name).filter(|_| keyboard),
        };
        Box::new(move |_, cx| screens::render(&screen, &ui, cx))
    });
    rig.press(elements::SIGN_IN_REMEMBER);
    changes.get()
}

fn remember_password_is_not_pressed_behind_the_keyboard() {
    assert_eq!(remember_changes(true), 0);
}

fn remember_password_is_pressed_without_the_keyboard() {
    assert_eq!(remember_changes(false), 1);
}

/// A screen reader's press on a banner while the session's menu is open: the banner goes, and the
/// focus is on the menu's first section, not on a control that is drawn no longer. The keys that
/// follow have their place in the menu.
fn a_readers_press_on_a_banner_leaves_the_focus_in_the_menu() {
    use photon::model::hud::HudTab;
    let server = Rc::new(live::Server::default());
    let live = Live::on(live::signed_in_to(Rc::clone(&server)));
    server.plays.set(true);
    server.struggles.set(true);
    let shows = |model: &mut AppModel, id: &str| {
        elements::elements(&model.screen())
            .iter()
            .any(|element| element.id == id)
    };
    // The model's own three seconds until it says that the picture cannot keep up.
    live.model(|model| {
        live::wait(model, |model| {
            shows(model, elements::HUD_ALERT_DISMISS).then_some(())
        });
        model.hud_summon().expect("the menu opens");
        live::wait(model, |model| match model.screen() {
            Screen::Session(session) => (!session.room.frame.moving).then_some(()),
            _ => None,
        });
    });
    let games = elements::hud_tab(HudTab::Games);
    assert!(usable(&live).contains(&games), "the menu is open");
    live.rig.press(elements::HUD_ALERT_DISMISS);
    assert!(
        !usable(&live).contains(&elements::HUD_ALERT_DISMISS.to_owned()),
        "the banner is gone"
    );
    live.rig.settle();
    assert!(
        live.rig.has_focus(&games),
        "the focus is on the menu's first section"
    );
}

fn with_nothing_modal_the_strip_goes_where_it_says() {
    let live = Live::new();
    for by in [Rig::press as fn(&Rig, &str), Rig::click] {
        by(&live.rig, elements::NAV_LIBRARY);
        assert_eq!(live.route(), Route::Library);
        live.model(|model| model.navigate(Route::Game(Live::game())));
        by(&live.rig, elements::NAV_BACK);
        assert_eq!(live.route(), Route::Library, "Back");
        by(&live.rig, elements::NAV_HOME);
        assert_eq!(live.route(), Route::Home);
    }
}

const CASES: &[(&str, fn())] = &[
    (
        "a_readers_press_on_a_banner_leaves_the_focus_in_the_menu",
        a_readers_press_on_a_banner_leaves_the_focus_in_the_menu,
    ),
    (
        "a_press_behind_the_palette_changes_nothing",
        a_press_behind_the_palette_changes_nothing,
    ),
    (
        "a_press_behind_the_launch_options_changes_nothing",
        a_press_behind_the_launch_options_changes_nothing,
    ),
    (
        "a_press_behind_an_account_dialog_changes_nothing",
        a_press_behind_an_account_dialog_changes_nothing,
    ),
    (
        "a_press_behind_the_on_screen_keyboard_changes_nothing",
        a_press_behind_the_on_screen_keyboard_changes_nothing,
    ),
    (
        "remember_password_is_not_pressed_behind_the_keyboard",
        remember_password_is_not_pressed_behind_the_keyboard,
    ),
    (
        "remember_password_is_pressed_without_the_keyboard",
        remember_password_is_pressed_without_the_keyboard,
    ),
    (
        "with_nothing_modal_the_strip_goes_where_it_says",
        with_nothing_modal_the_strip_goes_where_it_says,
    ),
    (
        "a_press_on_a_tile_opens_its_page_and_does_not_play",
        a_press_on_a_tile_opens_its_page_and_does_not_play,
    ),
    (
        "a_tiles_play_and_heart_press_themselves",
        a_tiles_play_and_heart_press_themselves,
    ),
    (
        "one_press_is_one_press_whatever_the_pointer_does",
        one_press_is_one_press_whatever_the_pointer_does,
    ),
    (
        "a_disabled_control_offers_no_press_and_does_nothing",
        a_disabled_control_offers_no_press_and_does_nothing,
    ),
    (
        "a_control_with_no_tab_stop_leaves_the_focus_where_it_is",
        a_control_with_no_tab_stop_leaves_the_focus_where_it_is,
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
