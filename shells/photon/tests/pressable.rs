//! Policy tests for `kit::pressable`: Enter (`Any` vs `PlainOnly`), Space (`Activates` vs
//! `UnlessRemoteMenu` for macOS and tvOS), remote Select (`enter`), Tab (`Window`, `Cycle`,
//! `None`), disabled state, accessibility scopes (`Full` vs `NativeOnly`), and pointer policies
//! (`Click`, `ClickStopPropagation`, `MouseDownStopPropagation`, `None`). It also pins the session
//! HUD's three `SpacePolicy::hud()` sites, on macOS and as tvOS draws them.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case,
//! matching `tests/frame_keys.rs`.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    canvas, div, point, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Bounds, Context,
    ElementId, HeadlessAppContext, IntoElement, KeyDownEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, Platform as _, PlatformInput, Render, ScrollDelta,
    ScrollWheelEvent, SharedString, TouchPhase, Window,
};
use gpui_ui_kit::{AccessibilityTree, AriaRole, AriaState, Button};
use photon::platform::keys::Os;
use photon::screens::kit::{
    self, EnterPolicy, PointerPolicy, PressA11y, PressPolicy, SpacePolicy, TabPolicy,
};

type Build = Box<dyn Fn(&mut Window, &mut App) -> AnyElement>;

struct View {
    build: Build,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.build)(window, cx)
    }
}

fn app() -> HeadlessAppContext {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::screens::bind_keys(app);
    });
    cx
}

fn open(cx: &mut HeadlessAppContext, build: Build) -> AnyWindowHandle {
    let win: AnyWindowHandle = cx
        .open_window(size(px(400.0), px(300.0)), move |_, app: &mut App| {
            app.new(|_| View { build })
        })
        .expect("open window")
        .into();
    draw(cx, win);
    win
}

fn draw(cx: &mut HeadlessAppContext, w: AnyWindowHandle) {
    cx.update_window(w, |_, window, app| window.draw(app).clear(app))
        .expect("draw");
}

fn focus_id(cx: &mut HeadlessAppContext, w: AnyWindowHandle, id: &'static str) {
    cx.update_window(w, |_, window, app| {
        let handle = Button::focus_handle_for(SharedString::from(id), app);
        window.focus(&handle, app);
    })
    .expect("focus");
    draw(cx, w);
}

fn is_focused(cx: &mut HeadlessAppContext, w: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(w, |_, window, app| {
        Button::focus_handle_for(SharedString::from(id), app).is_focused(window)
    })
    .expect("is_focused")
}

fn press_key(cx: &mut HeadlessAppContext, w: AnyWindowHandle, keys: &str) -> bool {
    let keystroke = Keystroke::parse(keys).expect("keystroke");
    let consumed = cx
        .update_window(w, |_, window, app| {
            window.dispatch_keystroke(keystroke, app)
        })
        .expect("dispatch keystroke");
    cx.run_until_parked();
    draw(cx, w);
    consumed
}

/// `key` repeated by the system: held since before the focused control had the focus.
fn repeat_key(cx: &mut HeadlessAppContext, w: AnyWindowHandle, key: &str) {
    dispatch(
        cx,
        w,
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse(key).expect("keystroke"),
            is_held: true,
            prefer_character_input: false,
        }),
    );
}

fn release_key(cx: &mut HeadlessAppContext, w: AnyWindowHandle, key: &str) {
    dispatch(
        cx,
        w,
        PlatformInput::KeyUp(gpui::KeyUpEvent {
            keystroke: Keystroke::parse(key).expect("keystroke"),
        }),
    );
}

fn dispatch(cx: &mut HeadlessAppContext, w: AnyWindowHandle, event: PlatformInput) {
    cx.update_window(w, |_, window, app| {
        window.dispatch_event(event, app);
    })
    .expect("dispatch event");
    cx.run_until_parked();
    draw(cx, w);
}

fn mouse_down(cx: &mut HeadlessAppContext, w: AnyWindowHandle, x: f32, y: f32) {
    cx.update_window(w, |_, window, app| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(x), px(y)),
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }),
            app,
        );
    })
    .expect("mouse down");
    cx.run_until_parked();
    draw(cx, w);
}

fn click_at(cx: &mut HeadlessAppContext, w: AnyWindowHandle, x: f32, y: f32) {
    for event in [
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }),
    ] {
        cx.update_window(w, |_, window, app| {
            window.dispatch_event(event, app);
        })
        .expect("click");
    }
    cx.run_until_parked();
    draw(cx, w);
}

fn counter(cell: &Rc<Cell<u32>>) -> photon::screens::Cb {
    let cell = Rc::clone(cell);
    Rc::new(move |_, _| cell.set(cell.get() + 1))
}

