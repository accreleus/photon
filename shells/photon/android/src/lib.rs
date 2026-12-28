//! Photon on Android (ADR-0008): the same app model (`photon::model`) and screens
//! (`photon::screens`) every other platform draws, in a GPUI window on a `NativeActivity`.
//!
//! The Java host is the toolkit's `GpuiActivity` (`third_party/gpui_android/android`), packaged by
//! `gradle/`. android-activity's glue loads this library and calls [`android_main`] on a thread of
//! its own, which is GPUI's main thread: `gpui-android` runs the event loop there, draws through
//! `gpui_wgpu` (Vulkan, or GLES without it) into the activity's surface, and turns touches, keys
//! and the input method's edits into GPUI events.
//!
//! What Android supplies to the model is the platform layer's Android backend
//! (`photon::platform::android`), whose documentation lists what is not there yet. This file is
//! the window host around it:
//!
//! - the app's private directories and the Android Keystore ([`keystore`]), handed to the backend
//!   before anything opens storage;
//! - the bundled faces, compiled in ([`FACES`]): a package's files are not on a file system;
//! - device facts: Android's version and the display;
//! - the safe area: what the system's bars, the display's cutout, the home gesture and the software
//!   keyboard cover of a window that is drawn from edge to edge (`gpui_android::insets`);
//! - the system's bars: dark icons over a light screen, and hidden in a session
//!   (`platform::system_bars`);
//! - the accessibility settings: the font scale, "Remove animations" and "High contrast text", at
//!   start-up and as they change ([`settings_changed`]);
//! - the software keyboard: raised for the focused text field, of the kind it asks for, and
//!   dismissed when none has focus;
//! - the video views behind the window (`video.rs`), and a debug-only probe of them
//!   (`video_probe.rs`);
//! - `photon://` links, the one that starts the app and any that comes later ([`links`]);
//! - the system's Back: Escape to the screens; one step back in the app from a text field
//!   (`photon::view::install_system_back`) and where no control used it ([`step_on_back`]); and
//!   where nothing in the app is left to go back to, out of the app, which keeps running
//!   ([`activity::leave`]);
//! - the display kept on while a stream plays (`FLAG_KEEP_SCREEN_ON`);
//! - game input: controllers, a hardware keyboard and a mouse, offered to the backend before GPUI
//!   sees them ([`raw_input`]), and the pointer capture it asks for;
//! - Back in a session, which opens its menu ([`step_on_back`]), as a keyboard's Escape does while
//!   the game does not have the keyboard; and a mouse's click on the picture, which gives the game
//!   its input again ([`engage_on_click`]);
//! - the activity's life: what it means is `platform::Foreground`'s, and [`app_changed`] hands it
//!   over and carries out what comes of it.
//!
//! Debug builds with the `seed` feature read the launch intent's `photon.seed` extra
//! (`am start … --es photon.seed library`): the model is then built over fixture capabilities and
//! driven to the named state, as iOS's `--seed` does. Nothing is stored and nothing leaves the
//! process in that mode.

#![cfg(target_os = "android")]

// The fixture capabilities (any password signs in, a made-up review, an in-memory vault) must not
// reach a release build, not even unreachable.
#[cfg(all(feature = "seed", not(debug_assertions)))]
compile_error!("the `seed` feature (fixture capabilities) is for debug builds only");

#[cfg(all(feature = "gstreamer", feature = "fake-engine"))]
compile_error!("`fake-engine` plays every session, so `gstreamer` does nothing beside it");

/// iOS's and tvOS's seeds: they name nothing of a platform, so both hosts run the one file.
#[cfg(feature = "seed")]
#[path = "../../apple-mobile/src/seed.rs"]
mod seed;

mod activity;
mod back;
#[cfg(feature = "gstreamer")]
mod decoders;
mod keystore;
mod links;
mod sound;
mod taps;
mod video;

/// The video surface with nothing else around it, on request only.
#[cfg(all(feature = "fake-engine", debug_assertions))]
mod video_probe;

use std::borrow::Cow;
use std::cell::RefCell;
use std::ffi::CStr;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use android_activity::{AndroidApp, WindowManagerFlags};
use gpui::{
    prelude::*, px, App, Application, AsyncApp, Context, Edges, InputPreference, Pixels,
    Subscription, Task, WeakEntity, Window, WindowBackgroundAppearance, WindowOptions,
};
use gpui_android::android::jni as host;
use gpui_android::lifecycle::AppChange;
use gpui_android::raw_input::{self as raw, MouseStep, RawInput};
use gpui_android::KeyboardType;
use photon::awake::KeepAwake;
use photon::device::DeviceFacts;
use photon::elements::Keyboard;
use photon::launch_link::LaunchRequest;
use photon::model::platform::{CoreReviewer, PlayerRuntimes, SystemClock};
use photon::model::spatial::FocusMap;
use photon::model::{AppModel, GameInput as _, Lifecycle, Platform};
use photon::platform::android as platform;
use photon::screens::{self, Chrome, Focus, Screen, Ui};
use photon::theme::len;
use photon::view::{self, EscapePress, GpuiHost, ModelView};
use quasar_client_core::capability::{DisplayInfo, OsInfo};

