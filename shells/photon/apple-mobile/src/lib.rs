//! Photon on iOS and tvOS (ADR-0004): the same app model (`photon::model`) and screens
//! (`photon::screens`) the macOS shell draws, hosted by a Swift app through gpui-ios's
//! foreign-parent mode.
//!
//! The Swift host (`xcode/`) owns the `UIWindowScene`, the window and a view controller whose
//! view holds, bottom to top: the video view (a `CAMetalLayer`, as `video_host.rs` is on macOS)
//! and GPUI's view. GPUI is created in foreign-parent mode (`gpui_ios_foreign_create_with`): the
//! host owns the view and pumps frames from its `CADisplayLink`. Touches, the software keyboard
//! and Siri Remote presses reach GPUI through gpui-ios's own view class.
//!
//! What iOS and tvOS supply to the model:
//!
//! - host: GPUI's executors (`photon::view::GpuiHost`), as on macOS;
//! - storage: the app's own Keychain (generic passwords, the accessibility class core sets per
//!   kind, `.dev` services in debug builds) and `Application Support/<app>/servers.json` in the
//!   app's container, `preferences.json` beside it (`photon::storage`, the same adapter code as
//!   macOS);
//! - HTTP: core's `http-client` transport and certificate review;
//! - media: with feature `media` (`build.sh` turns it on when the official GStreamer XCFramework
//!   is in `build/tvos-deps/`), core's GStreamer engine, presenting into the host's `CAMetalLayer`
//!   as on macOS, and VideoToolbox's decoders (`Decoders::VideoToolbox`); with `fake-engine`
//!   (debug), core's fake engine. Without either, core has no engine (`NoMediaEngine`) and the
//!   device reports nothing decodable (`Decoders::Nothing`), so core's `can_start_sessions` is
//!   false: the library offers no Launch and says the build cannot play yet;
//! - video: the host's `CAMetalLayer` view under GPUI's, placed and shown through [`PhotonHost`]'s
//!   callbacks; the display link is the host's `CADisplayLink` (both are the platform layer's iOS/tvOS
//!   backend, `photon::platform::apple_mobile`);
//! - game input: GameController pads, to the game through core's router in a session and to the
//!   UI's controller poll outside one (the backend's `Input`); on iOS and iPadOS touch too (the
//!   on-screen pad after the physical controllers, direct touch as a trackpad, the split layout
//!   at a Duo's fold: `model::touch`);
//! - the wake lock: the idle timer, through [`PhotonSystem`]'s callback, while a stream plays;
//! - accessibility: what the host reads of `UIAccessibility` and Dynamic Type
//!   ([`photon_mobile_set_accessibility`]);
//! - audio: the host's `AVAudioSession` (`.playback`); no device choice;
//! - device facts: what the host reads from `UIDevice` and `UIScreen` ([`PhotonDevice`]).
//!
//! iPadOS lays the screens out at the pad form's scale (`Layout::of(Form::Pad, …)`); iPhone keeps
//! scale 1. On tvOS the screens are laid out as the TV form (`theme::Layout::of(Form::Tv, …)`: scale 1.93
//! at 1920 × 1080 points, six columns, the overscan margins, dark only), with the focus ring always
//! shown, no keyboard chords, and the on-screen keyboard (`model::keyboard`) on a text field's
//! Select: one controller-first path for the remote and a controller alike.
//!
//! Debug builds (the `seed` feature, which `build.sh` enables for them and a release build refuses)
//! take `--seed NAME` from the host: the model is then built over fixture
//! capabilities (`photon::model::fixture`: an in-memory vault and list, a table-driven review, a
//! canned control plane under core's real player) and driven through its public methods to the
//! named state. Nothing is stored and nothing leaves the process in that mode. The one exception is
//! `--seed offline`, which drives the real app against a `fake-quasar` on the same Mac
//! (`seed::Seed::named`).

#![cfg(any(target_os = "ios", target_os = "tvos"))]

// The fixture capabilities (any password signs in, a made-up review, an in-memory vault) must not
// reach a release build, not even unreachable.
#[cfg(all(feature = "seed", not(debug_assertions)))]
compile_error!("the `seed` feature (fixture capabilities) is for debug builds only");

#[cfg(feature = "seed")]
mod seed;
mod text_fields;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{prelude::*, px, AsyncApp, Context, Edges, Keystroke, Pixels, WeakEntity, Window};
use gpui_ios::ios::ffi as ios_ffi;
use photon::awake::KeepAwake;
use photon::device::{DeviceFacts, Form};
use photon::entry::guarded;
use photon::frames::Scene;
use photon::model::hud::Level;
use photon::model::platform::{CoreReviewer, PlayerRuntimes, SystemClock};
use photon::model::spatial::FocusMap;
use photon::model::{AppModel, Lifecycle, Platform, QuitHandle};
use photon::platform::apple_mobile as platform;
use photon::screens::{self, AddStep, Chrome, Focus, Screen, Ui};
use photon::theme::len;
use photon::view::{self, GpuiHost, ModelView};
use quasar_client_core::capability::{DisplayInfo, OsInfo};

/// The host's video view and its system switches, as callbacks into Swift: the iOS/tvOS
/// backend's (`photon::platform::apple_mobile`), re-exported for the C entry points.
pub use photon::platform::apple_mobile::{PhotonHost, PhotonSystem};

/// The host's end of a background task (`UIApplication.endBackgroundTask`): `done(context)` is
/// called exactly once, from any thread, when the model has nothing more to wait for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhotonDone {
    pub context: *mut c_void,
    pub done: Option<extern "C" fn(*mut c_void)>,
}

/// Calls the host's `done` when dropped, so every path out of leaving the foreground (finished,
/// view gone, a thread that could not start, a panic) ends the host's background task once.
struct Finish(PhotonDone);

// SAFETY: the host's contract for `PhotonDone` is that `done` may be called from any thread, with
// `context` as given.
unsafe impl Send for Finish {}

impl Drop for Finish {
    fn drop(&mut self) {
        if let Some(done) = self.0.done {
            done(self.0.context);
        }
    }
}

/// What the host read about the device, for the capability report.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhotonDevice {
    /// `UIDevice.systemName` ("iOS", "tvOS"), NUL-terminated.
    pub os_name: *const c_char,
    /// `UIDevice.systemVersion`, NUL-terminated.
    pub os_version: *const c_char,
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    /// `UIScreen.maximumFramesPerSecond`, 0 when unknown.
    pub refresh_hz: f64,
    /// `UIDevice.userInterfaceIdiom`: 0 phone, 1 pad, 2 TV (anything else is read as a phone).
    pub idiom: u32,
}

