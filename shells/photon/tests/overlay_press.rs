//! A press on a layer that floats over the page is that layer's alone (#323): the end summary, the
//! toasts, the strip with the page scrolled under it, and Couch mode's on-screen keyboard. gpui runs a
//! click listener for every hovered hitbox, not only the topmost, so a layer that does not keep its
//! presses also opens the tile behind it, or starts the game when that tile's Play disc is there.
//!
//! Each card is tried where the same press on the page alone opens a tile, and where it starts a
//! game: the window is resized and the page scrolled until the card's control lies over one, and
//! the page without the card is pressed there first, so a case cannot pass with nothing behind it.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/keyboard.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext,
    IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Platform as _, PlatformInput, Point, PointerDevice, PointerEvent, PointerPhase, Render,
    ScrollDelta, ScrollWheelEvent, SharedString, TouchPhase, Window,
};
use gpui_ui_kit::Button;
use photon::elements;
use photon::fixtures;
use photon::model::keyboard::KeyboardView;
use photon::screens::{self, Actions, Focus, Frame, Page, Ring, Screen, Ui};

struct View {
    screen: Screen,
    ui: Ui,
    seen: Rc<RefCell<Vec<String>>>,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        // As in the app, the session's ring is on what has the focus, until a click.
        if matches!(self.screen, Screen::Session(_)) {
            let clicked = self.seen.borrow().iter().any(|seen| seen == POINTER);
            self.ui.ring.visible &= !clicked;
            for id in [elements::HUD_EXIT, elements::HUD_MENU] {
                if Button::focus_handle_for(id, cx).is_focused(window) {
                    self.ui.ring.focused = Some(id.into());
                }
            }
        }
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// What a rig reports for `Actions::pointer_used`.
const POINTER: &str = "pointer used";

/// The screen of the fixture `name`.
fn screen_of(name: &str) -> Screen {
    fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .screen
}

/// The frame the fixture `name` draws.
fn frame_of(name: &str) -> Frame {
    match screen_of(name) {
        Screen::Frame(frame) => frame,
        _ => panic!("{name} is not a frame"),
    }
}

/// The library with every game of the fake server, and nothing over it.
fn library() -> Frame {
    let frame = Frame {
        toast: None,
        ..frame_of("frame-toast")
    };
    assert!(matches!(frame.page, Page::Library(_)), "the library's page");
    assert!(frame.summary.is_none(), "nothing over the page");
    frame
}

/// Home, and nothing over it.
fn home() -> Frame {
    let frame = Frame {
        summary: None,
        ..frame_of("frame-summary")
    };
    assert!(matches!(frame.page, Page::Home(_)), "Home's page");
    assert!(frame.toast.is_none(), "nothing over the page");
    frame
}

/// `page` under the summary or the toast of the fixture `name`.
fn under_card_of(name: &str, page: fn() -> Frame) -> Frame {
    let from = frame_of(name);
    assert!(
        from.summary.is_some() || from.toast.is_some(),
        "{name} has a card"
    );
    Frame {
        summary: from.summary,
        toast: from.toast,
        ..page()
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    /// Every press the screen reported: an element's id, or `route:` and the destination.
    seen: Rc<RefCell<Vec<String>>>,
}

fn rig(frame: Frame, keyboard: Option<KeyboardView>) -> Rig {
    rig_on(frame, keyboard, screens::Chrome::macos(), Ring::none())
}

fn rig_on(
    frame: Frame,
    keyboard: Option<KeyboardView>,
    chrome: screens::Chrome,
    ring: Ring,
) -> Rig {
    rig_of(Screen::Frame(frame), keyboard, chrome, ring)
}

fn rig_of(
    screen: Screen,
    keyboard: Option<KeyboardView>,
    chrome: screens::Chrome,
    ring: Ring,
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
    let seen: Rc<RefCell<Vec<String>>> = Default::default();
    let (pressed, routes, pointer) = (Rc::clone(&seen), Rc::clone(&seen), Rc::clone(&seen));
    let (ended, drawn) = (Rc::clone(&seen), Rc::clone(&seen));
    let window = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.activate = Rc::new(move |id, _, _| pressed.borrow_mut().push(id.to_owned()));
            actions.end_session = Rc::new(move |_, _| {
                ended.borrow_mut().push(elements::HUD_EXIT.to_owned());
            });
            actions.navigate = Rc::new(move |route, _, _| {
                routes.borrow_mut().push(format!("route:{route:?}"));
            });
            actions.pointer_used = Rc::new(move |_, _| {
                pointer.borrow_mut().push(POINTER.to_owned());
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome,
                form: photon::device::Form::Mac,
                ring,
                art: Default::default(),
                keyboard,
            };
            app.new(|_| View {
                screen,
                ui,
                seen: drawn,
            })
        })
        .unwrap()
        .into();
    let mut rig = Rig { cx, window, seen };
    rig.draw();
    rig
}

impl Rig {
    fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.refresh();
                let _ = window.draw(app);
            })
            .unwrap();
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.cx
            .simulate_window_resize(self.window, size(px(width), px(height)));
        self.draw();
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

    /// A person's click at `at`, through gpui's hit test, and what the screen reported of it.
    fn click(&mut self, at: Point<Pixels>) -> Vec<String> {
        self.seen.borrow_mut().clear();
        let modifiers = Modifiers::default();
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            pressed_button: None,
            modifiers,
        }));
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
        }));
        self.seen.borrow().clone()
    }

    fn scroll(&mut self, at: Point<Pixels>, down: f32) {
        self.send(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-down))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        }));
    }
}

