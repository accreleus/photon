//! Taps on the phone's add-server form, through the real screens on gpui's headless context, at an
//! iPhone's size and safe area: what a tap does with the software keyboard up (its height is the
//! bottom safe area, `apple-mobile`'s host) and down; and the session HUD's touch toggle, pressed
//! by the finger going down (`PointerPolicy::MouseDownStopPropagation`). And which taps the Android
//! host's software keyboard follows (`android/src/taps.rs`), with the search palette open.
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
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, Edges, HeadlessAppContext,
    IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Platform as _, PlatformInput, Render, Window,
};
#[path = "../android/src/taps.rs"]
mod taps;

use photon::screens::{self, Actions, AddServer, AddStep, Chrome, Focus, Screen, Ui};

const WIDTH: f32 = 402.0;
const HEIGHT: f32 = 874.0;
/// The iPhone 18 Pro simulator's safe area, and its keyboard's overlap.
const TOP: f32 = 62.0;
const HOME: f32 = 34.0;
const KEYBOARD: f32 = 336.0;

struct View {
    screen: Screen,
    ui: Ui,
    safe_area: Rc<Cell<Edges<Pixels>>>,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ui = self.ui.clone();
        ui.chrome.safe_area = self.safe_area.get();
        screens::render(&self.screen, &ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    focus: Focus,
    submits: Rc<Cell<u32>>,
    safe_area: Rc<Cell<Edges<Pixels>>>,
}

fn safe(bottom: f32) -> Edges<Pixels> {
    Edges {
        top: px(TOP),
        right: px(0.0),
        bottom: px(bottom),
        left: px(0.0),
    }
}

fn rig(tap_blurs: bool) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let submits = Rc::new(Cell::new(0));
    let safe_area = Rc::new(Cell::new(safe(HOME)));
    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let (s, count, area) = (Rc::clone(&slot), Rc::clone(&submits), Rc::clone(&safe_area));
    let handle = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            // Continue is a kit button: its press reaches the model as its element id.
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                if id == photon::elements::ADD_SERVER_SUBMIT {
                    count.set(count.get() + 1);
                }
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome {
                    title_inset: px(16.0),
                    safe_area: Edges::default(),
                    arrow_focus: false,
                    tap_blurs,
                    fold: Default::default(),
                },
                form: photon::device::Form::Phone,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            *s.borrow_mut() = Some(ui.focus.clone());
            app.new(|_| View {
                screen: Screen::AddServer(AddServer {
                    address: String::new(),
                    step: AddStep::Entry {
                        error: None,
                        detail: None,
                        details_open: false,
                    },
                    has_saved_servers: false,
                }),
                ui,
                safe_area: area,
            })
        })
        .unwrap();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window: handle.into(),
        focus,
        submits,
        safe_area,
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

    /// A tap whose finger stays down while the host reacts: a move and the press, then `between`
    /// (frames drawn, the keyboard going), then the release at the same point. A real touch has
    /// frames between its press and its release; `tap` has none.
    fn tap_with_frames_between(&mut self, x: f32, y: f32, between: impl FnOnce(&mut Rig)) {
        let position = point(px(x), px(y));
        let dispatch = |rig: &mut Rig, input: PlatformInput| {
            rig.cx
                .update_window(rig.window, |_, window, app| {
                    window.dispatch_event(input, app);
                })
                .unwrap();
            rig.cx.run_until_parked();
            rig.draw();
        };
        dispatch(
            self,
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers: Modifiers::default(),
                pressed_button: None,
            }),
        );
        dispatch(
            self,
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
        );
        between(self);
        dispatch(
            self,
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        );
    }

    fn set_bottom(&mut self, bottom: f32) {
        self.safe_area.set(safe(bottom));
        self.cx.update_window(self.window, |_, _, _| ()).unwrap();
        self.draw();
    }

    fn address_focused(&mut self) -> bool {
        let handle = self.focus.address.clone();
        self.cx
            .update_window(self.window, |_, window, _| handle.is_focused(window))
            .unwrap()
    }

    fn focus_address(&mut self) {
        let handle = self.focus.address.clone();
        self.cx
            .update_window(self.window, |_, window, app| window.focus(&handle, app))
            .unwrap();
        self.draw();
    }

    fn type_text(&mut self, keys: &[&str]) {
        for key in keys {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_keystroke(keystroke, app);
                })
                .unwrap();
        }
        self.cx.run_until_parked();
        self.draw();
    }

    /// The first row (every 2 points, at `x`) where `hit` holds after a tap there, starting each
    /// probe from `reset`.
    fn find_row(
        &mut self,
        x: f32,
        reset: impl Fn(&mut Rig),
        hit: impl Fn(&mut Rig) -> bool,
    ) -> Option<f32> {
        let mut y = 120.0;
        while y < HEIGHT - HOME {
            reset(self);
            self.tap(x, y);
            if hit(self) {
                return Some(y);
            }
            y += 2.0;
        }
        None
    }
}

