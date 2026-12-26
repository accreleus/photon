//! The Linux view: builds the app model (`photon::model`) with this computer's capabilities,
//! draws `screens::render(model.screen(), …)`, and forwards the window's events to it. The Linux
//! counterpart of `app.rs` (the macOS view), on GPUI's Linux platform (`gpui_linux`: Wayland, or
//! X11 where no Wayland display is named).
//!
//! What Linux supplies, all of it the platform layer's Linux backend (`photon::platform::linux`;
//! this file is the window host that wires it to the model):
//!
//! - host: `view::GpuiHost`, GPUI's background executor for the vault and the certificate
//!   review, its timers, and a view update to drain the model's events afterwards (shared with
//!   macOS, iOS and tvOS);
//! - the window: transparent, with the session's picture in a Wayland subsurface below it
//!   (`platform::linux::VideoHost`, made here on the window's surface and torn down before the
//!   window goes), and client-side decorations: the app's own title strip drags the window
//!   (`screens::title_bar`, `platform::desktop_window`) and the window's edges resize it
//!   ([`resize_edges`]); `screens::Chrome::desktop` (no traffic lights);
//! - storage: the in-memory vault for now and the XDG directories (`photon::storage`,
//!   `platform::app_dirs`);
//! - the debug-only `PHOTON_DEV_*` sign-in, and with the `automation` feature the driver on
//!   `--automation <socket>`, as on macOS.
//!
//! - game input: the backend's `Input` on the video surface's Wayland client, its seat pumped on a
//!   timer, with a keystroke interceptor and a mouse guard ([`mouse_guard`]) that keep GPUI's copy
//!   of the game's input from the UI while captured;
//!
//! Not here yet (the backend's "not yet"s, and this host's): video and game input on X11, the window's placement kept between
//! runs (U11; a Wayland client cannot place its window, only size it), the scroll containers'
//! smoothing (`app.rs`'s `ScrollSmoothing`), and the driver's screenshot, frame and scroll traces.

use quasar_client_core::timing::Instant;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, Context, Window};
use photon::model::platform::{CoreReviewer, PlayerRuntimes, SystemClock};
use photon::model::{AppModel, GameInput as _, Platform};
use photon::platform::{DeviceInfo, Input, Video};
use photon::screens::{self, Chrome, Focus, Ui};
use photon::view::{self, GpuiHost, ModelView};

pub struct PhotonView {
    model: AppModel,
    focus: Focus,
    /// What the menus were last set for (`screens::MenuState`): no menu bar on Linux, but the
    /// driver's `menu` runs their items.
    #[cfg_attr(not(feature = "automation"), allow(dead_code))]
    menus_state: Option<screens::MenuState>,
    _activation: gpui::Subscription,
    /// Game input (`platform::linux::Input`): the seat's pump, and what keeps GPUI's copy of the
    /// game's input from the UI while captured (the keystroke interceptor, the mouse guard).
    input: Rc<Input>,
    _keystrokes: gpui::Subscription,
    /// Escape with nothing focused closes a visible palette; drops with the view (issue #121).
    _palette_escape: gpui::Subscription,
    /// A shortcut that is held acts once ([`view::install_held_shortcuts`]).
    _held_shortcuts: gpui::Subscription,
    /// Draws again when the system's appearance changes (browse surfaces follow it).
    _appearance: gpui::Subscription,
    /// The model's refresh ([`view::refresh`]).
    _refresh: gpui::Task<()>,
    /// Follows each runtime publish as it happens ([`photon::wake::Wake`]).
    _woken: gpui::Task<()>,
    /// The display kept awake while a stream plays (`photon::awake`: the ScreenSaver's inhibit).
    awake: Rc<RefCell<photon::awake::KeepAwake<photon::platform::WakeAssertion>>>,
    /// The focus map of the screen the last frame drew (`ModelView::drawn_map`).
    drawn_map: Arc<photon::model::spatial::FocusMap>,
    /// Cached focus map for `LinuxPilotHost::focused` while `self.model` is borrowed by `pilot.step`.
    #[cfg(feature = "automation")]
    pilot_focus_cache: photon::elements::FocusMapCache,
    /// A full screen toggle waiting for the frame after a drawn one ([`Self::follow_window`]).
    fullscreen_toggle: photon::model::window::DeferredToggle,
    /// The window's scale when the display was last read (`platform::linux::follow_display`): a
    /// Wayland window learns its fractional scale after its first frame, so a change re-reads it.
    display_scale: f32,
    /// The window's title as last set (`Screen::window_title`): per screen, for a password
    /// manager's window matching.
    window_title: String,
    /// The automation driver, with `--automation <socket>` (feature `automation`).
    #[cfg(feature = "automation")]
    pilot: Option<photon::automation::Pilot>,
    #[cfg(feature = "automation")]
    _pilot_pump: Option<gpui::Task<()>>,
}

