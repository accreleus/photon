//! The macOS view: builds the app model (`photon::model`) with this Mac's capabilities, draws
//! `screens::render(model.screen(), …)`, and forwards the window's events to it.
//!
//! What macOS supplies, all of it the platform layer's macOS backend (`photon::platform::macos`;
//! this file is the window host that wires it to the model):
//!
//! - host: `view::GpuiHost`, GPUI's background executor for Keychain reads and the certificate
//!   review, its timers for the controller poll, and a view update to drain the model's events
//!   afterwards (shared with iOS and tvOS);
//! - video: core's `CAMetalLayer` in an `NSView` below GPUI's view (`video_host.rs`, approach B
//!   from the spike), and an `NSView` display link (`display_link.rs`); the session view leaves its
//!   video region unpainted so the layer shows through, and outside a session the video view is
//!   hidden;
//! - game input: the `NSEvent` monitor, the cursor lock and GameController pads
//!   (`macos_input.rs`, `gamepad.rs`) around core's input router (`game_input.rs`);
//! - storage: the login keychain and `~/Library/Application Support` (`photon::storage`);
//! - device facts: `NSProcessInfo` and `NSScreen` (`mac_device.rs`);
//! - the debug-only `PHOTON_DEV_*` sign-in.

use quasar_client_core::timing::{Duration, Instant};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, Context, Window};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use photon::model::platform::{CoreReviewer, PlayerRuntimes, SystemClock};
use photon::model::scroll_smooth::ScrollSmoother;
use photon::model::{AppModel, Platform};
#[cfg(feature = "automation")]
use photon::platform::macos::display_link::DisplayLink;
use photon::platform::macos::host::{DeviceInfo, GlassBackdrops, Input, Video};
use photon::platform::macos::macos_input::EventMonitor;
use photon::platform::macos::video_host::{self, VideoHost};
use photon::platform::macos::{backdrop_host, mac_device};
use photon::screens::{self, Chrome, Focus, Screen, Ui};
use photon::view::{self, GpuiHost, ModelView};
use quasar_client_core::input::RawInput;
use quasar_client_core::input_capture::Disposition;

/// Draw the next frame now rather than at the next display refresh.
///
/// GPUI draws a window when its display link fires, so a change made just after a refresh waits
/// for the next one to be drawn, and the frame drawn then reaches the panel a refresh later: an
/// input took two refreshes to show. This asks GPUI's layer to display at once (`-[CALayer
/// display]`, which calls GPUI's `displayLayer:`, the path it takes for a live resize), from a
/// main-thread task of its own that runs once the event or update that asked has been handled
/// (GPUI may not be re-entered while it is updating): GPUI draws the dirty window then and
/// presents it with the Core Animation transaction, so it shows at the next refresh. Asked for on
/// a key or a click the UI handles, on an automation act, and on a runtime's publish (a loader
/// step). Not on pointer moves or scrolling: GPUI restarts its display link around such a draw,
/// and its next frame comes a refresh or two late, which a stream of those events would turn into
/// uneven scrolling. Requests coalesce until the draw; nothing is drawn when nothing changed
/// (GPUI draws only a dirty window). Not within [`PAINT_NOW_GAP`] of the last frame rendered,
/// however it was drawn: a frame drawn at once right on the heels of another can wait on Metal's
/// `nextDrawable` for its one-second timeout (seen in the offline runs without this gap). Such a
/// request waits out the rest of the gap and then draws, unless the display link has drawn the
/// change meanwhile (the window is no longer dirty: nothing is drawn).
///
/// Not while the display link is drawing frame after frame (a scroll, a hover sweep, an
/// animation; [`PAINT_NOW_RUNNING`]): its next refresh draws the change anyway, and a draw at once
/// in between restarted GPUI's link, so the frame after it came a refresh or two late. The
/// 500-title frame trace at 165 Hz showed those as the slow frames when art arrived mid-scroll
/// (owner review 2026-11-25, "scrolling feels rigid"). For the same reason a request whose wait
/// out of the gap saw the display link draw draws nothing more.
#[derive(Clone)]
struct PaintNow {
    view: Retained<NSView>,
    executor: gpui::ForegroundExecutor,
    /// For the wait out of the gap.
    background: gpui::BackgroundExecutor,
    pending: Rc<Cell<bool>>,
    /// When the view last rendered a frame ([`Self::drew`]), and the frame before it.
    drawn: Rc<Cell<Option<Instant>>>,
    before: Rc<Cell<Option<Instant>>>,
    /// How many frames it has drawn at once (a `frame_trace` reports those inside it).
    draws: Rc<Cell<u64>>,
}

/// The least time between a frame rendered and one drawn at once ([`PaintNow`]): half a refresh
/// at 60 Hz.
const PAINT_NOW_GAP: Duration = Duration::from_millis(8);

/// Two frames rendered this close together, the last this recently: the display link is running
/// (more than a refresh at 60 Hz, with room for one late frame).
const PAINT_NOW_RUNNING: Duration = Duration::from_millis(25);

/// A frame drawn at once that took longer than this is logged.
const PAINT_NOW_SLOW: Duration = Duration::from_millis(100);

impl PaintNow {
    /// The view is rendering a frame now.
    fn drew(&self) {
        self.before.set(self.drawn.replace(Some(Instant::now())));
    }

    /// The display link is drawing frame after frame ([`PAINT_NOW_RUNNING`]).
    fn running(&self) -> bool {
        match (self.before.get(), self.drawn.get()) {
            (Some(before), Some(drawn)) => {
                drawn.elapsed() < PAINT_NOW_RUNNING
                    && drawn.saturating_duration_since(before) < PAINT_NOW_RUNNING
            }
            _ => false,
        }
    }

    fn request(&self) {
        if self.running() || self.pending.replace(true) {
            return;
        }
        let asked = self.drawn.get();
        let (view, pending, drawn, background, draws) = (
            self.view.clone(),
            Rc::clone(&self.pending),
            Rc::clone(&self.drawn),
            self.background.clone(),
            Rc::clone(&self.draws),
        );
        self.executor
            .spawn(async move {
                // Out of the gap since the last frame; a frame drawn meanwhile starts it over.
                while let Some(left) = drawn
                    .get()
                    .and_then(|at| PAINT_NOW_GAP.checked_sub(at.elapsed()))
                    .filter(|left| !left.is_zero())
                {
                    background.timer(left).await;
                }
                pending.set(false);
                // The display link drew since the request: the change is on its way already.
                if drawn.get() != asked {
                    return;
                }
                if let Some(layer) = view.layer() {
                    draws.set(draws.get() + 1);
                    let started = Instant::now();
                    layer.display();
                    // GPUI presents this frame with the Core Animation transaction: commit it
                    // now. Left to the end of the run-loop pass, a second draw in the same pass
                    // would wait for a drawable the first still holds (Metal's one-second
                    // `nextDrawable` timeout).
                    objc2_quartz_core::CATransaction::flush();
                    if started.elapsed() > PAINT_NOW_SLOW {
                        photon::log_line!(
                            "photon: a frame drawn at once took {} ms",
                            started.elapsed().as_millis()
                        );
                    }
                }
            })
            .detach();
    }
}