/// Where the address field is (a tap there focuses it, with nothing focused before).
fn field_row(rig: &mut Rig) -> f32 {
    rig.find_row(
        60.0,
        |rig| {
            rig.cx
                .update_window(rig.window, |_, window, app| window.blur(app))
                .unwrap();
        },
        |rig| rig.address_focused(),
    )
    .expect("no row focuses the address field")
}

/// iOS: with the address focused (the keyboard up), a tap on the background takes focus from the
/// field, so the keyboard goes.
fn a_tap_outside_a_field_dismisses_the_keyboard() {
    let mut rig = rig(true);
    rig.focus_address();
    rig.set_bottom(KEYBOARD);
    rig.tap(200.0, 160.0);
    assert!(
        !rig.address_focused(),
        "the field kept focus after a tap outside it"
    );
}

/// iOS: a tap on the focused field keeps it focused (the capture-phase blur does not win).
fn a_tap_on_the_field_keeps_the_keyboard() {
    let mut rig = rig(true);
    let row = field_row(&mut rig);
    rig.focus_address();
    // A few points inside the field's top edge, which the scan found.
    rig.tap(60.0, row + 6.0);
    assert!(rig.address_focused(), "a tap on the field took its focus");
}

/// iOS: typing with the keyboard up, then a tap on Continue where it is drawn above the keyboard
/// submits the form once, and takes the field's focus (the keyboard goes after the tap).
fn continue_takes_a_tap_with_the_keyboard_up() {
    let mut rig = rig(true);
    let reset = |rig: &mut Rig| {
        rig.focus_address();
        rig.set_bottom(KEYBOARD);
    };
    let before = rig.submits.get();
    let row = rig.find_row(60.0, reset, |rig| rig.submits.get() > before);
    let row = row.expect("Continue took no tap with the keyboard up");
    assert_eq!(rig.submits.get(), before + 1);
    assert!(
        row < HEIGHT - KEYBOARD,
        "Continue at {row} is under the keyboard"
    );
    reset(&mut rig);
    rig.type_text(&["a", "b", "c"]);
    rig.tap(60.0, row);
    assert_eq!(
        rig.submits.get(),
        before + 2,
        "typing stopped Continue taking the tap"
    );
    assert!(!rig.address_focused());
}

/// iOS: the finger stays down on Continue while the host reacts to the blur the press causes: the
/// keyboard goes (the bottom safe area falls from its height to the home indicator's) and a frame
/// is drawn before the release. Continue does not move (the form is anchored at the top, so the
/// inset does not reach it), and the release must still submit: the layout-shift idea behind
/// #340 item 11 does not explain the lost tap.
fn continue_takes_a_tap_when_the_keyboard_goes_before_the_release() {
    let mut rig = rig(true);
    let reset = |rig: &mut Rig| {
        rig.focus_address();
        rig.set_bottom(KEYBOARD);
    };
    let before = rig.submits.get();
    let row = rig
        .find_row(60.0, reset, |rig| rig.submits.get() > before)
        .expect("Continue took no tap with the keyboard up");
    let before = rig.submits.get();
    reset(&mut rig);
    rig.tap_with_frames_between(60.0, row, |rig| {
        // What the host does once the press has taken the field's focus: the keyboard hides.
        rig.set_bottom(HOME);
    });
    assert_eq!(
        rig.submits.get(),
        before + 1,
        "the keyboard going between the press and the release lost the tap"
    );
}

/// macOS keeps its behaviour: a click outside a field does not take its focus.
fn without_tap_blurs_a_click_outside_keeps_focus() {
    let mut rig = rig(false);
    rig.focus_address();
    rig.tap(200.0, 160.0);
    assert!(rig.address_focused());
}