impl ModelView for PhotonView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }

    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }

    fn drawn_map(&self) -> Option<&photon::model::spatial::FocusMap> {
        Some(&self.drawn_map)
    }

    fn pad_stepped(&mut self) {
        #[cfg(feature = "automation")]
        if let Some(pilot) = self.pilot.as_mut() {
            pilot.pad_moved();
        }
    }
}

impl PhotonView {
    /// `started`: the `Instant` `main` took, where the automation driver's clock starts.
    /// `automation`: the socket `--automation` named (used only with the `automation` feature).
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        started: Instant,
        automation: Option<PathBuf>,
    ) -> Self {
        #[cfg(not(feature = "automation"))]
        let _ = (started, automation);
        let focus = Focus::new(cx);
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            let key = window.is_window_active();
            if key {
                // A setting may have changed while another window was in front (the settings
                // portal, read again), and the window may be on another display now.
                photon::platform::linux::follow_display(window, cx);
                if photon::platform::linux::refresh_accessibility() {
                    cx.set_reduce_motion(photon::platform::reduce_motion());
                    cx.set_global(photon::theme::HighContrast(
                        photon::platform::high_contrast(),
                    ));
                    cx.notify();
                    cx.refresh_windows();
                }
            }
            view.model.window_key_changed(key);
            // The account menu does not outlive the window losing focus.
            if !key && view.model.close_account_menu() {
                cx.notify();
            }
            #[cfg(feature = "automation")]
            if let Some(pilot) = view.pilot.as_mut() {
                pilot.window_key(key);
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        photon::platform::linux::follow_display(window, cx);
        window_actions(cx);
        // Escape with nothing focused closes a visible palette (`view::install_palette_escape`).
        let palette_escape = view::install_palette_escape(window, cx);
        photon::log_line!(
            "photon: {} game controller(s) connected",
            photon::platform::connected_gamepads()
        );

        let host = Rc::new(GpuiHost::in_window(window, cx));
        // The video surface: a subsurface of this window's, on Wayland only.
        let video_host = photon::platform::linux::WaylandClient::attach(window)
            .and_then(|client| photon::platform::linux::VideoHost::new(Rc::new(client)));
        let video_host = match video_host {
            Ok(video_host) => Some(Rc::new(RefCell::new(video_host))),
            Err(error) => {
                photon::log_line!("photon: no video surface: {error}");
                None
            }
        };
        // Game input on the same Wayland client as the video surface (none off Wayland).
        let wayland = video_host
            .as_ref()
            .map(|video_host| Rc::clone(video_host.borrow().wayland()));
        let input = Rc::new(Input::new(wayland, window.is_window_active()));
        // A redraw asked for from the pump (through game input) runs as its own main-thread task.
        let notify: Rc<dyn Fn()> = {
            let executor = cx.foreground_executor().clone();
            let app = cx.to_async();
            let this = cx.weak_entity();
            Rc::new(move || {
                let (this, mut app) = (this.clone(), app.clone());
                executor
                    .spawn(async move {
                        let _ = this.update(&mut app, |_, cx| cx.notify());
                    })
                    .detach();
            })
        };
        input.set_notify(notify);
        input.start_pump(cx);
        // While captured, a keystroke the router swallowed is the game's alone: GPUI's copy of it
        // runs no binding (the release chord's included, and Control-Q's Quit: a captured
        // Control-Q is the game's crouch and Q). What the router passed (any key while released)
        // goes on as usual.
        let keystroke_input = Rc::clone(&input);
        let keystrokes = cx.intercept_keystrokes(move |event, _, cx| {
            if keystroke_input.keeps_keystroke_from_ui(&event.keystroke.key) {
                cx.stop_propagation();
            }
        });
        // After the interceptor above, which finds out whether the keystroke is a repeat.
        let repeats_input = Rc::clone(&input);
        let held_shortcuts = view::install_held_shortcuts(move || repeats_input.repeats(), cx);
        let mut model = AppModel::new(
            Platform {
                host,
                clock: Arc::new(SystemClock),
                runtimes: Rc::new(PlayerRuntimes),
                reviewer: Arc::new(CoreReviewer),
                video: Rc::new(Video::new(video_host.clone(), cx)),
                input: input.clone(),
                device: Rc::new(DeviceInfo),
                lifecycle: photon::model::Lifecycle::DESKTOP,
                dev_login: true,
                artwork: Some(view::artwork(photon::storage::artwork_cache_dir())),
                audio: audio_platform(),
                present: Default::default(),
            },
            photon::storage::open(),
        );

        // Re-render when the worker publishes: at once (its wake), and every refresh for what
        // moves with time alone.
        let refresh = view::refresh(cx);
        let wake = photon::wake::Wake::default();
        model.set_wake(wake.clone());
        // This computer's preferences (Account > Appearance).
        match photon::storage::preferences_store() {
            Ok(store) => model.set_preferences_store(Box::new(store)),
            Err(error) => photon::log_line!("photon: preferences not kept: {error}"),
        }
        let woken = cx.spawn_in(window, async move |this, cx| loop {
            wake.raised().await;
            let alive = this.update_in(cx, |view: &mut PhotonView, window, cx| {
                if view.model.tick() {
                    cx.notify();
                }
                view.model.set_window_fullscreen(window.is_fullscreen());
                let in_session = view.model.screen().is_session();
                view.follow_window(window, in_session, true, cx);
            });
            if alive.is_err() {
                break;
            }
        });

        // End the session before the process goes: a window close quits the app.
        let quit = model.quit_handle();
        let awake = Rc::new(RefCell::new(photon::awake::KeepAwake::new(
            photon::platform::WakeAssertion::default(),
        )));
        let quit_awake = Rc::clone(&awake);
        cx.on_app_quit(move |_, _| {
            quit.quit();
            quit_awake.borrow_mut().release();
            // No engine commit to the video surface from here on: the window goes next.
            if let Some(video_host) = video_host.as_ref() {
                video_host.borrow_mut().close();
            }
            async {}
        })
        .detach();

        #[cfg(feature = "automation")]
        let (pilot, pilot_pump) = match automation {
            None => (None, None),
            Some(path) => {
                let arrived = photon::wake::Wake::default();
                match photon::automation::Pilot::start_waking(&path, started, arrived.clone()) {
                    Ok((mut pilot, incoming)) => {
                        photon::log_line!("photon: automation driver on {}", path.display());
                        pilot.window_key(window.is_window_active());
                        // Quitting does not drop the view: the socket file goes here.
                        let socket = pilot.socket_file();
                        cx.on_app_quit(move |_, _| {
                            socket.remove();
                            async {}
                        })
                        .detach();
                        (
                            Some(pilot),
                            Some(pilot::pump(window, cx, incoming, arrived)),
                        )
                    }
                    Err(error) => {
                        photon::log_line!(
                            "photon: the automation socket {} could not be opened: {error}",
                            path.display()
                        );
                        (None, None)
                    }
                }
            }
        };

        PhotonView {
            model,
            focus,
            menus_state: None,
            _activation: activation,
            input,
            _keystrokes: keystrokes,
            _palette_escape: palette_escape,
            _held_shortcuts: held_shortcuts,
            _appearance: appearance,
            _refresh: refresh,
            _woken: woken,
            awake,
            drawn_map: Default::default(),
            #[cfg(feature = "automation")]
            pilot_focus_cache: Default::default(),
            fullscreen_toggle: Default::default(),
            display_scale: window.scale_factor(),
            window_title: String::new(),
            #[cfg(feature = "automation")]
            pilot,
            #[cfg(feature = "automation")]
            _pilot_pump: pilot_pump,
        }
    }

    /// Follow the session for the window: the display kept awake while the stream plays, and the
    /// launch's full screen in and out (`model::window`), as `app.rs` does. A toggle an act asked
    /// for (`deferred` false) goes to the window at once; one that follows the screen waits for
    /// the frame after the next one drawn, or `DEFERRED_TOGGLE_MAX`.
    fn follow_window(
        &mut self,
        window: &mut Window,
        in_session: bool,
        deferred: bool,
        cx: &mut Context<Self>,
    ) {
        self.awake.borrow_mut().follow(self.model.stream_playing());
        if !self.model.follow_fullscreen(in_session) {
            return;
        }
        if !deferred {
            window.toggle_fullscreen();
            return;
        }
        self.fullscreen_toggle.ask(Instant::now());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(photon::model::window::DEFERRED_TOGGLE_MAX)
                .await;
            let _ = this.update_in(cx, |view: &mut PhotonView, window, _| {
                if view.fullscreen_toggle.overdue(Instant::now()) {
                    window.toggle_fullscreen();
                }
            });
        })
        .detach();
    }

    /// From `render`, once this frame is drawn: a deferred full screen toggle goes at the next
    /// frame ([`Self::follow_window`]).
    fn arm_fullscreen_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen_toggle.arm() {
            cx.on_next_frame(window, |view: &mut PhotonView, window, _| {
                if view.fullscreen_toggle.next_frame() {
                    window.toggle_fullscreen();
                }
            });
        }
    }

    /// The window as the automation driver reports it (`state`'s `window`). A Wayland client is
    /// not told where its window is, so no frame.
    #[cfg(feature = "automation")]
    fn window_info(&self, window: &Window) -> photon::automation::WindowInfo {
        photon::automation::WindowInfo {
            fullscreen: window.is_fullscreen(),
            frame: None,
            scale: window.scale_factor(),
            refresh_hz: None,
            saved: None,
            launch_fullscreen: self.model.launch_fullscreen(),
        }
    }
}