pub struct PhotonView {
    model: AppModel,
    focus: Focus,
    /// What the menus were last set for (`screens::MenuState`).
    menus_state: Option<photon::screens::MenuState>,
    /// Couch mode's pointer: the controller input it was last hidden for (`model::couch`).
    cursor_hidden_for: Option<u64>,
    /// Reads keys, pointer deltas, buttons and scroll before GPUI does (`macos_input.rs`).
    _monitor: Option<EventMonitor>,
    _activation: gpui::Subscription,
    /// Draws again when the system's appearance changes (browse surfaces follow it, delta 12).
    _appearance: gpui::Subscription,
    _visibility: gpui::Subscription,
    /// Follows the window's moves, resizes, full screen and display (U11).
    _bounds: gpui::Subscription,
    /// Escape with nothing focused closes a visible palette; drops with the view (issue #121).
    _palette_escape: gpui::Subscription,
    /// A shortcut that is held acts once ([`view::install_held_shortcuts`]).
    _held_shortcuts: gpui::Subscription,
    /// The window's state, kept in this Mac's preferences once it has settled.
    window_state: WindowState,
    /// The model's refresh ([`view::refresh`]), restarted when the window comes back in sight.
    refresh_task: gpui::Task<()>,
    /// Follows each runtime publish as it happens ([`photon::wake::Wake`]).
    _woken: gpui::Task<()>,
    /// Opens the links the system hands over ([`Self::follow_links`]).
    _links: gpui::Task<()>,
    paint_now: PaintNow,
    /// The display kept awake while a stream plays (`photon::awake`); shared with the quit
    /// path, which gives it back before the process goes.
    awake: Rc<RefCell<photon::awake::KeepAwake<photon::platform::WakeAssertion>>>,
    /// The model's revision the last frame drew: a draw at once ([`PaintNow`]) only when it has
    /// moved since, so a publish or a job that changed nothing draws nothing extra.
    drawn_revision: Option<u64>,
    /// The glass surfaces' backdrops over the picture, synced after each paint.
    glass: Rc<GlassBackdrops>,
    /// `PHOTON_GLASS_BENCH=1`: the glass's cost measured (README, "Glass").
    #[cfg(feature = "automation")]
    glass_bench: Option<GlassBench>,
    /// The automation driver, with `--automation <socket>` (feature `automation`).
    #[cfg(feature = "automation")]
    pilot: Option<photon::automation::Pilot>,
    #[cfg(feature = "automation")]
    _pilot_pump: Option<gpui::Task<()>>,
    /// When a frame the driver waits on reaches the panel ([`PaintStamp`]).
    #[cfg(feature = "automation")]
    paint_stamp: Option<PaintStamp>,
    #[cfg(feature = "automation")]
    window_number: Option<isize>,
    /// A `frame_trace` running ([`FrameTrace`]).
    #[cfg(feature = "automation")]
    frame_trace: Option<FrameTrace>,
    /// The scroll containers' drawn offsets ([`ScrollSmoothing`]).
    smoothing: ScrollSmoothing,
    /// The focus map of the screen the last frame drew (`ModelView::drawn_map`).
    drawn_map: Arc<photon::model::spatial::FocusMap>,
    /// Cached focus map for `MacPilotHost::focused` while `self.model` is borrowed by `pilot.step`.
    #[cfg(feature = "automation")]
    pilot_focus_cache: photon::elements::FocusMapCache,
    /// A full screen toggle waiting for the frame after a drawn one ([`Self::follow_window`]).
    fullscreen_toggle: photon::model::window::DeferredToggle,
    /// A `scroll_trace` running (`scroll_synth.rs`).
    #[cfg(feature = "automation")]
    scroll_trace: Option<crate::scroll_synth::ScrollTrace>,
}

impl ModelView for PhotonView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }

    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }

    fn paint_now(&self) {
        self.paint_if_changed();
    }

    fn drawn_map(&self) -> Option<&photon::model::spatial::FocusMap> {
        Some(&self.drawn_map)
    }

    fn hidden(&self) -> bool {
        !self.window_state.visible
    }

    fn pad_stepped(&mut self) {
        self.smoothing.snap = true;
        #[cfg(feature = "automation")]
        if let Some(pilot) = self.pilot.as_mut() {
            pilot.pad_moved();
        }
    }
}

impl PhotonView {
    /// Open every `photon://` link as it arrives.
    pub fn follow_links(
        &mut self,
        links: Rc<photon::launch_link::Inbox>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self._links = cx.spawn_in(window, async move |this, cx| loop {
            links.arrived().await;
            let Some(link) = links.take() else {
                continue;
            };
            let alive = this.update_in(cx, |view: &mut PhotonView, window, cx| {
                window.activate_window();
                view.model.open_link(&link);
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
        });
    }

    /// Ask for the folder "Export launcher files" writes to, and give the model the answer.
    fn choose_export_folder(ask: u64, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
            // Where the panel was last.
            initial_directory: None,
            extensions: Vec::new(),
        });
        cx.spawn(async move |this, cx| {
            let folder = match chosen.await {
                Ok(Ok(paths)) => Ok(paths.and_then(|paths| paths.into_iter().next())),
                Ok(Err(error)) => Err(error.to_string()),
                // The panel went without an answer.
                Err(_) => Ok(None),
            };
            let _ = this.update(cx, |view: &mut PhotonView, cx| {
                view.model.export_folder_chosen(ask, folder);
                cx.notify();
            });
        })
        .detach();
    }