/// Site pin (`touch_view::toggles`, `PointerPolicy::MouseDownStopPropagation`): the summoned
/// HUD's Controls toggle over the direct-touch layer is pressed by the finger going down (not by
/// its release) and the press is its alone: the picture under it is not engaged. Probes sweep the
/// top-right corner (where the toggles keep away from a bottom-docked HUD) down then up, until a
/// probe presses the toggle.
fn a_touch_toggle_fires_on_the_press_and_keeps_it() {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "hud-bar")
        .expect("the hud-bar fixture")
        .screen;
    let Screen::Session(session) = &mut screen else {
        panic!("hud-bar is a session");
    };
    session.touch = Some(photon::model::touch::TouchView {
        area: photon::model::platform::Rect {
            x: 0.0,
            y: f64::from(TOP),
            width: f64::from(WIDTH),
            height: f64::from(HEIGHT - TOP - HOME),
        },
        summoned: true,
        pad_on: false,
        pad: None,
        split: None,
        prefs: Default::default(),
        can_split: false,
        dock: photon::model::hud::Dock::Bottom,
        summon: None,
    });
    let (toggles, engaged, contacts) = (
        Rc::new(Cell::new(0u32)),
        Rc::new(Cell::new(0u32)),
        Rc::new(Cell::new(0u32)),
    );
    let (t, e, c) = (
        Rc::clone(&toggles),
        Rc::clone(&engaged),
        Rc::clone(&contacts),
    );
    let safe_area = Rc::new(Cell::new(safe(HOME)));
    let area = Rc::clone(&safe_area);
    let window: AnyWindowHandle = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.engage = Rc::new(move |_, _| e.set(e.get() + 1));
            actions.touch = Some(screens::TouchActions {
                contact: Rc::new(move |_, _, _, _, _| {
                    c.set(c.get() + 1);
                    Default::default()
                }),
                area: Rc::new(|_, _| {}),
                toggle_pad: Rc::new(move |_, _| t.set(t.get() + 1)),
                toggle_split: Rc::new(|_, _| {}),
            });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome {
                    title_inset: px(16.0),
                    safe_area: Edges::default(),
                    arrow_focus: false,
                    tap_blurs: true,
                    fold: Default::default(),
                },
                form: photon::device::Form::Phone,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View {
                screen,
                ui,
                safe_area: area,
            })
        })
        .unwrap()
        .into();
    let mut dispatch = |input: PlatformInput| {
        cx.update_window(window, |_, window, app| {
            window.dispatch_event(input, app);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, app| {
            let _ = window.draw(app);
        })
        .unwrap();
    };
    dispatch(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(0.0), px(0.0)),
        modifiers: Modifiers::default(),
        pressed_button: None,
    }));
    let mut y = TOP;
    while y < TOP + 80.0 {
        let mut x = WIDTH - 4.0;
        while x > WIDTH - 200.0 {
            let position = point(px(x), px(y));
            let before = (toggles.get(), engaged.get());
            dispatch(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers: Modifiers::default(),
                pressed_button: None,
            }));
            dispatch(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            let on_press = (toggles.get(), engaged.get());
            dispatch(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            if toggles.get() > before.0 {
                assert_eq!(
                    on_press.0,
                    before.0 + 1,
                    "the toggle at ({x}, {y}) fired on the release, not the press"
                );
                assert_eq!(toggles.get(), before.0 + 1, "the toggle fired twice");
                assert_eq!(
                    engaged.get(),
                    before.1,
                    "the press on the toggle engaged the picture too"
                );
                return;
            }
            x -= 4.0;
        }
        y += 4.0;
    }
    panic!("no probe pressed the Controls toggle");
}

/// The Android host's view, as far as its keyboard goes: the screen under `taps::watched`, and
/// `taps::asks` in every frame. `asked` is each time the activity would be asked: a field, or none.
struct AndroidKeyboard {
    screen: Screen,
    ui: Ui,
    shown: Option<String>,
    tapped: bool,
    asked: Rc<RefCell<Vec<Option<String>>>>,
}