/// The window's app-wide actions that the macOS host takes from its menu bar's items, reached on
/// Linux by their chords alone: Minimize and Zoom, Keyboard Shortcuts (a prompt), Couch mode and
/// Launch Games in Full Screen.
fn window_actions(cx: &mut Context<PhotonView>) {
    use photon::screens::{Minimize, ShowShortcuts, ToggleCouch, ToggleLaunchFullscreen, Zoom};
    let this = cx.weak_entity();
    let on_window = move |cx: &mut gpui::App, f: &dyn Fn(&mut Window, &mut gpui::App)| {
        if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
            let _ = window.update(cx, |_, window, cx| f(window, cx));
        }
    };
    let app: &mut gpui::App = cx;
    app.on_action(move |_: &Minimize, cx| on_window(cx, &|window, _| window.minimize_window()));
    app.on_action(move |_: &Zoom, cx| on_window(cx, &|window, _| window.zoom_window()));
    app.on_action(move |_: &ShowShortcuts, cx| {
        on_window(cx, &|window, cx| {
            let sheet = photon::screens::shortcut_sheet(true);
            drop(window.prompt(
                gpui::PromptLevel::Info,
                "Keyboard shortcuts",
                Some(&sheet),
                &["OK"],
                cx,
            ));
        });
    });
    let couch = this.clone();
    app.on_action(move |_: &ToggleCouch, cx| {
        let _ = couch.update(cx, |view, cx| {
            view.model.toggle_couch();
            cx.notify();
        });
    });
    app.on_action(move |_: &ToggleLaunchFullscreen, cx| {
        let _ = this.update(cx, |view, cx| {
            view.model.toggle_launch_fullscreen();
            cx.notify();
        });
    });
}