/// The bundled faces (`design::tokens::FONT_FILES`), which `theme::load_fonts` reads from files
/// elsewhere.
const FACES: [&[u8]; 6] = [
    include_bytes!("../../resources/fonts/Sora-Regular.ttf"),
    include_bytes!("../../resources/fonts/Sora-SemiBold.ttf"),
    include_bytes!("../../resources/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../../resources/fonts/GeistMono-Medium.ttf"),
    include_bytes!("../../resources/fonts/GeistMono-SemiBold.ttf"),
    include_bytes!("../../resources/fonts/Michroma-Regular.ttf"),
];
const _: () = assert!(FACES.len() == photon::design::tokens::FONT_FILES.len());

/// The launch intent's string extra that names a seed (debug builds with the `seed` feature). It and
/// the extras below are debug test hooks, read through [`activity::test_hook`]; debug builds are not
/// for distribution.
#[cfg(debug_assertions)]
const SEED_EXTRA: &str = "photon.seed";

/// Whether this launch asked for the fake engine without a seed: the string extra
/// `photon.fake_engine` = `1`, which only `photon-build.sh android --fake-quasar` sends. A test
/// hook for a run against `fake-quasar`, never for a real server: decoders are claimed only to a
/// server on this machine (`platform::Claims`). Only a debug build with the `fake-engine` feature reads it.
#[cfg(all(feature = "fake-engine", debug_assertions))]
fn fake_engine_opted_in() -> bool {
    let asked = activity::test_hook("photon.fake_engine").as_deref() == Some("1");
    if asked {
        photon::log_line!(
            "photon-android: WARNING: fake engine opted in: decoder claims are synthetic"
        );
    }
    asked
}

#[cfg(not(all(feature = "fake-engine", debug_assertions)))]
fn fake_engine_opted_in() -> bool {
    false
}

/// The launch intent's string extra that turns the input trace on (`= 1`, debug builds): what
/// `PHOTON_INPUT_TRACE=1` does elsewhere (`photon::input_trace`), where an app has an environment.
#[cfg(debug_assertions)]
const INPUT_TRACE_EXTRA: &str = "photon.input_trace";

/// Turn the input trace on if this launch asked for it. Before GPUI runs and before the app starts
/// a thread of its own: the variable is read once, at the first input.
fn trace_input_if_asked() {
    #[cfg(debug_assertions)]
    if activity::test_hook(INPUT_TRACE_EXTRA).as_deref() == Some("1") {
        std::env::set_var("PHOTON_INPUT_TRACE", "1");
    }
}

/// The activity's native entry point, called by android-activity on the thread that becomes GPUI's
/// main thread. Returns only when the activity is destroyed.
#[no_mangle]
fn android_main(app: AndroidApp) {
    host::install_panic_hook();
    links::follow_activity();
    host::observe_app(app_changed);
    host::observe_system_settings(settings_changed);
    // The activity reports them before it starts this thread.
    if let Some(settings) = host::system_settings() {
        platform::set_accessibility(accessibility(settings));
    }
    host::init_platform(&app);
    trace_input_if_asked();
    // After `init_platform`, which is what makes the activity reachable through JNI.
    name_directories(&app);
    platform::set_keystore(Arc::new(keystore::AndroidKeystore));
    platform::set_audio_focus(Arc::new(sound::AndroidFocus));
    let Some(shared) = host::shared_platform() else {
        photon::log_line!("photon-android: GPUI has no platform; nothing to run");
        return;
    };
    // Before a window opens. The kit says which field is a password (its `input/secure.rs` has the rule).
    gpui_android::set_secure_text_input_source(screens::kit::secure_text_input);
    Application::with_platform(shared.into_rc()).run(|cx: &mut App| {
        load_faces(cx);
        photon::theme::install(cx);
        screens::bind_keys(cx);
        #[cfg(all(feature = "fake-engine", debug_assertions))]
        if let Some(mode) = video_probe::asked() {
            let opened = cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| video_probe::ProbeView::new(mode, cx))
            });
            if let Err(error) = opened {
                photon::log_line!("photon-android: no window: {error:#}");
            }
            cx.activate(true);
            return;
        }
        let opened = cx.open_window(WindowOptions::default(), |window, cx| {
            cx.new(|cx| AndroidView::new(window, cx))
        });
        match opened {
            Ok(_) => cx.activate(true),
            Err(error) => photon::log_line!("photon-android: no window: {error:#}"),
        }
    });
    // The activity is gone, but Android keeps the process, and gpui-android's handles to this
    // activity are set once per process: a later launch needs a fresh one. The session and the
    // storage queue were waited for on the way out (`QuitHandle::quit`), and nothing is left for the
    // C library's exit handlers to do.
    host::end_process();
}