/// Host requests, queued on the main thread and applied by the view's pump task.
enum Command {
    Key(String),
    SafeArea(Edges<Pixels>),
    /// The screen's fold (`model::touch::Posture`), as the host read it.
    Posture(photon::model::touch::Posture),
    /// The split setting (`model::touch::TouchPrefs::split`), from a debug launch option.
    #[cfg(debug_assertions)]
    TouchSplit(bool),
    /// The on-screen pad's setting (`model::touch::PadChoice`), from a debug launch option.
    #[cfg(debug_assertions)]
    TouchControls(photon::model::touch::PadChoice),
    /// tvOS's Select (the remote's, or a controller's A through UIKit): the on-screen keyboard on
    /// a focused text field, else `enter` for the focused control.
    Select,
    /// The accessibility settings changed (`platform::set_accessibility` already holds them).
    Accessibility,
    /// The display's refresh rate, in Hz, as the host can present at it (core reports it with
    /// its telemetry: `AppModel::presentation_changed`).
    Refresh(f64),
    /// The scene became active (`true`) or resigned active (Control Center, the notification
    /// shade, the app switcher, the way to the background): controllers flow only while it is
    /// active, as a Mac's only to the key window, and resigning releases whatever the host still
    /// holds (core's `FocusLost`).
    Foreground(bool),
    /// A controller connected or disconnected (the host observes `GCControllerDidConnect` and
    /// `GCControllerDidDisconnect`; `platform::controllers_changed` already dropped the count):
    /// draw, counting them again, so whether controllers pass through UIKit follows at once (a
    /// pad that sleeps mid-game gives the remote back), and the on-screen pad's Auto setting
    /// follows on iOS.
    Controllers,
    /// The system's media services were reset, and the host has set its audio session up again:
    /// a live stream's audio output is rebuilt on it (`AppModel::audio_services_reset`).
    AudioServicesReset,
}

thread_local! {
    static COMMANDS: RefCell<VecDeque<Command>> = const { RefCell::new(VecDeque::new()) };
    /// The view's pump, waiting for a command ([`next_commands`]); woken by [`queue`].
    static PUMP_WAKER: RefCell<Option<std::task::Waker>> = const { RefCell::new(None) };
    /// Whether a text field had focus as of the last frame: the host raises the software keyboard
    /// for it (iOS).
    static TEXT_FIELD_FOCUSED: Cell<bool> = const { Cell::new(false) };
    /// As of the last frame: the TV's Back has nothing left to do in the app
    /// (`AppModel::back_leaves_app`), so the host gives the remote's Menu to the system.
    static BACK_LEAVES_APP: Cell<bool> = const { Cell::new(false) };
    /// As of the last frame: a session is on screen (iOS: the host keeps the screen's edges for
    /// the game and hides the home indicator).
    static SESSION_ON_SCREEN: Cell<bool> = const { Cell::new(false) };
    /// The view and the app, for the scene's life-cycle calls: leaving the foreground is applied
    /// in a foreground task of its own rather than waiting for the next pump.
    static VIEW: RefCell<Option<(WeakEntity<MobileView>, AsyncApp)>> = const { RefCell::new(None) };
    /// What the host's scene calls mean for the app (`photon::frames`): whether a frame may be
    /// drawn now, and when the model is reached. One for the process, whichever scene is live.
    static SCENE: Scene = Scene::default();
    /// What termination runs (`QuitHandle::quit`), taken once.
    static QUIT: RefCell<Option<QuitHandle>> = const { RefCell::new(None) };
}

/// Log a panic, in every build, by where it happened. Its message is left out, since no log has text
/// from a field.
fn log_panics_by_place() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        std::panic::set_hook(Box::new(|panic| match panic.location() {
            Some(at) => {
                photon::log_line!("photon-mobile: a panic at {}:{}", at.file(), at.line());
            }
            None => photon::log_line!("photon-mobile: a panic"),
        }));
    });
}

fn queue(command: Command) {
    COMMANDS.with(|commands| commands.borrow_mut().push_back(command));
    if let Some(waker) = PUMP_WAKER.with(|slot| slot.borrow_mut().take()) {
        waker.wake();
    }
}

/// Ready once a command is queued: what the view's pump waits on.
fn next_commands() -> impl std::future::Future<Output = ()> {
    std::future::poll_fn(|context| {
        if COMMANDS.with(|commands| commands.borrow().is_empty()) {
            PUMP_WAKER.with(|slot| *slot.borrow_mut() = Some(context.waker().clone()));
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
}

// --- the model's capabilities ------------------------------------------------------------------

/// What the screens call this device, from the host's idiom; a tvOS build is an Apple TV whatever
/// it says.
fn device_form(device: &PhotonDevice, tvos: bool) -> Form {
    match (tvos, device.idiom) {
        (true, _) | (false, 2) => Form::Tv,
        (false, 1) => Form::Pad,
        (false, _) => Form::Phone,
    }
}

fn device_facts(device: &PhotonDevice, tvos: bool) -> DeviceFacts {
    DeviceFacts {
        client_name: if tvos {
            "photon-gpui-tvos"
        } else {
            "photon-gpui-ios"
        }
        .to_owned(),
        os: OsInfo {
            name: c_str(device.os_name).unwrap_or_else(|| if tvos { "tvOS" } else { "iOS" }.into()),
            version: c_str(device.os_version).unwrap_or_default(),
            arch: "arm64".into(),
        },
        display: (device.width_px > 0).then(|| DisplayInfo {
            width: device.width_px,
            height: device.height_px,
            device_pixel_ratio: device.scale,
            refresh_hz: (device.refresh_hz > 0.0).then_some(device.refresh_hz),
            hdr: None,
            vrr: None,
        }),
    }
}

// --- the view ----------------------------------------------------------------------------------

/// The frame's chrome. Read after the frame's layout is set (`theme::sync_layout`): lengths are
/// its.
fn chrome(
    tvos: bool,
    safe_area: Edges<Pixels>,
    form: Form,
    fold: photon::model::touch::Posture,
) -> Chrome {
    if tvos {
        // The TV form's own overscan-safe margins (80 / 60 pt on its 1920 × 1080 canvas, which
        // are tvOS's safe area too), and the remote's presses arriving as arrow keys move focus
        // through every screen; its text fields take the on-screen keyboard, not the arrows.
        return Chrome::tv();
    }
    Chrome {
        // The strip's leading edge lines up with the page's (the form's page padding).
        title_inset: len(photon::theme::page_pad(form)),
        safe_area,
        // On iOS focus follows touch, and a tap outside a text field dismisses the keyboard.
        arrow_focus: false,
        tap_blurs: true,
        fold,
    }
}

/// A game is being played: a session's picture on screen with a stream playing, and no loader,
/// failure card or summoned HUD over it (the rest pill and alerts take no input).
fn in_play(screen: &Screen, model: &AppModel) -> bool {
    let Screen::Session(session) = screen else {
        return false;
    };
    session.loader.is_none()
        && session.failure.is_none()
        && session
            .hud
            .as_ref()
            .is_some_and(|hud| matches!(hud.level, Level::Hidden | Level::Pill))
        && model.stream_playing()
}

/// Which screen this is, for "the screen changed" (tvOS gives the remote a focused control then).
fn screen_key(screen: &Screen) -> u8 {
    match screen {
        Screen::Servers(servers) if servers.confirm_remove.is_some() => 1,
        Screen::Servers(_) => 2,
        Screen::AddServer(add) => match add.step {
            AddStep::Entry { .. } => 3,
            AddStep::Checking { .. } => 4,
            AddStep::Review(_) => 5,
            AddStep::LanWarning { .. } => 6,
            AddStep::OtherServer { .. } => 18,
        },
        Screen::SignIn(_) => 7,
        Screen::Frame(frame) => match &frame.page {
            screens::Page::Library(library) if library.items.is_empty() => 8,
            screens::Page::Library(_) => 9,
            screens::Page::Home(_) => 11,
            screens::Page::Search(_) => 12,
            screens::Page::Account(_) => 13,
            screens::Page::Game(_) => 14,
        },
        // The loader's and the failure card's stages, the picture, and the summoned HUD are each a
        // screen of their own to a remote: focus goes to a control the new one draws (a summon
        // asks for the bar's first, closing it gives the picture back its focus).
        Screen::Session(session) if session.loader.is_some() => 15,
        Screen::Session(session) if session.failure.is_some() => 16,
        Screen::Session(session)
            if session
                .hud
                .as_ref()
                .is_some_and(|hud| matches!(hud.level, Level::Bar | Level::Shelf)) =>
        {
            17
        }
        Screen::Session(_) => 10,
    }
}

struct MobileView {
    model: AppModel,
    focus: Focus,
    /// The host's safe area (the notch, the home indicator), for iOS's chrome.
    safe_area: Edges<Pixels>,
    tvos: bool,
    last_screen: Option<u8>,
    /// The forms the text fields named to gpui-ios have been in.
    forms: text_fields::Forms,
    /// The focus map of the screen last drawn: a controller's command carried out between frames
    /// waits for the frame that draws a changed screen (`view::apply_ui_commands`).
    drawn_map: Arc<FocusMap>,
    /// The idle timer disabled while a stream plays (`photon::awake`, the backend's
    /// `WakeAssertion`); given back when the view goes.
    awake: KeepAwake<platform::WakeAssertion>,
    #[cfg(feature = "seed")]
    seed: Option<seed::Seed>,
    #[cfg(feature = "seed")]
    _seed_pump: Option<gpui::Task<()>>,
    _pump: gpui::Task<()>,
    _refresh: gpui::Task<()>,
    /// Escape with nothing focused closes a visible palette; drops with the view (issue #121).
    _palette_escape: gpui::Subscription,
    /// Not on a TV, whose remote always has a focused control.
    _keys_without_focus: Option<gpui::Subscription>,
}

impl ModelView for MobileView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }

    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }

    fn drawn_map(&self) -> Option<&FocusMap> {
        Some(&self.drawn_map)
    }
}