fn placed(id: &str) -> Bounds<Pixels> {
    photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"))
}

/// Whether the element `id` was drawn with `at` inside it in the last frame.
fn lies_at(id: &str, at: Point<Pixels>) -> bool {
    photon::theme::placed(id).is_some_and(|bounds| bounds.contains(&at))
}

/// The ids of the tiles of `frame`'s page.
fn tiles_of(frame: Frame) -> Vec<String> {
    elements::elements(&Screen::Frame(frame))
        .into_iter()
        .map(|element| element.id)
        .filter(|id| id.ends_with(".open"))
        .collect()
}

/// Press the card of fixture `name` at `spot`, over a tile and over a tile's Play disc: the
/// screen reports `expected` and nothing else.
fn presses_only_the_card(
    name: &str,
    page: fn() -> Frame,
    spot: fn() -> Point<Pixels>,
    expected: &[&str],
) {
    let tiles = tiles_of(page());
    let mut card = rig(under_card_of(name, page), None);
    let mut page = rig(page(), None);
    let (mut over_tile, mut over_play) = (false, false);
    // On the page, clear of the card.
    let wheel = point(px(120.0), px(300.0));
    for width in (600..=1300).step_by(20) {
        for rig in [&mut card, &mut page] {
            rig.resize(width as f32, 700.0);
            rig.scroll(wheel, -10_000.0);
        }
        for step in 0..18 {
            if step > 0 {
                card.scroll(wheel, 24.0);
                page.scroll(wheel, 24.0);
            }
            card.draw();
            let at = spot();
            if !tiles.iter().any(|id| lies_at(id, at)) {
                continue;
            }
            let behind = page.click(at);
            let [behind] = behind.as_slice() else {
                continue;
            };
            let done = if behind.ends_with(".launch") {
                &mut over_play
            } else if behind.ends_with(".open") {
                &mut over_tile
            } else {
                continue;
            };
            if std::mem::replace(done, true) {
                continue;
            }
            assert_eq!(
                card.click(at),
                expected,
                "{name} at {at:?}, {width} wide, over {behind}"
            );
            if over_tile && over_play {
                return;
            }
        }
    }
    panic!("{name}: never lay over a tile ({over_tile}) and over its Play ({over_play})");
}

fn dismiss_summary_presses_nothing_behind_it() {
    presses_only_the_card(
        "frame-summary",
        library,
        || placed(elements::SUMMARY_DISMISS).center(),
        &[elements::SUMMARY_DISMISS],
    );
}

fn the_summary_s_text_presses_nothing() {
    presses_only_the_card(
        "frame-summary",
        library,
        || placed(elements::SUMMARY_DISMISS).origin + point(px(60.0), px(-40.0)),
        &[],
    );
}

fn the_toast_s_close_presses_nothing_behind_it() {
    presses_only_the_card(
        "frame-toast",
        // The library's grid ends where the × begins: only a tile's edge is ever under it.
        home,
        || placed(elements::TOAST_DISMISS).center(),
        &[elements::TOAST_DISMISS],
    );
}