/// Name the app's private directories to the backend. The cache directory is the files
/// directory's sibling (`Context.getCacheDir()`), which the glue does not hand over.
fn name_directories(app: &AndroidApp) {
    match app.internal_data_path() {
        Some(files) => {
            let cache = files.parent().unwrap_or(Path::new("/")).join("cache");
            let no_backup = activity::no_backup_directory();
            platform::set_directories(&files, &cache, no_backup.as_deref());
            #[cfg(feature = "gstreamer")]
            quasar_client_core::media_gstreamer::android::prepare(
                quasar_client_core::media_gstreamer::android::Setup {
                    files,
                    cache,
                    decoders: decoders::listed,
                    // An emulator may have no other. A release build never counts them.
                    software_allowed: cfg!(debug_assertions) && is_emulator(),
                },
            );
        }
        None => photon::log_line!("photon-android: the activity named no files directory"),
    }
}

fn load_faces(cx: &App) {
    let faces = FACES.iter().map(|face| Cow::Borrowed(*face)).collect();
    if let Err(error) = cx.text_system().add_fonts(faces) {
        photon::log_line!("photon-android: bundled fonts not added: {error}");
    }
}

// --- the device ----------------------------------------------------------------------------------

/// Android's version ("15"), from the system property the SDK's `Build.VERSION.RELEASE` is.
fn os_version() -> String {
    system_property(c"ro.build.version.release")
}

/// A system property; empty when it is not set.
fn system_property(name: &CStr) -> String {
    let mut value = [0u8; libc::PROP_VALUE_MAX as usize];
    // SAFETY: a NUL-terminated name, and a buffer of the size the call is documented to need; it
    // always leaves a NUL-terminated string there.
    let length = unsafe { libc::__system_property_get(name.as_ptr(), value.as_mut_ptr().cast()) };
    usize::try_from(length)
        .ok()
        .and_then(|length| value.get(..length))
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .unwrap_or_default()
}

/// Whether this is Google's emulator, by the name of its hardware (`Build.HARDWARE`).
#[cfg(feature = "gstreamer")]
fn is_emulator() -> bool {
    matches!(
        system_property(c"ro.hardware").as_str(),
        "ranchu" | "goldfish"
    )
}

/// What this device is, for the capability report and the screens' words. The window is the whole
/// display: the activity is not resizable (`gradle/`'s manifest). Read once, as the window opens.
fn device(window: &Window) -> platform::DeviceInfo {
    let scale = window.scale_factor();
    let size = window.viewport_size();
    let (width, height) = (f32::from(size.width), f32::from(size.height));
    let physical = |points: f32| (points * scale).round().max(0.0) as u32;
    let facts = DeviceFacts {
        client_name: "photon-gpui-android".to_owned(),
        os: OsInfo {
            name: "Android".to_owned(),
            version: os_version(),
            arch: if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                std::env::consts::ARCH
            }
            .to_owned(),
        },
        display: (width > 0.0 && height > 0.0).then(|| DisplayInfo {
            width: physical(width),
            height: physical(height),
            device_pixel_ratio: f64::from(scale),
            refresh_hz: None,
            hdr: None,
            vrr: None,
        }),
    };
    platform::DeviceInfo::new(facts, platform::form_for(width, height))
}

/// What the system's bars, the display's cutout and the software keyboard cover, in GPUI points.
fn safe_area() -> Edges<Pixels> {
    let Some(window) = host::platform().and_then(|platform| platform.primary_window()) else {
        return Edges::default();
    };
    let insets = window.safe_area_insets_logical();
    Edges {
        top: px(insets.top),
        right: px(insets.right),
        bottom: px(insets.bottom),
        left: px(insets.left),
    }
}

/// The software keyboard a text field asks for.
fn keyboard_type(keyboard: Keyboard) -> KeyboardType {
    match keyboard {
        Keyboard::Url => KeyboardType::URL,
        Keyboard::Email => KeyboardType::EmailAddress,
        Keyboard::Secure => KeyboardType::Password,
        Keyboard::Text => KeyboardType::Default,
    }
}