/// How the model is built: the real capabilities, or (debug) a fixture seed.
struct Start {
    tvos: bool,
    safe_area: Edges<Pixels>,
    host: PhotonHost,
    device: DeviceFacts,
    form: Form,
    seed: Option<String>,
}

impl MobileView {
    fn new(start: Start, window: &mut Window, cx: &mut Context<Self>) -> Self {
        photon::theme::install(cx);
        screens::bind_keys(cx);
        // Escape with nothing focused closes a visible palette (`view::install_palette_escape`).
        let palette_escape = view::install_palette_escape(window, cx);
        // A TV always has a focused control.
        let keys_without_focus =
            (!start.tvos).then(|| view::install_keys_without_focus(window, cx));
        // The accessibility settings the host pushed before creating the view; later changes
        // arrive as `Command::Accessibility`.
        cx.set_reduce_motion(platform::reduce_motion());
        cx.set_global(photon::theme::HighContrast(platform::high_contrast()));
        // A TV, a phone or a pad has no hardware keyboard to press the app's chords on (an iPad's
        // may, but the chords are not advertised): no ⌘K beside Search, no chord in a label.
        photon::platform::keys::show_chords(start.form.shows_chords());
        // Browse surfaces follow the system's appearance (delta 12): draw again when it changes.
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let focus = Focus::new(cx);
        // In the window: what a controller asked of the UI is carried out as the model's events
        // are drained, not a frame later (`GpuiHost::in_window`).
        let host = Rc::new(GpuiHost::in_window(window, cx));
        let video = Rc::new(platform::Video::new(start.host));
        let device = Rc::new(platform::DeviceInfo::new(start.device, start.form));
        let input = Rc::new(platform::Input::default());
        // A redraw asked for by game input (its capture state, the HUD's summon) runs as a
        // main-thread task of its own, never inside the call that asked.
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
        connected_controllers_log();

        #[cfg(feature = "seed")]
        let seed = start.seed.as_deref().and_then(seed::Seed::named);
        #[cfg(not(feature = "seed"))]
        if let Some(name) = &start.seed {
            photon::log_line!(
                "photon-mobile: --seed {name} ignored: this build has no fixture seeds"
            );
        }
        #[cfg(feature = "seed")]
        let model = match &seed {
            // The offline stack's seed presses the real app's screens.
            Some(seed) if seed.is_real() => {
                photon::log_line!("photon-mobile: seeding {} over the real app", seed.name);
                AppModel::new(
                    real_platform(host, video, input, device),
                    photon::storage::open(),
                )
            }
            Some(seed) => {
                photon::log_line!(
                    "photon-mobile: seeding {} over fixture capabilities",
                    seed.name
                );
                AppModel::new(
                    seed.platform(host, video, input, device),
                    Ok(seed.storage()),
                )
            }
            None => AppModel::new(
                real_platform(host, video, input, device),
                photon::storage::open(),
            ),
        };
        #[cfg(not(feature = "seed"))]
        let model = AppModel::new(
            real_platform(host, video, input, device),
            photon::storage::open(),
        );
        let mut model = model;
        // This device's preferences (Account > Appearance's theme, the menus' A/B swap):
        // `preferences.json` beside the server list in the app container's Application Support,
        // as on macOS. A seeded run keeps them in memory, as it does its server list.
        #[cfg(feature = "seed")]
        let keep_preferences = seed.as_ref().is_none_or(seed::Seed::is_real);
        #[cfg(not(feature = "seed"))]
        let keep_preferences = true;
        if keep_preferences {
            match photon::storage::preferences_store() {
                Ok(store) => model.set_preferences_store(Box::new(store)),
                Err(error) => photon::log_line!("photon-mobile: preferences not kept: {error}"),
            }
        }

        // The host's requests are applied here, on the main thread, between frames; a seed
        // advances here too.
        // The pump wakes when a command is queued (`queue` wakes it), so Select is applied in
        // the same run-loop turn as an arrow press that gpui-ios dispatches itself, and nothing
        // wakes the main thread while the host is idle or in the background.
        let pump = cx.spawn_in(window, async move |this, cx| loop {
            next_commands().await;
            let commands: Vec<Command> =
                COMMANDS.with(|commands| commands.borrow_mut().drain(..).collect());
            for command in commands {
                let applied = match command {
                    // Outside the view's own update: dispatching draws the window, which renders
                    // this view, and an entity cannot be updated while it is being updated.
                    Command::Key(key) => cx.update(|window, cx| dispatch_key(&key, window, cx)),
                    // The keyboard on a focused text field, in the view; else `enter`, outside it.
                    Command::Select => match this
                        .update_in(cx, |view, window, cx| view.select_on_field(window, cx))
                    {
                        Ok(true) => Ok(()),
                        Ok(false) => cx.update(|window, cx| dispatch_key("enter", window, cx)),
                        Err(error) => Err(error),
                    },
                    Command::Accessibility => cx.update(|_, cx| {
                        cx.set_reduce_motion(platform::reduce_motion());
                        cx.set_global(photon::theme::HighContrast(platform::high_contrast()));
                        cx.refresh_windows();
                    }),
                    command => this.update(cx, |view, cx| {
                        view.apply(command);
                        cx.notify();
                    }),
                };
                if applied.is_err() {
                    return;
                }
            }
        });
        // A seed advances on a timer of its own (debug builds, and only a seeded run).
        #[cfg(feature = "seed")]
        let seed_pump = seed.is_some().then(|| {
            cx.spawn_in(window, async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(30))
                    .await;
                let advanced = this.update(cx, |view, cx| {
                    if let Some(seed) = view.seed.as_mut() {
                        if seed.advance(&mut view.model) {
                            cx.notify();
                        }
                    }
                });
                if advanced.is_err() {
                    return;
                }
            })
        });
        // Re-render when the worker publishes, as on macOS.
        let refresh = view::refresh(cx);
        VIEW.with(|slot| *slot.borrow_mut() = Some((cx.weak_entity(), cx.to_async())));
        QUIT.with(|slot| *slot.borrow_mut() = Some(model.quit_handle()));
        MobileView {
            model,
            focus,
            safe_area: start.safe_area,
            tvos: start.tvos,
            last_screen: None,
            forms: Default::default(),
            drawn_map: Arc::default(),
            awake: KeepAwake::new(platform::WakeAssertion),
            #[cfg(feature = "seed")]
            seed,
            #[cfg(feature = "seed")]
            _seed_pump: seed_pump,
            _pump: pump,
            _refresh: refresh,
            _palette_escape: palette_escape,
            _keys_without_focus: keys_without_focus,
        }
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Key(_) | Command::Select | Command::Accessibility => {
                unreachable!("applied in the pump, with the window")
            }
            Command::SafeArea(safe_area) => self.safe_area = safe_area,
            Command::Posture(posture) => {
                self.model.set_posture(posture);
            }
            #[cfg(debug_assertions)]
            Command::TouchSplit(on) => self.model.set_touch_split(on),
            #[cfg(debug_assertions)]
            Command::TouchControls(choice) => self.model.set_touch_controls(choice),
            // Counted again on the next read (`platform::controllers_changed`); the redraw that
            // follows applies the count.
            Command::Controllers => {}
            Command::Refresh(hz) => self.model.presentation_changed(None, Some(hz)),
            Command::AudioServicesReset => {
                if self.model.audio_services_reset() {
                    photon::log_line!(
                        "photon-mobile: media services reset; the stream's audio output rebuilt"
                    );
                }
            }
            Command::Foreground(foreground) => {
                self.model.window_key_changed(foreground);
                // A session left running when the app went resumes now, within the grace: the
                // refresh runs here rather than at the next one, so the loader (or the
                // could-not-rejoin card) is on the frame this command draws, never Home first.
                if foreground {
                    self.model.entering_foreground();
                    self.model.tick();
                }
            }
        }
    }

    /// tvOS's Select on a focused text field opens the on-screen keyboard on it (the TV layout's
    /// A on a field, `AppModel::pad_activate`): the remote and a controller type the same way,
    /// with the focus ring on the keys. Whether it did; Select is `enter` otherwise.
    fn select_on_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.tvos || self.model.keyboard_open() {
            return false;
        }
        let screen = self.model.screen();
        let Some(id) = view::focused_text_field(&screen, &self.focus, window, cx) else {
            return false;
        };
        match self.model.pad_activate(&id) {
            Ok(()) if self.model.keyboard_open() => {
                cx.notify();
                true
            }
            Ok(()) => false,
            Err(error) => {
                photon::log_line!("photon-mobile: Select on {id}: {error}");
                false
            }
        }
    }
}