fn the_toast_s_text_presses_nothing() {
    presses_only_the_card(
        "frame-toast",
        library,
        || placed(elements::TOAST_DISMISS).center() - point(px(150.0), px(0.0)),
        &[],
    );
}

fn the_toast_s_details_press_nothing_behind_them() {
    presses_only_the_card(
        "frame-toast",
        library,
        || placed(elements::TOAST_DETAILS).center(),
        &[elements::TOAST_DETAILS],
    );
}

fn the_toast_s_action_presses_nothing_behind_it() {
    presses_only_the_card(
        "frame-toast",
        library,
        || placed(elements::TOAST_ACTION).center(),
        &[elements::TOAST_ACTION],
    );
}

fn a_held_launch_s_cancel_presses_nothing_behind_it() {
    presses_only_the_card(
        "frame-toast-held",
        library,
        || placed(elements::TOAST_ACTION).center(),
        &[elements::TOAST_ACTION],
    );
}

/// What the frame does with every press it still does with one on a card: on touch the field being
/// typed in loses focus, so the software keyboard goes, and the ring a pad left goes.
fn a_press_on_a_card_still_ends_typing_and_hides_the_ring() {
    for (name, control) in [
        ("frame-summary", elements::SUMMARY_DISMISS),
        ("frame-toast", elements::TOAST_DISMISS),
    ] {
        let chrome = screens::Chrome {
            tap_blurs: true,
            ..screens::Chrome::macos()
        };
        let ring = Ring::on(elements::NAV_HOME);
        let mut rig = rig_on(under_card_of(name, library), None, chrome, ring);
        rig.cx
            .update_window(rig.window, |_, window, app| {
                let field = Button::focus_handle_for(elements::NAV_HOME, app);
                window.focus(&field, app);
                assert!(window.focused(app).is_some());
            })
            .unwrap();
        rig.draw();
        // The card's own text, beside its control.
        let at = if name == "frame-toast" {
            placed(control).center() - point(px(150.0), px(0.0))
        } else {
            placed(control).origin + point(px(60.0), px(-40.0))
        };
        assert_eq!(rig.click(at), [POINTER], "{name}");
        let focused = rig
            .cx
            .update_window(rig.window, |_, window, app| window.focused(app).is_some())
            .unwrap();
        assert!(!focused, "{name}: the press ends typing");
        // And the control under a press still gets it.
        let at = placed(control).center();
        assert_eq!(rig.click(at), [POINTER, control], "{name}'s control");
    }
}

/// With the ring showing, a finger that comes down on a tile moves no focus there: the tile would
/// draw its Play under the finger, and the tap's click, sent as it lifts, would start the game
/// (#363). The click moves the focus and opens the tile.
fn a_finger_moves_no_focus_before_its_click() {
    let ring = Ring::on(elements::FRAME_ACCOUNT);
    let mut rig = rig_on(library(), None, touch(), ring);
    let tile = tiles_of(library()).remove(0);
    let bounds = placed(&tile);
    // Beside the Play disc, which a desktop's tile always has.
    let position = point(bounds.center().x, bounds.bottom() - px(24.0));
    let (stayed, seen) = tap(&mut rig, &tile, position);
    assert_eq!(seen, [POINTER, &tile], "the click opens it");
    assert!(stayed, "the focus stays until then");
}

/// The same in a session, where the ring may still be on the tile that started it.
fn a_finger_moves_no_focus_in_a_session_before_its_click() {
    for name in [
        "hud-pill-bottom",
        "hud-pill-top",
        "hud-pill-left",
        "hud-pill-right",
    ] {
        for id in [elements::HUD_EXIT, elements::HUD_MENU] {
            let screen = screen_of(name);
            assert!(matches!(screen, Screen::Session(_)));
            let ring = Ring::on("library.app.gone");
            let mut rig = rig_of(screen, None, touch(), ring);
            let position = placed(id).center();
            let (stayed, seen) = tap(&mut rig, id, position);
            assert_eq!(
                seen,
                [POINTER, id],
                "{name}: the click presses what was touched"
            );
            assert!(stayed, "{name}: the focus stays until then");
        }
    }
}