    /// `started`: the `Instant` `main` took, where the automation driver's clock starts.
    /// `automation`: the socket `--automation` named (used only with the `automation` feature).
    /// `request`: the launch the app was started for.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        started: Instant,
        automation: Option<PathBuf>,
        placement: photon::model::window::Placement,
        request: Option<photon::launch_link::LaunchRequest>,
    ) -> Result<Self, String> {
        let video = VideoHost::attach(window)?;
        // A present that gave the video view a new size asks for a layout, whose placement answers
        // the new backing size to the engine (`VideoHost::place`).
        {
            let app = cx.to_async();
            let handle = window.window_handle();
            video_host::on_resized(Box::new(move || {
                let mut app = app.clone();
                let _ = app.update_window(handle, |_, window, _| window.refresh());
            }));
        }
        // The frame kept from the last run, exactly (U11): GPUI opened the window on its display.
        if placement.display.is_some() {
            mac_device::place_window(
                video.gpui_view(),
                placement.x,
                placement.y,
                placement.width,
                placement.height,
            );
        }
        if placement.fullscreen {
            window.toggle_fullscreen();
        }
        let window_number = video.window_number();
        let paint_now = PaintNow {
            view: Retained::from(video.gpui_view()),
            executor: cx.foreground_executor().clone(),
            background: cx.background_executor().clone(),
            pending: Rc::default(),
            drawn: Rc::default(),
            before: Rc::default(),
            draws: Rc::default(),
        };
        if let Some(number) = window_number {
            // For `screencapture -l` when recording evidence; not a secret.
            photon::log_line!("photon: window number {number}");
        }
        #[cfg(not(feature = "automation"))]
        let _ = (started, automation, window_number);
        // Glass (README, "Glass"): the surfaces over the picture get a system backdrop between
        // the video's view and GPUI's; the rest is set per paint (`GlassBackdrops`).
        backdrop_host::install(Retained::from(video.gpui_view()));
        let glass = Rc::new(GlassBackdrops::new(Retained::from(video.gpui_view())));
        let video = Rc::new(RefCell::new(video));
        glass.set_video(Rc::clone(&video));
        let input = Rc::new(Input::new(Rc::clone(&video), window.is_window_active()));
        let focus = Focus::new(cx);

        // Game input. A redraw requested from the event monitor runs as its own main-thread
        // task, never inside the monitor: GPUI may not be re-entered from there.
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
        let monitor_input = Rc::clone(&input);
        let monitor_paint = paint_now.clone();
        let monitor = EventMonitor::install(move |raw| {
            // Also of a key the game takes: the press may be the game's and its repeats the UI's.
            monitor_input.repeats().heard(&raw);
            let disposition = monitor_input
                .with_input(|input| input.route(raw))
                .unwrap_or(Disposition::PassToUi);
            // A key or a click the UI handles next, in this run-loop pass: draw what it changes
            // then.
            let discrete = matches!(raw, RawInput::Key { .. } | RawInput::Button { .. });
            if discrete && disposition == Disposition::PassToUi {
                monitor_paint.request();
            }
            disposition
        });
        if monitor.is_none() {
            photon::log_line!(
                "photon: the input event monitor could not be installed; no game input"
            );
        }
        let repeats_input = Rc::clone(&input);
        let held_shortcuts =
            view::install_held_shortcuts(move || repeats_input.repeats().now(), cx);
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            let key = window.is_window_active();
            if key {
                // The setting may have changed while another app was in front; if it did, the
                // next frame draws with it.
                let reduce_motion = mac_device::reduce_motion();
                let contrast = mac_device::high_contrast();
                if reduce_motion != cx.reduce_motion() || contrast != photon::theme::contrast(cx) {
                    cx.set_reduce_motion(reduce_motion);
                    cx.set_global(photon::theme::HighContrast(contrast));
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
        // AppKit hides a window covered by another app's, minimized, on another Space or with the
        // display asleep; GPUI stops drawing it until it shows again. The automation driver says
        // so (`window_visibility`), so a wait that no paint could answer is told apart.
        let visibility = cx.observe_window_visibility(window, |view, visibility, _, cx| {
            let visible = visibility == gpui::WindowVisibility::Visible;
            // Hidden during a full screen move: the frame is kept once it shows again.
            let was_visible = std::mem::replace(&mut view.window_state.visible, visible);
            if visible {
                view.schedule_keep(cx);
            }
            // Back in sight (PF-1): the refresh ran every second while hidden and a heartbeat
            // asks for no redraw, so look now, draw now, and restart the refresh at its own
            // cadence rather than show state up to a second old.
            if visible && !was_visible {
                view.model.tick();
                cx.notify();
                view.refresh_task = view::refresh(cx);
            }
            // The library's heartbeat holds while the window is hidden.
            view.model.window_visible_changed(visible);
            // Core's telemetry (`is_hidden`, `client.visibility_changed`): visible at once;
            // hidden only once it has lasted, so the brief hide of a full screen Space move is
            // not reported as the person looking away.
            if visible {
                view.window_state.hide_report = None;
                view.report_presentation(Some(false));
            } else {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HIDDEN_REPORT_AFTER).await;
                    let _ = this.update(cx, |view: &mut PhotonView, _| {
                        view.window_state.hide_report = None;
                        if !view.window_state.visible && !view.model.fullscreen_changing() {
                            view.report_presentation(Some(true));
                        }
                    });
                });
                view.window_state.hide_report = Some(task);
            }
            #[cfg(feature = "automation")]
            if let Some(pilot) = view.pilot.as_mut() {
                pilot.window_visible(visible);
            }
        });
        // The menu bar's window items (U11): app-wide handlers, so the items are live whatever
        // has focus; they act on this window.
        window_actions(cx);
        window.on_next_frame(|window, _| photon::theme::warm_return_sign(window));
        // Escape with nothing focused closes a visible palette (`view::install_palette_escape`).
        let palette_escape = view::install_palette_escape(window, cx);
        let bounds = cx.observe_window_bounds(window, |view, window, cx| {
            view.window_changed(window, cx);
        });
        // What the window is as it opens (the display, the frame to keep).
        let window_state = WindowState {
            fullscreen: window.is_fullscreen(),
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|uuid| uuid.as_u128()),
            windowed: mac_device::window_frame(&paint_now.view),
            visible: true,
            save: None,
            hide_report: None,
        };
        // A frame not yet written goes now: the app is quitting.
        cx.on_app_quit(|view: &mut PhotonView, _| {
            view.keep_window_now();
            async {}
        })
        .detach();
        // Evidence that reading controllers raises no permission prompt, even signed out.
        photon::log_line!(
            "photon: {} game controller(s) connected",
            photon::platform::connected_gamepads()
        );

        let host = Rc::new(GpuiHost::in_window(window, cx));
        let model = AppModel::new_launching(
            Platform {
                host,
                clock: Arc::new(SystemClock),
                runtimes: Rc::new(PlayerRuntimes),
                reviewer: Arc::new(CoreReviewer),
                video: Rc::new(Video::new(video)),
                input,
                device: Rc::new(DeviceInfo),
                lifecycle: photon::model::Lifecycle::MACOS,
                dev_login: true,
                artwork: Some(view::artwork(photon::storage::artwork_cache_dir())),
                audio: audio_platform(),
                present: quasar_client_core::player::PresentPacing::from_env(),
            },
            photon::storage::open(),
            request,
        );

        // Re-render when the worker publishes: at once (its wake), and every refresh for what
        // moves with time alone.
        let refresh = view::refresh(cx);
        let wake = photon::wake::Wake::default();
        let mut model = model;
        model.set_wake(wake.clone());
        // Core's telemetry has the display's refresh rate from the first sample on.
        model.presentation_changed(
            None,
            mac_device::window_refresh_hz(&paint_now.view).map(|hz| hz as f64),
        );
        // This Mac's preferences (Account > Appearance, the menus' A/B swap).
        match photon::storage::preferences_store() {
            Ok(store) => model.set_preferences_store(Box::new(store)),
            Err(error) => photon::log_line!("photon: preferences not kept: {error}"),
        }
        // A publish also follows the window (the wake assertion, the launch's full screen): GPUI
        // does not draw a hidden or covered window, so `render` alone would keep the display
        // awake after a stream ended behind other windows.
        let woken = cx.spawn_in(window, async move |this, cx| loop {
            wake.raised().await;
            let alive = this.update_in(cx, |view: &mut PhotonView, window, cx| {
                if view.model.tick() {
                    cx.notify();
                    view.paint_if_changed();
                }
                // A display's mode can change under the window (the screen's parameters): the
                // rate is read again on every publish, and only a change reaches core.
                view.report_presentation(None);
                view.model.set_window_fullscreen(window.is_fullscreen());
                // Also here: a hidden or covered window draws no frame for `render` to follow.
                let in_session = view.model.screen().is_session();
                view.follow_window(window, in_session, true, cx);
            });
            if alive.is_err() {
                break;
            }
        });

        // End the session before the process goes: a window close quits the app
        // (`QuitHandle::quit`).
        let quit = model.quit_handle();
        let awake = Rc::new(RefCell::new(photon::awake::KeepAwake::new(
            photon::platform::WakeAssertion,
        )));
        let quit_awake = Rc::clone(&awake);
        cx.on_app_quit(move |_, _| {
            quit.quit();
            quit_awake.borrow_mut().release();
            async {}
        })
        .detach();

        // Raised by the socket's threads after each message: the pump's wake-up.
        #[cfg(feature = "automation")]
        let arrived = photon::wake::Wake::default();
        #[cfg(feature = "automation")]
        let (pilot, pilot_pump, paint_stamp) = match automation {
            None => (None, None, None),
            Some(path) => {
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
                            Some(pilot_pump(window, cx, incoming, arrived)),
                            Some(PaintStamp::start(&paint_now.view, cx)),
                        )
                    }
                    Err(error) => {
                        photon::log_line!(
                            "photon: the automation socket {} could not be opened: {error}",
                            path.display()
                        );
                        (None, None, None)
                    }
                }
            }
        };

        Ok(PhotonView {
            model,
            focus,
            menus_state: None,
            cursor_hidden_for: None,
            _monitor: monitor,
            _activation: activation,
            _appearance: appearance,
            _visibility: visibility,
            _bounds: bounds,
            _palette_escape: palette_escape,
            _held_shortcuts: held_shortcuts,
            window_state,
            refresh_task: refresh,
            _woken: woken,
            _links: gpui::Task::ready(()),
            paint_now,
            awake,
            drawn_revision: None,
            glass,
            #[cfg(feature = "automation")]
            glass_bench: GlassBench::from_env(),
            #[cfg(feature = "automation")]
            pilot,
            #[cfg(feature = "automation")]
            _pilot_pump: pilot_pump,
            #[cfg(feature = "automation")]
            paint_stamp,
            #[cfg(feature = "automation")]
            window_number,
            #[cfg(feature = "automation")]
            frame_trace: None,
            #[cfg(feature = "automation")]
            scroll_trace: None,
            smoothing: ScrollSmoothing::default(),
            drawn_map: Default::default(),
            #[cfg(feature = "automation")]
            pilot_focus_cache: Default::default(),
            fullscreen_toggle: Default::default(),
        })
    }

    /// The window moved, resized, went in or out of full screen, or onto another display. The
    /// windowed frame is remembered (a full screen frame is not: leaving goes back to the last
    /// windowed one) and kept in this Mac's preferences [`WINDOW_KEEP_AFTER`] after the last
    /// change. A full screen the launch entered is the session's, not the window's: a run that
    /// quits mid-session opens windowed next time. On another display GPUI has redrawn at its
    /// scale, which re-places the video layer (its `contentsScale` and drawable size) on the
    /// layout; the display link follows the view's display by itself.
    fn window_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fullscreen = window.is_fullscreen();
        // Not mid-change: a frame read while a full screen toggle is in flight or the window is
        // hidden for its Space move is the animation's, not the person's.
        if !fullscreen && !self.window_in_motion() {
            if let Some(frame) = mac_device::window_frame(&self.paint_now.view) {
                self.window_state.windowed = Some(frame);
            }
        }
        let display = window
            .display(cx)
            .and_then(|display| display.uuid().ok())
            .map(|uuid| uuid.as_u128());
        if display != self.window_state.display {
            self.window_state.display = display;
            // Core's telemetry reports the display's refresh rate (`display_refresh_hz`).
            self.report_presentation(None);
            photon::log_line!(
                "photon: the window is on another display ({}x, {} Hz)",
                window.scale_factor(),
                mac_device::window_refresh_hz(&self.paint_now.view).unwrap_or(0)
            );
            // The driver's paint stamp ticks at the display's refresh: start it on the new one.
            #[cfg(feature = "automation")]
            if self.paint_stamp.is_some() {
                self.paint_stamp = Some(PaintStamp::start(&self.paint_now.view, cx));
            }
            cx.notify();
        }
        if fullscreen != self.window_state.fullscreen {
            self.window_state.fullscreen = fullscreen;
            photon::log_line!(
                "photon: the window {} full screen",
                if fullscreen { "entered" } else { "left" }
            );
            cx.notify();
        }
        #[cfg(feature = "automation")]
        {
            let info = self.window_info(window);
            if let Some(pilot) = self.pilot.as_mut() {
                pilot.window_state(info);
            }
        }
        self.schedule_keep(cx);
    }

    /// Keep the window's state [`WINDOW_KEEP_AFTER`] from now (a later change starts it over).
    fn schedule_keep(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW_KEEP_AFTER).await;
            let _ = this.update(cx, |view: &mut PhotonView, _| view.keep_window_now());
        });
        self.window_state.save = Some(task);
    }

    /// Core's telemetry: the window hidden or not (`None`: unchanged), and its display's refresh
    /// rate. The rate is NSScreen's `maximumFramesPerSecond`: the display's nominal maximum, not
    /// a measured cadence (a ProMotion panel reports 120 however fast it is drawing).
    fn report_presentation(&mut self, hidden: Option<bool>) {
        let refresh = mac_device::window_refresh_hz(&self.paint_now.view);
        self.model
            .presentation_changed(hidden, refresh.map(|hz| hz as f64));
    }

    /// A full screen change is in flight, or AppKit has the window hidden for its Space move.
    fn window_in_motion(&self) -> bool {
        self.model.fullscreen_changing() || !self.window_state.visible
    }

    /// Follow the session for the window: the display kept awake while the stream plays, and
    /// the launch's full screen in and out (`model::window`). From `render` and from every
    /// publish, so it holds while GPUI draws nothing (the window hidden or covered).
    /// The launch's full screen and the wake assertion follow the screen. A toggle an act asked
    /// for (`deferred` false: ⌃⌘F, Couch mode) goes to the window at once. One that follows the
    /// screen (a session coming on screen or leaving it) waits for the refresh after the next
    /// frame drawn: a Play's loader is on the panel in the frame after the press, windowed, and
    /// goes full screen from there (council round 2: toggled first, the loader's first frame came
    /// two refreshes late). A hidden or covered window draws no frame, so the toggle goes anyway
    /// after `DEFERRED_TOGGLE_MAX` (`model::window::DeferredToggle`).
    fn follow_window(
        &mut self,
        window: &mut Window,
        in_session: bool,
        deferred: bool,
        cx: &mut Context<Self>,
    ) {
        self.awake.borrow_mut().follow(self.model.stream_playing());
        if self.model.follow_fullscreen(in_session) {
            photon::log_line!(
                "photon: full screen toggle asked (window full screen: {})",
                window.is_fullscreen()
            );
            if !deferred {
                window.toggle_fullscreen();
                return;
            }
            self.fullscreen_toggle.ask(Instant::now());
            // A frame to draw (from `render` or a publish alike: `request_animation_frame` may
            // only be called while drawing), and the deadline if none is.
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor()
                    .timer(photon::model::window::DEFERRED_TOGGLE_MAX)
                    .await;
                let _ = this.update_in(cx, |view: &mut PhotonView, window, _| {
                    if view.fullscreen_toggle.overdue(Instant::now()) {
                        photon::log_line!("photon: full screen toggled with no frame drawn");
                        window.toggle_fullscreen();
                    }
                });
            })
            .detach();
        }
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

    /// Write the window's state to this Mac's preferences now (when it changed).
    fn keep_window_now(&mut self) {
        self.window_state.save = None;
        // Mid-change (also at quit): what the window is now is not what to open with; the last
        // settled state stays kept.
        if self.window_in_motion() {
            return;
        }
        let Some((x, y, width, height)) = self.window_state.windowed else {
            return;
        };
        self.model.keep_window(photon::model::window::SavedWindow {
            x,
            y,
            width,
            height,
            fullscreen: self.model.kept_fullscreen(self.window_state.fullscreen),
            display: self.window_state.display,
        });
    }

    /// The window as the automation driver reports it (`state`'s `window`).
    #[cfg(feature = "automation")]
    fn window_info(&self, window: &Window) -> photon::automation::WindowInfo {
        let frame = mac_device::window_frame(&self.paint_now.view);
        photon::automation::WindowInfo {
            fullscreen: window.is_fullscreen(),
            frame,
            scale: window.scale_factor(),
            refresh_hz: mac_device::window_refresh_hz(&self.paint_now.view),
            saved: self.model.saved_window().map(|saved| {
                (
                    saved.x,
                    saved.y,
                    saved.width,
                    saved.height,
                    saved.fullscreen,
                )
            }),
            launch_fullscreen: self.model.launch_fullscreen(),
        }
    }

    /// Draw at once ([`PaintNow`]) when the model's revision moved since the last frame drew;
    /// otherwise leave the redraw (if any) to the display link.
    fn paint_if_changed(&self) {
        if self.drawn_revision != Some(self.model.revision()) {
            self.paint_now.request();
        }
    }

    /// One turn of the automation driver: apply what arrived on the socket, follow the model,
    /// and redraw when a request changed something.
    #[cfg(feature = "automation")]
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
        // Quiet (an idle measure): the paint stamp's own display link stops too, so the measure
        // sees the app's wakeups and not the pilot's. Nothing waits for a paint meanwhile.
        if let Some(stamp) = self.paint_stamp.as_ref() {
            stamp.set_paused(next_turn != PILOT_TURN);
        }
        let mut host = MacPilotHost {
            window,
            cx,
            focus: &self.focus,
            view: &self.paint_now.view,
            window_number: self.window_number,
            frame_trace: &mut self.frame_trace,
            scroll_trace: &mut self.scroll_trace,
            menus: self.menus_state,
            focus_cache: &mut self.pilot_focus_cache,
        };
        if pilot.step(&mut self.model, &mut host, batch) {
            cx.notify();
        }
        // A scroll trace ends once every event is in and the page has come to rest.
        if let Some(report) = self
            .scroll_trace
            .as_ref()
            .and_then(|trace| trace.finished())
        {
            self.scroll_trace = None;
            pilot.scroll_trace_done(report);
        }
        // An act is the person's input here (as a key or a click is): drawn at once. A query
        // (`state`, `wait_for`, a screenshot) is not: drawing one at once put a frame just
        // before the act that followed it, and the act's own draw then fell inside the gap
        // ([`PAINT_NOW_GAP`]) and waited for the display link.
        if !pilot.take_acted() {
            return next_turn;
        }
        self.paint_now.request();
        // A full screen change the act asked for (Couch mode's, ⌃⌘F's) goes to the window now,
        // not at the next frame: GPUI draws nothing while the window is covered, and the
        // smoke-offline `couch_entered` flake was exactly that (Couch mode on, no frame drawn
        // for the act, so no full screen asked of the window). Acts only: a query never asks
        // for one, and building the screen on every poll would cost the frames it measures.
        if self.model.fullscreen_requested() {
            self.model.set_window_fullscreen(window.is_fullscreen());
            let in_session = self.model.screen().is_session();
            self.follow_window(window, in_session, false, cx);
        }
        next_turn
    }
}