/// How many controllers are connected at start-up, for the log (as the macOS shell says).
fn connected_controllers_log() {
    let pads = platform::connected_gamepads();
    photon::log_line!("photon-mobile: {pads} game controller(s) connected");
}

fn real_platform(
    host: Rc<GpuiHost<MobileView>>,
    video: Rc<platform::Video>,
    input: Rc<platform::Input>,
    device: Rc<platform::DeviceInfo>,
) -> Platform {
    Platform {
        host,
        clock: Arc::new(SystemClock),
        runtimes: Rc::new(PlayerRuntimes),
        reviewer: Arc::new(CoreReviewer),
        video,
        input,
        device,
        lifecycle: Lifecycle::MOBILE,
        dev_login: false,
        artwork: Some(view::artwork(photon::storage::artwork_cache_dir())),
        // No capture or output choice on iOS and tvOS yet (the backend's "not yet").
        audio: platform::audio(),
        present: Default::default(),
    }
}

impl Render for MobileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // How this frame is laid out (as on macOS): on tvOS the TV form fitted into the view
        // (`design::layout_scale`: 1.93 at 1920 × 1080 points, its six columns and overscan
        // margins). iOS keeps every token at its own size for now (the phone's and the pad's
        // 1.13 profiles are not checked against the strip yet), with the person's text size on
        // top. Before anything reads a length.
        let viewport = window.viewport_size();
        let form = self.model.layout_form();
        let layout = if self.tvos || form == photon::device::Form::Pad {
            photon::theme::Layout::of(form, f32::from(viewport.width), f32::from(viewport.height))
        } else {
            photon::theme::Layout::DESKTOP
        };
        photon::theme::sync_layout(
            layout.with_text(self.model.text_scale(photon::theme::system_text_scale())),
            window,
            cx,
        );
        // The strip's compact form keys off the view's width (`theme::compact`), as on macOS.
        photon::theme::set_viewport(window.viewport_size(), cx);
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        // A pad's Start hold in a session: core's router asked for the HUD.
        self.model.take_hud_request();
        self.model.set_reduce_motion(cx.reduce_motion());
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        self.model.set_viewport(
            f64::from(f32::from(viewport.width)),
            f64::from(f32::from(viewport.height)),
        );
        // The box the session's overlays (the HUD) keep to, at this frame's layout: the picture
        // makes room for the HUD as drawn there (`model::room::HudPlace`).
        let safe = screens::overlay_safe(self.model.form(), self.safe_area);
        let points = |edge: Pixels| f64::from(f32::from(edge));
        self.model.set_overlay_safe(photon::model::room::Insets {
            top: points(safe.top),
            right: points(safe.right),
            bottom: points(safe.bottom),
            left: points(safe.left),
        });
        let screen = std::rc::Rc::new(self.model.screen());
        if let Screen::Session(session) = screen.as_ref() {
            if session.room.frame.moving {
                window.request_animation_frame();
            }
        }
        // The idle timer stays off while a stream plays (tvOS's screensaver would otherwise
        // background the app and end the session).
        self.awake.follow(self.model.stream_playing());
        // tvOS: while a game is being played (the picture up, nothing over it) with a controller
        // connected, controllers are taken from UIKit so the game alone gets them; the remote,
        // also a controller to `GCEventViewController`, then reaches the app only through the
        // host's GameController handlers for its Menu and Play/Pause, which summon the session
        // menu. The loader, the failure card and the summoned HUD are UI: UIKit navigates them
        // with the remote and a controller alike. The host applies it each frame.
        platform::set_controllers_to_system(
            !(self.tvos && in_play(&screen, &self.model) && platform::physical_pads() > 0),
        );
        BACK_LEAVES_APP.with(|cell| cell.set(self.tvos && self.model.back_leaves_app()));
        SESSION_ON_SCREEN.with(|cell| cell.set(screen.is_session()));
        // What this frame draws in (delta 12): iOS follows the system's appearance on browse
        // surfaces; tvOS is dark only; session surfaces are dark everywhere.
        let system = if self.tvos {
            photon::design::Appearance::Dark
        } else {
            photon::theme::system_appearance(window)
        };
        // TV is dark only (design language §3.1); elsewhere Account > Appearance decides.
        let choice = if self.tvos {
            photon::design::ThemeChoice::Dark
        } else {
            self.model.theme_choice()
        };
        photon::theme::set_preference(cx, choice);
        photon::theme::sync(cx, system, screen.is_session());
        view::apply_scroll(&mut self.model, &screen, &self.focus);
        view::reveal_hud(&self.focus, window);
        // What a controller asked of the UI: after this frame, where focus can move.
        self.drawn_map = self.model.focus_map(&screen);
        if self.model.has_ui_commands() {
            cx.defer_in(window, |view, window, cx| {
                view::apply_ui_commands(view, window, cx)
            });
        }
        let mut ring = view::ring(&self.model, &screen, window, cx);
        if view::menu_follows_focus(&mut self.model, &ring) {
            cx.notify();
        }
        // A TV has no pointer: the focused control always wears the ring, from the first frame,
        // not only after a key (`last_input_was_keyboard`) or a controller's move.
        if self.tvos {
            ring.visible = true;
        }
        let art = view::library_art(
            &mut self.model,
            &screen,
            f32::from(window.viewport_size().width),
            window.scale_factor(),
            &self.focus,
            ring.focused.as_deref(),
        );
        view::report_art_paints(self, window, cx);
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: chrome(
                self.tvos,
                self.safe_area,
                self.model.form(),
                self.model.posture(),
            ),
            form: self.model.form(),
            ring,
            art,
            keyboard: self.model.keyboard_view(),
        };
        let key = screen_key(&screen);
        let changed = self.last_screen.replace(key) != Some(key);
        // The model's focus requests: on tvOS all of them that the screen has (Change server asks
        // for the address field, which the saved servers screen does not draw: focus would go to
        // a control that is not there, and the remote's arrows nowhere); on iOS only those that do
        // not raise the software keyboard unasked (`view::touch_takes_focus`).
        let requested = self
            .model
            .take_focus()
            .filter(|target| {
                if self.tvos {
                    on_screen(target, &screen)
                } else {
                    view::touch_takes_focus(target, window)
                }
            })
            .map(|target| view::focus_handle(&self.focus, target, cx));
        // A remote has no pointer: on a new screen, or with nothing focused, give it a focused
        // control.
        let handle = requested.or_else(|| {
            (self.tvos && (changed || window.focused(cx).is_none()))
                .then(|| screens::initial_focus(&screen, &ui, cx))
                .flatten()
        });
        if let Some(handle) = handle {
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }
        // With its focused text field named to gpui-ios: the native text input follows it.
        let form_ends = self.model.form_ends();
        let (drawn, text_field_focused) = self.forms.render(&screen, &ui, form_ends, window, cx);
        TEXT_FIELD_FOCUSED.with(|focused| focused.set(text_field_focused));
        drawn
    }
}