fn enter_any_vs_plain_only() {
    let mut cx = app();
    let any_hits = Rc::new(Cell::new(0u32));
    let plain_hits = Rc::new(Cell::new(0u32));
    let modified_hits = Rc::new(Cell::new(0u32));
    let (a, p, m) = (
        Rc::clone(&any_hits),
        Rc::clone(&plain_hits),
        Rc::clone(&modified_hits),
    );
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let m_key = Rc::clone(&m);
            div()
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "btn.any",
                    PressA11y::button("Any"),
                    Some(counter(&a)),
                    PressPolicy::default().enter(EnterPolicy::Any),
                    cx,
                ))
                .child(
                    kit::pressable(
                        div().w(px(80.0)).h(px(30.0)),
                        "btn.plain",
                        PressA11y::button("Plain"),
                        Some(counter(&p)),
                        PressPolicy::default().enter(EnterPolicy::PlainOnly),
                        cx,
                    )
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        let mods = &event.keystroke.modifiers;
                        if event.keystroke.key == "enter" && (mods.platform || mods.control) {
                            m_key.set(m_key.get() + 1);
                            cx.stop_propagation();
                        }
                    }),
                )
                .into_any_element()
        }),
    );

    focus_id(&mut cx, win, "btn.any");
    press_key(&mut cx, win, "enter");
    assert_eq!(any_hits.get(), 1, "EnterPolicy::Any fires on plain Enter");
    press_key(&mut cx, win, "cmd-enter");
    assert_eq!(any_hits.get(), 2, "EnterPolicy::Any fires on cmd-enter");
    press_key(&mut cx, win, "ctrl-enter");
    assert_eq!(any_hits.get(), 3, "EnterPolicy::Any fires on ctrl-enter");

    // Only the key going down is a press: neither its release nor the repeats of one still held.
    for key in ["enter", "space"] {
        any_hits.set(2);
        press_key(&mut cx, win, key);
        release_key(&mut cx, win, key);
        assert_eq!(any_hits.get(), 3, "{key} down and up is one press");
        for _ in 0..3 {
            repeat_key(&mut cx, win, key);
        }
        release_key(&mut cx, win, key);
        assert_eq!(any_hits.get(), 3, "a held {key} is no press");
    }

    focus_id(&mut cx, win, "btn.plain");
    press_key(&mut cx, win, "enter");
    assert_eq!(
        plain_hits.get(),
        1,
        "EnterPolicy::PlainOnly fires on plain Enter"
    );
    assert_eq!(modified_hits.get(), 0);
    press_key(&mut cx, win, "cmd-enter");
    assert_eq!(
        plain_hits.get(),
        1,
        "EnterPolicy::PlainOnly leaves cmd-enter to caller"
    );
    assert_eq!(modified_hits.get(), 1, "chained handler receives cmd-enter");
    press_key(&mut cx, win, "ctrl-enter");
    assert_eq!(
        plain_hits.get(),
        1,
        "EnterPolicy::PlainOnly leaves ctrl-enter to caller"
    );
    assert_eq!(
        modified_hits.get(),
        2,
        "chained handler receives ctrl-enter"
    );
}

fn space_activates_vs_remote_menu() {
    let mut cx = app();
    let always_hits = Rc::new(Cell::new(0u32));
    let mac_hits = Rc::new(Cell::new(0u32));
    let tv_hits = Rc::new(Cell::new(0u32));
    let bubbled_space = Rc::new(Cell::new(0u32));
    let (a, m, t, b) = (
        Rc::clone(&always_hits),
        Rc::clone(&mac_hits),
        Rc::clone(&tv_hits),
        Rc::clone(&bubbled_space),
    );
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let b_key = Rc::clone(&b);
            div()
                .on_key_down(move |event: &KeyDownEvent, _, _| {
                    if event.keystroke.key == "space" {
                        b_key.set(b_key.get() + 1);
                    }
                })
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "space.always",
                    PressA11y::button("Always"),
                    Some(counter(&a)),
                    PressPolicy::default().space(SpacePolicy::Activates),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "space.mac",
                    PressA11y::button("Mac HUD"),
                    Some(counter(&m)),
                    PressPolicy::default().space(SpacePolicy::UnlessRemoteMenu(Os::MacOs)),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "space.tv",
                    PressA11y::button("TV HUD"),
                    Some(counter(&t)),
                    PressPolicy::default().space(SpacePolicy::UnlessRemoteMenu(Os::TvOs)),
                    cx,
                ))
                .into_any_element()
        }),
    );

    focus_id(&mut cx, win, "space.always");
    press_key(&mut cx, win, "space");
    assert_eq!(
        always_hits.get(),
        1,
        "SpacePolicy::Activates fires on Space"
    );
    assert_eq!(
        bubbled_space.get(),
        0,
        "Space stops propagation when handled"
    );

    focus_id(&mut cx, win, "space.mac");
    press_key(&mut cx, win, "space");
    assert_eq!(mac_hits.get(), 1, "UnlessRemoteMenu(MacOs) fires on Space");
    assert_eq!(bubbled_space.get(), 0);

    focus_id(&mut cx, win, "space.tv");
    press_key(&mut cx, win, "space");
    assert_eq!(
        tv_hits.get(),
        0,
        "UnlessRemoteMenu(TvOs) must not fire on remote Play/Pause (Space)"
    );
    assert_eq!(
        bubbled_space.get(),
        1,
        "UnlessRemoteMenu(TvOs) lets Space bubble to the session-menu binding"
    );
    // tvOS Siri Remote Select arrives in GPUI as `enter`.
    press_key(&mut cx, win, "enter");
    assert_eq!(
        tv_hits.get(),
        1,
        "remote Select (enter) still activates under UnlessRemoteMenu(TvOs)"
    );
    assert_eq!(bubbled_space.get(), 1);
}