/// The menu bar's window and app items (U11): Window > Minimize (⌘M) and Zoom, Help > Keyboard
/// Shortcuts (a sheet), and View > Launch Games in Full Screen (the model's setting). App-wide
/// handlers, so AppKit enables the items whatever has focus; each acts on the view's window.
fn window_actions(cx: &mut Context<PhotonView>) {
    use photon::screens::{Minimize, ShowShortcuts, ToggleCouch, ToggleLaunchFullscreen, Zoom};
    let this = cx.weak_entity();
    let on_window = move |cx: &mut gpui::App, f: &dyn Fn(&mut Window, &mut gpui::App)| {
        if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
            let _ = window.update(cx, |_, window, cx| f(window, cx));
        }
    };
    // `App`'s app-wide `on_action`, not the context's window-scoped one.
    let app: &mut gpui::App = cx;
    app.on_action(move |_: &Minimize, cx| on_window(cx, &|window, _| window.minimize_window()));
    app.on_action(move |_: &Zoom, cx| on_window(cx, &|window, _| window.zoom_window()));
    app.on_action(move |_: &ShowShortcuts, cx| {
        on_window(cx, &|window, cx| {
            let sheet = photon::screens::shortcut_sheet(true);
            // The sheet's one button closes it; its answer is not needed.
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

/// How long the window's state rests before it is written (a drag or a live resize reports many
/// changes; the last one is kept).
const WINDOW_KEEP_AFTER: Duration = Duration::from_millis(500);

/// The window as the view last saw it (U11).
struct WindowState {
    fullscreen: bool,
    /// The display's UUID.
    display: Option<u128>,
    /// The last windowed frame (points from the display's top-left).
    windowed: Option<(f32, f32, f32, f32)>,
    /// AppKit shows the window (it hides it while it moves to or from a full screen Space).
    visible: bool,
    /// The pending write ([`WINDOW_KEEP_AFTER`]); dropping it cancels it.
    save: Option<gpui::Task<()>>,
    /// The pending report of a hidden window to core's telemetry ([`HIDDEN_REPORT_AFTER`]);
    /// dropping it (the window shown again) cancels it.
    hide_report: Option<gpui::Task<()>>,
}

/// How long the window must stay hidden before core's telemetry hears of it: longer than the
/// ~0.5 s AppKit hides it for a full screen Space move.
const HIDDEN_REPORT_AFTER: quasar_client_core::timing::Duration =
    quasar_client_core::timing::Duration::from_millis(1_500);

/// When a frame the automation driver waits on reaches the panel: the first display refresh after
/// it was presented. A display link of its own (pinned to the screen's refresh rate) ticks at each
/// refresh; once a frame has been presented ([`Self::presented`], from a callback deferred until
/// the draw is over), the first tick whose refresh comes after that moment stamps it
/// (`Pilot::painted_at`). Its own link, not GPUI's next-frame callback: GPUI restarts its link
/// around a frame drawn at once ([`PaintNow`]), and its next tick can then come a refresh or two
/// after the frame was on the panel.
#[cfg(feature = "automation")]
#[derive(Clone)]
struct PaintStamp {
    /// When the last unstamped frame was presented (Core Animation host time, seconds).
    presented: Rc<Cell<Option<f64>>>,
    link: Rc<DisplayLink>,
}

#[cfg(feature = "automation")]
impl PaintStamp {
    fn start(view: &NSView, cx: &mut Context<PhotonView>) -> Self {
        let fps = view
            .window()
            .and_then(|window| window.screen())
            .map(|screen| screen.maximumFramesPerSecond())
            .filter(|fps| *fps > 0)
            .unwrap_or(60) as f64;
        let period = 1.0 / fps;
        let presented: Rc<Cell<Option<f64>>> = Rc::default();
        let waiting = Rc::clone(&presented);
        let executor = cx.foreground_executor().clone();
        let app = cx.to_async();
        let this = cx.weak_entity();
        let link = DisplayLink::start(
            view,
            fps as f32,
            Box::new(move |target| {
                // This tick's refresh: the one before the frame it targets.
                let refresh = target - period;
                if waiting.get().is_none_or(|at| refresh <= at) {
                    return;
                }
                waiting.set(None);
                let at = Instant::now();
                let (this, mut app) = (this.clone(), app.clone());
                executor
                    .spawn(async move {
                        let _ = this.update(&mut app, |view: &mut PhotonView, _| {
                            let waiting = view
                                .pilot
                                .as_mut()
                                .is_some_and(|pilot| pilot.painted_at(at));
                            // Frames drawn between the refresh and now: presented by now, so
                            // stamped at the next refresh.
                            if let (true, Some(stamp)) = (waiting, view.paint_stamp.as_ref()) {
                                stamp.presented();
                            }
                        });
                    })
                    .detach();
            }),
        );
        PaintStamp {
            presented,
            link: Rc::new(link),
        }
    }

    /// Pause the stamp's display link (the pilot is quiet), or let it tick again.
    fn set_paused(&self, paused: bool) {
        self.link.set_paused(paused);
    }

    /// The frame was presented just now (the first of a batch, if one is already waiting).
    fn presented(&self) {
        if self.presented.get().is_none() {
            self.presented
                .set(Some(objc2_quartz_core::CACurrentMediaTime()));
        }
    }
}

/// How long the automation pump waits, with no request, before following the model again: the
/// resolution of the phase events and of `wait_for`.
#[cfg(feature = "automation")]
const PILOT_TURN: Duration = Duration::from_millis(16);

/// The automation pump, on the main thread where the model lives: wait until a request arrives
/// (the socket's threads raise `arrived` after each message) or [`PILOT_TURN`] passes, then hand
/// whatever is on the channel to the view. A request is taken as it arrives, not at the next
/// turn. Ends with the view, or when the socket's threads are gone.
#[cfg(feature = "automation")]
fn pilot_pump(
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
        let alive = match this.update_in(cx, |view, window, cx| view.pilot_step(batch, window, cx))
        {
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

/// What the automation driver asks of the view: focus and the window capture.
#[cfg(feature = "automation")]
struct MacPilotHost<'a> {
    window: &'a mut Window,
    cx: &'a mut gpui::App,
    focus: &'a Focus,
    /// GPUI's view, for the window acts AppKit does and GPUI has no call for.
    view: &'a NSView,
    window_number: Option<isize>,
    frame_trace: &'a mut Option<FrameTrace>,
    scroll_trace: &'a mut Option<crate::scroll_synth::ScrollTrace>,
    /// The menu bar as last set (`menu`).
    menus: Option<photon::screens::MenuState>,
    focus_cache: &'a mut photon::elements::FocusMapCache,
}

/// A `frame_trace` (automation builds only): each frame of the script is asked for at once
/// (`request_animation_frame`), its render's start and its draw's end recorded; the page scrolls
/// `scroll` points a frame (turning at either end), and with `hover` the pointer crosses the page
/// one step a frame (a real mouse move, so hover styles follow). The report
/// (`photon::automation::frame_trace`) goes to the driver when the last frame is drawn.
#[cfg(feature = "automation")]
struct FrameTrace {
    spec: photon::automation::FrameTraceSpec,
    samples: photon::automation::frame_trace::FrameSamples,
    costs: Rc<RefCell<Vec<f64>>>,
    /// Down (1) or up (−1).
    direction: f32,
    /// [`PaintNow`]'s draws when the trace started.
    paint_now_at_start: u64,
}

/// The page's scroll container on `screen`: Home's, a game page's, or the library's.
fn page_scroll<'a>(focus: &'a Focus, screen: &Screen) -> &'a gpui::ScrollHandle {
    match screen {
        Screen::Frame(frame) => match &frame.page {
            photon::screens::Page::Home(_) => &focus.home_scroll,
            photon::screens::Page::Game(_) => &focus.game_scroll,
            _ => &focus.library_scroll,
        },
        _ => &focus.library_scroll,
    }
}

/// Every page's and rail's scroll container drawn at the panel's rate, whatever rate the input
/// comes at (owner review 2026-11-26; `photon::model::scroll_smooth`): the frame's page down its
/// height, and on Home and a game page the rails across. GPUI's wheel listener moves a
/// container's offset by each event's delta and a focus move sets it; each frame this reads what
/// they left, draws the smoothed offset instead, and says whether the next frame should be drawn
/// too. A container not on screen is not touched; when the route changes (another page, another
/// game's page, or the frame left and came back) the containers it draws start afresh from their
/// offsets as laid out. A pause alone does not: the first notch after one glides.
#[derive(Default)]
struct ScrollSmoothing {
    /// The route the containers were last stepped for.
    route: Option<photon::model::nav::Route>,
    /// Library, Home, game page (down).
    pages: [ScrollSmoother; 3],
    /// Home's rails (across), keyed by `Rail::id`.
    home_rails: std::collections::HashMap<String, ScrollSmoother>,
    /// The game page's More like this rail (across).
    game_related: ScrollSmoother,
    /// The clock's origin.
    origin: Option<Instant>,
    /// The last wheel event's delta was lines (a mouse wheel's notch), not pixels (a trackpad,
    /// its momentum included): set by the window's capture-phase listener (`render`), read
    /// by every container's smoother (`ScrollSmoother::set_discrete`).
    wheel_lines: Rc<Cell<bool>>,
    /// A controller's d-pad moved focus since the last frame (`ModelView::pad_stepped`): the
    /// jump of the scroll that reveals it is drawn at once (`ScrollSmoother::shift`), on the
    /// containers it moved and by that much only: a wheel notch in the same frame glides. A d-pad step is a
    /// discrete move, like a key's page step on a TV: gliding each row in kept the display link
    /// drawing for most of the next 100 ms step, so the next press waited for its tick instead of
    /// drawing at once (`PaintNow`): the catalogue walk's press-to-paint p95 went from 16 to 20 ms
    /// (council round 3). A key's move and the wheel still glide.
    snap: bool,
}

struct ScrollOffsets {
    pages: [gpui::Point<gpui::Pixels>; 3],
    game_related: gpui::Point<gpui::Pixels>,
    home_rails: Vec<(String, gpui::Point<gpui::Pixels>)>,
}

impl ScrollSmoothing {
    /// Every container's offset: what a focus move ([`view::apply_scroll`]) is compared with.
    fn offsets(screen: &Screen, focus: &Focus) -> ScrollOffsets {
        let home_rails = match screen {
            Screen::Frame(photon::screens::Frame {
                page: photon::screens::Page::Home(home),
                ..
            }) => home
                .rails
                .iter()
                .map(|rail| (rail.id.clone(), focus.rail_scroll(rail).offset()))
                .collect(),
            _ => Vec::new(),
        };
        ScrollOffsets {
            pages: [
                focus.library_scroll.offset(),
                focus.home_scroll.offset(),
                focus.game_scroll.offset(),
            ],
            game_related: focus.game_related_scroll.offset(),
            home_rails,
        }
    }

    /// This frame's offsets for the containers `screen` draws; `before`: their offsets before the
    /// frame's focus move. True while one is still moving on its own.
    fn step(
        &mut self,
        screen: &Screen,
        focus: &Focus,
        before: ScrollOffsets,
        reduce_motion: bool,
    ) -> bool {
        let Screen::Frame(frame) = screen else {
            self.route = None;
            return false;
        };
        if self.route != Some(frame.route) {
            self.route = Some(frame.route);
            self.pages.iter_mut().for_each(ScrollSmoother::forget);
            self.home_rails
                .values_mut()
                .for_each(ScrollSmoother::forget);
            self.game_related.forget();
        }
        let now = self
            .origin
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_secs_f64();
        let snap = std::mem::take(&mut self.snap);
        let page = match &frame.page {
            photon::screens::Page::Library(_) => Some(0),
            photon::screens::Page::Home(_) => Some(1),
            photon::screens::Page::Game(_) => Some(2),
            _ => None,
        };
        let mut moving = false;
        if let Some(index) = page {
            let handle = page_scroll(focus, screen);
            moving |= Self::axis(
                &mut self.pages[index],
                self.wheel_lines.get(),
                handle,
                false,
                before.pages[index],
                snap,
                now,
                reduce_motion,
            );
        }
        match &frame.page {
            photon::screens::Page::Home(home) => {
                for rail in &home.rails {
                    let handle = focus.rail_scroll(rail);
                    let before_offset = before
                        .home_rails
                        .iter()
                        .find(|(id, _)| *id == rail.id)
                        .map(|(_, offset)| *offset)
                        .unwrap_or_else(|| handle.offset());
                    let smoother = self.home_rails.entry(rail.id.clone()).or_default();
                    moving |= Self::axis(
                        smoother,
                        self.wheel_lines.get(),
                        &handle,
                        true,
                        before_offset,
                        snap,
                        now,
                        reduce_motion,
                    );
                }
            }
            photon::screens::Page::Game(game) => {
                // The same handle the view and reveal use (`Focus::rail_scroll`), so smoothing
                // cannot drift from what is drawn.
                let related = match game.related.as_deref() {
                    Some(rail) => focus.rail_scroll(rail),
                    None => focus.game_related_scroll.clone(),
                };
                moving |= Self::axis(
                    &mut self.game_related,
                    self.wheel_lines.get(),
                    &related,
                    true,
                    before.game_related,
                    snap,
                    now,
                    reduce_motion,
                );
            }
            _ => {}
        }
        moving
    }

    /// One container on one axis (`across`: x). True while it is still moving on its own.
    /// `before`: its offset before this frame's reveal (`view::apply_scroll`); a change since is
    /// a jump. `snap`: a d-pad step's jump is drawn at once, by itself: what else moved the
    /// container (a wheel notch in the same frame, a glide still running) glides on from there.
    #[allow(clippy::too_many_arguments)]
    fn axis(
        smoother: &mut ScrollSmoother,
        discrete: bool,
        handle: &gpui::ScrollHandle,
        across: bool,
        before: gpui::Point<gpui::Pixels>,
        snap: bool,
        now: f64,
        reduce_motion: bool,
    ) -> bool {
        smoother.set_discrete(discrete);
        let offset = handle.offset();
        let max = handle.max_offset();
        let along =
            |point: gpui::Point<gpui::Pixels>| -f32::from(if across { point.x } else { point.y });
        let raw = along(offset);
        let max = if across {
            f32::from(max.x).abs()
        } else {
            f32::from(max.y).abs()
        };
        let mut jumped = before != offset;
        if jumped && snap {
            smoother.shift(f64::from(raw - along(before)));
            jumped = false;
        }
        let smoothed = smoother.step(f64::from(raw), f64::from(max), now, jumped, reduce_motion);
        let drawn = gpui::px(-(smoothed.offset as f32));
        if across && drawn != offset.x {
            handle.set_offset(gpui::point(drawn, offset.y));
        } else if !across && drawn != offset.y {
            handle.set_offset(gpui::point(offset.x, drawn));
        }
        smoothed.moving
    }
}

#[cfg(feature = "automation")]
impl PhotonView {
    /// A frame of a running scroll trace: where the page is as it renders, and when its draw
    /// ends.
    fn scroll_trace_frame(
        &mut self,
        screen: &photon::screens::Screen,
        gliding: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scroll_trace.is_none() {
            return;
        }
        let handle = page_scroll(&self.focus, screen);
        let offset = -f64::from(f32::from(handle.offset().y));
        let bounds = handle.bounds();
        let page = serde_json::json!({
            "screen": photon::automation::driver::screen_kind(screen),
            "max_offset_pt": -f32::from(handle.max_offset().y),
            "bounds_pt": [f32::from(bounds.origin.x), f32::from(bounds.origin.y),
                f32::from(bounds.size.width), f32::from(bounds.size.height)],
        });
        let Some(trace) = self.scroll_trace.as_mut() else {
            return;
        };
        trace.page = page;
        let index = trace.frame(offset, gliding);
        let samples = trace.samples();
        window.defer(cx, move |_, _| crate::scroll_synth::drawn(&samples, index));
    }

    /// One frame of a running trace, from `render`, before anything reads the scroll position.
    fn trace_frame(
        &mut self,
        screen: &photon::screens::Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use objc2_quartz_core::CACurrentMediaTime;
        let Some(trace) = self.frame_trace.as_mut() else {
            return;
        };
        if trace.samples.starts.len() as u32 >= trace.spec.frames {
            // Every frame is drawn (the last one's cost came with its draw): report.
            let mut samples = std::mem::take(&mut trace.samples);
            samples.costs_ms = trace.costs.borrow().clone();
            let mut report = samples.report();
            report.insert(
                "paint_now_draws".into(),
                serde_json::json!(self.paint_now.draws.get() - trace.paint_now_at_start),
            );
            report.insert("scroll".into(), serde_json::json!(trace.spec.scroll));
            report.insert("hover".into(), serde_json::json!(trace.spec.hover));
            report.insert(
                "screen".into(),
                serde_json::json!(photon::automation::driver::screen_kind(screen)),
            );
            self.frame_trace = None;
            if let Some(pilot) = self.pilot.as_mut() {
                pilot.frame_trace_done(report);
            }
            return;
        }
        if trace.samples.starts.is_empty() {
            trace.paint_now_at_start = self.paint_now.draws.get();
        }
        if trace.samples.refresh_hz <= 0.0 {
            trace.samples.refresh_hz =
                mac_device::window_refresh_hz(&self.paint_now.view).unwrap_or(60) as f64;
        }
        let start = CACurrentMediaTime();
        trace.samples.starts.push(start);
        let costs = Rc::clone(&trace.costs);
        window.defer(cx, move |_, _| {
            costs
                .borrow_mut()
                .push((CACurrentMediaTime() - start) * 1000.0);
        });
        if trace.spec.scroll > 0.0 {
            let scroll = match screen {
                photon::screens::Screen::Frame(frame) => match &frame.page {
                    photon::screens::Page::Home(_) => &self.focus.home_scroll,
                    photon::screens::Page::Game(_) => &self.focus.game_scroll,
                    _ => &self.focus.library_scroll,
                },
                _ => &self.focus.library_scroll,
            };
            let max = f32::from(scroll.max_offset().y).abs();
            let at = -f32::from(scroll.offset().y);
            let mut next = at + trace.direction * trace.spec.scroll;
            if next >= max {
                next = max;
                trace.direction = -1.0;
            } else if next <= 0.0 {
                next = 0.0;
                trace.direction = 1.0;
            }
            let x = scroll.offset().x;
            scroll.set_offset(gpui::point(x, gpui::px(-next)));
        }
        if trace.spec.hover {
            // Across the page in 90 steps, one band lower each pass, over the tiles.
            let n = trace.samples.starts.len() as f32;
            let size = window.viewport_size();
            let (w, h) = (f32::from(size.width), f32::from(size.height));
            let pass = (n / 90.0).floor();
            let x = w * (0.04 + 0.92 * ((n % 90.0) / 90.0));
            let y = h * (0.35 + 0.15 * (pass % 4.0));
            cx.defer_in(window, move |_, window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: gpui::point(gpui::px(x), gpui::px(y)),
                        pressed_button: None,
                        modifiers: gpui::Modifiers::default(),
                    }),
                    cx,
                );
            });
        }
        window.request_animation_frame();
    }
}