/// Whether the control a focus request names is on `screen` (a dialog's is always taken).
fn on_screen(target: &photon::model::FocusTarget, screen: &Screen) -> bool {
    use photon::elements::{ADD_SERVER_ADDRESS, SIGN_IN_EMAIL, SIGN_IN_PASSWORD};
    use photon::model::FocusTarget;
    let id = match target {
        FocusTarget::Dialog => return true,
        FocusTarget::Address => ADD_SERVER_ADDRESS,
        FocusTarget::Email => SIGN_IN_EMAIL,
        FocusTarget::Password => SIGN_IN_PASSWORD,
        FocusTarget::Element(id) => id.as_str(),
    };
    photon::elements::elements(screen)
        .iter()
        .any(|element| element.id == id)
}

/// Dispatch `key` into the window as a key press, the same `KeyDown` gpui-ios builds for a remote
/// press, and report whether anything handled it.
fn dispatch_key(key: &str, window: &mut Window, cx: &mut gpui::App) {
    match Keystroke::parse(key) {
        Ok(keystroke) => {
            let handled = window.dispatch_keystroke(keystroke, cx);
            let focused = window.focused(cx).is_some();
            // Which key is said only for one that moves or presses, never one that types or edits.
            let name = photon::platform::keys::loggable(key);
            photon::log_line!("photon-mobile: key {name} handled={handled} focused={focused}");
        }
        Err(_) => photon::log_line!("photon-mobile: a key that does not parse"),
    }
}

// --- the C ABI (xcode/Support/PhotonMobile.h) ----------------------------------------------------
//
// Every `extern "C"` body runs in `photon::entry::guarded`: a panic is logged and the entry point
// returns its fallback (null, 0, nothing) instead of unwinding across the boundary, which aborts.