fn tab_window_vs_cycle_vs_none() {
    let mut cx = app();
    let cycle = Rc::new(vec!["cyc.a".to_owned(), "cyc.b".to_owned()]);
    let cycle_for_view = Rc::clone(&cycle);
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let noop: photon::screens::Cb = Rc::new(|_, _| {});
            div()
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "win.a",
                    PressA11y::button("Win A"),
                    Some(Rc::clone(&noop)),
                    PressPolicy::default().tab(TabPolicy::Window),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "win.skip",
                    PressA11y::button("Skip"),
                    Some(Rc::clone(&noop)),
                    PressPolicy::default().tab(TabPolicy::None),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "win.b",
                    PressA11y::button("Win B"),
                    Some(Rc::clone(&noop)),
                    PressPolicy::default().tab(TabPolicy::Window),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "cyc.a",
                    PressA11y::button("Cyc A"),
                    Some(Rc::clone(&noop)),
                    PressPolicy::default().cycle(&cycle_for_view),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "cyc.b",
                    PressA11y::button("Cyc B"),
                    Some(noop),
                    PressPolicy::default().cycle(&cycle_for_view),
                    cx,
                ))
                .into_any_element()
        }),
    );

    focus_id(&mut cx, win, "win.a");
    assert!(is_focused(&mut cx, win, "win.a"));
    press_key(&mut cx, win, "tab");
    assert!(
        is_focused(&mut cx, win, "win.b"),
        "TabPolicy::Window moves to next tab stop, skipping TabPolicy::None"
    );
    press_key(&mut cx, win, "shift-tab");
    assert!(
        is_focused(&mut cx, win, "win.a"),
        "Shift-Tab moves back in window tab order"
    );

    focus_id(&mut cx, win, "cyc.a");
    press_key(&mut cx, win, "tab");
    assert!(is_focused(&mut cx, win, "cyc.b"), "Cycle Tab advances");
    press_key(&mut cx, win, "tab");
    assert!(
        is_focused(&mut cx, win, "cyc.a"),
        "Cycle Tab wraps from last to first instead of leaving modal"
    );
    press_key(&mut cx, win, "shift-tab");
    assert!(
        is_focused(&mut cx, win, "cyc.b"),
        "Cycle Shift-Tab wraps from first to last"
    );
}

fn disabled_ignores_keys_and_marks_a11y() {
    let mut cx = app();
    cx.update(|app| app.set_global(AccessibilityTree::new()));
    let hits = Rc::new(Cell::new(0u32));
    let h = Rc::clone(&hits);
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            kit::pressable(
                div().w(px(80.0)).h(px(30.0)),
                "btn.off",
                PressA11y::button("Disabled control"),
                Some(counter(&h)),
                PressPolicy::default().enabled(false),
                cx,
            )
            .into_any_element()
        }),
    );

    let states = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .find(|n| matches!(&n.element_id, ElementId::Name(name) if name.as_ref() == "btn.off"))
            .map(|n| n.props.states.clone())
    });
    assert_eq!(
        states,
        Some(vec![AriaState::Disabled]),
        "disabled pressable marks AriaState::Disabled"
    );

    focus_id(&mut cx, win, "btn.off");
    press_key(&mut cx, win, "enter");
    press_key(&mut cx, win, "space");
    click_at(&mut cx, win, 10.0, 10.0);
    assert_eq!(hits.get(), 0, "disabled pressable ignores keys and clicks");
}