/// How far in from the window's edge a press resizes it (client-side decorations draw no frame
/// for the compositor to grab).
const RESIZE_BORDER: f32 = 6.0;

/// The window's edges and corners resize it: a primary press within [`RESIZE_BORDER`] of one,
/// seen before any element takes it, starts the compositor's interactive resize. Not in full
/// screen or maximised, where the window has no edge to drag.
fn resize_edges(bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window) {
    window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
        if phase != gpui::DispatchPhase::Capture
            || event.button != gpui::MouseButton::Left
            || window.is_fullscreen()
            || window.is_maximized()
        {
            return;
        }
        let border = gpui::px(RESIZE_BORDER);
        let at = event.position;
        let (left, top) = (at.x < bounds.left() + border, at.y < bounds.top() + border);
        let (right, bottom) = (
            at.x > bounds.right() - border,
            at.y > bounds.bottom() - border,
        );
        use gpui::ResizeEdge;
        let edge = match (top, bottom, left, right) {
            (true, _, true, _) => ResizeEdge::TopLeft,
            (true, _, _, true) => ResizeEdge::TopRight,
            (_, true, true, _) => ResizeEdge::BottomLeft,
            (_, true, _, true) => ResizeEdge::BottomRight,
            (true, ..) => ResizeEdge::Top,
            (_, true, ..) => ResizeEdge::Bottom,
            (.., true, _) => ResizeEdge::Left,
            (.., true) => ResizeEdge::Right,
            _ => return,
        };
        window.start_window_resize(edge);
        cx.stop_propagation();
    });
}