impl Render for AndroidKeyboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wanted = photon::view::focused_text_field(&self.screen, &self.ui.focus, window, cx);
        let tapped = std::mem::take(&mut self.tapped);
        if taps::asks(&self.shown, &wanted, tapped) {
            self.shown = wanted.clone();
            self.asked.borrow_mut().push(wanted);
        }
        let view = cx.entity().downgrade();
        taps::watched(screens::render(&self.screen, &self.ui, cx), move |_, cx| {
            let _ = view.update(cx, |view, cx| {
                view.tapped = true;
                cx.notify();
            });
        })
    }
}

/// Android: the person closes the keyboard with Back, which the app is not told, and taps the field
/// that still has focus. Every such tap asks for the keyboard again, on a page's field and on the
/// search palette's, whose scrim hides the page from the pointer.
fn a_tap_on_the_focused_field_asks_android_for_the_keyboard() {
    for (name, id) in [
        ("library-search", photon::elements::LIBRARY_SEARCH),
        ("library-palette", photon::elements::PALETTE_SEARCH),
    ] {
        gpui_ui_kit::input::clear_all_input_states();
        let platform = gpui_macos::MacPlatform::new(true);
        let text_system = platform.text_system();
        drop(platform);
        let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
        cx.update(|app| {
            photon::theme::install(app);
            screens::bind_keys(app);
        });
        let screen = photon::fixtures::all()
            .into_iter()
            .find(|fixture| fixture.name == name)
            .unwrap_or_else(|| panic!("the {name} fixture"))
            .screen;
        let asked: Rc<RefCell<Vec<Option<String>>>> = Default::default();
        let log = Rc::clone(&asked);
        let window: AnyWindowHandle = cx
            .open_window(size(px(WIDTH), px(HEIGHT)), move |_, app: &mut App| {
                let ui = Ui {
                    actions: Actions::inert(),
                    focus: Focus::new(app),
                    chrome: Chrome {
                        title_inset: px(16.0),
                        safe_area: safe(HOME),
                        arrow_focus: false,
                        tap_blurs: true,
                        fold: Default::default(),
                    },
                    form: photon::device::Form::Phone,
                    ring: photon::screens::Ring::none(),
                    art: Default::default(),
                    keyboard: None,
                };
                app.new(|_| AndroidKeyboard {
                    screen,
                    ui,
                    shown: None,
                    tapped: false,
                    asked: log,
                })
            })
            .unwrap()
            .into();
        let mut tap = |x: f32, y: f32| {
            let position = point(px(x), px(y));
            // As gpui-android sends one: the press and the release with no frame between.
            cx.update_window(window, |_, window, app| {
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
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(window, |_, window, app| {
                let _ = window.draw(app);
            })
            .unwrap();
        };
        tap(0.0, 0.0);
        let mut y = TOP;
        while asked.borrow().is_empty() {
            assert!(y < HEIGHT - HOME, "{name}: no tap reached the field");
            tap(80.0, y);
            y += 2.0;
        }
        // Inside the field's top edge, which the scan found.
        let y = y + 6.0;
        let field = Some(id.to_owned());
        assert_eq!(*asked.borrow(), [field.clone()], "{name}: the first tap");
        for again in 2..=3 {
            tap(80.0, y);
            assert_eq!(
                *asked.borrow(),
                vec![field.clone(); again],
                "{name}: tap {again} on the focused field"
            );
        }
    }
}

const CASES: &[(&str, fn())] = &[
    (
        "a_tap_on_the_focused_field_asks_android_for_the_keyboard",
        a_tap_on_the_focused_field_asks_android_for_the_keyboard,
    ),
    (
        "a_touch_toggle_fires_on_the_press_and_keeps_it",
        a_touch_toggle_fires_on_the_press_and_keeps_it,
    ),
    (
        "a_tap_outside_a_field_dismisses_the_keyboard",
        a_tap_outside_a_field_dismisses_the_keyboard,
    ),
    (
        "a_tap_on_the_field_keeps_the_keyboard",
        a_tap_on_the_field_keeps_the_keyboard,
    ),
    (
        "continue_takes_a_tap_with_the_keyboard_up",
        continue_takes_a_tap_with_the_keyboard_up,
    ),
    (
        "continue_takes_a_tap_when_the_keyboard_goes_before_the_release",
        continue_takes_a_tap_when_the_keyboard_goes_before_the_release,
    ),
    (
        "without_tap_blurs_a_click_outside_keeps_focus",
        without_tap_blurs_a_click_outside_keeps_focus,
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