fn a11y_full_vs_native_only() {
    std::env::set_var("GPUI_A11Y_ACTIVE", "1");
    let mut cx = app();
    cx.update(|app| app.set_global(AccessibilityTree::new()));
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let noop: photon::screens::Cb = Rc::new(|_, _| {});
            div()
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "ax.full",
                    PressA11y::button("Full button")
                        .selected(true)
                        .expanded(Some(true))
                        .pressed(true),
                    Some(noop),
                    PressPolicy::default(),
                    cx,
                ))
                .child(kit::pressable(
                    div().w(px(80.0)).h(px(30.0)),
                    "ax.native",
                    PressA11y::button("Touch button").native_only(),
                    None,
                    PressPolicy::default()
                        .tab(TabPolicy::None)
                        .pointer(PointerPolicy::None)
                        .cursor_pointer(false),
                    cx,
                ))
                .into_any_element()
        }),
    );

    let toolkit_nodes: Vec<(String, AriaRole, Vec<AriaState>)> = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .filter_map(|n| match &n.element_id {
                ElementId::Name(name) => {
                    Some((name.to_string(), n.props.role, n.props.states.clone()))
                }
                _ => None,
            })
            .collect()
    });
    assert_eq!(
        toolkit_nodes,
        vec![(
            "ax.full".to_owned(),
            AriaRole::Button,
            vec![
                AriaState::Selected(true),
                AriaState::Expanded(true),
                AriaState::Pressed(true),
            ],
        )],
        "Full registers in AccessibilityTree; NativeOnly does not"
    );

    let native_json = cx
        .update_window(win, |_, window, _| window.debug_a11y_tree_json())
        .expect("read native tree")
        .expect("native tree active");
    assert!(
        native_json.contains("Full button") && native_json.contains("Touch button"),
        "both Full and NativeOnly emit native GPUI accessibility labels"
    );
}

fn pointer_policies() {
    let mut cx = app();
    let click_child = Rc::new(Cell::new(0u32));
    let click_parent = Rc::new(Cell::new(0u32));
    let stop_child = Rc::new(Cell::new(0u32));
    let stop_parent = Rc::new(Cell::new(0u32));
    let down_child = Rc::new(Cell::new(0u32));
    let down_parent = Rc::new(Cell::new(0u32));
    let none_child = Rc::new(Cell::new(0u32));
    let none_parent = Rc::new(Cell::new(0u32));

    let (cc, cp, sc, sp, dc, dp, nc, np) = (
        Rc::clone(&click_child),
        Rc::clone(&click_parent),
        Rc::clone(&stop_child),
        Rc::clone(&stop_parent),
        Rc::clone(&down_child),
        Rc::clone(&down_parent),
        Rc::clone(&none_child),
        Rc::clone(&none_parent),
    );
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let (cp2, sp2, dp2, np2) = (
                Rc::clone(&cp),
                Rc::clone(&sp),
                Rc::clone(&dp),
                Rc::clone(&np),
            );
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("parent.click")
                        .w(px(100.0))
                        .h(px(40.0))
                        .on_click(move |_, _, _| cp2.set(cp2.get() + 1))
                        .child(kit::pressable(
                            div().w(px(100.0)).h(px(40.0)),
                            "child.click",
                            PressA11y::button("Click"),
                            Some(counter(&cc)),
                            PressPolicy::default().pointer(PointerPolicy::Click),
                            cx,
                        )),
                )
                .child(
                    div()
                        .id("parent.stop")
                        .w(px(100.0))
                        .h(px(40.0))
                        .on_click(move |_, _, _| sp2.set(sp2.get() + 1))
                        .child(kit::pressable(
                            div().w(px(100.0)).h(px(40.0)),
                            "child.stop",
                            PressA11y::button("Click Stop"),
                            Some(counter(&sc)),
                            PressPolicy::default()
                                .tab(TabPolicy::None)
                                .pointer(PointerPolicy::ClickStopPropagation),
                            cx,
                        )),
                )
                .child(
                    div()
                        .id("parent.down")
                        .w(px(100.0))
                        .h(px(40.0))
                        .on_mouse_down(MouseButton::Left, move |_, _, _| dp2.set(dp2.get() + 1))
                        .child(kit::pressable(
                            div().w(px(100.0)).h(px(40.0)),
                            "child.down",
                            PressA11y::button("Down Stop").native_only(),
                            Some(counter(&dc)),
                            PressPolicy::default()
                                .tab(TabPolicy::None)
                                .pointer(PointerPolicy::MouseDownStopPropagation)
                                .cursor_pointer(false),
                            cx,
                        )),
                )
                .child(
                    div()
                        .id("parent.none")
                        .w(px(100.0))
                        .h(px(40.0))
                        .on_click(move |_, _, _| np2.set(np2.get() + 1))
                        .child(kit::pressable(
                            div().w(px(100.0)).h(px(40.0)),
                            "child.none",
                            PressA11y::button("None").native_only(),
                            Some(counter(&nc)),
                            PressPolicy::default()
                                .tab(TabPolicy::None)
                                .pointer(PointerPolicy::None)
                                .cursor_pointer(false),
                            cx,
                        )),
                )
                .into_any_element()
        }),
    );

    click_at(&mut cx, win, 20.0, 20.0);
    assert_eq!(click_child.get(), 1, "PointerPolicy::Click fires child");
    assert_eq!(
        click_parent.get(),
        1,
        "PointerPolicy::Click lets click propagate"
    );

    click_at(&mut cx, win, 20.0, 60.0);
    assert_eq!(
        stop_child.get(),
        1,
        "PointerPolicy::ClickStopPropagation fires child"
    );
    assert_eq!(
        stop_parent.get(),
        0,
        "PointerPolicy::ClickStopPropagation stops propagation"
    );

    mouse_down(&mut cx, win, 20.0, 100.0);
    assert_eq!(
        down_child.get(),
        1,
        "PointerPolicy::MouseDownStopPropagation fires immediately on mouse-down"
    );
    assert_eq!(
        down_parent.get(),
        0,
        "PointerPolicy::MouseDownStopPropagation stops propagation"
    );

    click_at(&mut cx, win, 20.0, 140.0);
    assert_eq!(
        none_child.get(),
        0,
        "PointerPolicy::None does not handle click"
    );
    assert_eq!(
        none_parent.get(),
        1,
        "parent still receives click under PointerPolicy::None"
    );
}