/// Let the video surface behind the window show where this frame paints nothing
/// (`platform::android::Video`), or not. Only what a frame starts from changes, with this frame:
/// the window's format has alpha either way, so no surface is made again.
fn show_behind(window: &Window, show: bool) {
    window.set_background_appearance(if show {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    });
}

// --- the person's settings -------------------------------------------------------------------------

fn accessibility(settings: host::SystemSettings) -> platform::Accessibility {
    platform::Accessibility::read(
        settings.font_scale,
        settings.animator_scale,
        settings.high_contrast_text,
    )
}

/// The person changed one of the settings the screens follow: they are drawn again by it. Called by
/// the event loop, outside any update of the view.
fn settings_changed(settings: host::SystemSettings) {
    if !platform::set_accessibility(accessibility(settings)) {
        return;
    }
    let Some((_, app)) = VIEW.with(|slot| slot.borrow().clone()) else {
        // The view reads them as it is made.
        return;
    };
    app.update(|cx| {
        cx.set_reduce_motion(platform::reduce_motion());
        cx.set_global(photon::theme::HighContrast(platform::high_contrast()));
        cx.refresh_windows();
    });
}

// --- the activity's life -------------------------------------------------------------------------

thread_local! {
    /// The app's view, once there is one.
    static VIEW: RefCell<Option<(WeakEntity<AndroidView>, AsyncApp)>> = const { RefCell::new(None) };
}

/// Android showed, hid, activated or deactivated the app: hand it to the rules. Called by the event
/// loop, outside any update of the view.
fn app_changed(change: AppChange) {
    let foreground = platform::foreground();
    // For the media engine, which tells a video surface that is missing from one nobody could see.
    match change {
        AppChange::Shown => platform::AndroidSurfaceTarget::set_window_on_screen(true),
        AppChange::Hidden => platform::AndroidSurfaceTarget::set_window_on_screen(false),
        _ => {}
    }
    match change {
        AppChange::Shown => foreground.shown(),
        AppChange::Activated => with_view(|view| foreground.activated(view)),
        AppChange::Deactivated => with_view(|view| foreground.deactivated(view)),
        AppChange::Hidden => match VIEW.with(|slot| slot.borrow().clone()) {
            Some((view, app)) => foreground.hidden(
                |task| app.spawn(async move |cx| task(cx)).detach(),
                move |cx| left_the_screen(view, cx),
            ),
            None => foreground.hidden::<AsyncApp>(|_| {}, |_| {}),
        },
        // As on iOS there is nothing to give back: decoded artwork has a budget of its own, and off
        // screen the renderer has no surface and the stream is gone.
        AppChange::LowMemory => photon::log_line!("photon-android: Android is short of memory"),
    }
}

/// `then` with the view, which is drawn again; with none if there is none yet.
fn with_view(then: impl FnOnce(Option<&mut AndroidView>)) {
    let Some((view, mut app)) = VIEW.with(|slot| slot.borrow().clone()) else {
        return then(None);
    };
    let updated = view.update(&mut app, |view, cx| {
        then(Some(view));
        cx.notify();
    });
    if updated.is_err() {
        photon::log_line!("photon-android: the view is gone; the activity's change reached nobody");
    }
}

/// The app is off screen: what the model does about it, then the wait for that, which blocks, off
/// this thread, and back here what the end of the stream gives back.
fn left_the_screen(view: WeakEntity<AndroidView>, cx: &mut AsyncApp) {
    let Ok(leaving) = view.update(cx, |view, _| platform::foreground().leave(view)) else {
        return;
    };
    let waited = cx
        .background_executor()
        .spawn(async move { leaving.wait() });
    cx.spawn(async move |cx| {
        waited.await;
        let _ = view.update(cx, |view, _| platform::foreground().left(view));
    })
    .detach();
}

impl platform::App for AndroidView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }

    fn release_wake(&mut self) {
        self.awake.borrow_mut().release();
    }

    fn keyboard(&self) -> (Option<Instant>, Option<Instant>) {
        (self.keyboards.asked(), host::keyboard_gone())
    }

    fn ask_for_keyboard_again(&mut self) {
        self.keyboards.ask_again();
    }
}

// --- game input ----------------------------------------------------------------------------------