/// The ring goes as soon as a finger moves a little, before it lifts, and as a mouse button comes down.
/// Nothing of a session's menu may move with it: the click would press what came under the finger, or
/// nothing. On every dock, with the menu closed, open and with a section, the buttons are where they are
/// with the ring on one of them and with none, on a touch screen and on a desktop.
fn a_sessions_buttons_stay_where_they_are_when_the_ring_goes() {
    let mut tried = 0;
    for fixture in fixtures::all() {
        let name = fixture.name;
        if !matches!(&fixture.screen, Screen::Session(session) if session.hud.is_some()) {
            continue;
        }
        let ids: Vec<String> = elements::elements(&fixture.screen)
            .into_iter()
            .map(|element| element.id)
            .collect();
        let places = |ring: Ring, touches: bool| {
            let chrome = if touches {
                touch()
            } else {
                screens::Chrome::macos()
            };
            let _rig = rig_of(screen_of(name), None, chrome, ring);
            ids.iter()
                .map(|id| (id.clone(), photon::theme::placed(id)))
                .collect::<Vec<_>>()
        };
        let still = places(Ring::none(), true);
        if !still
            .iter()
            .any(|(id, at)| id == elements::HUD_EXIT && at.is_some())
        {
            continue;
        }
        for touches in [true, false] {
            let still = places(Ring::none(), touches);
            for chosen in [elements::HUD_EXIT, elements::HUD_MIC, elements::HUD_CAPTURE] {
                let ringed = places(Ring::on(chosen), touches);
                assert_eq!(
                    ringed, still,
                    "{name}, touch {touches}: with the ring on {chosen}"
                );
                if photon::theme::placed(chosen).is_some() {
                    label_is_beside(&ids, &format!("{name}, touch {touches}, {chosen}"));
                }
            }
        }
        tried += 1;
    }
    assert!(tried > 8, "sessions with the menu's buttons: {tried}");
}

/// Nor when a refused change's notice comes or goes.
fn a_sessions_buttons_stay_where_they_are_under_a_notice() {
    let places = |notice: bool| {
        let mut screen = screen_of("hud-bar-notice");
        let Screen::Session(session) = &mut screen else {
            panic!("not a session");
        };
        let hud = session.hud.as_mut().expect("the menu");
        assert!(hud.notice.is_some());
        if !notice {
            hud.notice = None;
        }
        let _rig = rig_of(screen, None, screens::Chrome::macos(), Ring::none());
        [elements::HUD_MIC, elements::HUD_EXIT, elements::HUD_CLOSE].map(placed)
    };
    let without = places(false);
    assert!(photon::theme::placed(elements::HUD_LABEL).is_none());
    assert_eq!(places(true), without);
    let ids = [elements::HUD_MIC, elements::HUD_EXIT, elements::HUD_CLOSE].map(str::to_owned);
    label_is_beside(&ids, "a notice");
}

/// The label of the session's bar is drawn, and over none of the controls `ids`.
fn label_is_beside(ids: &[String], when: &str) {
    let label = photon::theme::placed(elements::HUD_LABEL)
        .unwrap_or_else(|| panic!("{when}: the name is shown nowhere"));
    for id in ids {
        if let Some(control) = photon::theme::placed(id) {
            assert!(!control.intersects(&label), "{when}: the label is on {id}");
        }
    }
}

/// And with no ring: the launch options scroll to the row that has the focus either way.
fn a_finger_moves_no_focus_in_the_launch_options_before_its_click() {
    let row = "game.options.res.720";
    let mut rig = rig_of(screen_of("options-solid"), None, touch(), Ring::none());
    let position = placed(row).center();
    let (stayed, seen) = tap(&mut rig, row, position);
    assert_eq!(seen, [row], "the click chooses it");
    assert!(stayed, "the focus stays until then");
}

/// The chrome of a host whose focus follows touch.
fn touch() -> screens::Chrome {
    screens::Chrome {
        tap_blurs: true,
        ..screens::Chrome::macos()
    }
}