impl Render for PhotonView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The controls' places are this frame's (the pilot's `click`).
        #[cfg(feature = "automation")]
        photon::theme::forget_placed();
        // How this frame is laid out: the desktop form, or Couch mode's TV form fitted into the
        // window (`design::layout_scale`). Before anything reads or measures a length.
        let viewport = window.viewport_size();
        photon::theme::sync_layout(
            photon::theme::Layout::of(
                self.model.layout_form(),
                f32::from(viewport.width),
                f32::from(viewport.height),
            )
            .with_text(self.model.text_scale(photon::theme::system_text_scale())),
            window,
            cx,
        );
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        self.model.take_hud_request();
        self.model.set_window_fullscreen(window.is_fullscreen());
        self.model.set_reduce_motion(cx.reduce_motion());
        if window.scale_factor() != self.display_scale {
            self.display_scale = window.scale_factor();
            photon::platform::linux::follow_display(window, cx);
        }
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        self.model.set_viewport(
            f64::from(f32::from(viewport.width)),
            f64::from(f32::from(viewport.height)),
        );
        let screen = Rc::new(self.model.screen());
        let title = screen.window_title();
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        if let screens::Screen::Session(session) = screen.as_ref() {
            if session.room.frame.moving {
                window.request_animation_frame();
            }
        }
        self.follow_window(window, screen.is_session(), true, cx);
        self.arm_fullscreen_toggle(window, cx);
        // What this frame draws in: the person's theme against the system's appearance on browse
        // surfaces, dark on session surfaces. Before anything reads a colour.
        photon::theme::set_preference(cx, self.model.theme_choice());
        photon::theme::sync(
            cx,
            photon::theme::system_appearance(window),
            screen.is_session(),
        );
        // No menu bar on Linux (`platform::linux::install_menus`); the state is kept for the
        // driver's `menu`, and the call stays for a backend that grows one.
        let menu_state = screens::MenuState {
            launch_fullscreen: self.model.launch_fullscreen(),
            couch: self.model.couch_on(),
            ..screens::MenuState::of(&screen, self.model.form())
        };
        if self.menus_state != Some(menu_state) {
            self.menus_state = Some(menu_state);
            photon::platform::install_menus(cx, screens::menus(menu_state));
        }
        view::apply_scroll(&mut self.model, &screen, &self.focus);
        view::reveal_hud(&self.focus, window);
        // The driver's screen and latency events: stamped at the next frame GPUI draws after
        // this one, which the compositor's frame callback paces (Wayland's "presented" is
        // a later unit's, with the video surface's presentation feedback).
        #[cfg(feature = "automation")]
        if let Some(pilot) = self.pilot.as_mut() {
            if pilot.drawing(&screen) {
                cx.on_next_frame(window, |view: &mut PhotonView, _, _| {
                    if let Some(pilot) = view.pilot.as_mut() {
                        pilot.painted_at(Instant::now());
                    }
                });
            }
        }
        #[cfg(feature = "automation")]
        {
            let info = self.window_info(window);
            if let Some(pilot) = self.pilot.as_mut() {
                pilot.window_state(info);
            }
        }
        if let Some(text) = self.model.take_clipboard() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        if let Some(target) = self.model.take_focus() {
            let handle = view::focus_handle(&self.focus, target, cx);
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }
        self.drawn_map = self.model.focus_map(&screen);
        if self.model.has_ui_commands() {
            cx.defer_in(window, |view, window, cx| {
                view::apply_ui_commands(view, window, cx)
            });
        }
        let ring = view::ring(&self.model, &screen, window, cx);
        let art = view::library_art(
            &mut self.model,
            &screen,
            f32::from(viewport.width),
            window.scale_factor(),
            &self.focus,
            ring.focused.as_deref(),
        );
        #[cfg(feature = "automation")]
        if let Some(pilot) = self.pilot.as_mut() {
            pilot.stage_art(self.model.stage_art_shown());
        }
        view::report_art_paints(self, window, cx);
        photon::theme::set_viewport(window.viewport_size(), cx);
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: if self.model.couch_on() {
                Chrome::couch()
            } else {
                Chrome::desktop()
            },
            form: self.model.form(),
            ring: ring.clone(),
            art,
            keyboard: self.model.keyboard_view(),
        };
        if self.model.account_menu_open() {
            self.model.account_menu_focus_moved(ring.focused.as_deref());
            if !self.model.account_menu_open() {
                cx.notify();
            }
        }
        let key_input = Rc::clone(&self.input);
        let key_up_input = Rc::clone(&self.input);
        gpui::div()
            .size_full()
            .relative()
            // While captured, the keys' low-level listeners get nothing either (the interceptor
            // already kept their bindings from running).
            .capture_key_down(move |_, _, cx| {
                if key_input.captured() {
                    cx.stop_propagation();
                }
            })
            .capture_key_up(move |_, _, cx| {
                if key_up_input.captured() {
                    cx.stop_propagation();
                }
            })
            // First, so its capture-phase listeners run before any other.
            .child(mouse_guard(Rc::clone(&self.input)))
            .child(screens::render(&screen, &ui, cx))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    |bounds, (), window, _| resize_edges(bounds, window),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