/// One event gpui-android offers, to the backend in its own terms. Whether it was taken.
fn raw_input(input: &platform::Input, event: RawInput) -> bool {
    input.raw(match event {
        RawInput::Device(device) => platform::Raw::Device(platform::DeviceDescription {
            device: device.id,
            descriptor: device.descriptor,
            sources: device.sources,
            keyboard_type: device.keyboard_type,
            face_buttons: device.face_buttons,
            axes: device
                .axes
                .into_iter()
                .map(|(axis, min, max, flat)| platform::AxisRange {
                    axis,
                    min,
                    max,
                    flat,
                })
                .collect(),
        }),
        RawInput::DeviceGone(device) => platform::Raw::DeviceGone(device),
        RawInput::PadMotion { device, axes } => {
            return input.raw(platform::Raw::PadMotion {
                device,
                axes: &axes,
            })
        }
        RawInput::PadCancel(device) => platform::Raw::PadCancel(device),
        RawInput::Key {
            device,
            source,
            code,
            scan,
            pressed,
            repeat,
            meta,
        } => platform::Raw::Key {
            device,
            source,
            code,
            scan,
            pressed,
            repeat,
            meta,
        },
        RawInput::Mouse(MouseStep::MovedTo { .. }) => platform::Raw::PointerMoved,
        RawInput::Mouse(MouseStep::MovedBy { dx, dy }) => platform::Raw::PointerDelta { dx, dy },
        RawInput::Mouse(MouseStep::Button { button, pressed }) => {
            platform::Raw::PointerButton { button, pressed }
        }
        RawInput::Mouse(MouseStep::Scrolled { right, up }) => platform::Raw::Scroll { right, up },
        RawInput::PointerCapture(held) => platform::Raw::PointerCapture(held),
    })
}

/// The backend's game input, fed by the activity and redrawing the view.
fn game_input(cx: &mut Context<AndroidView>) -> Rc<platform::Input> {
    let input = Rc::new(platform::Input::default());
    // A redraw asked for by game input runs as a main-thread task of its own, never inside the
    // call that asked (as on iOS).
    let executor = cx.foreground_executor().clone();
    let app = cx.to_async();
    let view = cx.weak_entity();
    input.set_notify(Rc::new(move || {
        let (view, mut app) = (view.clone(), app.clone());
        executor
            .spawn(async move {
                let _ = view.update(&mut app, |_, cx| cx.notify());
            })
            .detach();
    }));
    input.set_pointer_capture(Rc::new(host::set_pointer_capture));
    let fed = Rc::downgrade(&input);
    raw::set_consumer(Some(Box::new(move |event| {
        fed.upgrade().is_some_and(|input| raw_input(&input, event))
    })));
    input
}

/// The one observer of an Escape that no control used: the system's Back or a keyboard's Escape, both
/// Escape to GPUI. In a session it closes the session's menu a step, or opens it, as a remote's Menu
/// does on tvOS, and does nothing while the game is switched ([`back::step`]); a keyboard's Escape gets
/// here then only while the game does not have the keyboard.
/// `keys::session_menu_keys` binds none of this on Android, which it takes for Linux.
/// Anywhere else it is one step back in the app, as `view::install_unclaimed_escape` does it, with
/// the same guards. That one is not installed beside this: GPUI calls every observer, and one press
/// would be two steps.
fn step_on_back(
    input: Rc<platform::Input>,
    window: &Window,
    cx: &mut Context<AndroidView>,
) -> Subscription {
    let target = window.window_handle();
    cx.observe_keystrokes(move |view, event, window, cx| {
        let unclaimed = event.action.is_none()
            && event.input_preference == InputPreference::KeyBindings
            && event.keystroke.key == "escape"
            && !event.keystroke.modifiers.modified();
        if !unclaimed || window.window_handle() != target {
            return;
        }
        if !back::step(&mut view.model, || input.summon_hud()) {
            return;
        }
        cx.notify();
        cx.stop_propagation();
    })
}

/// A press on the session's picture that nothing over it took. A mouse's gives the game its input
/// again, and closes the session's menu first if it is open, as on a desktop. The shared action does
/// nothing on a phone or a tablet, since a tap that gets here was left to the screens.
fn engage_on_click(cx: &mut Context<AndroidView>) -> photon::screens::Cb {
    let clicked = cx.listener(|view: &mut AndroidView, _: &(), _, cx| {
        if view.input.engage_for_click() {
            while view.model.hud_escape() {}
            cx.notify();
        }
    });
    Rc::new(move |window, cx| clicked(&(), window, cx))
}

// --- the view ------------------------------------------------------------------------------------