fn c_str(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the host passes a NUL-terminated C string that lives for this call.
    unsafe { CStr::from_ptr(text) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn edges(top: f32, left: f32, bottom: f32, right: f32) -> Edges<Pixels> {
    Edges {
        top: px(top),
        right: px(right),
        bottom: px(bottom),
        left: px(left),
    }
}

/// Create GPUI's view inside `parent` (a `UIView`) with the app model. `seed` is null, or (debug
/// builds) the name of a fixture seed. Returns the foreign context for the other calls, or null.
/// Frames may be drawn from here on, whatever an earlier scene left behind (`Scene::created`: a
/// scene discarded in the background is never told it is entering the foreground). Main thread
/// only.
///
/// # Safety
/// `parent` must be a live `UIView`; the strings null or NUL-terminated; `host`'s and `system`'s
/// callbacks valid for as long as the process runs.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn photon_mobile_create(
    parent: *mut c_void,
    width: f32,
    height: f32,
    scale: f32,
    tvos: bool,
    safe_top: f32,
    safe_left: f32,
    safe_bottom: f32,
    safe_right: f32,
    host: PhotonHost,
    system: PhotonSystem,
    device: PhotonDevice,
    seed: *const c_char,
) -> *mut c_void {
    guarded("photon_mobile_create", std::ptr::null_mut(), || {
        log_panics_by_place();
        platform::set_system(system);
        // Secure text fields: the kit says when one has keyboard focus, and the native text input
        // then keeps no text (the kit's `input/secure.rs` has the rule).
        gpui_ios::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
        let start = Start {
            tvos,
            safe_area: edges(safe_top, safe_left, safe_bottom, safe_right),
            host,
            device: device_facts(&device, tvos),
            form: device_form(&device, tvos),
            seed: c_str(seed),
        };
        // A new scene draws, whatever an earlier one in this process left behind: it may have been
        // discarded in the background, which no `photon_mobile_entering_foreground` follows.
        let context = SCENE.with(|scene| {
            scene.created(|| {
                // SAFETY: forwarded from this function's own contract.
                unsafe {
                    ios_ffi::gpui_ios_foreign_create_with(
                        parent.cast(),
                        width,
                        height,
                        scale,
                        "photon",
                        move |window, cx| cx.new(|cx| MobileView::new(start, window, cx)),
                    )
                }
            })
        });
        context.cast()
    })
}

/// Draw a frame if one is due, after the model's display-link tick (while a session is on
/// screen). Call from the host's `CADisplayLink`.
///
/// # Safety
/// `context` is null or from `photon_mobile_create`, not yet destroyed.
#[no_mangle]
pub unsafe extern "C" fn photon_mobile_request_frame(context: *mut c_void) {
    guarded("photon_mobile_request_frame", (), || {
        SCENE.with(|scene| {
            scene.request_frame(
                platform::run_display_link,
                // SAFETY: forwarded from this function's own contract.
                || unsafe { ios_ffi::gpui_ios_foreign_request_frame(context.cast()) },
            )
        })
    })
}

/// The host view's new size in points and its scale.
///
/// # Safety
/// As for `photon_mobile_request_frame`.
#[no_mangle]
pub unsafe extern "C" fn photon_mobile_resize(
    context: *mut c_void,
    width: f32,
    height: f32,
    scale: f32,
) {
    guarded("photon_mobile_resize", (), || {
        // SAFETY: forwarded from this function's own contract.
        unsafe { ios_ffi::gpui_ios_foreign_resize(context.cast(), width, height, scale) }
    })
}

/// The host view's safe area changed (rotation, overscan).
#[no_mangle]
pub extern "C" fn photon_mobile_set_safe_area(top: f32, left: f32, bottom: f32, right: f32) {
    guarded("photon_mobile_set_safe_area", (), || {
        queue(Command::SafeArea(edges(top, left, bottom, right)));
    })
}

/// The screen's fold, in GPUI points: `kind` 0 flat (or closed, or no fold); 1 folded across,
/// its band `start..end` from the top (the session lays out the stream above the fold and the
/// on-screen pad below it); 2 folded with the fold running top to bottom, its band `start..end`
/// from the leading edge (nothing interactive is laid on it). From UIKit's division reserved
/// region (iOS 27.1, an iPhone Duo half folded), `model::touch::Posture`.
#[no_mangle]
pub extern "C" fn photon_mobile_set_posture(kind: i32, start: f32, end: f32) {
    guarded("photon_mobile_set_posture", (), || {
        use photon::model::touch::Posture;
        let (start, end) = (f64::from(start), f64::from(end.max(start)));
        let posture = match kind {
            _ if !start.is_finite() || !end.is_finite() => Posture::Flat,
            1 => Posture::HalfFolded {
                fold_top: start,
                fold_bottom: end,
            },
            2 => Posture::FoldedUpright {
                fold_left: start,
                fold_right: end,
            },
            _ => Posture::Flat,
        };
        queue(Command::Posture(posture));
    })
}

/// Debug launch option `--controls auto|on|off`: the on-screen pad's setting, for a simulator
/// run (simulators report a controller, which hides the pad under Auto). Not kept. Debug builds
/// only: the host calls it under `#if DEBUG`.
///
/// # Safety
/// `choice` is a NUL-terminated string.
#[cfg(debug_assertions)]
#[no_mangle]
pub unsafe extern "C" fn photon_mobile_set_touch_controls(choice: *const std::ffi::c_char) {
    guarded("photon_mobile_set_touch_controls", (), || {
        if choice.is_null() {
            return;
        }
        // SAFETY: the caller's contract.
        let choice = unsafe { std::ffi::CStr::from_ptr(choice) };
        if let Some(choice) = choice
            .to_str()
            .ok()
            .and_then(photon::model::touch::PadChoice::parse)
        {
            queue(Command::TouchControls(choice));
        }
    })
}

/// The split setting ("Split screen: stream on top, controls below" on an upright phone), as the
/// HUD's Split toggle sets it: the host's `--split` launch option. Debug builds only: the host
/// calls it under `#if DEBUG` (the HUD's toggle reaches the model directly).
#[cfg(debug_assertions)]
#[no_mangle]
pub extern "C" fn photon_mobile_set_touch_split(on: bool) {
    guarded("photon_mobile_set_touch_split", (), || {
        queue(Command::TouchSplit(on));
    })
}

/// Dispatch `key` (gpui keystroke syntax: `down`, `up`, `space`, `enter`, `escape`) into the
/// window, as gpui-ios does for a Siri Remote press. The tvOS host sends `enter` for Select
/// (toolkit issue 121).
///
/// # Safety
/// `key` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn photon_mobile_send_key(key: *const c_char) {
    guarded("photon_mobile_send_key", (), || {
        if let Some(key) = c_str(key) {
            queue(Command::Key(key));
        }
    })
}

/// Whether a text field has focus, as of the last frame. iOS raises the software keyboard while one
/// does (toolkit issue 122), and a tap outside a field takes focus from it (`Chrome::tap_blurs`).
/// The keyboard's traits, secure entry included, are gpui-ios's to set (`text_fields`).
#[no_mangle]
pub extern "C" fn photon_mobile_text_field_focused() -> bool {
    guarded("photon_mobile_text_field_focused", false, || {
        TEXT_FIELD_FOCUSED.with(Cell::get)
    })
}