#[cfg(feature = "automation")]
impl photon::automation::PilotHost for MacPilotHost<'_> {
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

    fn screenshot(&mut self, path: &std::path::Path) -> Result<(u32, u32), String> {
        let number = self
            .window_number
            .ok_or("the window has no number (not on screen)")?;
        photon::automation::screenshot::capture_window(number, path)
    }

    fn quit(&mut self) {
        // After this turn, so the answer is queued first; the quit path ends the session.
        self.cx.defer(|cx| cx.quit());
    }

    fn window_op(&mut self, op: photon::automation::protocol::WindowOp) -> Result<(), String> {
        use photon::automation::protocol::WindowOp;
        match op {
            // Window > Minimize's call (⌘M).
            WindowOp::Minimize => self.window.minimize_window(),
            // The Dock tile's click: the window back, the app in front and the window key (GPUI
            // has no deminiaturize call; `activate`'s pair makes it key once it is back).
            WindowOp::Deminiaturize => {
                mac_device::deminiaturize(self.view)?;
                self.cx.activate(true);
                self.window.activate_window();
            }
            WindowOp::SystemEvent => mac_device::post_system_defined_event()?,
        }
        Ok(())
    }

    fn activate(&mut self) {
        // Automation builds only (this host exists only with the `automation` feature): the e2e
        // runner's way back after another app took the foreground.
        self.cx.activate(true);
        self.window.activate_window();
    }

    fn focused(&mut self, screen: &photon::screens::Screen) -> Option<String> {
        let map = self.focus_cache.get(screen);
        photon::view::focused_in(&map, self.window, self.cx)
    }

    fn key(&mut self, keystroke: &str) -> Result<(), String> {
        let keystroke = gpui::Keystroke::parse(keystroke).map_err(|error| error.to_string())?;
        // Once this turn is over: the view is being updated now, and the key's handlers update it.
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
        // The move, the press and the release each in a turn of its own, as AppKit delivers
        // them: hover follows the move, and each goes through GPUI's hit test as it stands.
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

    fn menu(&mut self, item: &str) -> Result<(), String> {
        let state = self.menus.ok_or("the menu bar is not set yet")?;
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
        // As AppKit's menu does (`App::dispatch_action`): to the window, along the focused
        // element's path (the root's when nothing in the frame drawn last has focus).
        self.window.defer(self.cx, move |window, cx| {
            window.dispatch_action(action, cx);
        });
        Ok(())
    }

    fn frame_trace(&mut self, spec: photon::automation::FrameTraceSpec) -> Result<(), String> {
        if self.frame_trace.is_some() {
            return Err("a frame trace is already running".into());
        }
        *self.frame_trace = Some(FrameTrace {
            spec,
            samples: Default::default(),
            costs: Rc::default(),
            direction: 1.0,
            paint_now_at_start: 0,
        });
        self.window.refresh();
        Ok(())
    }

    fn scroll_trace(
        &mut self,
        spec: photon::automation::scroll_trace::ScrollTraceSpec,
    ) -> Result<(), String> {
        if self.scroll_trace.is_some() {
            return Err("a scroll trace is already running".into());
        }
        let number = self
            .window_number
            .ok_or("the window has no number (not on screen)")?;
        let refresh = mac_device::window_refresh_hz(self.view).unwrap_or(60) as f64;
        // The middle of the page's scroll container as last laid out: the library's grid, else
        // Home's page (the one with a size; a page not on screen keeps its last bounds).
        let page = [
            &self.focus.library_scroll,
            &self.focus.home_scroll,
            &self.focus.game_scroll,
        ]
        .into_iter()
        .map(|handle| handle.bounds())
        .find(|bounds| f32::from(bounds.size.height) > 0.0)
        .ok_or("no page has been laid out yet")?;
        let at = (
            f64::from(f32::from(page.origin.x + page.size.width / 2.0)),
            f64::from(f32::from(page.origin.y + page.size.height / 2.0)),
        );
        *self.scroll_trace = Some(crate::scroll_synth::ScrollTrace::start(
            spec, self.view, number, at, refresh,
        )?);
        Ok(())
    }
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
            // The person's text size (Account > Appearance), on text only.
            .with_text(self.model.text_scale(photon::theme::system_text_scale())),
            window,
            cx,
        );
        // The grid's width as it was last laid out: how many columns the focus map uses.
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        // ⌃⌥⇧Q while captured, or a pad's Start hold: core's router asked for the HUD.
        self.model.take_hud_request();
        // Full screen hides the session's title bar (the window says whether it is).
        self.model.set_window_fullscreen(window.is_fullscreen());
        // The picture makes room for the HUD at once under Reduce Motion (`model::room`), its share
        // of the window until the video region is laid out.
        self.model.set_reduce_motion(cx.reduce_motion());
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        self.model.set_viewport(
            f64::from(f32::from(viewport.width)),
            f64::from(f32::from(viewport.height)),
        );
        let screen = Rc::new(self.model.screen());
        // While the picture is moving into (or out of) the HUD's room, every frame draws the next
        // step, the HUD and the video layer together.
        if let Screen::Session(session) = screen.as_ref() {
            if session.room.frame.moving {
                window.request_animation_frame();
            }
        }
        // The display stays awake while a stream plays; a session coming on screen goes full
        // screen (Account > Stream quality, on by default) and its end comes back out; ⌃⌘F and
        // the HUD's button toggle it (`model::window`).
        self.follow_window(window, screen.is_session(), true, cx);
        self.arm_fullscreen_toggle(window, cx);
        // What this frame draws in (delta 12): the person's theme against the system's
        // appearance on browse surfaces, dark on session surfaces. Before anything reads a colour.
        photon::theme::set_preference(cx, self.model.theme_choice());
        photon::theme::sync(
            cx,
            photon::theme::system_appearance(window),
            screen.is_session(),
        );
        // Couch mode has no pointer (the TV form's §4): hidden on entering and at each controller
        // input, until the mouse moves (AppKit shows it then); the layout stays the TV's.
        if self.model.couch_on() {
            let inputs = self.model.pad_inputs();
            if self.cursor_hidden_for != Some(inputs) {
                self.cursor_hidden_for = Some(inputs);
                objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(true);
            }
        } else {
            self.cursor_hidden_for = None;
        }
        // The Stream menu says why it is greyed out when no session is on screen.
        let menu_state = photon::screens::MenuState {
            launch_fullscreen: self.model.launch_fullscreen(),
            couch: self.model.couch_on(),
            ..photon::screens::MenuState::of(&screen, self.model.form())
        };
        if self.menus_state != Some(menu_state) {
            self.menus_state = Some(menu_state);
            photon::platform::install_menus(cx, photon::screens::menus(menu_state));
        }
        // A `frame_trace`'s step: before the scroll position is read for the frame.
        #[cfg(feature = "automation")]
        self.trace_frame(&screen, window, cx);
        let before = ScrollSmoothing::offsets(&screen, &self.focus);
        view::apply_scroll(&mut self.model, &screen, &self.focus);
        view::reveal_hud(&self.focus, window);
        // The page and its rails drawn at the panel's rate (`model::scroll_smooth`).
        let gliding = self
            .smoothing
            .step(&screen, &self.focus, before, cx.reduce_motion());
        if gliding {
            window.request_animation_frame();
        }
        #[cfg(feature = "automation")]
        self.scroll_trace_frame(&screen, gliding, window, cx);
        // What the person sees changes with this frame. The driver's screen and latency events
        // are stamped once it reaches the panel: at the first display refresh after this frame
        // was drawn and handed to Metal ([`PaintStamp`]; README, "Events and timings").
        #[cfg(feature = "automation")]
        if let (Some(pilot), Some(stamp)) = (self.pilot.as_mut(), self.paint_stamp.as_ref()) {
            if pilot.drawing(&screen) {
                // Deferred: it runs once this draw is over and the frame presented.
                let stamp = stamp.clone();
                window.defer(cx, move |_, _| stamp.presented());
            }
        }
        // The window as the driver reports it (U11): frame, full screen, display.
        #[cfg(feature = "automation")]
        {
            let info = self.window_info(window);
            if let Some(pilot) = self.pilot.as_mut() {
                pilot.window_state(info);
            }
        }
        // Copy details: the failure card's text on the clipboard.
        if let Some(text) = self.model.take_clipboard() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        if let Some(ask) = self.model.take_export_ask() {
            Self::choose_export_folder(ask, cx);
        }
        if let Some(target) = self.model.take_focus() {
            let handle = view::focus_handle(&self.focus, target, cx);
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }
        // What a controller asked of the UI: after this frame, where focus can move. A command
        // drained before the next frame runs at once only on this frame's screen.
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
        // The strip's compact form keys off the window's width (`theme::compact`). Set only on a
        // change: setting a global notifies its observers, and doing so on every render would
        // ask for the next one, a frame loop that never idles.
        photon::theme::set_viewport(window.viewport_size(), cx);
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: if self.model.couch_on() {
                Chrome::couch()
            } else {
                Chrome::macos()
            },
            form: self.model.form(),
            ring: ring.clone(),
            art,
            keyboard: self.model.keyboard_view(),
        };
        // Focus left the open account menu (Tab past its items): it closes on the next frame.
        if self.model.account_menu_open() {
            self.model.account_menu_focus_moved(ring.focused.as_deref());
            if !self.model.account_menu_open() {
                cx.notify();
            }
        }
        self.paint_now.drew();
        self.drawn_revision = Some(self.model.revision());
        // The glass surfaces this frame paints, then (painted last) what they need of the window.
        self.glass.before_paint();
        let glass = Rc::clone(&self.glass);
        #[cfg(feature = "automation")]
        let probe = self.glass_bench.as_mut().map(|bench| {
            bench.frame(window, &self.focus);
            // The offline stack's picture moves as a stream's would.
            #[cfg(feature = "fake-engine")]
            if let Some(video) = self.glass.video().as_ref() {
                if let Ok(video) = video.try_borrow() {
                    video.move_test_card(GlassBench::SCROLL_STEP.into());
                }
            }
            photon::platform::macos::glass_metal::timing::probe()
        });
        let editing = view::text_field_focused(&screen, &self.focus, window, cx);
        let wheel_lines = Rc::clone(&self.smoothing.wheel_lines);
        edit_menu(gpui::div(), editing)
            .size_full()
            .relative()
            .child(screens::render(&screen, &ui, cx))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        // What kind of wheel input moves the pages (`ScrollSmoothing`): seen
                        // before any scroll container takes it.
                        window.on_mouse_event(
                            move |event: &gpui::ScrollWheelEvent, phase, _, _| {
                                if phase == gpui::DispatchPhase::Capture {
                                    wheel_lines
                                        .set(matches!(event.delta, gpui::ScrollDelta::Lines(_)));
                                }
                            },
                        );
                        let point = gpui::Bounds::new(
                            bounds.origin,
                            gpui::size(gpui::px(1.0), gpui::px(1.0)),
                        );
                        if glass.after_paint() {
                            window.paint_custom(backdrop_host::present_hook(), point);
                        }
                        #[cfg(feature = "automation")]
                        if let Some(probe) = probe {
                            window.paint_custom(probe, point);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

/// The Edit menu's items (`screens::EDIT_ITEMS`), live only while a text field has focus: GPUI
/// greys out a menu item whose action nothing on the focused path handles, so with no field
/// focused they are disabled rather than doing nothing. Chosen with the pointer, an item sends
/// its key to the field, which does the edit (after the menu's dispatch, not inside it). A real
/// ⌘C is not seen twice: the window takes a key equivalent first and the field handles it, so
/// AppKit never gives it to the menu.
fn edit_menu(root: gpui::Div, editing: bool) -> gpui::Div {
    use photon::screens::{EditCopy, EditCut, EditPaste, EditSelectAll, EditUndo, EDIT_ITEMS};
    if !editing {
        return root;
    }
    let send = |name: &str| {
        let keys = EDIT_ITEMS
            .iter()
            .find(|(item, _, _)| *item == name)
            .and_then(|(_, chord, _)| {
                photon::platform::keys::keystroke(*chord, photon::platform::keys::Os::current())
            })
            .unwrap_or_default();
        move |window: &mut Window, cx: &mut gpui::App| {
            if let Ok(keystroke) = gpui::Keystroke::parse(&keys) {
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                });
            }
        }
    };
    let (undo, cut, copy, paste, all) = (
        send("Undo"),
        send("Cut"),
        send("Copy"),
        send("Paste"),
        send("Select All"),
    );
    root.on_action(move |_: &EditUndo, window, cx| undo(window, cx))
        .on_action(move |_: &EditCut, window, cx| cut(window, cx))
        .on_action(move |_: &EditCopy, window, cx| copy(window, cx))
        .on_action(move |_: &EditPaste, window, cx| paste(window, cx))
        .on_action(move |_: &EditSelectAll, window, cx| all(window, cx))
}