struct AndroidView {
    model: AppModel,
    /// The backend's game input, which the model has too.
    input: Rc<platform::Input>,
    focus: Focus,
    safe_area: Edges<Pixels>,
    /// The system's bars as last asked for.
    system_bars: Option<platform::SystemBars>,
    /// The software keyboard: raised for the focused text field, dismissed when none has focus.
    keyboards: taps::Keyboards,
    /// Kept out of a session.
    input_method: taps::InputMethod,
    /// The focus map of the screen last drawn (`ModelView::drawn_map`).
    drawn_map: Arc<FocusMap>,
    /// The display kept awake while a stream plays (`photon::awake`).
    awake: Rc<RefCell<KeepAwake<platform::WakeAssertion>>>,
    #[cfg(feature = "seed")]
    seed: Option<seed::Seed>,
    #[cfg(feature = "seed")]
    _seed_pump: Option<Task<()>>,
    _refresh: Task<()>,
    /// Follows each runtime publish as it happens (`photon::wake::Wake`).
    _woken: Task<()>,
    _appearance: Subscription,
    /// The system's Back where no control on screen used it: the session's menu, or one step back in
    /// the app.
    _unclaimed_escape: Subscription,
    _keys_without_focus: Subscription,
    /// The system's Back where it leaves the app, and in a text field.
    _back: Subscription,
    /// Opens each `photon://` link as it arrives.
    _links: Task<()>,
}

impl ModelView for AndroidView {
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

impl AndroidView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_reduce_motion(platform::reduce_motion());
        cx.set_global(photon::theme::HighContrast(platform::high_contrast()));
        let focus = Focus::new(cx);
        let back = leave_on_back(cx);
        let input = game_input(cx);
        // Back has to work with no control focused, as after a tap. This closes the palette too, so
        // the palette's own fallback is not installed beside it: one press would do both.
        let unclaimed_escape = step_on_back(Rc::clone(&input), window, cx);
        let keys_without_focus = view::install_keys_without_focus(window, cx);
        let appearance = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        VIEW.with(|slot| *slot.borrow_mut() = Some((cx.weak_entity(), cx.to_async())));

        // Which seed, before the device: a seeded run claims decoders.
        #[cfg(debug_assertions)]
        let asked = activity::test_hook(SEED_EXTRA);
        #[cfg(not(debug_assertions))]
        let asked = None::<String>;
        #[cfg(feature = "seed")]
        let seed = asked.as_deref().and_then(seed::Seed::named);
        #[cfg(feature = "seed")]
        let seeded = seed.is_some();
        #[cfg(not(feature = "seed"))]
        let seeded = false;
        #[cfg(not(feature = "seed"))]
        if let Some(name) = asked {
            photon::log_line!("photon-android: seed {name} ignored: this build has no seeds");
        }

        let synthetic = platform::Claims::new(fake_engine_opted_in());
        let device = device(window)
            .seeded(seeded)
            .synthetic_decoders(synthetic.clone());
        photon::platform::keys::show_chords(photon::model::Device::form(&device).shows_chords());
        let platform = Platform {
            host: Rc::new(GpuiHost::in_window(window, cx)),
            clock: Arc::new(SystemClock),
            runtimes: synthetic.following(Rc::new(PlayerRuntimes)),
            reviewer: Arc::new(CoreReviewer),
            video: Rc::new(platform::Video::new(cx, video::views())),
            input: Rc::clone(&input) as Rc<dyn photon::model::GameInput>,
            device: Rc::new(device),
            lifecycle: Lifecycle::MOBILE,
            dev_login: false,
            artwork: None,
            audio: platform::audio(),
            present: Default::default(),
        };

        // The link that started the app opens the saved server it names. A seed has no saved server
        // to open first, and takes it as one that came later.
        let (request, link) = links::startup(seeded);

        #[cfg(feature = "seed")]
        let mut model = match &seed {
            Some(seed) => {
                photon::log_line!("photon-android: seeding {}", seed.name);
                let Platform {
                    host,
                    video,
                    input,
                    device,
                    ..
                } = platform;
                AppModel::new(
                    seed.platform(host, video, input, device),
                    Ok(seed.storage()),
                )
            }
            None => kept_model(platform, request),
        };
        #[cfg(not(feature = "seed"))]
        let mut model = kept_model(platform, request);

        // The first focus may come later; from here on `app_changed` says so.
        model.window_key_changed(platform::foreground().is_active());