/// Keeps GPUI's copy of the mouse from the UI while input is captured, as the Mac's monitor does
/// by returning `nil`: capture-phase listeners registered ahead of every other (the first child
/// painted), which route the seat's copy first ([`Input::keeps_mouse_from_ui`]) and stop the event
/// when it is the game's. The engaging click itself passes (input is released when it arrives),
/// and only its release is stopped.
fn mouse_guard(input: Rc<Input>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let down = Rc::clone(&input);
            window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && down.keeps_mouse_from_ui() {
                    cx.stop_propagation();
                }
            });
            let up = Rc::clone(&input);
            window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && up.keeps_mouse_from_ui() {
                    cx.stop_propagation();
                }
            });
            let wheel = Rc::clone(&input);
            window.on_mouse_event(move |_: &gpui::ScrollWheelEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && wheel.keeps_mouse_from_ui() {
                    cx.stop_propagation();
                }
            });
            // Motion (only without a lock: a locked pointer sends GPUI none): the state alone.
            let moved = Rc::clone(&input);
            window.on_mouse_event(move |_: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && moved.captured() {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// This computer's audio: none yet (the backend's `NoAudio`), or in the offline stack
/// (`fake-engine`) the fake, which never shows a prompt, as on macOS. `PHOTON_FAKE_MIC` sets the
/// fake's starting permission (default `granted`).
fn audio_platform() -> Arc<dyn photon::model::audio::Audio> {
    #[cfg(feature = "fake-engine")]
    {
        use photon::model::audio::{FakeAudio, FakeAudioState, MicPermission};
        let permission = std::env::var("PHOTON_FAKE_MIC")
            .ok()
            .and_then(|value| MicPermission::parse(&value))
            .unwrap_or(MicPermission::Granted);
        let fake = FakeAudio::with(FakeAudioState {
            permission,
            ..FakeAudioState::default()
        });
        if let Ok(mut slot) = photon::model::audio::installed_fake().lock() {
            *slot = Some(fake.clone());
        }
        Arc::new(fake)
    }
    #[cfg(not(feature = "fake-engine"))]
    {
        photon::platform::audio()
    }
}

/// The automation driver's side of the window (feature `automation`): the pump that hands it
/// what arrived on the socket, and what it asks of the window ([`pilot::LinuxPilotHost`]). The
/// same GPUI calls as `app.rs`'s `MacPilotHost` (focus, keys, clicks, menu items), without the
/// AppKit ones (the window capture, the Dock, the traces).
#[cfg(feature = "automation")]
mod pilot {
    use quasar_client_core::timing::Duration;

    use gpui::{Context, Window};
    use photon::screens::Focus;

    use super::PhotonView;

    /// How long the pump waits, with no request, before following the model again.
    const PILOT_TURN: Duration = Duration::from_millis(16);

    impl PhotonView {
        /// One turn of the driver: apply what arrived, follow the model, redraw on a change.
        fn pilot_step(
            &mut self,
            batch: Vec<photon::automation::Incoming>,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> Duration {
            let Some(pilot) = self.pilot.as_mut() else {
                return PILOT_TURN;
            };
            let next_turn = pilot.turn_interval(PILOT_TURN);
            let mut host = LinuxPilotHost {
                window,
                cx,
                focus: &self.focus,
                menus: self.menus_state,
                focus_cache: &mut self.pilot_focus_cache,
            };
            if pilot.step(&mut self.model, &mut host, batch) {
                cx.notify();
            }
            if pilot.take_acted() && self.model.fullscreen_requested() {
                self.model.set_window_fullscreen(window.is_fullscreen());
                let in_session = self.model.screen().is_session();
                self.follow_window(window, in_session, false, cx);
            }
            next_turn
        }
    }

    /// The pump, on the main thread where the model lives: wait until a request arrives or
    /// [`PILOT_TURN`] passes, then hand whatever is on the channel to the view (`app.rs`'s
    /// `pilot_pump`).
    pub(super) fn pump(
        window: &Window,
        cx: &mut Context<PhotonView>,
        incoming: std::sync::mpsc::Receiver<photon::automation::Incoming>,
        arrived: photon::wake::Wake,
    ) -> gpui::Task<()> {
        use std::future::Future as _;
        use std::sync::mpsc::TryRecvError;
        use std::task::Poll;
        let mut next_turn = PILOT_TURN;
        cx.spawn_in(window, async move |this, cx| loop {
            let mut raised = arrived.raised();
            let mut turn = cx.background_executor().timer(next_turn);
            std::future::poll_fn(|task| {
                let woken = std::pin::Pin::new(&mut raised).poll(task).is_ready();
                if woken || std::pin::Pin::new(&mut turn).poll(task).is_ready() {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            let mut batch = Vec::new();
            let open = loop {
                match incoming.try_recv() {
                    Ok(next) => batch.push(next),
                    Err(TryRecvError::Empty) => break true,
                    Err(TryRecvError::Disconnected) => break false,
                }
            };
            let alive =
                match this.update_in(cx, |view, window, cx| view.pilot_step(batch, window, cx)) {
                    Ok(turn) => {
                        next_turn = turn;
                        true
                    }
                    Err(_) => false,
                };
            if !(alive && open) {
                break;
            }
        })
    }

    /// What the driver asks of the window.
    struct LinuxPilotHost<'a> {
        window: &'a mut Window,
        cx: &'a mut gpui::App,
        focus: &'a Focus,
        menus: Option<photon::screens::MenuState>,
        focus_cache: &'a mut photon::elements::FocusMapCache,
    }

    impl photon::automation::PilotHost for LinuxPilotHost<'_> {
        fn focus(&mut self, id: &str) -> Result<(), String> {
            use photon::elements;
            let handle = match id {
                elements::ADD_SERVER_ADDRESS => self.focus.address.clone(),
                elements::SIGN_IN_EMAIL => self.focus.email.clone(),
                elements::SIGN_IN_PASSWORD => self.focus.password.clone(),
                elements::SIGN_IN_REMEMBER => self.focus.remember.clone(),
                elements::SESSION_VIDEO | elements::ALERT_NOT_REMEMBERED_DISMISS => {
                    return Err(format!("\"{id}\" takes no focus; click it"));
                }
                button => gpui_ui_kit::Button::focus_handle_for(
                    gpui::SharedString::from(button.to_owned()),
                    self.cx,
                ),
            };
            self.window.focus(&handle, self.cx);
            Ok(())
        }

        /// Not yet: the compositor does not hand a client its window's pixels (a later unit may
        /// read GPUI's last frame back, or use the screenshot portal).
        fn screenshot(&mut self, _: &std::path::Path) -> Result<(u32, u32), String> {
            Err("screenshots are not implemented on Linux yet".into())
        }

        fn quit(&mut self) {
            self.cx.defer(|cx| cx.quit());
        }

        fn activate(&mut self) {
            self.cx.activate(true);
            self.window.activate_window();
        }

        fn focused(&mut self, screen: &photon::screens::Screen) -> Option<String> {
            let map = self.focus_cache.get(screen);
            photon::view::focused_in(&map, self.window, self.cx)
        }

        fn key(&mut self, keystroke: &str) -> Result<(), String> {
            let keystroke = gpui::Keystroke::parse(keystroke).map_err(|error| error.to_string())?;
            self.window.defer(self.cx, move |window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: keystroke.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
                    cx,
                );
            });
            Ok(())
        }

        fn click(&mut self, id: &str) -> Result<(), String> {
            let bounds = photon::theme::placed(id)
                .ok_or_else(|| format!("\"{id}\" was not drawn in the last frame"))?;
            let at = bounds.center();
            let viewport = self.window.viewport_size();
            if at.x < gpui::px(0.0)
                || at.y < gpui::px(0.0)
                || at.x >= viewport.width
                || at.y >= viewport.height
            {
                return Err(format!(
                    "\"{id}\" is laid out off screen (its centre {at:?}, the window {viewport:?})"
                ));
            }
            let modifiers = gpui::Modifiers::default();
            let button = gpui::MouseButton::Left;
            let events = vec![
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
            ];
            fn send(
                mut events: std::vec::IntoIter<gpui::PlatformInput>,
                window: &mut Window,
                cx: &mut gpui::App,
            ) {
                let Some(event) = events.next() else {
                    return;
                };
                window.defer(cx, move |window, cx| {
                    window.dispatch_event(event, cx);
                    send(events, window, cx);
                });
            }
            send(events.into_iter(), self.window, self.cx);
            Ok(())
        }

        fn bounds(&mut self, id: &str) -> Option<[f32; 4]> {
            let bounds = photon::theme::placed(id)?;
            Some([
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            ])
        }

        /// A menu item's action, dispatched along the focused element's path as the macOS menu
        /// bar's is: Linux has no menu bar, but its items' actions are the app's.
        fn menu(&mut self, item: &str) -> Result<(), String> {
            let state = self.menus.ok_or("the menus are not set yet")?;
            let action = photon::screens::menus(state)
                .into_iter()
                .flat_map(|menu| menu.items)
                .find_map(|entry| match entry {
                    gpui::MenuItem::Action {
                        name,
                        action,
                        disabled: false,
                        ..
                    } if name.as_ref() == item => Some(action),
                    _ => None,
                })
                .ok_or_else(|| format!("no enabled menu item \"{item}\""))?;
            self.window.defer(self.cx, move |window, cx| {
                window.dispatch_action(action, cx);
            });
            Ok(())
        }

        fn window_op(&mut self, op: photon::automation::protocol::WindowOp) -> Result<(), String> {
            use photon::automation::protocol::WindowOp;
            match op {
                WindowOp::Minimize => {
                    self.window.minimize_window();
                    Ok(())
                }
                WindowOp::Deminiaturize | WindowOp::SystemEvent => {
                    Err(format!("{op:?} is the Mac's; not on Linux"))
                }
            }
        }
    }
}