/// This Mac's audio (U12): the real microphone permission and devices, or in the offline stack
/// (`fake-engine`) the fake, which never shows a prompt. `PHOTON_FAKE_MIC` sets the fake's
/// starting permission (`not_determined`, `granted`, `denied`, `restricted`; default `granted`);
/// the pilot's `fake_audio` changes it and its devices later.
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

/// What the glass costs, measured in a real window (`PHOTON_GLASS_BENCH=1`, automation builds;
/// README, "Glass"). While set, every frame asks for the next, so the window draws at the
/// display's rate; on the library the grid scrolls up and down under whatever is open (the
/// palette); every 5 s one line gives the frame interval (p50, p95, max, frames later than 1.5
/// times the median) and the GPU time per frame. `PHOTON_GLASS=off` draws the same without the
/// blur.
#[cfg(feature = "automation")]
struct GlassBench {
    last: Option<Instant>,
    reported: Instant,
    intervals: Vec<f64>,
    frame: u64,
}

#[cfg(feature = "automation")]
impl GlassBench {
    /// Grid pixels per frame.
    const SCROLL_STEP: f32 = 6.0;
    const REPORT_EVERY: Duration = Duration::from_secs(5);

    fn from_env() -> Option<GlassBench> {
        std::env::var_os("PHOTON_GLASS_BENCH")?;
        Some(GlassBench {
            last: None,
            reported: Instant::now(),
            intervals: Vec::new(),
            frame: 0,
        })
    }