/// tvOS: the remote's Select (or a controller's A, which UIKit turns into Select) on the focused
/// control. On a text field it opens the on-screen keyboard (`model::keyboard`), which the arrows,
/// Select and Menu then drive; anywhere else it is `enter` (toolkit issue 121: gpui-ios would
/// click at the top-left corner instead).
#[no_mangle]
pub extern "C" fn photon_mobile_select() {
    guarded("photon_mobile_select", (), || queue(Command::Select))
}

/// tvOS, as of the last frame: the remote's Menu (Back) has nothing left to do in the app
/// (`AppModel::back_leaves_app`: the first screen, or Home with no history, nothing open over
/// either), so the host lets the system have the press, which leaves the app for the Home
/// screen. Always false on iOS and in a session.
#[no_mangle]
pub extern "C" fn photon_mobile_back_leaves_app() -> bool {
    guarded("photon_mobile_back_leaves_app", false, || {
        BACK_LEAVES_APP.with(Cell::get)
    })
}

/// As of the last frame: a session is on screen. iOS: the host defers the system's edge gestures
/// (so a swipe on the pad near an edge reaches the game first), lets the home indicator fade and
/// hides the status bar (`preferredScreenEdgesDeferringSystemGestures`,
/// `prefersHomeIndicatorAutoHidden`, `prefersStatusBarHidden`), until the session leaves.
#[no_mangle]
pub extern "C" fn photon_mobile_session_on_screen() -> bool {
    guarded("photon_mobile_session_on_screen", false, || {
        SESSION_ON_SCREEN.with(Cell::get)
    })
}

/// tvOS, as of the last frame: whether controller events should pass through UIKit
/// (`GCEventViewController.controllerUserInteractionEnabled`): yes, so a controller navigates as
/// the remote does, except while a game is played with a controller connected (the picture up,
/// no loader, failure card or summoned HUD), where the game alone gets them (the backend's
/// `set_controllers_to_system`). While it is off the host reads the remote's Menu and
/// Play/Pause itself, through GameController.
#[no_mangle]
pub extern "C" fn photon_mobile_controllers_to_system() -> bool {
    guarded("photon_mobile_controllers_to_system", true, || {
        platform::controllers_to_system()
    })
}

/// A game controller connected or disconnected (`GCControllerDidConnectNotification`,
/// `GCControllerDidDisconnectNotification`). The view counts them again and draws, so
/// [`photon_mobile_controllers_to_system`] (tvOS) and the on-screen pad's Auto setting (iOS,
/// `platform::controllers_changed`) follow without waiting for something else to redraw.
#[no_mangle]
pub extern "C" fn photon_mobile_controllers_changed() {
    guarded("photon_mobile_controllers_changed", (), || {
        platform::controllers_changed();
        queue(Command::Controllers);
    })
}

/// Whether this build plays core's fake engine (`build.sh --fake-engine`, debug only): it presents
/// nothing, so the host's video layer carries a test card instead (`VideoView`), as macOS's does
/// (`video_host.rs`, `test_card`), for screenshots of a session to show a picture under the HUD.
#[no_mangle]
pub extern "C" fn photon_mobile_fake_engine() -> bool {
    guarded("photon_mobile_fake_engine", false, || {
        cfg!(feature = "fake-engine")
    })
}

/// The display's refresh rate in Hz, as the app can present at it: `UIScreen.maximumFramesPerSecond`
/// (120 on a ProMotion iPhone, now that the app opts out of the 60 Hz cap; it can drop, as in Low
/// Power Mode).
/// Core sends it with its telemetry (`display_refresh_hz`), so a stream's presentation rate is
/// judged against what this screen can show. Call once the view exists and on every change.
#[no_mangle]
pub extern "C" fn photon_mobile_set_refresh_rate(hz: f64) {
    guarded("photon_mobile_set_refresh_rate", (), || {
        if hz.is_finite() && hz > 0.0 {
            queue(Command::Refresh(hz));
        }
    })
}

/// The accessibility settings, read by the host from `UIAccessibility` (Reduce Motion, Darker
/// System Colors as Increase Contrast, Reduce Transparency) and, on iOS, the body text style's
/// size against its default (`text_scale`, 1.0 at the default size; 1.0 on tvOS). Call before
/// [`photon_mobile_create`] and again on every change notification; a change is applied on the
/// next pump.
#[no_mangle]
pub extern "C" fn photon_mobile_set_accessibility(
    reduce_motion: bool,
    increase_contrast: bool,
    reduce_transparency: bool,
    text_scale: f32,
) {
    guarded("photon_mobile_set_accessibility", (), || {
        let changed = platform::set_accessibility(platform::Accessibility {
            reduce_motion,
            contrast: photon::design::Contrast {
                increase: increase_contrast,
                reduce_transparency,
            },
            text_scale,
        });
        if changed && VIEW.with(|slot| slot.borrow().is_some()) {
            queue(Command::Accessibility);
        }
    })
}

/// Debug builds: delete every `.dev` Keychain item of this app (`photon::storage::
/// forget_dev_keychain`), printing what was deleted. For cleaning a simulator up.
#[no_mangle]
pub extern "C" fn photon_mobile_forget_dev_keychain() {
    guarded("photon_mobile_forget_dev_keychain", (), || {
        #[cfg(debug_assertions)]
        {
            let report = photon::storage::forget_dev_keychain();
            if report.is_empty() {
                photon::log_line!("photon-mobile: no .dev Keychain items");
            }
            for entry in report {
                match entry {
                    Ok(item) => match item.outcome {
                        Ok(()) => {
                            photon::log_line!(
                                "photon-mobile: deleted {} / {}",
                                item.service,
                                item.account
                            )
                        }
                        Err(error) => {
                            photon::log_line!(
                                "photon-mobile: kept {} / {}: {error}",
                                item.service,
                                item.account
                            )
                        }
                    },
                    Err((service, error)) => {
                        photon::log_line!("photon-mobile: {service} could not be listed: {error}")
                    }
                }
            }
        }
    })
}

/// The scene entered the background. What that means for a session and for storage changes
/// still queued is the app model's (`AppModel::entered_background`: a session playing is left
/// running on the host, this device detached from it, for a return within the grace; anything
/// else that could be on the host, a launch still in flight included, is stopped by core's rule,
/// the worker ending and releasing it, re-sending a release that fails, and the wait ends when
/// the host holds nothing, or at the budget of `Lifecycle::MOBILE`, saying which; a queued
/// sign-out or removal is waited for too);
/// the host only reports it, inside a background task it has begun, and `done` ends that task.
///
/// Returns at once. The model is reached from a foreground task queued here, never from inside
/// this call: a scene callback can arrive while the view is being updated, and updating it again
/// would panic. What the model left running is waited for off the main thread, the idle timer and
/// the audio session are given back after it, and `done` is called then, or straight away if
/// there is nothing to reach. Main thread only.
#[no_mangle]
pub extern "C" fn photon_mobile_entered_background(done: PhotonDone) {
    // A panic anywhere below drops `finish` as it unwinds, so `done` still runs once.
    guarded("photon_mobile_entered_background", (), || {
        // No frame follows: the native text input keeps nothing meanwhile.
        ios_ffi::gpui_ios_suspend_text_input();
        let finish = Finish(done);
        let Some((view, app)) = VIEW.with(|slot| slot.borrow().clone()) else {
            // No view to tell: still no frame in the background.
            SCENE.with(|scene| scene.entered_background::<AsyncApp>(|_| {}, |_| {}));
            return;
        };
        SCENE.with(|scene| {
            scene.entered_background(
                |task| {
                    app.spawn(async move |cx| task(cx)).detach();
                },
                move |cx| entered_background(view, cx, finish),
            )
        });
    })
}