/// A finger's tap on `id` at `position`, as the mobile platforms send one. Whether the focus stayed
/// where it was until the click, and what the screen reported.
fn tap(rig: &mut Rig, id: &str, position: Point<Pixels>) -> (bool, Vec<String>) {
    let focused = |rig: &mut Rig| {
        let id = SharedString::from(id.to_owned());
        rig.cx
            .update_window(rig.window, |_, window, app| {
                Button::focus_handle_for(id, app).is_focused(window)
            })
            .unwrap()
    };
    let mut stayed = true;
    for phase in [PointerPhase::Down, PointerPhase::Up] {
        rig.send(PlatformInput::Pointer(PointerEvent {
            phase,
            device: PointerDevice::Touch,
            pointer_id: 0,
            timestamp_ns: 0,
            position,
            pressure: None,
            buttons: Vec::new(),
            modifiers: Modifiers::default(),
        }));
        stayed &= !focused(rig);
    }
    (stayed, rig.click(position))
}

/// The wheel over a card still scrolls the page under it.
fn the_page_scrolls_under_a_card() {
    for (name, control) in [
        ("frame-summary", elements::SUMMARY_DISMISS),
        ("frame-toast", elements::TOAST_DISMISS),
    ] {
        let mut rig = rig(under_card_of(name, library), None);
        rig.resize(1120.0, 560.0);
        let first = elements::app_open(fixtures::fake_id(2));
        let (before, card) = (placed(&first).origin.y, placed(control));
        rig.scroll(card.center(), 60.0);
        assert!(
            placed(&first).origin.y < before,
            "{name}: the page scrolled"
        );
        assert_eq!(placed(control), card, "{name}: the card stayed");
    }
}

/// Home's stage and rails scroll under the strip (the library's page starts below it): a press on
/// a destination goes there, and does not also open the tile or start the
/// game that Home has scrolled under it.
fn the_strip_presses_nothing_behind_it() {
    let page: Vec<String> = elements::elements(&Screen::Frame(home()))
        .into_iter()
        .map(|element| element.id)
        .filter(|id| id.starts_with("home."))
        .collect();
    let mut rig = rig(home(), None);
    let middle = point(px(560.0), px(400.0));
    let mut tried = 0;
    for _ in 0..80 {
        rig.scroll(middle, 20.0);
        for id in [elements::NAV_HOME, elements::NAV_LIBRARY] {
            let at = placed(id).center();
            let behind = page
                .iter()
                .find(|id| photon::theme::placed(id).is_some_and(|bounds| bounds.contains(&at)));
            if let Some(behind) = behind {
                let seen = rig.click(at);
                assert_eq!(seen, [id], "{id} over {behind}");
                tried += 1;
            }
        }
    }
    assert!(tried > 0, "nothing of Home ever lay under the strip");
}

/// The strip keeps its presses, not the wheel: a scroll that starts on it moves the page.
fn a_scroll_on_the_strip_scrolls_the_page() {
    let mut rig = rig(home(), None);
    let play = elements::HOME_HERO_LAUNCH;
    let before = placed(play).origin.y;
    let strip = placed(elements::NAV_HOME);
    rig.scroll(strip.center(), 60.0);
    assert!(placed(play).origin.y < before, "the page scrolled");
    assert_eq!(placed(elements::NAV_HOME), strip, "the strip stayed");
}

/// Couch mode's strip while focus is down the page is only a name: what it hides takes no press.
fn a_faded_strip_takes_no_press() {
    let ring = |strip_faded| Ring {
        strip_faded,
        ..Ring::none()
    };
    let chrome = screens::Chrome::macos;
    let mut shown = rig_on(library(), None, chrome(), ring(false));
    let at = placed(elements::NAV_HOME).center();
    assert_eq!(shown.click(at).len(), 1, "the strip's Home");
    let mut faded = rig_on(library(), None, chrome(), ring(true));
    assert_eq!(faded.click(at), [] as [&str; 0]);
    let with_ring = Ring {
        strip_faded: true,
        ..Ring::on(elements::app_open(fixtures::fake_id(2)))
    };
    let mut faded = rig_on(library(), None, chrome(), with_ring);
    assert_eq!(faded.click(at), [POINTER], "the ring a pad left goes");
}