/// The real session screen (the `hud-bar` fixture, input released) with a dismissable banner, and
/// what is pressed on it: element ids, and `"engage"` for a press that reached the picture.
fn hud_with_banner(
    cx: &mut HeadlessAppContext,
) -> (AnyWindowHandle, Rc<std::cell::RefCell<Vec<String>>>) {
    use photon::elements::HUD_EXIT;
    use photon::model::hud::{Alert, AlertKind, Tone};
    use photon::screens::{Actions, Focus, Screen, Ui};

    struct Session {
        screen: Screen,
        ui: Ui,
    }
    impl Render for Session {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            // The ring is on what has the focus, in every frame, as after a key: End session takes
            // a key only where the frame before showed that (`screens::seen_ring`).
            self.ui.ring = photon::screens::Ring {
                focused: photon::elements::elements(&self.screen)
                    .into_iter()
                    .map(|element| SharedString::from(element.id))
                    .find(|id| Button::focus_handle_for(id.clone(), cx).is_focused(window)),
                visible: true,
                ..photon::screens::Ring::none()
            };
            photon::screens::render(&self.screen, &self.ui, cx)
        }
    }

    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "hud-bar")
        .expect("the hud-bar fixture")
        .screen;
    let Screen::Session(session) = &mut screen else {
        panic!("hud-bar is a session");
    };
    session
        .hud
        .as_mut()
        .expect("hud-bar has a HUD")
        .alerts
        .push(Alert {
            kind: AlertKind::Decode,
            tone: Tone::Warning,
            title: "Video decoding is struggling".to_owned(),
            message: "Frames are arriving late.".to_owned(),
            figure: None,
            dismissable: true,
        });
    let pressed: Rc<std::cell::RefCell<Vec<String>>> = Default::default();
    let seen = Rc::clone(&pressed);
    let win: AnyWindowHandle = cx
        .open_window(size(px(1280.0), px(800.0)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            let activated = Rc::clone(&seen);
            actions.activate = Rc::new(move |id, _, _| activated.borrow_mut().push(id.to_owned()));
            let ended = Rc::clone(&seen);
            actions.end_session = Rc::new(move |_, _| ended.borrow_mut().push(HUD_EXIT.to_owned()));
            let engaged = Rc::clone(&seen);
            actions.engage = Rc::new(move |_, _| engaged.borrow_mut().push("engage".to_owned()));
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: photon::screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| Session { screen, ui })
        })
        .expect("open window")
        .into();
    draw(cx, win);
    (win, pressed)
}

/// The session HUD's three `SpacePolicy::hud()` sites, through the real session screen
/// ([`hud_with_banner`]): the bar's icon button (`hud_view::icon_button`, Capture), the kit's
/// glyph pill (`kit::action_glyph`, End session) and the banner (`hud_view::dismiss_target`).
/// Returns, per site, how many presses Space and then Return made.
fn hud_site_presses() -> Vec<(&'static str, u32, u32)> {
    use photon::elements::{HUD_ALERT_DISMISS, HUD_CAPTURE, HUD_EXIT};
    let mut cx = app();
    let (win, pressed) = hud_with_banner(&mut cx);
    let mut counts = Vec::new();
    for site in [HUD_CAPTURE, HUD_EXIT, HUD_ALERT_DISMISS] {
        let count = |key: &str, cx: &mut HeadlessAppContext| {
            pressed.borrow_mut().clear();
            focus_id(cx, win, site);
            assert!(is_focused(cx, win, site), "{site} takes the focus");
            press_key(cx, win, key);
            pressed.borrow().iter().filter(|id| *id == site).count() as u32
        };
        let space = count("space", &mut cx);
        let enter = count("enter", &mut cx);
        counts.push((site, space, enter));
    }
    counts
}

/// #187: a click on the banner over the picture dismisses it, and is not the picture's (which would
/// capture the input).
fn a_click_on_the_banner_dismisses_it_and_leaves_the_picture_alone() {
    let mut cx = app();
    let (win, pressed) = hud_with_banner(&mut cx);
    let banner_y = photon::theme::hud::EDGE_INSET + photon::theme::tokens::S4;
    click_at(&mut cx, win, 640.0, banner_y);
    assert_eq!(*pressed.borrow(), [photon::elements::HUD_ALERT_DISMISS]);
    pressed.borrow_mut().clear();
    click_at(&mut cx, win, 640.0, 400.0);
    assert_eq!(*pressed.borrow(), ["engage"], "the picture's own click");
}