    fn frame(&mut self, window: &mut Window, focus: &Focus) {
        let now = Instant::now();
        if let Some(last) = self.last.replace(now) {
            self.intervals.push((now - last).as_secs_f64() * 1000.0);
        }
        self.frame += 1;
        // A triangle wave over the grid's scroll range.
        let range = f32::from(focus.library_scroll.max_offset().y).abs();
        if range > 0.0 {
            let span = 2.0 * range;
            let at = (self.frame as f32 * Self::SCROLL_STEP) % span;
            let y = if at > range { span - at } else { at };
            focus
                .library_scroll
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-y)));
        }
        window.request_animation_frame();
        if now - self.reported >= Self::REPORT_EVERY {
            self.reported = now;
            let intervals = std::mem::take(&mut self.intervals);
            let gpu = photon::platform::macos::glass_metal::timing::take();
            let (p50, p95, max) = percentiles(&intervals);
            let late = intervals.iter().filter(|ms| **ms > p50 * 1.5).count();
            let (g50, g95, gmax) = percentiles(&gpu);
            let wall = quasar_client_core::timing::SystemTime::now()
                .duration_since(quasar_client_core::timing::UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            photon::log_line!(
                "photon: glass-bench t={wall:.1} blur={} frames={} interval_ms p50={p50:.2} \
                 p95={p95:.2} max={max:.2} late={late} gpu_ms p50={g50:.3} p95={g95:.3} \
                 max={gmax:.3}",
                photon::glass::blur_available(),
                intervals.len(),
            );
        }
    }
}

#[cfg(feature = "automation")]
fn percentiles(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.95), values[values.len() - 1])
}