/// [`photon_mobile_entered_background`]'s foreground task: the model, then the wait off the main
/// thread, then the idle timer and the audio session back on it ([`after_background_wait`]).
/// The task runs from the main queue, not inside a C call; it is guarded as well, since a panic
/// there would unwind into GPUI's dispatcher, an `extern "C"` trampoline.
fn entered_background(view: WeakEntity<MobileView>, cx: &mut AsyncApp, finish: Finish) {
    guarded("photon_mobile_entered_background (task)", (), move || {
        let backgrounding = view.update(cx, |view, cx| {
            // Controllers stop flowing first, as when a Mac's window stops being key.
            view.model.window_key_changed(false);
            let backgrounding = view.model.entered_background();
            cx.notify();
            backgrounding
        });
        let Ok(backgrounding) = backgrounding else {
            photon::log_line!(
                "photon-mobile: the view is gone; nothing to do on entering the background"
            );
            return;
        };
        // The wait blocks, so it runs off the main thread; what follows it runs back on the
        // main thread. If either task is dropped unrun, `finish` goes with it: `done` runs.
        let waited = cx
            .background_executor()
            .spawn(async move { backgrounding.wait() });
        cx.spawn(async move |cx| {
            let _ = waited.await;
            after_background_wait(view, cx);
            drop(finish);
        })
        .detach();
    });
}

/// The background's wait is over, the session's media torn down: the idle timer, and with it the
/// audio session (`AudioSession.streamPlaying`), is given back only now, since deactivating the
/// session under a sink still shutting down fails or cuts it off. No frame is drawn in the
/// background, so the render that follows the stream's end (`awake.follow`) would not run until
/// the app came back. A scene already back in the foreground keeps it: its frames follow the
/// stream again.
fn after_background_wait(view: WeakEntity<MobileView>, cx: &mut AsyncApp) {
    guarded(
        "photon_mobile_entered_background (after the wait)",
        (),
        || {
            if !SCENE.with(Scene::may_draw) {
                let _ = view.update(cx, |view, _| view.awake.release());
            }
        },
    );
}

/// The scene is entering the foreground: frames are drawn again (`photon::frames`), and
/// background work queued by [`photon_mobile_entered_background`] that has not run yet is stale
/// and skipped (`Scene::entered_background`), so a quick return is never followed by the late
/// task stopping controllers and giving the wake lock back in the foreground. Controllers flow
/// again when the scene becomes active ([`photon_mobile_set_active`]), which follows this. A
/// scene connecting in the same process needs no such call: `photon_mobile_create` opens the
/// gate. Main thread only.
#[no_mangle]
pub extern "C" fn photon_mobile_entering_foreground() {
    guarded("photon_mobile_entering_foreground", (), || {
        SCENE.with(Scene::entering_foreground);
    })
}

/// The scene became active (`sceneDidBecomeActive`, `true`) or is resigning active
/// (`sceneWillResignActive`: Control Center, the notification shade, the app switcher, and the
/// way into the background). Game input flows only while active; resigning releases every held
/// key, button and pad on the host (`AppModel::window_key_changed`, core's `FocusLost`). Applied
/// on the next pump, in order with the other host requests; callable before the view exists
/// (the requests wait for its pump). Main thread only.
#[no_mangle]
pub extern "C" fn photon_mobile_set_active(active: bool) {
    guarded("photon_mobile_set_active", (), || {
        if !active {
            // A scroll under a finger when the app resigns (the way into the background too)
            // need not end with `touchesCancelled`: drop its unapplied moves now, or the first
            // frame after the return would jump by them.
            ios_ffi::gpui_ios_discard_touch_scroll();
            // Nor need a held Shift or Command be let go here.
            ios_ffi::gpui_ios_forget_modifiers();
        }
        queue(Command::Foreground(active));
    })
}

/// The system's media services were reset (`AVAudioSession.mediaServicesWereResetNotification`),
/// called after the host has set its audio session up again: a live stream's audio sink was made
/// on the dead session, so its output is rebuilt (`AppModel::audio_services_reset`). Applied on
/// the next pump, in order with the other host requests; callable before the view exists. Main
/// thread only.
#[no_mangle]
pub extern "C" fn photon_mobile_audio_services_reset() {
    guarded("photon_mobile_audio_services_reset", (), || {
        queue(Command::AudioServicesReset);
    })
}

/// The app is terminating (or its scene is being discarded): end the session and drain the
/// storage queue before the process goes (`QuitHandle::quit`, within `QuitBudget::MOBILE`: the
/// session for at most 2 s, then storage for at most 1 s, inside the ~5 s the system allows).
/// Once; later calls do nothing. Call before `photon_mobile_destroy`, while the host's video
/// callbacks still work. Main thread only.
#[no_mangle]
pub extern "C" fn photon_mobile_terminate() {
    guarded("photon_mobile_terminate", (), || {
        if let Some(quit) = QUIT.with(|slot| slot.borrow_mut().take()) {
            quit.quit();
        }
    })
}

/// Tear GPUI's view down.
///
/// # Safety
/// As for `photon_mobile_request_frame`; `context` is not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn photon_mobile_destroy(context: *mut c_void) {
    guarded("photon_mobile_destroy", (), || {
        platform::stop_display_link();
        VIEW.with(|slot| slot.borrow_mut().take());
        // Nothing of this view's outlives it: a scene connecting later in the same process starts
        // from no queued request, no pump to wake, and no frame's answers (a stale `true` from
        // `photon_mobile_session_on_screen` would hide the new scene's home indicator, a stale
        // `photon_mobile_back_leaves_app` would hand Menu to the system). The quit handle holds
        // this model's runtime: `photon_mobile_terminate` has run by now, or never will for it.
        COMMANDS.with(|commands| commands.borrow_mut().clear());
        PUMP_WAKER.with(|slot| slot.borrow_mut().take());
        TEXT_FIELD_FOCUSED.with(|focused| focused.set(false));
        BACK_LEAVES_APP.with(|cell| cell.set(false));
        SESSION_ON_SCREEN.with(|cell| cell.set(false));
        QUIT.with(|slot| slot.borrow_mut().take());
        // SAFETY: forwarded from this function's own contract.
        unsafe { ios_ffi::gpui_ios_foreign_destroy(context.cast()) }
    })
}