/// Control for [`hud_sites_leave_space_to_the_remote_on_tvos`]: on macOS Space presses each HUD
/// site, as Return does.
fn hud_sites_press_on_space_on_macos() {
    for (site, space, enter) in hud_site_presses() {
        assert_eq!((space, enter), (1, 1), "{site}: Space and Return press it");
    }
}

/// Site pins (`SpacePolicy::hud()`): drawn as tvOS draws them (`SpacePolicy::set_hud_os`), Space
/// presses none of the HUD's three sites (it is the remote's Play/Pause, the session-menu key);
/// Return still does. A site on `SpacePolicy::Activates` would press on Space.
fn hud_sites_leave_space_to_the_remote_on_tvos() {
    SpacePolicy::set_hud_os(Os::TvOs);
    for (site, space, enter) in hud_site_presses() {
        assert_eq!(space, 0, "{site}: Space is the remote's, not the button's");
        assert_eq!(enter, 1, "{site}: Return still presses it");
    }
}

/// Pin `kit::Dialog` scrim occlusion: clicks on the scrim over an underlying page control must
/// not activate the control behind the dialog (certificate, remove, and couch dialogs set
/// `close_on_backdrop(false)` and rely on `.occlude()`).
fn dialog_scrim_occludes_page_controls() {
    use photon::screens::{Actions, Chrome, Focus, Ring, Ui};

    let render_case = |with_dialog: bool| -> u32 {
        let mut cx = app();
        let behind_hits = Rc::new(Cell::new(0u32));
        let hits = Rc::clone(&behind_hits);
        let win = open(
            &mut cx,
            Box::new(move |_, cx| {
                let ui = Ui {
                    actions: Actions::inert(),
                    focus: Focus::new(cx),
                    chrome: Chrome::macos(),
                    form: photon::device::Form::Mac,
                    ring: Ring::none(),
                    art: Default::default(),
                    keyboard: None,
                };
                let mut root = div().relative().size_full().child(kit::pressable(
                    div().w(px(120.0)).h(px(60.0)),
                    "page.behind",
                    PressA11y::button("Behind"),
                    Some(counter(&hits)),
                    PressPolicy::default(),
                    cx,
                ));
                if with_dialog {
                    root = root.child(
                        kit::dialog("scrim-test", "Confirm", &ui)
                            .close_on_backdrop(false)
                            .content(div().child("Body"))
                            .footer(div().child("Footer")),
                    );
                }
                root.into_any_element()
            }),
        );
        click_at(&mut cx, win, 20.0, 20.0);
        behind_hits.get()
    };

    assert_eq!(
        render_case(false),
        1,
        "control: click reaches the page button when no dialog scrim is shown"
    );
    assert_eq!(
        render_case(true),
        0,
        "dialog scrim must occlude clicks over underlying page controls"
    );
}

/// Pin `kit::switch` press policy (`EnterPolicy::PlainOnly`, `enabled`) on the real Account
/// settings screen (`account-appearance`, `SwitchLayout::Leading`).
fn account_switch_press_policy() {
    use photon::model::account::Block;
    use photon::screens::{Actions, Chrome, Focus, Page, Ring, Screen, Ui};

    struct ScreenView {
        screen: Screen,
        ui: Ui,
    }
    impl Render for ScreenView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::screens::render(&self.screen, &self.ui, cx)
        }
    }

    const SWITCH_ID: &str = "account.appearance.couch";

    let open_account = |enabled: bool| -> (HeadlessAppContext, AnyWindowHandle, Rc<Cell<u32>>) {
        let mut screen = photon::fixtures::all()
            .into_iter()
            .find(|f| f.name == "account-appearance")
            .expect("account-appearance fixture")
            .screen;
        if !enabled {
            let Screen::Frame(frame) = &mut screen else {
                panic!("account-appearance is a frame");
            };
            let Page::Account(account) = &mut frame.page else {
                panic!("account-appearance is an account page");
            };
            let mut found = false;
            for block in &mut account.card.blocks {
                if let Block::Switch { switch, .. } = block {
                    if switch.id == SWITCH_ID {
                        switch.enabled = false;
                        found = true;
                    }
                }
            }
            assert!(found, "found {SWITCH_ID} switch in account-appearance");
        }
        let mut cx = app();
        let hits = Rc::new(Cell::new(0u32));
        let seen = Rc::clone(&hits);
        let win: AnyWindowHandle = cx
            .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
                let mut actions = Actions::inert();
                let count = Rc::clone(&seen);
                actions.activate = Rc::new(move |id, _, _| {
                    if id == SWITCH_ID {
                        count.set(count.get() + 1);
                    }
                });
                let ui = Ui {
                    actions,
                    focus: Focus::new(app),
                    chrome: Chrome::macos(),
                    form: photon::device::Form::Mac,
                    ring: Ring::none(),
                    art: Default::default(),
                    keyboard: None,
                };
                app.new(|_| ScreenView { screen, ui })
            })
            .expect("open window")
            .into();
        draw(&mut cx, win);
        (cx, win, hits)
    };

    let (mut cx, win, hits) = open_account(true);
    focus_id(&mut cx, win, SWITCH_ID);
    assert!(
        is_focused(&mut cx, win, SWITCH_ID),
        "account switch focuses"
    );
    press_key(&mut cx, win, "enter");
    assert_eq!(hits.get(), 1, "plain Enter activates account switch");
    press_key(&mut cx, win, "space");
    assert_eq!(hits.get(), 2, "Space activates account switch");
    press_key(&mut cx, win, "cmd-enter");
    assert_eq!(
        hits.get(),
        2,
        "PlainOnly: cmd-enter does not activate account switch"
    );
    press_key(&mut cx, win, "ctrl-enter");
    assert_eq!(
        hits.get(),
        2,
        "PlainOnly: ctrl-enter does not activate account switch"
    );

    let (mut cx, win, hits) = open_account(false);
    focus_id(&mut cx, win, SWITCH_ID);
    press_key(&mut cx, win, "enter");
    press_key(&mut cx, win, "space");
    assert_eq!(
        hits.get(),
        0,
        "disabled account switch ignores Enter and Space"
    );
    let disabled = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .find(|n| n.element_id == ElementId::Name(SWITCH_ID.into()))
            .is_some_and(|n| n.props.states.contains(&AriaState::Disabled))
    });
    assert!(
        disabled,
        "disabled account switch marks AriaState::Disabled"
    );
}