/// A press on the strip's empty room still drags the window. gpui's headless window has no drag:
/// `start_window_move` there is `unimplemented!()`, so reaching it is a panic that says so.
fn a_press_on_the_strip_s_empty_room_drags_the_window() {
    let mut rig = rig(library(), None);
    let library_item = placed(elements::NAV_LIBRARY);
    let at = point(library_item.right() + px(40.0), library_item.center().y);
    std::panic::set_hook(Box::new(|_| {}));
    let pressed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rig.click(at)));
    let _ = std::panic::take_hook();
    let panic = pressed.expect_err("the press asked the window to move");
    let said = panic
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    assert!(said.contains("not implemented"), "{said}");
    // The app was left in the middle of an update: nothing of it can be dropped cleanly.
    std::mem::forget(rig);
}

/// Couch mode's keyboard covers the screen: a mouse press on a key or beside the keys does
/// nothing to the page behind it.
fn the_on_screen_keyboard_presses_nothing_behind_it() {
    let view = fixtures::keyboard("sign-in-keyboard").expect("the keyboard fixture");
    let mut keyboard = rig(library(), Some(view));
    let mut page = rig(library(), None);
    let mut tried = 0;
    for y in (120..=680).step_by(40) {
        for x in (40..=1080).step_by(80) {
            let at = point(px(x as f32), px(y as f32));
            if page.click(at).is_empty() {
                continue;
            }
            assert_eq!(keyboard.click(at), [] as [&str; 0], "at {at:?}");
            tried += 1;
        }
    }
    assert!(tried > 4, "the page has things to press: {tried}");
    let strip = placed(elements::NAV_HOME).center();
    assert_eq!(page.click(strip).len(), 1, "the strip's Home");
    assert_eq!(keyboard.click(strip), [] as [&str; 0], "the strip");
}

const CASES: &[(&str, fn())] = &[
    (
        "a_finger_moves_no_focus_before_its_click",
        a_finger_moves_no_focus_before_its_click,
    ),
    (
        "a_finger_moves_no_focus_in_a_session_before_its_click",
        a_finger_moves_no_focus_in_a_session_before_its_click,
    ),
    (
        "a_sessions_buttons_stay_where_they_are_when_the_ring_goes",
        a_sessions_buttons_stay_where_they_are_when_the_ring_goes,
    ),
    (
        "a_sessions_buttons_stay_where_they_are_under_a_notice",
        a_sessions_buttons_stay_where_they_are_under_a_notice,
    ),
    (
        "a_finger_moves_no_focus_in_the_launch_options_before_its_click",
        a_finger_moves_no_focus_in_the_launch_options_before_its_click,
    ),
    (
        "dismiss_summary_presses_nothing_behind_it",
        dismiss_summary_presses_nothing_behind_it,
    ),
    (
        "the_summary_s_text_presses_nothing",
        the_summary_s_text_presses_nothing,
    ),
    (
        "the_toast_s_close_presses_nothing_behind_it",
        the_toast_s_close_presses_nothing_behind_it,
    ),
    (
        "the_toast_s_text_presses_nothing",
        the_toast_s_text_presses_nothing,
    ),
    (
        "the_toast_s_details_press_nothing_behind_them",
        the_toast_s_details_press_nothing_behind_them,
    ),
    (
        "the_toast_s_action_presses_nothing_behind_it",
        the_toast_s_action_presses_nothing_behind_it,
    ),
    (
        "a_held_launch_s_cancel_presses_nothing_behind_it",
        a_held_launch_s_cancel_presses_nothing_behind_it,
    ),
    (
        "a_press_on_a_card_still_ends_typing_and_hides_the_ring",
        a_press_on_a_card_still_ends_typing_and_hides_the_ring,
    ),
    (
        "the_page_scrolls_under_a_card",
        the_page_scrolls_under_a_card,
    ),
    (
        "the_strip_presses_nothing_behind_it",
        the_strip_presses_nothing_behind_it,
    ),
    (
        "a_scroll_on_the_strip_scrolls_the_page",
        a_scroll_on_the_strip_scrolls_the_page,
    ),
    ("a_faded_strip_takes_no_press", a_faded_strip_takes_no_press),
    (
        "a_press_on_the_strip_s_empty_room_drags_the_window",
        a_press_on_the_strip_s_empty_room_drags_the_window,
    ),
    (
        "the_on_screen_keyboard_presses_nothing_behind_it",
        the_on_screen_keyboard_presses_nothing_behind_it,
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