        // A seed advances on a timer of its own, as iOS's does.
        #[cfg(feature = "seed")]
        let seed_pump = seed.is_some().then(|| {
            cx.spawn_in(window, async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(30))
                    .await;
                platform::foreground().until_on_screen().await;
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

        let wake = photon::wake::Wake::default();
        model.set_wake(wake.clone());
        let woken = cx.spawn(async move |this, cx| loop {
            wake.raised().await;
            platform::foreground().until_on_screen().await;
            let alive = this.update(cx, |view: &mut AndroidView, cx| {
                if view.model.tick() {
                    cx.notify();
                }
            });
            if alive.is_err() {
                return;
            }
        });

        if let Some(app) = host::android_app() {
            platform::set_keep_screen_on(move |on| keep_screen_on(&app, on));
        }

        // The activity is being destroyed: end the session and drain the storage queue first. A
        // session left running for a return is let go of before that, and stays.
        let quit = model.quit_handle();
        let awake = Rc::new(RefCell::new(KeepAwake::new(platform::WakeAssertion)));
        let quit_awake = Rc::clone(&awake);
        cx.on_app_quit(move |_, _| {
            quit.quit_within(platform::foreground().before_quit());
            quit_awake.borrow_mut().release();
            async {}
        })
        .detach();

        AndroidView {
            model,
            input,
            focus,
            safe_area: safe_area(),
            system_bars: None,
            keyboards: taps::Keyboards::default(),
            input_method: taps::InputMethod::default(),
            drawn_map: Arc::default(),
            awake,
            #[cfg(feature = "seed")]
            seed,
            #[cfg(feature = "seed")]
            _seed_pump: seed_pump,
            _refresh: refresh(cx),
            _woken: woken,
            _appearance: appearance,
            _unclaimed_escape: unclaimed_escape,
            _keys_without_focus: keys_without_focus,
            _back: back,
            _links: open_links(link, cx),
        }
    }

    /// Have the system's bars look as this frame needs them. Asked of the activity only when it
    /// changes.
    fn follow_system_bars(&mut self, wanted: platform::SystemBars) {
        if self.system_bars.replace(wanted) != Some(wanted) {
            host::set_system_bars(wanted.dark_icons, wanted.hidden);
        }
    }
}

/// Set or clear `FLAG_KEEP_SCREEN_ON`.
fn keep_screen_on(app: &AndroidApp, on: bool) {
    window_flag(app, WindowManagerFlags::KEEP_SCREEN_ON, on);
}

/// Set or clear `FLAG_ALT_FOCUSABLE_IM`: a window that has the focus and is no input method's. Its
/// keys come straight to the app, and no on-screen keyboard shows for it.
fn keep_input_method_out(app: &AndroidApp, on: bool) {
    window_flag(app, WindowManagerFlags::ALT_FOCUSABLE_IM, on);
}

/// The native activity does it on Android's UI thread, which is the only one that may touch the
/// window.
fn window_flag(app: &AndroidApp, flag: WindowManagerFlags, on: bool) {
    let none = WindowManagerFlags::empty();
    let (set, clear) = if on { (flag, none) } else { (none, flag) };
    app.set_window_flags(set, clear);
}

/// The system's Back, which reaches GPUI as Escape, before anything on screen sees it: out of the
/// app where nothing in it is left to go back to, and one step back from a focused text field
/// (`view::install_system_back`). The keyboard takes the Back that hides it, so one that gets here
/// is never for the keyboard.
fn leave_on_back(cx: &mut Context<AndroidView>) -> Subscription {
    let pressed = || {
        let press = gpui_android::text_input::escape_press()?;
        Some(EscapePress {
            back: press.back,
            held: press.held,
        })
    };
    view::install_system_back(pressed, activity::leave, cx)
}

/// Open `first`, then every `photon://` link that arrives while the app runs.
fn open_links(first: Option<String>, cx: &mut Context<AndroidView>) -> Task<()> {
    let mut next = first;
    cx.spawn(async move |this, cx| loop {
        let Some(link) = next.take().or_else(links::take) else {
            links::arrived().await;
            continue;
        };
        // A link brings the app back: a session left running is rejoined first, and the model
        // answers the link knowing of it.
        platform::foreground().until_active().await;
        let alive = this.update(cx, |view, cx| {
            view.model.open_link(&link);
            cx.notify();
        });
        if alive.is_err() {
            return;
        }
    })
}

/// The model over the app's own storage, with this device's preferences, started for `request` when
/// a link asked for a game.
fn kept_model(mut platform: Platform, request: Option<LaunchRequest>) -> AppModel {
    platform.artwork = Some(view::artwork(photon::storage::artwork_cache_dir()));
    let mut model = AppModel::new_launching(platform, photon::storage::open(), request);
    match photon::storage::preferences_store() {
        Ok(store) => model.set_preferences_store(Box::new(store)),
        Err(error) => photon::log_line!("photon-android: preferences not kept: {error}"),
    }
    model
}

/// The view's refresh, as `view::refresh`, which also follows the safe area: gpui-android updates
/// it (the bars showing or hiding, the keyboard) without telling the window. It stops while the app is off
/// screen.
fn refresh(cx: &mut Context<AndroidView>) -> Task<()> {
    let every = std::time::Duration::from_millis(photon::design::tokens::VIEW_REFRESH);
    cx.spawn(async move |this, cx| loop {
        cx.background_executor().timer(every).await;
        platform::foreground().until_on_screen().await;
        let alive = this.update(cx, |view, cx| {
            let safe_area = safe_area();
            let moved = view.safe_area != safe_area;
            view.safe_area = safe_area;
            if view.model.tick() || moved {
                cx.notify();
            }
        });
        if alive.is_err() {
            return;
        }
    })
}

impl Render for AndroidView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // With the window's size as it is now: both change as the device is turned.
        self.safe_area = safe_area();
        // How this frame is laid out, with the person's text size on top. Before anything reads a
        // length.
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let layout = platform::layout_for(self.model.layout_form(), width, height);
        photon::theme::sync_layout(
            layout.with_text(self.model.text_scale(photon::theme::system_text_scale())),
            window,
            cx,
        );
        photon::theme::set_viewport(viewport, cx);
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        self.model.take_hud_request();
        self.model.set_reduce_motion(cx.reduce_motion());
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        self.model.set_viewport(f64::from(width), f64::from(height));
        // The box the session's overlays (the HUD) keep to, at this frame's layout.
        let safe = screens::overlay_safe(self.model.form(), self.safe_area);
        let points = |edge: Pixels| f64::from(f32::from(edge));
        self.model.set_overlay_safe(photon::model::room::Insets {
            top: points(safe.top),
            right: points(safe.right),
            bottom: points(safe.bottom),
            left: points(safe.left),
        });
        let screen = Rc::new(self.model.screen());
        show_behind(window, platform::shows_video(&screen));
        if let Screen::Session(session) = screen.as_ref() {
            if session.room.frame.moving {
                window.request_animation_frame();
            }
        }
        self.awake.borrow_mut().follow(self.model.stream_playing());
        self.input_method.follow(&screen, |keep_out| {
            if let Some(app) = host::android_app() {
                keep_input_method_out(&app, keep_out);
            }
        });
        // What this frame draws in: the person's theme against the system's appearance on browse
        // surfaces, dark on session surfaces. Before anything reads a colour.
        photon::theme::set_preference(cx, self.model.theme_choice());
        let appearance = photon::theme::sync(
            cx,
            photon::theme::system_appearance(window),
            screen.is_session(),
        );
        self.follow_system_bars(platform::system_bars(&screen, appearance));
        view::apply_scroll(&mut self.model, &screen, &self.focus);
        view::reveal_hud(&self.focus, window);
        if let Some(text) = self.model.take_clipboard() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        self.drawn_map = self.model.focus_map(&screen);
        if self.model.has_ui_commands() {
            cx.defer_in(window, |view, window, cx| {
                view::apply_ui_commands(view, window, cx)
            });
        }
        let ring = view::ring(&self.model, &screen, window, cx);
        view::menu_follows_focus(&mut self.model, &ring, window);
        let art = view::library_art(
            &mut self.model,
            &screen,
            width,
            window.scale_factor(),
            &self.focus,
            ring.focused.as_deref(),
        );
        view::report_art_paints(self, window, cx);
        let mut actions = view::actions(&self.model, &screen, cx);
        actions.engage = engage_on_click(cx);
        let ui = Ui {
            actions,
            focus: self.focus.clone(),
            chrome: Chrome {
                // The strip's leading edge lines up with the page's (the form's page padding).
                title_inset: len(photon::theme::page_pad(self.model.form())),
                safe_area: self.safe_area,
                // Focus follows touch, and a tap outside a text field dismisses the keyboard.
                arrow_focus: false,
                tap_blurs: true,
                fold: self.model.posture(),
            },
            form: self.model.form(),
            ring,
            art,
            keyboard: self.model.keyboard_view(),
        };
        // As on iOS, no focus request that would raise the software keyboard unasked.
        if let Some(target) = self
            .model
            .take_focus()
            .filter(|target| view::touch_takes_focus(target, window))
        {
            // Now, so that the frame that shows the target has its focus.
            let handle = view::focus_handle(&self.focus, target, cx);
            window.focus(&handle, cx);
        }
        // Only a window with the focus is given a keyboard, so a frame without it asks for nothing;
        // after a return, for which the keyboard may have gone, the first one with it asks
        // again, unless the person had closed it ([`platform::App::ask_for_keyboard_again`]).
        if platform::foreground().is_active() {
            self.keyboards.follow(
                &screen,
                &self.focus,
                window,
                cx,
                |keyboard| match keyboard {
                    Some(kind) => gpui_android::show_keyboard_with_type(keyboard_type(kind)),
                    None => gpui_android::hide_keyboard(),
                },
            );
        }
        taps::watched(
            screens::render(&screen, &ui, cx),
            |view: &mut Self| &mut view.keyboards,
            cx,
        )
    }
}