/// Pin `kit::switch` press policy (`EnterPolicy::PlainOnly`, `enabled`) on the real HUD input
/// shelf (`hud-shelf-input`, `SwitchLayout::TrailingRow`).
fn hud_switch_row_press_policy() {
    use photon::elements::HUD_INPUT_CAPTURE;
    use photon::screens::{Actions, Chrome, Focus, Ring, Screen, Ui};

    struct ScreenView {
        screen: Screen,
        ui: Ui,
    }
    impl Render for ScreenView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            photon::screens::render(&self.screen, &self.ui, cx)
        }
    }

    let screen = photon::fixtures::all()
        .into_iter()
        .find(|f| f.name == "hud-shelf-input")
        .expect("hud-shelf-input fixture")
        .screen;
    let mut cx = app();
    let hits = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&hits);
    let win: AnyWindowHandle = cx
        .open_window(size(px(1280.0), px(800.0)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            let count = Rc::clone(&seen);
            actions.activate = Rc::new(move |id, _, _| {
                if id == HUD_INPUT_CAPTURE {
                    count.set(count.get() + 1);
                }
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| ScreenView { screen, ui })
        })
        .expect("open window")
        .into();
    draw(&mut cx, win);

    focus_id(&mut cx, win, HUD_INPUT_CAPTURE);
    assert!(
        is_focused(&mut cx, win, HUD_INPUT_CAPTURE),
        "HUD switch_row focuses"
    );
    press_key(&mut cx, win, "enter");
    assert_eq!(hits.get(), 1, "plain Enter activates HUD switch_row");
    press_key(&mut cx, win, "space");
    assert_eq!(hits.get(), 2, "Space activates HUD switch_row");
    press_key(&mut cx, win, "cmd-enter");
    assert_eq!(
        hits.get(),
        2,
        "PlainOnly: cmd-enter does not activate HUD switch_row"
    );
    press_key(&mut cx, win, "ctrl-enter");
    assert_eq!(
        hits.get(),
        2,
        "PlainOnly: ctrl-enter does not activate HUD switch_row"
    );

    // Disabled `TrailingRow` switch via `kit::switch`.
    let mut cx = app();
    let disabled_hits = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&disabled_hits);
    let win = open(
        &mut cx,
        Box::new(move |_, cx| {
            let mut actions = Actions::inert();
            let count = Rc::clone(&seen);
            actions.activate = Rc::new(move |id, _, _| {
                if id == "hud.switch.disabled" {
                    count.set(count.get() + 1);
                }
            });
            let ui = Ui {
                actions,
                focus: Focus::new(cx),
                chrome: Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            kit::switch(
                &kit::Switch {
                    id: "hud.switch.disabled",
                    label: "Disabled switch",
                    subtitle: Some("Unavailable"),
                    a11y_label: "Disabled switch",
                    on: false,
                    enabled: false,
                    layout: kit::SwitchLayout::TrailingRow,
                },
                &ui,
                cx,
            )
            .into_any_element()
        }),
    );
    focus_id(&mut cx, win, "hud.switch.disabled");
    press_key(&mut cx, win, "enter");
    press_key(&mut cx, win, "space");
    assert_eq!(
        disabled_hits.get(),
        0,
        "disabled TrailingRow switch ignores Enter and Space"
    );
    let disabled = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .find(|n| n.element_id == ElementId::Name("hud.switch.disabled".into()))
            .is_some_and(|n| n.props.states.contains(&AriaState::Disabled))
    });
    assert!(
        disabled,
        "disabled TrailingRow switch marks AriaState::Disabled"
    );
}

/// Pin `kit::Dialog` content-only scrolling: the header and footer stay fixed while only the
/// `(id, "content")` container scrolls, and the panel height respects the 45 rem (720 pt) cap.
fn dialog_scrolls_content_only_with_fixed_header_and_footer() {
    use photon::screens::{Actions, Chrome, Focus, Ring, Ui};

    let measure = |slot: &Rc<Cell<Option<Bounds<Pixels>>>>| {
        let slot = Rc::clone(slot);
        canvas(
            move |bounds, _, _| {
                slot.set(Some(bounds));
            },
            |_, _, _, _| {},
        )
        .h(px(20.0))
        .w_full()
    };

    // Tall window (900 pt) with 2000 pt content: verify 45 rem (720 pt) cap, fixed footer, and
    // scrolling content.
    let mut cx = app();
    let content_top = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let footer_box = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let (ct, fb) = (Rc::clone(&content_top), Rc::clone(&footer_box));
    let win: AnyWindowHandle = cx
        .open_window(size(px(640.0), px(900.0)), move |_, app: &mut App| {
            let build: Build = Box::new(move |_, cx| {
                let ui = Ui {
                    actions: Actions::inert(),
                    focus: Focus::new(cx),
                    chrome: Chrome::macos(),
                    form: photon::device::Form::Mac,
                    ring: Ring::none(),
                    art: Default::default(),
                    keyboard: None,
                };
                kit::dialog("scroll-test", "Tall dialog", &ui)
                    .content(
                        div()
                            .flex()
                            .flex_col()
                            .child(measure(&ct))
                            .child(div().h(px(2000.0))),
                    )
                    .footer(measure(&fb))
                    .into_any_element()
            });
            app.new(|_| View { build })
        })
        .expect("open window")
        .into();
    draw(&mut cx, win);

    let before_content = content_top.get().expect("content bounds before scroll");
    let before_footer = footer_box.get().expect("footer bounds before scroll");
    assert!(
        f32::from(before_footer.bottom()) <= 900.0,
        "footer must remain inside viewport: {:?}",
        before_footer
    );
    // Panel sits centered in 900 pt window with max_h 720 pt -> bottom <= (900+720)/2 = 810.
    assert!(
        f32::from(before_footer.bottom()) <= 812.0,
        "dialog panel must respect 45 rem (720 pt) max height cap: footer bottom = {}",
        f32::from(before_footer.bottom())
    );

    // Scroll wheel over the center of the dialog content area.
    let scroll_pos = point(
        before_content.origin.x + px(40.0),
        before_content.origin.y + px(40.0),
    );
    cx.update_window(win, |_, window, app| {
        window.dispatch_event(
            PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: scroll_pos,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
            }),
            app,
        );
    })
    .expect("scroll wheel");
    cx.run_until_parked();
    draw(&mut cx, win);

    let after_content = content_top.get().expect("content bounds after scroll");
    let after_footer = footer_box.get().expect("footer bounds after scroll");
    assert!(
        f32::from(after_content.origin.y) < f32::from(before_content.origin.y) - 50.0,
        "content must scroll up on wheel: before={:?}, after={:?}",
        before_content.origin.y,
        after_content.origin.y
    );
    assert!(
        (f32::from(after_footer.origin.y) - f32::from(before_footer.origin.y)).abs() < 0.5,
        "footer must stay fixed while content scrolls: before={:?}, after={:?}",
        before_footer.origin.y,
        after_footer.origin.y
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "a_click_on_the_banner_dismisses_it_and_leaves_the_picture_alone",
        a_click_on_the_banner_dismisses_it_and_leaves_the_picture_alone,
    ),
    (
        "hud_sites_press_on_space_on_macos",
        hud_sites_press_on_space_on_macos,
    ),
    (
        "hud_sites_leave_space_to_the_remote_on_tvos",
        hud_sites_leave_space_to_the_remote_on_tvos,
    ),
    ("enter_any_vs_plain_only", enter_any_vs_plain_only),
    (
        "space_activates_vs_remote_menu",
        space_activates_vs_remote_menu,
    ),
    ("tab_window_vs_cycle_vs_none", tab_window_vs_cycle_vs_none),
    (
        "disabled_ignores_keys_and_marks_a11y",
        disabled_ignores_keys_and_marks_a11y,
    ),
    ("a11y_full_vs_native_only", a11y_full_vs_native_only),
    ("pointer_policies", pointer_policies),
    (
        "dialog_scrim_occludes_page_controls",
        dialog_scrim_occludes_page_controls,
    ),
    ("account_switch_press_policy", account_switch_press_policy),
    ("hud_switch_row_press_policy", hud_switch_row_press_policy),
    (
        "dialog_scrolls_content_only_with_fixed_header_and_footer",
        dialog_scrolls_content_only_with_fixed_header_and_footer,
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
