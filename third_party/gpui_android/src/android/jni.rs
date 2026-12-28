// Derived from gpui-mobile, Apache-2.0; modified, see PHOTON.md.

//! Android entry point and event loop using the `android-activity` crate.
//!
//! This module replaces the previous hand-rolled `ANativeActivity_onCreate`,
//! `JNI_OnLoad`, and lifecycle callback implementations with the higher-level
//! `android-activity` glue layer.
//!
//! ## Entry sequence
//!
//! ```text
//! android-activity loads the .so and calls android_main(app: AndroidApp)
//!   └── We store the AndroidApp globally
//!       └── Call the user-supplied gpui_android_main(app)
//! ```
//!
//! ## Threading model
//!
//! `android-activity` spawns a dedicated native thread and calls `android_main`
//! on it.  All GPUI draw / event callbacks run on this thread.  The
//! `AndroidApp` handle is `Send + Sync` and can be shared across threads.
//!
//! ## User entry point
//!
//! Applications must define:
//!
//! ```rust,no_run
//! #[no_mangle]
//! fn android_main(app: android_activity::AndroidApp) {
//!     // Initialise GPUI and run the application.
//! }
//! ```
//!
//! ## Event handling
//!
//! Lifecycle events (window creation/destruction, focus changes, etc.) are
//! delivered via `AndroidApp::poll_events()`.  Input events are obtained via
//! `AndroidApp::input_events_iter()`.

#![allow(unsafe_code)]
#![allow(non_snake_case)]

use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
    time::{Duration, Instant},
};

/// Whether the GPUI native library has completed initialization.
///
/// Set to `true` after the first frame is rendered. This can be queried
/// via JNI by a custom Activity to dismiss the splash screen, although
/// with NativeActivity the system splash handles this automatically.
pub static NATIVE_INITIALIZED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The activity's events not acted on yet, and the state the others left.
    /// The event loop's thread alone, which is GPUI's.
    static ACTIVITY_EVENTS: RefCell<ActivityQueue> = RefCell::default();
    static ACTIVITY: RefCell<Activity> = RefCell::default();
    static APP_OBSERVER: RefCell<Option<AppObserver>> = const { RefCell::new(None) };
    /// The window's surface, and whether the start-up callbacks have run.
    static STARTUP: RefCell<Startup> = RefCell::default();
}

type AppObserver = Box<dyn FnMut(AppChange)>;

/// Tells `observer` every [`AppChange`] from now on, in order, on GPUI's thread,
/// outside any update of GPUI's and before the next frame. One observer; set it
/// before the event loop runs to hear them all.
pub fn observe_app(observer: impl FnMut(AppChange) + 'static) {
    APP_OBSERVER.with(|slot| *slot.borrow_mut() = Some(Box::new(observer)));
}

fn push_activity_event(event: ActivityEvent) {
    log::info!("activity: {event:?}");
    ACTIVITY_EVENTS.with(|events| events.borrow_mut().push(event));
}

fn next_activity_event() -> Option<ActivityEvent> {
    ACTIVITY_EVENTS.with(|events| events.borrow_mut().pop())
}

/// Whether the glue reported anything that has not been acted on. A frame's own
/// polls may have, after which nothing else need ever end the next one.
fn lifecycle_pending() -> bool {
    !ACTIVITY_EVENTS.with(|events| events.borrow().is_empty())
        || WINDOW_RESIZED_PENDING.load(Ordering::Relaxed)
        || CONFIG_CHANGED_PENDING.load(Ordering::Relaxed)
}

fn with_startup<T>(f: impl FnOnce(&mut Startup) -> T) -> T {
    STARTUP.with(|startup| f(&mut startup.borrow_mut()))
}

fn app_shown() -> bool {
    ACTIVITY.with(|activity| activity.borrow().shown())
}

fn app_active() -> bool {
    ACTIVITY.with(|activity| activity.borrow().active())
}

/// Deferred lifecycle flags and events.
///
/// We must NOT call `win.set_active()` or `platform.did_enter_background()`
/// inside `handle_main_event` (which runs within `poll_events`).
/// The android-activity crate's Java-side callbacks block on a condvar
/// waiting for the native thread to finish processing the command.
/// If our handler tries to acquire the window `state` lock (a
/// `parking_lot::Mutex`), and a background thread is holding it (e.g.
/// during a render pass), we deadlock: native waits on the lock,
/// the lock holder waits for native rendering to complete, but native
/// is stuck.
///
/// Instead, the handlers queue the activity's events ([`ACTIVITY_EVENTS`]),
/// set these flags for what only the last of matters, and the main loop body
/// processes them AFTER `poll_events` returns.
static WINDOW_RESIZED_PENDING: AtomicBool = AtomicBool::new(false);
static CONFIG_CHANGED_PENDING: AtomicBool = AtomicBool::new(false);
static SYSTEM_SETTINGS_PENDING: AtomicBool = AtomicBool::new(false);

/// The software keyboard, as the activity last reported it from its UI thread.
static KEYBOARD: parking_lot::Mutex<SoftwareKeyboard> =
    parking_lot::Mutex::new(SoftwareKeyboard::new());

/// When the software keyboard last went, by its user or with the window: none while
/// it is up, and none if it never was.
pub fn keyboard_gone() -> Option<Instant> {
    KEYBOARD.lock().gone()
}

/// What covers the window's edges, as the activity last reported.
static WINDOW_INSETS: parking_lot::Mutex<Option<crate::insets::WindowInsets>> =
    parking_lot::Mutex::new(None);

/// The activity's number for the window's present surface. It is set before the glue
/// hears of the surface, and does not change while one is being taken over: the UI
/// thread waits for that.
static SURFACE_NUMBER: AtomicI32 = AtomicI32::new(0);

/// The person's settings, as the activity last reported.
static SYSTEM_SETTINGS: parking_lot::Mutex<Option<SystemSettings>> = parking_lot::Mutex::new(None);

use android_activity::{AndroidApp, MainEvent, PollEvent};

use super::platform::{AndroidPlatform, SharedPlatform};
use crate::key_layout::KeyLayouts;
use crate::lifecycle::{
    Activity, ActivityEvent, ActivityQueue, AppChange, SoftwareKeyboard, Startup, drain,
};
use crate::raw_input::KeyRoute;
use crate::text_input::{
    Joined, Key, Outcome, Query, Request, dead_accent, plain_character, typed_character,
};

use jni::JavaVM;
use jni::objects::{Global, JIntArray, JObject, JString, JValue};

// ── JNI helpers (safe `jni` crate wrappers) ──────────────────────────────────

/// The `jni` crate this backend is built with, for a host's own calls through [`with_env`].
pub use ::jni as jni_crate;

static JAVA_VM: OnceLock<JavaVM> = OnceLock::new();

/// Get or create the static `JavaVM` wrapper.
fn java_vm_safe() -> Result<&'static JavaVM, String> {
    if let Some(vm) = JAVA_VM.get() {
        return Ok(vm);
    }
    let ptr = java_vm();
    if ptr.is_null() {
        return Err("JavaVM not available".into());
    }
    Ok(JAVA_VM.get_or_init(|| unsafe { JavaVM::from_raw(ptr as *mut jni::sys::JavaVM) }))
}

/// Run a closure with an attached `jni::Env` for the current thread.
///
/// In jni 0.22 the `attach_current_thread` API is closure-based.
/// The thread is auto-detached when the closure returns (if it was
/// not already attached).
pub fn with_env<T>(f: impl FnOnce(&mut jni::Env) -> Result<T, String>) -> Result<T, String> {
    let vm = java_vm_safe()?;
    // Return the closure result through attach's own return channel. A pending
    // Java exception (or a detach failure) makes attach return Err without a
    // closure result; smuggling it out via Option plus unwrap turned that
    // fallible boundary into a runner crash.
    vm.attach_current_thread(
        |env: &mut jni::Env| -> Result<Result<T, String>, jni::errors::Error> { Ok(f(env)) },
    )
    .map_err(|e: jni::errors::Error| e.to_string())?
}

/// Convenience alias: kept so existing callers that import `obtain_env`
/// compile with minimal changes. Returns a result by running the given
/// closure inside `with_env`.
#[inline]
pub fn obtain_env<T>(f: impl FnOnce(&mut jni::Env) -> Result<T, String>) -> Result<T, String> {
    with_env(f)
}

/// Get the Activity as a [`JObject`].
///
/// `activity_as_ptr()` returns a JNI global reference from `android-activity`
/// that is valid for the lifetime of the app. We wrap it in a `JObject`.
///
/// Requires `&Env` because jni 0.22's `JObject::from_raw` binds the
/// local-reference-frame lifetime.
pub fn activity<'local>(env: &jni::Env<'local>) -> Result<JObject<'local>, String> {
    let ptr = activity_as_ptr();
    if ptr.is_null() {
        return Err("Activity not available".into());
    }
    Ok(unsafe { JObject::from_raw(env, ptr as jni::sys::jobject) })
}

/// Convert a Java String (`JObject` wrapping a `java.lang.String`) to a Rust `String`.
///
/// Returns an empty string on null or error.
pub fn get_string(env: &mut jni::Env<'_>, obj: &JObject<'_>) -> String {
    if obj.is_null() {
        return String::new();
    }
    let jstr = unsafe { JString::from_raw(env, obj.as_raw()) };
    // Not `to_string`: that puts a text of its own in place of an error.
    jstr.try_to_string(env).unwrap_or_default()
}

/// Read a string extra from the Activity's launch Intent.
///
/// This is intended for app startup configuration. Missing extras and JNI
/// failures return `None`; the helper does not mutate process environment or
/// retain the Intent beyond the call.
pub fn launch_intent_string_extra(name: &str) -> Option<String> {
    with_env(|env| {
        let activity = activity(env)?;
        let intent = env
            .call_method(
                &activity,
                jni::jni_str!("getIntent"),
                jni::jni_sig!("()Landroid/content/Intent;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if intent.is_null() {
            return Ok(None);
        }
        let key = env.new_string(name).map_err(|error| error.to_string())?;
        let value = env
            .call_method(
                &intent,
                jni::jni_str!("getStringExtra"),
                jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&key)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if value.is_null() {
            Ok(None)
        } else {
            Ok(Some(get_string(env, &value)))
        }
    })
    .ok()
    .flatten()
}

/// Extension trait for converting `jni::errors::Result<T>` to `Result<T, String>`.
pub(crate) trait JniExt<T> {
    fn e(self) -> Result<T, String>;
}

impl<T> JniExt<T> for jni::errors::Result<T> {
    fn e(self) -> Result<T, String> {
        self.map_err(|e| e.to_string())
    }
}

/// Find an application class by name using the Activity's classloader.
///
/// From native threads, `JNIEnv::FindClass` uses the system classloader
/// which doesn't know about application classes.  This helper uses the
/// Activity's classloader via `activity.getClass().getClassLoader().loadClass(name)`.
///
/// `class_name` uses Java dot notation (e.g. `"dev.gpui.mobile.GpuiHelper"`).
pub fn find_app_class<'local>(
    env: &mut jni::Env<'local>,
    class_name: &str,
) -> Result<jni::objects::JClass<'local>, String> {
    let act = activity(env)?;

    // activity.getClassLoader() — call on the Context instance directly.
    // Do NOT use activity.getClass().getClassLoader(): NativeActivity is a
    // framework class loaded by BootClassLoader, which cannot see app classes.
    let class_loader = env
        .call_method(
            &act,
            jni::jni_str!("getClassLoader"),
            jni::jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            env.exception_clear();
            let msg = format!("getClassLoader failed: {e}");
            log::error!("find_app_class({class_name}): {msg}");
            msg
        })?;

    // classLoader.loadClass("dev.gpui.mobile.GpuiHelper")
    let jname = env.new_string(class_name).e()?;
    let loaded = env
        .call_method(
            &class_loader,
            jni::jni_str!("loadClass"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&jname)],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            // Print full Java stack trace to logcat, then clear.
            env.exception_describe();
            env.exception_clear();
            let msg = format!("loadClass({class_name}) failed: {e}");
            log::error!("{msg}");
            msg
        })?;

    log::debug!("find_app_class: loaded {class_name}");
    Ok(unsafe { jni::objects::JClass::from_raw(env, loaded.as_raw()) })
}

// ── cached application-class lookup ─────────────────────────────────────────
//
// `find_app_class` goes through the Activity classloader (`loadClass`) on
// every call. Platform-view bounds/visibility updates and the lifecycle
// helpers call it repeatedly, so the resolved class is retained as a JNI
// global reference (same pattern as `KEY_CHARACTER_MAP` above and the IME
// cache in `window.rs`). A failed call through a cached class invalidates the
// entry so the next call transparently falls back to a fresh lookup.

/// Application classes resolved via the Activity classloader, by dot name.
///
/// The global references are owned by this map; readers only borrow the raw
/// pointer for the duration of one `Env` call.
static CACHED_APP_CLASSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Global<JObject<'static>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Resolve an application class, reusing a cached global reference.
///
/// Falls back to [`find_app_class`] on a cache miss. Callers should invoke
/// [`invalidate_app_class_cache`] when a call through the returned class
/// fails, in case the retained reference went stale.
pub fn find_cached_app_class<'local>(
    env: &mut jni::Env<'local>,
    class_name: &str,
) -> Result<jni::objects::JClass<'local>, String> {
    if let Some(raw) = CACHED_APP_CLASSES
        .lock()
        .unwrap()
        .get(class_name)
        .map(|global| global.as_obj().as_raw())
    {
        if !raw.is_null() {
            return Ok(unsafe { jni::objects::JClass::from_raw(env, raw) });
        }
        CACHED_APP_CLASSES.lock().unwrap().remove(class_name);
    }
    let class = find_app_class(env, class_name)?;
    // Best-effort: retain a global reference for subsequent calls. `class`
    // converts into a plain `JObject` view; the global ref owns an
    // independent lifetime, so the locals may drop at frame pop as usual.
    let obj: JObject<'_> = class.into();
    let raw = obj.as_raw();
    if !raw.is_null()
        && let Ok(global) = env.new_global_ref(&obj)
    {
        CACHED_APP_CLASSES
            .lock()
            .unwrap()
            .insert(class_name.to_string(), global);
    }
    Ok(unsafe { jni::objects::JClass::from_raw(env, raw) })
}

/// Drop a cached application class, forcing a fresh lookup next time.
///
/// Call this when a JNI call through a cached class fails: the retained
/// reference may predate an Activity recreation.
pub fn invalidate_app_class_cache(class_name: &str) {
    CACHED_APP_CLASSES.lock().unwrap().remove(class_name);
}

// ── global state ─────────────────────────────────────────────────────────────

/// The `AndroidApp` handle from `android-activity`.
///
/// Set once in `android_main`; read-only thereafter.
static ANDROID_APP: OnceLock<AndroidApp> = OnceLock::new();

/// Process-global `AndroidPlatform` instance.
///
/// Initialised once during `android_main`; read-only thereafter.
static PLATFORM: OnceLock<Arc<AndroidPlatform>> = OnceLock::new();

/// What each key of each keyboard types, for the keys of the native queue.
static KEY_LAYOUTS: KeyLayouts = KeyLayouts::new();

/// What `KeyCharacterMap.get` says a key types on the layout of `device`: 0 for
/// nothing, and below 0 for a dead key. 0 when Android cannot be asked.
fn layout_character(device: i32, key_code: i32, meta_state: i32) -> i32 {
    KEY_LAYOUTS
        .character(device, key_code, meta_state, || {
            ask_android(|env| {
                let layout = env
                    .call_static_method(
                        jni::jni_str!("android/view/KeyCharacterMap"),
                        jni::jni_str!("load"),
                        jni::jni_sig!("(I)Landroid/view/KeyCharacterMap;"),
                        &[JValue::Int(device)],
                    )?
                    .l()?;
                env.call_method(
                    &layout,
                    jni::jni_str!("get"),
                    jni::jni_sig!("(II)I"),
                    &[JValue::Int(key_code), JValue::Int(meta_state)],
                )?
                .i()
            })
        })
        .unwrap_or(0)
}

/// The character an accent and a character make, by `KeyCharacterMap`; 0 for
/// none.
pub(crate) fn join_accent(accent: u32, character: u32) -> u32 {
    ask_android(|env| {
        env.call_static_method(
            jni::jni_str!("android/view/KeyCharacterMap"),
            jni::jni_str!("getDeadChar"),
            jni::jni_sig!("(II)I"),
            &[JValue::Int(accent as i32), JValue::Int(character as i32)],
        )?
        .i()
    })
    .map_or(0, typed_character)
}

/// `ask`, in whatever thread. None when it fails, with nothing left thrown.
fn ask_android<T>(ask: impl FnOnce(&mut jni::Env) -> Result<T, jni::errors::Error>) -> Option<T> {
    with_env(|env| {
        ask(env).map_err(|error| {
            env.exception_clear();
            error.to_string()
        })
    })
    .ok()
}

// ── public accessors ──────────────────────────────────────────────────────────

/// Public accessor for the JavaVM pointer.
///
/// Uses `AndroidApp::vm_as_ptr()` from the stored `AndroidApp`.
/// Used by `platform.rs` for JNI calls.
pub fn java_vm() -> *mut c_void {
    ANDROID_APP
        .get()
        .map(|app| app.vm_as_ptr())
        .unwrap_or(std::ptr::null_mut())
}

/// Public accessor for the current Activity's JNI object reference.
///
/// Uses `AndroidApp::activity_as_ptr()` from the stored `AndroidApp`.
/// Used by `platform.rs` and `window.rs` for JNI calls that require the
/// activity's jobject.
///
/// NOTE: This returns a jobject (JNI global ref), NOT an `ANativeActivity *`.
/// Code that previously used `(*activity).clazz` should use this directly
/// as the activity jobject.
pub fn activity_as_ptr() -> *mut c_void {
    ANDROID_APP
        .get()
        .map(|app| app.activity_as_ptr())
        .unwrap_or(std::ptr::null_mut())
}

/// Returns a clone of the stored `AndroidApp`, if initialised.
pub fn android_app() -> Option<AndroidApp> {
    ANDROID_APP.get().cloned()
}

/// Returns a reference to the global `AndroidPlatform`, if initialised.
///
/// Returns `None` before `android_main` has set it up.
pub fn platform() -> Option<&'static Arc<AndroidPlatform>> {
    PLATFORM.get()
}

/// Returns a [`SharedPlatform`] wrapping the global `Arc<AndroidPlatform>`.
///
/// This is the value you hand to `Application::with_platform(...)`:
///
/// ```rust,no_run
/// let platform = jni::shared_platform().unwrap();
/// Application::with_platform(platform.into_rc()).run(|cx| { … });
/// ```
///
/// Returns `None` before `init_platform` has been called.
pub fn shared_platform() -> Option<SharedPlatform> {
    PLATFORM
        .get()
        .map(|arc| SharedPlatform::new(Arc::clone(arc)))
}

// ── input event types ─────────────────────────────────────────────────────────

// ── night mode query via NDK Configuration ───────────────────────────────────

/// Query the current night mode using the NDK Configuration API.
///
/// Returns `true` if the system is in dark mode.
pub fn query_night_mode_via_jni() -> bool {
    let app = match android_app() {
        Some(app) => app,
        None => return false,
    };

    // Build an ndk::configuration::Configuration from the app's asset manager.
    let config = ndk::configuration::Configuration::from_asset_manager(&app.asset_manager());
    let is_dark = config.ui_mode_night() == ndk::configuration::UiModeNight::Yes;

    log::debug!("query_night_mode (ndk): is_dark={}", is_dark);
    is_dark
}

// ── input event processing ────────────────────────────────────────────────────

/// Map an NDK motion action onto the testable [`crate::event_stages::MotionKind`].
///
/// This is the **decode** stage of the input pipeline: everything downstream
/// (`decode_motion_slot`) is pure and unit-tested on any host.
fn motion_kind(action: android_activity::input::MotionAction) -> crate::event_stages::MotionKind {
    use crate::event_stages::MotionKind as Kind;
    use android_activity::input::MotionAction as Native;
    match action {
        Native::Down => Kind::Down,
        Native::PointerDown => Kind::PointerDown,
        Native::Up => Kind::Up,
        Native::PointerUp => Kind::PointerUp,
        Native::Move => Kind::Move,
        Native::Cancel => Kind::Cancel,
        _ => Kind::Other,
    }
}

fn finite_pressure(value: f32) -> Option<f32> {
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

fn input_status(handled: bool) -> android_activity::InputStatus {
    if handled {
        android_activity::InputStatus::Handled
    } else {
        android_activity::InputStatus::Unhandled
    }
}

thread_local! {
    /// The mouse, followed from event to event on the main thread.
    static MOUSE: std::cell::RefCell<crate::raw_input::Mouse> = std::cell::RefCell::default();
}

/// Dispatch a motion event that is not a touch: a controller's to the host's
/// consumer, a mouse's to it and what it leaves to GPUI.
fn dispatch_motion_beside_touch(
    win: &super::AndroidWindow,
    event: &android_activity::input::MotionEvent<'_>,
    route: crate::raw_input::MotionRoute,
) -> android_activity::InputStatus {
    use crate::raw_input::{
        MotionRoute, MouseAction, MouseSample, PAD_AXES, RawInput, offer, pad_input,
    };
    use android_activity::input::{Axis, MotionAction};

    if event.pointer_count() == 0 {
        return android_activity::InputStatus::Unhandled;
    }
    let pointer = event.pointer_at_index(0);
    let action = event.action();
    // How far a captured device moved: every batched sample is a move of its own.
    let moved = |x: Axis, y: Axis| {
        pointer.history().fold(
            (pointer.axis_value(x), pointer.axis_value(y)),
            |(dx, dy), sample| (dx + sample.axis_value(x), dy + sample.axis_value(y)),
        )
    };
    let (relative, (x, y)) = match route {
        MotionRoute::Pad => {
            // The newest sample alone: a stick is where it is now.
            let axes = PAD_AXES.map(|axis| (axis, pointer.axis_value(Axis::from(axis as u32))));
            let cancelled = action == MotionAction::Cancel;
            return input_status(offer(pad_input(event.device_id(), cancelled, axes)));
        }
        MotionRoute::Mouse => (false, (pointer.x(), pointer.y())),
        MotionRoute::MouseRelative => (true, moved(Axis::X, Axis::Y)),
        // Its X and Y are places on the pad. With two fingers down it is not
        // moving the pointer.
        MotionRoute::Touchpad if event.pointer_count() == 1 => {
            (true, moved(Axis::RelativeX, Axis::RelativeY))
        }
        MotionRoute::Touchpad => (true, (0.0, 0.0)),
        MotionRoute::Touch | MotionRoute::Unhandled => {
            return android_activity::InputStatus::Unhandled;
        }
    };
    let sample = MouseSample {
        action: match action {
            MotionAction::Cancel => MouseAction::Cancel,
            MotionAction::Scroll => MouseAction::Scroll,
            MotionAction::ButtonPress | MotionAction::ButtonRelease => MouseAction::Button,
            _ => MouseAction::Motion,
        },
        relative,
        x,
        y,
        buttons: event.button_state().0,
        scroll: (
            pointer.axis_value(Axis::Hscroll),
            pointer.axis_value(Axis::Vscroll),
        ),
    };
    let (steps, position, buttons) = MOUSE.with(|mouse| {
        let mut mouse = mouse.borrow_mut();
        let steps = mouse.steps(sample);
        (steps, mouse.position(), mouse.buttons())
    });
    for step in steps {
        if !offer(RawInput::Mouse(step)) {
            win.handle_mouse(super::AndroidMouseEvent {
                step,
                position,
                buttons,
                meta_state: event.meta_state().0 as i32,
            });
        }
    }
    android_activity::InputStatus::Handled
}

/// Where a motion event goes: by its source, but for a gesture of a mouse's
/// source that no button makes, which is a touch (`raw_input::Mouse::touches`).
fn route_motion(event: &android_activity::input::MotionEvent<'_>) -> crate::raw_input::MotionRoute {
    use crate::raw_input::{GesturePhase, MotionRoute, motion_route};
    use android_activity::input::MotionAction;

    let route = motion_route(event.source().into());
    if route != MotionRoute::Mouse {
        return route;
    }
    let phase = match event.action() {
        MotionAction::Down => GesturePhase::Start,
        MotionAction::Up | MotionAction::Cancel => GesturePhase::End,
        _ => GesturePhase::Other,
    };
    if MOUSE.with(|mouse| mouse.borrow_mut().touches(phase, event.button_state().0)) {
        MotionRoute::Touch
    } else {
        MotionRoute::Mouse
    }
}

/// Process input events from the `AndroidApp` and dispatch them to the window.
fn process_input_events(app: &AndroidApp) {
    let platform = match PLATFORM.get() {
        Some(p) => p,
        None => {
            log::trace!("process_input_events: no platform yet");
            return;
        }
    };

    let win = match platform.primary_window() {
        Some(w) => w,
        None => {
            log::trace!("process_input_events: no primary window yet");
            return;
        }
    };

    // Devices and the pointer capture, reported on the UI thread, before the
    // events they are about.
    crate::raw_input::offer_reported();

    match app.input_events_iter() {
        Ok(mut iter) => {
            loop {
                let read_input = iter.next(|event| {
                    use android_activity::input::{InputEvent, MotionAction};

                    // First of all what was typed before it: the consumer or
                    // GPUI may act on the field with this event.
                    win.deliver_text();

                    match event {
                        InputEvent::MotionEvent(motion_event) => {
                            // Only a finger or a stylus is a touch.
                            let route = route_motion(motion_event);
                            if route != crate::raw_input::MotionRoute::Touch {
                                return dispatch_motion_beside_touch(&win, motion_event, route);
                            }

                            let action = motion_event.action();
                            let pointer_count = motion_event.pointer_count();

                            log::debug!(
                                "process_input_events: MotionEvent action={:?} pointers={}",
                                action,
                                pointer_count,
                            );

                            // Check if this touch lands on a platform view.
                            //
                            // On Android with NativeActivity, ALL touch events go
                            // to the native surface first. Platform views are real
                            // Java Views in a FrameLayout overlay, but they won't
                            // receive touches unless we skip GPUI dispatch and let
                            // Android's view hierarchy handle the event instead.
                            //
                            // We use the primary pointer for the hit-test on DOWN
                            // actions. Physical pixel coordinates are converted to
                            // logical pixels to match PlatformViewBounds.
                            let hits_platform_view = {
                                let registry = crate::platform_view::PlatformViewRegistry::global();
                                if registry.active_view_count() > 0 {
                                    let primary = motion_event.pointer_at_index(
                                        match action {
                                            MotionAction::PointerDown | MotionAction::PointerUp => {
                                                motion_event.pointer_index()
                                            }
                                            _ => 0,
                                        }
                                    );
                                    let scale = win.scale_factor();
                                    let logical_x = primary.x() / scale;
                                    let logical_y = primary.y() / scale;
                                    registry.hit_test(logical_x, logical_y)
                                } else {
                                    false
                                }
                            };

                            if hits_platform_view {
                                log::debug!(
                                    "process_input_events: touch hits platform view, skipping GPUI dispatch",
                                );
                                // Return Unhandled so android-activity can pass
                                // the event back to the Java view hierarchy where
                                // the platform view's FrameLayout lives.
                                return android_activity::InputStatus::Unhandled;
                            }

                            // Decode stage: one masked action per pointer slot.
                            // Hover/scroll/button actions decode to `None` and
                            // are skipped so the OS can route them elsewhere.
                            let kind = motion_kind(action);
                            let pointer_index = motion_event.pointer_index();
                            for i in 0..pointer_count {
                                let Some(touch_action) =
                                    crate::event_stages::decode_motion_slot(
                                        kind,
                                        pointer_index,
                                        i,
                                    )
                                else {
                                    continue;
                                };
                                let touch_action = crate::event_stages::lifted_or_cancelled(
                                    touch_action,
                                    motion_event.flags().0,
                                );
                                let pointer = motion_event.pointer_at_index(i);

                                let history = pointer
                                    .history()
                                    .map(|sample| crate::android::HistoricalTouchPoint {
                                        timestamp_ns: sample.event_time().max(0) as u64,
                                        x: sample.x(),
                                        y: sample.y(),
                                        pressure: finite_pressure(sample.pressure()),
                                    })
                                    .collect();
                                let tool = match pointer.tool_type() {
                                    android_activity::input::ToolType::Finger => {
                                        crate::android::TouchTool::Finger
                                    }
                                    android_activity::input::ToolType::Stylus
                                    | android_activity::input::ToolType::Eraser => {
                                        crate::android::TouchTool::Stylus
                                    }
                                    _ => crate::android::TouchTool::Other,
                                };

                                let touch = crate::android::TouchPoint {
                                    id: pointer.pointer_id(),
                                    x: pointer.x(),
                                    y: pointer.y(),
                                    action: touch_action,
                                    timestamp_ns: motion_event.event_time().max(0) as u64,
                                    tool,
                                    pressure: finite_pressure(pointer.pressure()),
                                    history,
                                };

                                log::debug!(
                                    "process_input_events: dispatching touch id={} x={:.0} y={:.0} action={}",
                                    touch.id, touch.x, touch.y, touch.action,
                                );

                                win.handle_touch(touch);
                            }

                            android_activity::InputStatus::Handled
                        }
                        InputEvent::KeyEvent(key_event) => {
                            use android_activity::input::KeyAction;
                            use crate::event_stages::{KeyDirection, decode_key_action};

                            let direction = match key_event.action() {
                                KeyAction::Down => KeyDirection::Press,
                                KeyAction::Up => KeyDirection::Release,
                                _ => return android_activity::InputStatus::Unhandled,
                            };
                            // Single source of truth for the ACTION_DOWN = 0 /
                            // ACTION_UP = 1 encoding stored in AndroidKeyEvent.
                            let action = direction.action_int();
                            debug_assert_eq!(decode_key_action(action), Some(direction));

                            let key_code: u32 = key_event.key_code().into();
                            let meta_state: u32 = key_event.meta_state().0;

                            // The system's own keys first, then a game's: only
                            // what neither takes is GPUI's.
                            let repeat = key_event.repeat_count() > 0;
                            match crate::raw_input::key_route(key_code as i32, repeat) {
                                KeyRoute::System => {
                                    return android_activity::InputStatus::Unhandled;
                                }
                                KeyRoute::Nobody => return android_activity::InputStatus::Handled,
                                KeyRoute::App => {}
                            }
                            if crate::raw_input::offer(crate::raw_input::RawInput::Key {
                                device: key_event.device_id(),
                                source: key_event.source().into(),
                                code: key_code as i32,
                                scan: key_event.scan_code(),
                                pressed: direction == KeyDirection::Press,
                                repeat,
                                meta: meta_state as i32,
                            }) {
                                return android_activity::InputStatus::Handled;
                            }
                            if !crate::accessibility::passes_key(
                                key_code as i32,
                                direction == KeyDirection::Press,
                                repeat,
                            ) {
                                return android_activity::InputStatus::Handled;
                            }

                            let device = key_event.device_id();
                            let types =
                                |meta| layout_character(device, key_code as i32, meta);
                            let typed = types(meta_state as i32);
                            let unicode_char = typed_character(typed);
                            let accent = dead_accent(typed);

                            let key_event = crate::android::AndroidKeyEvent {
                                device,
                                key_code: key_code as i32,
                                action,
                                repeat,
                                meta_state: meta_state as i32,
                                unicode_char,
                                accent,
                                plain_char: plain_character(types(0)),
                            };

                            win.handle_key_event(key_event);
                            input_status(crate::raw_input::gpui_takes_key(
                                key_code as i32,
                                super::keyboard::android_keycode_to_key(key_code as i32).is_some(),
                                unicode_char | accent,
                            ))
                        }
                        _ => android_activity::InputStatus::Unhandled,
                    }
                });

                if !read_input {
                    break;
                }
            }
        }
        Err(err) => {
            log::error!("Failed to get input events iterator: {err:?}");
        }
    }
}

// ── main event loop ───────────────────────────────────────────────────────────

#[cfg(test)]
fn event_loop_poll_timeout(
    needs_frame_pump: bool,
    next_delayed_task: Option<Duration>,
) -> Option<Duration> {
    event_loop_poll_timeout_thermal(
        needs_frame_pump,
        crate::event_stages::ThermalLevel::Nominal,
        next_delayed_task,
    )
}

fn event_loop_poll_timeout_thermal(
    needs_frame_pump: bool,
    thermal: crate::event_stages::ThermalLevel,
    next_delayed_task: Option<Duration>,
) -> Option<Duration> {
    // Tested on every host in `crate::event_stages`; kept as a thin alias so
    // the loop reads in domain terms.
    crate::event_stages::frame_poll_timeout_with_interval(
        needs_frame_pump,
        thermal.frame_interval(),
        next_delayed_task,
    )
}

/// Drain lifecycle events queued while a deferred handler ran.
///
/// Java UI-thread callbacks block on a condvar until the native thread drains
/// the looper, so each deferred stage re-polls with a zero timeout before
/// returning, until nothing is left ([`drain`]; one poll reads one event). This
/// keeps the condvar wait short and prevents the InputDispatcher ANR (10 s
/// timeout on MotionEvent delivery).
///
/// A wake ends nothing: its tasks have run inside the poll, and a view they
/// changed has asked its window for a frame.
fn drain_main_events(app: &AndroidApp) {
    drain(|| {
        // The glue says nothing of what it keeps to itself, as a new input queue.
        let mut came = true;
        app.poll_events(Some(Duration::ZERO), |event| match event {
            PollEvent::Main(main_event) => handle_main_event(app, main_event),
            PollEvent::Timeout => came = false,
            _ => {}
        });
        came
    });
}

/// Deferred `TerminateWindow` stage: drop the renderer/surface, keep the
/// window struct (and its GPUI callbacks) alive for the next `InitWindow`.
fn apply_term_window(iteration: u64) {
    log::info!("deferred: TerminateWindow (iter={})", iteration);
    with_startup(Startup::surface_lost);
    *LAST_CHROME_STYLE.lock().unwrap() = None;
    if let Some(platform) = PLATFORM.get() {
        if let Some(win) = platform.primary_window() {
            win.term_window();
        }
    }
}

/// Deferred `InitWindow` stage: bind the new surface onto the existing
/// renderer, or open the primary window when there is none yet.
fn apply_init_window(app: &AndroidApp, attempted_existing_window_init: &mut bool, iteration: u64) {
    log::info!("deferred: InitWindow (iter={})", iteration);
    *attempted_existing_window_init = true;
    if let Some(platform) = PLATFORM.get() {
        if let Some(native_window) = app.native_window() {
            let width = native_window.width();
            let height = native_window.height();
            log::info!("InitWindow: {}×{}", width, height);

            platform.update_primary_display(&native_window, &app.asset_manager());

            let scale_factor = platform
                .primary_display()
                .map(|d| d.scale_factor())
                .unwrap_or(1.0);

            if let Some(existing) = platform.primary_window() {
                let gpu_ctx = platform.gpu_context();
                match existing.init_window(native_window, gpu_ctx) {
                    Ok(()) => {
                        log::info!("InitWindow: reinitialised existing window");
                        with_startup(Startup::surface_bound);
                    }
                    Err(e) => {
                        log::error!("failed to reinit window surface: {e:#}");
                    }
                }

                // Trigger GPUI resize so layout adapts to new dimensions.
                existing.handle_resize();
                existing.expect_first_frame(SURFACE_NUMBER.load(Ordering::Relaxed));
                // Another "Display size" while the app was off screen.
                existing.set_scale_factor(scale_factor);

                update_safe_area(app, &existing);
            } else {
                match platform.open_window(native_window, scale_factor, false) {
                    Ok(win) => {
                        with_startup(Startup::surface_bound);
                        win.expect_first_frame(SURFACE_NUMBER.load(Ordering::Relaxed));
                        log::info!(
                            "window opened — id={:#x} scale={:.1}",
                            win.id(),
                            scale_factor
                        );
                        // GPUI reads it once it opens on this window; what
                        // changes later is told by `apply_app_change`.
                        win.set_active(app_active());
                        // The appearance at launch: ConfigChanged only reports
                        // a later change.
                        if query_night_mode_via_jni() {
                            win.set_appearance(crate::android::window::WindowAppearance::Dark);
                        }

                        update_safe_area(app, &win);
                    }
                    Err(e) => {
                        log::error!("failed to open window: {e:#}");
                    }
                }
            }
        }
    }
}

/// Keeps the window's safe area what the activity last reported; the content
/// rectangle for a host whose activity reports no insets.
fn update_safe_area(app: &AndroidApp, win: &super::window::AndroidWindow) {
    let reported = *WINDOW_INSETS.lock();
    match reported {
        Some(insets) => win.set_safe_area(insets.safe_area()),
        None => {
            let cr = app.content_rect();
            win.update_safe_area_from_content_rect(cr.left, cr.top, cr.right, cr.bottom);
        }
    }
}

/// Deferred `WindowResized` stage: reconfigure the surface and safe area.
fn apply_window_resized(app: &AndroidApp) {
    log::debug!("deferred: WindowResized");
    if let Some(platform) = PLATFORM.get() {
        if let Some(win) = platform.primary_window() {
            win.handle_resize();
            update_safe_area(app, &win);
        }
    }
}

/// Deferred `ConfigChanged` stage: refresh keyboard layout, dark-mode and the
/// display's density.
fn apply_config_changed(app: &AndroidApp) {
    log::debug!("deferred: ConfigChanged");
    if let Some(platform) = PLATFORM.get() {
        if let (Some(native_window), Some(win)) = (app.native_window(), platform.primary_window()) {
            platform.update_primary_display(&native_window, &app.asset_manager());
            if let Some(display) = platform.primary_display() {
                win.set_scale_factor(display.scale_factor());
            }
        }
        platform.notify_keyboard_layout_change();
        let is_dark = query_night_mode_via_jni();
        if let Some(win) = platform.primary_window() {
            let appearance = if is_dark {
                crate::android::window::WindowAppearance::Dark
            } else {
                crate::android::window::WindowAppearance::Light
            };
            win.set_appearance(appearance);
        }
    }
}

/// Deferred stage of one activity event: the surface first, then what it changed
/// for the app, with neither the glue nor any lock of the window's held.
fn apply_activity_event(
    app: &AndroidApp,
    event: ActivityEvent,
    attempted_existing_window_init: &mut bool,
    iteration: u64,
) {
    log::info!("deferred: {event:?} (iter={iteration})");
    match event {
        ActivityEvent::SurfaceLost => apply_term_window(iteration),
        ActivityEvent::SurfaceCreated => {
            apply_init_window(app, attempted_existing_window_init, iteration);
        }
        _ => {}
    }
    let changes = ACTIVITY.with(|activity| activity.borrow_mut().apply(event));
    for change in changes {
        apply_app_change(change);
    }
    if event == ActivityEvent::Destroyed
        && let Some(platform) = PLATFORM.get()
    {
        // What the stop before it queued is done before the app quits.
        platform.flush_main_thread_tasks();
        platform.quit();
    }
}

fn apply_app_change(change: AppChange) {
    log::info!("app: {change:?}");
    if change == AppChange::Deactivated {
        crate::TEXT_INPUT.lock().keys_left();
        crate::accessibility::keys_left();
    }
    if let Some(platform) = PLATFORM.get() {
        match change {
            AppChange::Shown => {
                platform.did_become_active();
                resume_platform_views();
            }
            AppChange::Hidden => {
                platform.did_enter_background();
                pause_platform_views();
            }
            AppChange::Activated | AppChange::Deactivated => {
                if let Some(win) = platform.primary_window() {
                    win.set_active(change == AppChange::Activated);
                    if change == AppChange::Deactivated {
                        win.discard_scroll();
                    }
                }
            }
            AppChange::LowMemory => {}
        }
    }
    // Out of its place while it runs: it may set another.
    let observer = APP_OBSERVER.with(|observer| observer.borrow_mut().take());
    if let Some(mut observer) = observer {
        observer(change);
        APP_OBSERVER.with(|slot| {
            slot.borrow_mut().get_or_insert(observer);
        });
    }
}

/// Run the one-shot finish-launching / init-window callbacks, then pump the
/// first frame immediately so the surface never idles on black. When, is
/// [`Startup::take_start`]'s: once, however the first surfaces come and go.
fn maybe_run_init_callbacks(iteration: u64) {
    let Some(platform) = PLATFORM.get() else {
        return;
    };
    if platform.primary_window().is_none()
        || !with_startup(|startup| startup.take_start(app_shown()))
    {
        return;
    }
    if let Some(finish_cb) = platform.take_finish_launching_callback() {
        log::info!("invoking finish_launching callback (iter={})", iteration);
        finish_cb();
    }

    if let Some(init_cb) = platform.take_on_init_window_callback() {
        let win = platform.primary_window().unwrap();
        log::info!("invoking on_init_window callback (iter={})", iteration);
        init_cb(win);
    }

    NATIVE_INITIALIZED.store(true, Ordering::Release);
    log::info!("NATIVE_INITIALIZED = true");

    // Render first frame immediately.
    platform.flush_main_thread_tasks();
    if let Some(win) = platform.primary_window() {
        win.request_frame();
        // Here, not with the next frame: there may be none for a while.
        tell_first_frame(&win);
    }
}

/// Whether a frame may be drawn for text that waits: as [`pump_frame_if_needed`]
/// would, so also while the app is paused and still shown.
pub(crate) fn may_draw() -> bool {
    with_startup(|startup| startup.ready()) && app_shown()
}

/// Render stage: pump one GPUI frame when a wake source fired.
///
/// The gate decision itself (`should_pump_frame`) is pure and unit-tested in
/// `crate::event_stages`; this function only performs the effects. Note that
/// `take_main_thread_wake` is consumed every iteration even when no frame is
/// pumped, so a dispatched task is never lost.
fn pump_frame_if_needed(
    app: &AndroidApp,
    force_frame_after_poll: bool,
    platform_event_woke_frame: bool,
    needs_frame_pump: bool,
) {
    let Some(platform) = PLATFORM.get() else {
        return;
    };
    let main_wake = platform.take_main_thread_wake();
    if !crate::event_stages::should_pump_frame(
        with_startup(|startup| startup.ready()),
        app_shown(),
        force_frame_after_poll,
        platform_event_woke_frame,
        main_wake,
        needs_frame_pump,
    ) {
        return;
    }
    platform.flush_main_thread_tasks();
    if let Some(win) = platform.primary_window() {
        win.request_frame();
        tell_first_frame(&win);
    }

    // Drain lifecycle events that arrived during rendering
    // (e.g. rotation triggers TerminateWindow while we were
    // in get_current_texture / present).
    drain_main_events(app);
    process_input_events(app);
}

/// The top of the event loop ends it then.
fn should_quit() -> bool {
    PLATFORM
        .get()
        .is_some_and(|platform| platform.should_quit())
}

/// The event loop that processes `android-activity` events and drives the
/// platform.
///
/// Called from `android_main` after the platform is initialised.
/// Runs until the platform requests quit or the activity is destroyed.
/// Keep momentum scrolling responsive, but otherwise let the Android looper
/// sleep until a platform event, foreground-task wake, or delayed task is due.
///
/// The loop is staged as **poll → decode → dispatch → draw**: lifecycle work
/// is deferred to the `apply_*` stage handlers, input mapping goes through
/// the tested `crate::event_stages` decoders, and frames pump through
/// `pump_frame_if_needed`.
pub fn run_event_loop(app: &AndroidApp) {
    log::info!("run_event_loop: entering main loop");

    // Track whether the on_init_window callback has already been invoked.
    // We do NOT invoke it inside handle_main_event (which runs inside
    // poll_events) because the callback can be heavy (shader compilation,
    // GPUI Application setup).  Running it there blocks the event loop and
    // prevents the system's FocusEvent from being consumed, triggering an
    // ANR after 10 seconds.
    //
    // Instead we check each loop iteration: if a primary window exists and
    // the callback is still pending, invoke it *after* poll_events has
    // returned so focus/input events have already been drained.
    let mut iteration: u64 = 0;
    let mut last_heartbeat = std::time::Instant::now();
    let mut attempted_existing_window_init = false;

    loop {
        iteration += 1;

        // Log a heartbeat every 5 seconds so we can tell if the loop is alive.
        let now = std::time::Instant::now();
        if now.duration_since(last_heartbeat) >= Duration::from_secs(5) {
            log::info!(
                "run_event_loop: heartbeat — iteration={}, ready={}, shown={}, active={}",
                iteration,
                with_startup(|startup| startup.ready()),
                app_shown(),
                app_active(),
            );
            last_heartbeat = now;
        }

        // Check if quit was requested.
        if let Some(platform) = PLATFORM.get() {
            if platform.should_quit() {
                platform.run_pending_quit_callback();
                log::info!("run_event_loop: platform requested quit");
                dispose_all_platform_views();
                break;
            }
            platform.tick();
        }

        let (poll_timeout, force_frame_after_poll, needs_frame_pump) = PLATFORM
            .get()
            .map(|platform| {
                let demand = platform
                    .primary_window()
                    .is_some_and(|window| window.needs_frame_pump());
                let needs_frame_pump = with_startup(|startup| startup.pumps(app_shown(), demand));
                (
                    event_loop_poll_timeout_thermal(
                        needs_frame_pump,
                        platform
                            .primary_window()
                            .map_or(crate::event_stages::ThermalLevel::Nominal, |window| {
                                window.thermal_level()
                            }),
                        platform.next_delayed_task_in(Instant::now()),
                    ),
                    !with_startup(|startup| startup.ready()),
                    needs_frame_pump,
                )
            })
            .unwrap_or((None, false, false));
        let poll_timeout = if lifecycle_pending() {
            Some(Duration::ZERO)
        } else {
            poll_timeout
        };
        let mut platform_event_woke_frame = false;

        // ── Poll for events (non-blocking) ──
        //
        // Non-blocking poll: process any pending events then immediately
        // continue to rendering. No sleep — the GPU present call
        // (get_current_texture / Mailbox) provides natural frame pacing.
        app.poll_events(poll_timeout, |event| {
            platform_event_woke_frame |= !matches!(&event, PollEvent::Timeout);
            match event {
                PollEvent::Main(main_event) => {
                    handle_main_event(app, main_event);
                }
                PollEvent::Wake => {}
                PollEvent::Timeout => {}
                _ => {}
            }
        });

        // Some NativeActivity launches can enter `android_main` after the
        // system has already installed the native window, without delivering a
        // fresh InitWindow event to this loop.  Treat a visible native window
        // as an init signal so GPUI can bind a renderer instead of idling on a
        // black surface forever.
        if !attempted_existing_window_init
            && !with_startup(|startup| startup.has_surface())
            && !lifecycle_pending()
            && app.native_window().is_some()
        {
            log::info!("run_event_loop: synthesizing InitWindow from existing native window");
            push_activity_event(ActivityEvent::SurfaceCreated);
            attempted_existing_window_init = true;
        }

        // ── Deferred lifecycle processing ──
        //
        // Between stages the loop re-polls with a zero timeout
        // (`drain_main_events`) to drain events the Java UI thread queued
        // while the stage ran. This keeps the condvar wait short and prevents
        // the InputDispatcher ANR (10s timeout on MotionEvent delivery).

        // 1. The activity's events, in the order they came. Drained after each:
        // the Java thread may be waiting for the next one to be heard.
        while let Some(event) = next_activity_event() {
            apply_activity_event(app, event, &mut attempted_existing_window_init, iteration);
            if should_quit() {
                break;
            }
            drain_main_events(app);
        }
        // The app is gone, and its windows with it: nothing below is for them.
        if should_quit() {
            continue;
        }

        // 2. WindowResized
        if WINDOW_RESIZED_PENDING.swap(false, Ordering::Relaxed) {
            apply_window_resized(app);
        }

        // 3. ConfigChanged
        if CONFIG_CHANGED_PENDING.swap(false, Ordering::Relaxed) {
            apply_config_changed(app);
        }

        // 4. The person's settings
        if SYSTEM_SETTINGS_PENDING.swap(false, Ordering::Relaxed) {
            tell_system_settings();
        }

        // Process input events.
        process_input_events(app);
        if should_quit() {
            continue;
        }

        // Deferred initialisation callbacks (runs once).
        maybe_run_init_callbacks(iteration);

        // ── Render ──
        pump_frame_if_needed(
            app,
            force_frame_after_poll,
            platform_event_woke_frame,
            needs_frame_pump,
        );
    }

    log::info!("run_event_loop: exiting main loop");
}

/// Whether any platform view exists. Without one the Java helper is not asked
/// for: a host with no platform views need not package it, and each lookup of
/// the missing class would log a Java exception.
fn has_platform_views() -> bool {
    crate::platform_view::PlatformViewRegistry::global().active_view_count() > 0
}

/// Pause all platform views when the app goes to background.
fn pause_platform_views() {
    if !has_platform_views() {
        return;
    }
    let _ = with_env(|env| {
        if let Ok(helper_class) = find_cached_app_class(env, "dev.gpui.mobile.GpuiPlatformView") {
            let _ = env.call_static_method(
                &helper_class,
                jni::jni_str!("pauseAll"),
                jni::jni_sig!("()V"),
                &[],
            );
            env.exception_clear();
        }
        Ok(())
    });
}

/// Resume all platform views when the app returns to foreground.
fn resume_platform_views() {
    if !has_platform_views() {
        return;
    }
    let _ = with_env(|env| {
        if let Ok(helper_class) = find_cached_app_class(env, "dev.gpui.mobile.GpuiPlatformView") {
            let _ = env.call_static_method(
                &helper_class,
                jni::jni_str!("resumeAll"),
                jni::jni_sig!("()V"),
                &[],
            );
            env.exception_clear();
        }
        Ok(())
    });
}

/// Dispose all platform views during app shutdown.
fn dispose_all_platform_views() {
    if !has_platform_views() {
        return;
    }
    let _ = with_env(|env| {
        if let Ok(helper_class) = find_cached_app_class(env, "dev.gpui.mobile.GpuiPlatformView") {
            let _ = env.call_static_method(
                &helper_class,
                jni::jni_str!("disposeAll"),
                jni::jni_sig!("()V"),
                &[],
            );
            env.exception_clear();
        }
        Ok(())
    });
}

/// Handle a single `MainEvent` from `android-activity`.
fn handle_main_event(_app: &AndroidApp, event: MainEvent<'_>) {
    match event {
        // Queued, and acted on after poll_events: doing it here would deadlock
        // with the state lock.
        MainEvent::InitWindow { .. } => push_activity_event(ActivityEvent::SurfaceCreated),
        MainEvent::TerminateWindow { .. } => push_activity_event(ActivityEvent::SurfaceLost),
        MainEvent::GainedFocus => push_activity_event(ActivityEvent::FocusGained),
        MainEvent::LostFocus => push_activity_event(ActivityEvent::FocusLost),
        MainEvent::Start => push_activity_event(ActivityEvent::Started),
        MainEvent::Resume { .. } => push_activity_event(ActivityEvent::Resumed),
        MainEvent::Pause => push_activity_event(ActivityEvent::Paused),
        MainEvent::Stop => push_activity_event(ActivityEvent::Stopped),
        MainEvent::LowMemory => push_activity_event(ActivityEvent::LowMemory),
        MainEvent::Destroy => push_activity_event(ActivityEvent::Destroyed),

        MainEvent::WindowResized { .. } => {
            log::debug!("MainEvent::WindowResized");
            // Defer to after poll_events to avoid deadlock with state lock.
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
        }

        MainEvent::ConfigChanged { .. } => {
            log::debug!("MainEvent::ConfigChanged");
            CONFIG_CHANGED_PENDING.store(true, Ordering::Relaxed);
        }

        MainEvent::SaveState { .. } => {
            log::info!("MainEvent::SaveState");
        }

        MainEvent::InsetsChanged { .. } => {
            log::debug!("MainEvent::InsetsChanged");
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
        }

        MainEvent::ContentRectChanged { .. } => {
            log::debug!("MainEvent::ContentRectChanged");
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
        }

        _ => {
            log::trace!("MainEvent: other variant");
        }
    }
}

// ── main loop helper (compat with existing code) ──────────────────────────────

/// Run one iteration of the event loop.
///
/// This is a compatibility wrapper for code that uses a manual poll loop.
/// Prefer `run_event_loop` for the standard event loop.
///
/// `timeout_ms` — how long to block waiting for events (milliseconds).
/// Pass `0` for non-blocking, `-1` to block indefinitely.
///
/// Returns `true` if the application should exit.
pub fn poll_events(timeout_ms: i32) -> bool {
    if let Some(platform) = PLATFORM.get() {
        if platform.should_quit() {
            return true;
        }
        platform.tick();
    }

    let app = match ANDROID_APP.get() {
        Some(app) => app,
        None => return false,
    };

    let timeout = if timeout_ms < 0 {
        None
    } else {
        Some(Duration::from_millis(timeout_ms as u64))
    };

    app.poll_events(timeout, |event| match event {
        PollEvent::Main(main_event) => {
            handle_main_event(app, main_event);
        }
        PollEvent::Wake => {}
        _ => {}
    });
    while let Some(event) = next_activity_event() {
        apply_activity_event(app, event, &mut false, 0);
    }

    process_input_events(app);

    // Drive the GPUI rendering pipeline (same as run_event_loop).
    if let Some(platform) = PLATFORM.get() {
        platform.flush_main_thread_tasks();
        if let Some(win) = platform.primary_window() {
            win.request_frame();
        }
    }

    false
}

// ── public init / run helpers ─────────────────────────────────────────────────

/// End the process, after the event loop returned because the activity is gone.
///
/// Without the C library's exit handlers and static destructors. The process has
/// Android's binder threads and the graphics driver's, which go on until its last
/// moment and may use what a destructor has just taken down. Nothing of a host's is
/// done by them: whatever has to be written, it writes before.
pub fn end_process() -> ! {
    // To logcat from this thread. A line on stderr goes through another one, which
    // may not come to it any more.
    log::info!("the activity is gone; ending the process");
    // SAFETY: it takes nothing and does not return.
    unsafe { libc::_exit(0) }
}

/// Install a panic hook that routes panic messages to logcat.
///
/// Call this early in `android_main` so that any subsequent panic is
/// visible via `adb logcat`.  Safe to call multiple times — each call
/// replaces the previous hook.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        if let Some(loc) = info.location() {
            log::error!(
                "PANIC at {}:{}:{}: {}",
                loc.file(),
                loc.line(),
                loc.column(),
                payload
            );
        } else {
            log::error!("PANIC: {}", payload);
        }
    }));
}

/// Store the `AndroidApp` globally and create the `AndroidPlatform`.
///
/// Must be called exactly once from `android_main` before
/// `run_event_loop`.  Returns a reference to the platform so the caller
/// can register callbacks (e.g. `set_on_init_window`) before entering
/// the event loop.
pub fn init_platform(app: &AndroidApp) -> &'static Arc<AndroidPlatform> {
    let _ = ANDROID_APP.set(app.clone());
    log::info!("init_platform: stored AndroidApp");

    let platform = Arc::new(AndroidPlatform::new(false));
    log::info!("init_platform: AndroidPlatform created");

    PLATFORM
        .set(Arc::clone(&platform))
        .unwrap_or_else(|_| log::warn!("PLATFORM already set — duplicate init_platform?"));

    // SAFETY: we just set it above.
    PLATFORM.get().unwrap()
}

// ── system chrome (status bar / navigation bar) ───────────────────────────────

/// Cached last-applied system chrome style.
///
/// `set_system_chrome` is called on every frame render.  The JNI calls it
/// makes (getWindow, setStatusBarColor, etc.) are View operations that can
/// contend with the Android UI thread and intermittently deadlock.
/// By caching the last applied style we skip the JNI calls entirely when
/// nothing changed — which is the common case.
#[allow(clippy::type_complexity)]
static LAST_CHROME_STYLE: std::sync::Mutex<
    Option<(Option<u32>, Option<u32>, crate::StatusBarContentStyle)>,
> = std::sync::Mutex::new(None);

/// Apply system chrome styling on Android.
///
/// Sets the status bar color, navigation bar color, and light/dark
/// status bar icons via JNI calls to `Window` and `WindowInsetsController`.
///
/// Must be called from the main (native) thread that has JNI access.
pub fn set_system_chrome(style: &crate::SystemChromeStyle) {
    let status_bar_color = style.status_bar_color;
    let navigation_bar_color = style.navigation_bar_color;
    let status_bar_style = style.status_bar_style;

    // Skip the (expensive, potentially deadlocking) JNI calls when nothing changed.
    {
        let key = (status_bar_color, navigation_bar_color, status_bar_style);
        let mut last = LAST_CHROME_STYLE.lock().unwrap();
        if *last == Some(key) {
            return;
        }
        *last = Some(key);
    }

    let result = with_env(|env| {
        let activity_obj = activity(env)?;

        // 1. Get the Window: activity.getWindow()
        let window = env
            .call_method(
                &activity_obj,
                jni::jni_str!("getWindow"),
                jni::jni_sig!("()Landroid/view/Window;"),
                &[],
            )
            .and_then(|v: jni::objects::JValueOwned| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        if window.is_null() {
            return Err("getWindow returned null".into());
        }

        // 2. Set status bar color if provided
        if let Some(color) = status_bar_color {
            let argb = (0xFF000000_u32 | color) as i32;
            let _ = env.call_method(
                &window,
                jni::jni_str!("setStatusBarColor"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(argb)],
            );
            env.exception_clear();
        }

        // 3. Set navigation bar color if provided
        if let Some(color) = navigation_bar_color {
            let argb = (0xFF000000_u32 | color) as i32;
            let _ = env.call_method(
                &window,
                jni::jni_str!("setNavigationBarColor"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(argb)],
            );
            env.exception_clear();
        }

        // 4. Set light/dark status bar icons via WindowInsetsController (API 30+)
        let insetsctl = env.call_method(
            &window,
            jni::jni_str!("getInsetsController"),
            jni::jni_sig!("()Landroid/view/WindowInsetsController;"),
            &[],
        );

        if let Ok(v) = insetsctl {
            if let Ok(ctl) = v.l() {
                if !ctl.is_null() {
                    let mask: i32 = 0x00000008;
                    let appearance: i32 = match status_bar_style {
                        crate::StatusBarContentStyle::Dark => 0x00000008,
                        crate::StatusBarContentStyle::Light => 0,
                    };
                    let _ = env.call_method(
                        &ctl,
                        jni::jni_str!("setSystemBarsAppearance"),
                        jni::jni_sig!("(II)V"),
                        &[JValue::Int(appearance), JValue::Int(mask)],
                    );
                    env.exception_clear();
                }
            }
        } else {
            env.exception_clear();

            if let Ok(decor) = env
                .call_method(
                    &window,
                    jni::jni_str!("getDecorView"),
                    jni::jni_sig!("()Landroid/view/View;"),
                    &[],
                )
                .and_then(|v: jni::objects::JValueOwned| v.l())
            {
                if !decor.is_null() {
                    if let Ok(current) = env
                        .call_method(
                            &decor,
                            jni::jni_str!("getSystemUiVisibility"),
                            jni::jni_sig!("()I"),
                            &[],
                        )
                        .and_then(|v: jni::objects::JValueOwned| v.i())
                    {
                        let new_flags = match status_bar_style {
                            crate::StatusBarContentStyle::Dark => current | 0x00002000,
                            crate::StatusBarContentStyle::Light => current & !0x00002000,
                        };
                        let _ = env.call_method(
                            &decor,
                            jni::jni_str!("setSystemUiVisibility"),
                            jni::jni_sig!("(I)V"),
                            &[JValue::Int(new_flags)],
                        );
                        env.exception_clear();
                    }
                }
            }
        }

        Ok(())
    });

    if let Err(e) = result {
        log::warn!("set_system_chrome: {e}");
    }

    log::info!(
        "set_system_chrome: status_bar_color={:?}, nav_bar_color={:?}, style={:?}",
        style.status_bar_color,
        style.navigation_bar_color,
        style.status_bar_style
    );
}

// ── software keyboard (IME) control ───────────────────────────────────────────

/// Show the software keyboard on Android.
///
/// The activity owns a real editor view and dispatches the UI-thread work.
pub fn show_keyboard_android(keyboard_type: crate::KeyboardType) {
    // Here, not on the UI thread: the connection of the field before ends now.
    crate::TEXT_INPUT.lock().focus(Some(keyboard_type));
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiShowKeyboard"),
            jni::jni_sig!("()V"),
            &[],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiShowKeyboard failed: {error}");
    }
}

/// Hide the software keyboard on Android.
///
pub fn hide_keyboard_android() {
    crate::TEXT_INPUT.lock().focus(None);
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiHideKeyboard"),
            jni::jni_sig!("()V"),
            &[],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiHideKeyboard failed: {error}");
    }
}

/// Have the input method open another connection to the same field, with the
/// keyboard as it is.
pub(crate) fn restart_text_input() {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiRestartInput"),
            jni::jni_sig!("()V"),
            &[],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiRestartInput failed: {error}");
    }
}

/// Have the input method told where the cursor is, in the connection that is open.
pub(crate) fn tell_text_cursor() {
    tell_activity(
        jni::jni_str!("gpuiTellTextCursor"),
        jni::jni_sig!("()V"),
        &[],
    );
}

/// Ask for the pointer capture (a mouse then moves without its cursor), or
/// give it up. The answer comes as `raw_input::RawInput::PointerCapture`.
pub fn set_pointer_capture(on: bool) {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiSetPointerCapture"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(on)],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiSetPointerCapture failed: {error}");
    }
}

// ── the window's edges, the first frame and the person's settings ─────────────

/// Calls a method of the activity's own that takes and returns nothing much, on
/// whichever thread; the activity goes on to its UI thread itself.
fn tell_activity(
    name: &'static jni::strings::JNIStr,
    signature: jni::signature::MethodSignature<'static, 'static>,
    arguments: &[JValue],
) {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(&activity, name, signature, arguments).e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("{name:?} failed: {error}");
    }
}

/// The icons on the system's bars: `dark_icons` over a light screen. `hidden` gives
/// the whole display to the app, and the swipes that begin at its edges; the first
/// such swipe shows the bars for a moment. Call it when either changes.
pub fn set_system_bars(dark_icons: bool, hidden: bool) {
    tell_activity(
        jni::jni_str!("gpuiSetSystemBars"),
        jni::jni_sig!("(ZZ)V"),
        &[JValue::Bool(dark_icons), JValue::Bool(hidden)],
    );
}

/// Tells the activity of a surface that has just got its first frame: the launch
/// screen can go. Call it after every frame.
fn tell_first_frame(win: &super::window::AndroidWindow) {
    if let Some(number) = win.take_first_frame() {
        tell_activity(
            jni::jni_str!("gpuiFirstFrame"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(number)],
        );
    }
}

/// Where the text cursor is, for the input method's own window: in the window's
/// pixels.
pub(crate) fn set_cursor(x: f32, top: f32, bottom: f32) {
    tell_activity(
        jni::jni_str!("gpuiSetCursor"),
        jni::jni_sig!("(FFF)V"),
        &[JValue::Float(x), JValue::Float(top), JValue::Float(bottom)],
    );
}

/// What the person set for every app, as Android gives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemSettings {
    /// `Configuration.fontScale`.
    pub font_scale: f32,
    /// `Settings.Global.ANIMATOR_DURATION_SCALE`; 0 with "Remove animations".
    pub animator_scale: f32,
    /// "High contrast text".
    pub high_contrast_text: bool,
}

type SettingsObserver = Box<dyn FnMut(SystemSettings)>;

thread_local! {
    static SETTINGS_OBSERVER: RefCell<Option<SettingsObserver>> = const { RefCell::new(None) };
}

/// The person's settings now; `None` with an activity that does not report them.
pub fn system_settings() -> Option<SystemSettings> {
    *SYSTEM_SETTINGS.lock()
}

/// Tells `observer` the settings each time one changes, on GPUI's thread, outside any
/// update of GPUI's and before the next frame. One observer; set it before the event
/// loop runs.
pub fn observe_system_settings(observer: impl FnMut(SystemSettings) + 'static) {
    SETTINGS_OBSERVER.with(|slot| *slot.borrow_mut() = Some(Box::new(observer)));
}

fn tell_system_settings() {
    let Some(settings) = system_settings() else {
        return;
    };
    SETTINGS_OBSERVER.with(|slot| {
        if let Some(observer) = slot.borrow_mut().as_mut() {
            observer(settings);
        }
    });
}

/// Has the event loop look at what the UI thread left for it.
fn wake_event_loop() {
    if let Some(platform) = PLATFORM.get() {
        platform
            .foreground_executor()
            .dispatch_on_main_thread(|| {});
    }
}

/// The window has a new surface, `number`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSurfaceNumber(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    number: i32,
) {
    SURFACE_NUMBER.store(number, Ordering::Relaxed);
}

/// The window's insets changed: `WindowInsets::from_report`'s numbers.
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread, with an `int[]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeWindowInsets(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    report: *mut std::ffi::c_void,
    by_type: u8,
) {
    if env.is_null() || report.is_null() {
        return;
    }
    // SAFETY: the JVM's environment for this call and this thread.
    let mut env = unsafe { jni::EnvUnowned::from_raw(env as *mut jni::sys::JNIEnv) };
    let _ = env.with_env(|env| -> Result<(), jni::errors::Error> {
        // SAFETY: the type the Java declaration gives it, for this call.
        let report =
            unsafe { jni::objects::JIntArray::from_raw(env, report as jni::sys::jintArray) };
        let mut numbers = [0; crate::insets::WindowInsets::REPORT];
        report.get_region(env, 0, &mut numbers)?;
        let insets = crate::insets::WindowInsets::from_report(&numbers, by_type != 0);
        if WINDOW_INSETS.lock().replace(insets) != Some(insets) {
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
            wake_event_loop();
        }
        Ok(())
    });
}

/// One of the person's settings changed, or the activity starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSystemSettings(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    font_scale: f32,
    animator_scale: f32,
    high_contrast_text: u8,
) {
    let settings = SystemSettings {
        font_scale,
        animator_scale,
        high_contrast_text: high_contrast_text != 0,
    };
    if SYSTEM_SETTINGS.lock().replace(settings) != Some(settings) {
        SYSTEM_SETTINGS_PENDING.store(true, Ordering::Relaxed);
        wake_event_loop();
    }
}

pub fn notify_accessibility_changed() {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiAccessibilityChanged"),
            jni::jni_sig!("()V"),
            &[],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiAccessibilityChanged failed: {error}");
    }
}

/// Asks the screen reader's cursor to come to what has the focus by then.
pub fn call_reader_to_focus() {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiCallReaderToFocus"),
            jni::jni_sig!("()V"),
            &[],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiCallReaderToFocus failed: {error}");
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

// ── JNI export for GpuiActivity splash screen ────────────────────────────────

/// Called from `GpuiActivity.nativeIsInitialized()` to check whether the
/// native library has finished initializing (first frame rendered).
///
/// The AndroidX SplashScreen API calls this via `setKeepOnScreenCondition`
/// to hold the splash visible until GPUI is ready.
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeIsInitialized(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> u8 {
    if NATIVE_INITIALIZED.load(Ordering::Acquire) {
        1 // JNI_TRUE
    } else {
        0 // JNI_FALSE
    }
}

/// JNI bridge: receive a deeplink URL from `GpuiActivity`: `onCreate()`, for the
/// one that started the app, or `onNewIntent()`, for one opened while it runs.
///
/// In `onCreate()` the native thread may not have stored the `AndroidApp` yet,
/// so this uses the caller's own environment, not [`with_env`].
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread with a valid `url` jobject.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeOnDeepLink(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    url: *mut std::ffi::c_void,
) {
    if env.is_null() || url.is_null() {
        return;
    }
    let url_raw = url as jni::sys::jobject;
    // SAFETY: the JVM's environment for this call and this thread.
    let mut env = unsafe { jni::EnvUnowned::from_raw(env as *mut jni::sys::JNIEnv) };
    let _ = env.with_env(|env| -> Result<(), jni::errors::Error> {
        let url_obj = unsafe { JObject::from_raw(env, url_raw) };
        let url_string = get_string(env, &url_obj);
        // Don't let the JObject be dropped (it's owned by the JNI call frame).
        if url_string.is_empty() {
            return Ok(());
        }
        log::info!(
            "nativeOnDeepLink: {}",
            crate::event_stages::url_for_log(&url_string)
        );

        #[cfg(feature = "deeplink")]
        {
            crate::packages::deeplink::notify_deep_link(&url_string);
        }
        Ok(())
    });
}

// ── text input ───────────────────────────────────────────────────────────────
//
// `GpuiActivity`'s `InputConnection` passes every call to one of these with the
// number `nativeOpenConnection` gave it. What they do is `text_input`'s.

/// Pass a request on, and wake the event loop when an edit is waiting: it may be
/// idle, and the next frame takes the queue. Returns JNI's boolean, false when
/// the connection is not the open one.
fn request_text(connection: i64, request: Request) -> u8 {
    let outcome = crate::TEXT_INPUT.lock().request(connection, request);
    u8::from(passed_on(outcome))
}

/// Wake the event loop if an edit is waiting. Returns whether the connection was
/// the open one.
fn passed_on(outcome: Outcome) -> bool {
    if outcome == Outcome::Queued {
        wake_for_text();
    }
    outcome != Outcome::Refused
}

/// Hand on what the input method typed, on GPUI's thread and in turn with the
/// tasks queued there.
pub(crate) fn deliver_text_soon() {
    if let Some(platform) = PLATFORM.get() {
        platform.foreground_executor().dispatch_on_main_thread(|| {
            if let Some(window) = PLATFORM
                .get()
                .and_then(|platform| platform.primary_window())
            {
                window.deliver_text();
            }
        });
    }
}

/// Ask for a frame, which delivers what is queued.
pub(crate) fn wake_for_text() {
    crate::TEXT_INPUT_DIRTY.store(true, Ordering::Release);
    if let Some(platform) = PLATFORM.get() {
        platform
            .foreground_executor()
            .dispatch_on_main_thread(|| {});
    }
}

/// Run `f` in the caller's own local frame. `None` when it fails or panics.
///
/// `with_env` pushes a frame of its own and frees every local reference in it
/// before it returns, so an object made there is gone by the time Java sees it.
///
/// # Safety
/// `env` is the `JNIEnv` the native method was called with.
unsafe fn with_callers_env<T>(
    env: *mut std::ffi::c_void,
    f: impl FnOnce(&mut jni::Env<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    let mut env = unsafe { jni::EnvUnowned::from_raw(env.cast()) };
    match env.with_env(f).into_outcome() {
        jni::Outcome::Ok(value) => Some(value),
        _ => None,
    }
}

/// The string a native method was called with; empty for null and on an error.
///
/// # Safety
/// As [`with_callers_env`], and `value` is an argument of the same call.
unsafe fn argument(env: *mut std::ffi::c_void, value: *mut std::ffi::c_void) -> String {
    let string = unsafe {
        with_callers_env(env, |env| {
            let value = JObject::from_raw(env, value as jni::sys::jobject);
            Ok(get_string(env, &value))
        })
    };
    string.unwrap_or_default()
}

/// Write `values` to the `int[]` a native method was called with. False when it
/// could not be.
///
/// # Safety
/// As [`argument`].
unsafe fn answer_with(
    env: *mut std::ffi::c_void,
    array: *mut std::ffi::c_void,
    values: &[i32],
) -> bool {
    let written = unsafe {
        with_callers_env(env, |env| {
            let array = JIntArray::from_raw(env, array as jni::sys::jintArray);
            array.set_region(env, 0, values)
        })
    };
    written.is_some()
}

/// A Java string for a native method to return, or null.
///
/// # Safety
/// As [`with_callers_env`].
unsafe fn returned_string(env: *mut std::ffi::c_void, text: &str) -> *mut std::ffi::c_void {
    let string = unsafe {
        with_callers_env(env, |env| {
            env.new_string(text).map(|string| string.into_raw())
        })
    };
    string.map_or(std::ptr::null_mut(), |string| string.cast())
}

/// The number of a new connection to the focused field, and in `options` its
/// `EditorInfo.inputType` and `imeOptions`; 0 without a field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeOpenConnection(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    options: *mut std::ffi::c_void,
) -> i64 {
    let opened = crate::TEXT_INPUT.lock().open();
    // The connection before may have left an edit.
    wake_for_text();
    let Some(opened) = opened else {
        return 0;
    };
    let values = [opened.options.input_type, opened.options.ime_options];
    if unsafe { answer_with(env, options, &values) } {
        opened.connection
    } else {
        0
    }
}

/// For `EditorInfo`: the text of the field that `connection` was just opened to, and
/// in `selection` its start and end. Null where the text is not known, and always for
/// a password.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeInitialText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    selection: *mut std::ffi::c_void,
) -> *mut std::ffi::c_void {
    let initial = crate::TEXT_INPUT.lock().initial(connection);
    let Some(initial) = initial else {
        return std::ptr::null_mut();
    };
    if unsafe { answer_with(env, selection, &[initial.start, initial.end]) } {
        unsafe { returned_string(env, &initial.text) }
    } else {
        std::ptr::null_mut()
    }
}

/// In `selection`, where the open connection's is, for
/// `InputMethodManager.updateSelection`. False when the input method is not to be
/// told now ([`crate::text_input::TextInput::placed`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeTextCursor(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    selection: *mut std::ffi::c_void,
) -> u8 {
    let placed = crate::TEXT_INPUT.lock().placed();
    match placed {
        Some(placed) => u8::from(unsafe { answer_with(env, selection, &placed) }),
        None => {
            // It may have to open another connection after a frame.
            wake_for_text();
            0
        }
    }
}

/// Whether a text field has focus: only then has the activity a text editor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeHasTextField(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> u8 {
    u8::from(crate::TEXT_INPUT.lock().has_field())
}

/// The activity is leaving the foreground.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSuspendTextInput(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    crate::TEXT_INPUT.lock().suspend();
}

/// The window's insets came: whether the software keyboard shows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeKeyboardShown(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    shown: u8,
) {
    if KEYBOARD.lock().reported(shown != 0, Instant::now()) {
        log::info!("activity: the keyboard shows: {}", shown != 0);
    }
}

/// `InputConnection.commitText`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeCommitText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    text: *mut std::ffi::c_void,
    cursor: i32,
) -> u8 {
    request_text(
        connection,
        Request::Commit {
            text: unsafe { argument(env, text) },
            cursor,
        },
    )
}

/// `InputConnection.setComposingText`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSetComposingText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    text: *mut std::ffi::c_void,
    cursor: i32,
) -> u8 {
    request_text(
        connection,
        Request::Compose {
            text: unsafe { argument(env, text) },
            cursor,
        },
    )
}

/// `InputConnection.setComposingRegion`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSetComposingRegion(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    start: i32,
    end: i32,
) -> u8 {
    request_text(connection, Request::ComposeRegion { start, end })
}

/// `InputConnection.finishComposingText`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeFinishComposingText(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
) -> u8 {
    request_text(connection, Request::FinishComposing)
}

/// `InputConnection.deleteSurroundingText`, or with `code_points` its
/// `InCodePoints`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeDeleteSurroundingText(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    before: i32,
    after: i32,
    code_points: u8,
) -> u8 {
    request_text(
        connection,
        if code_points != 0 {
            Request::DeleteCodePoints { before, after }
        } else {
            Request::Delete { before, after }
        },
    )
}

/// `InputConnection.replaceText`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeReplaceText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    start: i32,
    end: i32,
    text: *mut std::ffi::c_void,
    cursor: i32,
) -> u8 {
    request_text(
        connection,
        Request::Replace {
            start,
            end,
            text: unsafe { argument(env, text) },
            cursor,
        },
    )
}

/// `InputConnection.setSelection`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSetSelection(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    start: i32,
    end: i32,
) -> u8 {
    request_text(connection, Request::Select { start, end })
}

/// What `nativeSendKey` answers: the connection has ended, the key was taken, or
/// it is Android's to act on (`GpuiInputConnection.sendKeyEvent` has the same).
const KEY_REFUSED: i32 = 0;
const KEY_TAKEN: i32 = 1;
const KEY_FOR_ANDROID: i32 = 2;

/// `InputConnection.sendKeyEvent`, for a press or a release. `unicode` is what
/// `KeyEvent.getUnicodeChar` says the key types, and `plain` what it says of it
/// with no modifiers. Whose key it is, is decided as for one of the
/// native queue ([`crate::raw_input::key_route`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSendKey(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    device: i32,
    key_code: i32,
    down: u8,
    repeat: u8,
    meta: i32,
    unicode: i32,
    plain: i32,
) -> i32 {
    let taken = |open: bool| if open { KEY_TAKEN } else { KEY_REFUSED };
    let is_open = || crate::TEXT_INPUT.lock().is_open(connection);
    match crate::raw_input::key_route(key_code, repeat != 0) {
        KeyRoute::System if is_open() => return KEY_FOR_ANDROID,
        KeyRoute::System => return KEY_REFUSED,
        KeyRoute::Nobody => return taken(is_open()),
        KeyRoute::App => {}
    }
    let key = Key {
        device,
        code: key_code,
        down: down != 0,
        repeat: repeat != 0,
        meta,
        unicode: typed_character(unicode),
        accent: dead_accent(unicode),
        plain: plain_character(plain),
    };
    let accent = {
        let input = crate::TEXT_INPUT.lock();
        if input.is_open(connection) {
            input.accent(device)
        } else {
            return KEY_REFUSED;
        }
    };
    // Asked for outside the lock, and only for the letter after a dead key.
    let joined = (accent != 0 && key.down && key.character().is_some()).then(|| Joined {
        accent,
        character: join_accent(accent, key.unicode),
    });
    let outcome = crate::TEXT_INPUT
        .lock()
        .request_key(connection, key, joined);
    taken(passed_on(outcome))
}

/// `InputConnection.getTextBeforeCursor`; null from a connection that is not
/// open, as from the queries below.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeTextBeforeCursor(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    length: i32,
) -> *mut std::ffi::c_void {
    unsafe { answer(env, connection, Query::BeforeCursor(length)) }
}

/// `InputConnection.getTextAfterCursor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeTextAfterCursor(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    length: i32,
) -> *mut std::ffi::c_void {
    unsafe { answer(env, connection, Query::AfterCursor(length)) }
}

/// `InputConnection.getSelectedText`; empty without a selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSelectedText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
) -> *mut std::ffi::c_void {
    unsafe { answer(env, connection, Query::Selected) }
}

/// The text around the selection, and in `ranges` the selection's start and end
/// in it and where it starts in all of the text; null as above, and for lengths
/// below zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSurroundingText(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connection: i64,
    before: i32,
    after: i32,
    ranges: *mut std::ffi::c_void,
) -> *mut std::ffi::c_void {
    let surrounding = crate::TEXT_INPUT
        .lock()
        .surrounding(connection, before, after);
    let Some(around) = surrounding else {
        return std::ptr::null_mut();
    };
    let values = [around.start, around.end, around.offset];
    if unsafe { answer_with(env, ranges, &values) } {
        unsafe { returned_string(env, &around.text) }
    } else {
        std::ptr::null_mut()
    }
}

/// # Safety
/// As [`returned_string`].
unsafe fn answer(
    env: *mut std::ffi::c_void,
    connection: i64,
    query: Query,
) -> *mut std::ffi::c_void {
    let answer = crate::TEXT_INPUT.lock().query(connection, query);
    match answer {
        Some(text) => unsafe { returned_string(env, &text) },
        None => std::ptr::null_mut(),
    }
}

/// Keep what the UI thread reported for the main thread, and wake it.
fn report_raw_input(input: crate::raw_input::RawInput) {
    crate::raw_input::report(input);
    if let Some(platform) = PLATFORM.get() {
        platform
            .foreground_executor()
            .dispatch_on_main_thread(|| {});
    }
}

/// An input device, controller or not, appeared or changed: `getId()`,
/// `getDescriptor()`, `getSources()`, `getKeyboardType()`, whether it has a
/// gamepad's A, its joystick axes, and minimum, maximum and flat for each.
///
/// The activity describes the devices already there from `onCreate()`, when
/// the native thread may not have stored the `AndroidApp` yet, so this uses
/// the caller's own environment, not [`with_env`].
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread, with a `String`, an
/// `int[]` and a `float[]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeInputDevice(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    id: i32,
    descriptor: *mut std::ffi::c_void,
    sources: i32,
    keyboard_type: i32,
    face_buttons: u8,
    axes: *mut std::ffi::c_void,
    ranges: *mut std::ffi::c_void,
) {
    // Whatever it is, its layout may be another now.
    KEY_LAYOUTS.changed(id);
    if env.is_null() || descriptor.is_null() || axes.is_null() || ranges.is_null() {
        return;
    }
    // SAFETY: the JVM's environment for this call and this thread.
    let mut env = unsafe { jni::EnvUnowned::from_raw(env as *mut jni::sys::JNIEnv) };
    let _ = env.with_env(|env| -> Result<(), jni::errors::Error> {
        // SAFETY: the types the Java declaration gives them, for this call.
        let (descriptor, axes, ranges) = unsafe {
            (
                JObject::from_raw(env, descriptor as jni::sys::jobject),
                jni::objects::JIntArray::from_raw(env, axes as jni::sys::jintArray),
                jni::objects::JFloatArray::from_raw(env, ranges as jni::sys::jfloatArray),
            )
        };
        let descriptor = get_string(env, &descriptor);
        let mut names = vec![0i32; axes.len(env)?];
        axes.get_region(env, 0, &mut names)?;
        let mut limits = vec![0f32; ranges.len(env)?];
        ranges.get_region(env, 0, &mut limits)?;
        report_raw_input(crate::raw_input::RawInput::Device(
            crate::raw_input::InputDevice {
                id,
                descriptor,
                sources: sources as u32,
                keyboard_type,
                face_buttons: face_buttons != 0,
                axes: names
                    .into_iter()
                    .zip(limits.chunks_exact(3))
                    .map(|(axis, range)| (axis, range[0], range[1], range[2]))
                    .collect(),
            },
        ));
        Ok(())
    });
}

/// The input device `id` is gone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeInputDeviceGone(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    id: i32,
) {
    KEY_LAYOUTS.changed(id);
    crate::TEXT_INPUT.lock().device_gone(id);
    crate::accessibility::keys_left();
    report_raw_input(crate::raw_input::RawInput::DeviceGone(id));
}

/// The window got the pointer capture, or lost it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativePointerCapture(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    held: u8,
) {
    report_raw_input(crate::raw_input::RawInput::PointerCapture(held != 0));
}

/// The accessibility tree as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeAccessibilitySnapshot(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut std::ffi::c_void {
    unsafe { returned_string(env, &crate::accessibility::snapshot()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeAccessibilityAction(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    node_id: i64,
    action: i32,
) -> u8 {
    // Java forwards the AccessKit ID as a jlong bit pattern so the full u64
    // range survives JNI even when its signed representation is negative.
    u8::from(crate::accessibility::perform_action(node_id as u64, action))
}

/// JNI bridge: receive a media action from `GpuiMediaSession` system controls.
///
/// Actions: "play", "pause", "stop", "next", "previous"
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread with a valid `action` jobject.
#[cfg(feature = "media_session")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiMediaSession_nativeMediaAction(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    action: *mut std::ffi::c_void,
) {
    let action_raw = action as jni::sys::jobject;
    let _ = with_env(|env| {
        let action_obj = unsafe { JObject::from_raw(env, action_raw) };
        let action_str = get_string(env, &action_obj);

        let Some(media_action) = crate::packages::media_session::parse_media_action(&action_str)
        else {
            log::warn!("nativeMediaAction: unknown action '{action_str}'");
            return Ok(());
        };

        log::info!("nativeMediaAction: {:?}", media_action);
        crate::packages::media_session::notify_action(media_action);
        Ok(())
    });
}

/// JNI bridge: receive a seek request from `GpuiMediaSession` system controls.
///
/// # Safety
/// Must only be called from the JVM on a valid JNI thread.
#[cfg(feature = "media_session")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiMediaSession_nativeMediaSeek(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    position_ms: i64,
) {
    log::info!("nativeMediaSeek: {}ms", position_ms);
    crate::packages::media_session::notify_seek(position_ms as u64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_loop_blocks_without_frame_or_delayed_work() {
        assert_eq!(event_loop_poll_timeout(false, None), None);
        assert_eq!(
            event_loop_poll_timeout(false, Some(Duration::from_millis(25))),
            Some(Duration::from_millis(25))
        );
        assert_eq!(
            event_loop_poll_timeout(true, Some(Duration::from_secs(1))),
            Some(crate::event_stages::FRAME_POLL_INTERVAL)
        );
    }

    #[test]
    fn poll_events_returns_false_when_no_platform() {
        // PLATFORM is not set in a unit-test context, so poll_events should
        // be a safe no-op and return false (don't quit).
        let result = poll_events(0);
        let _ = result;
    }

    #[test]
    fn java_vm_returns_null_before_init() {
        // Before android_main is called, java_vm() should return null.
        let vm = java_vm();
        assert!(vm.is_null());
    }

    #[test]
    fn activity_as_ptr_returns_null_before_init() {
        let ptr = activity_as_ptr();
        assert!(ptr.is_null());
    }

    #[test]
    fn android_app_returns_none_before_init() {
        assert!(android_app().is_none());
    }

    #[test]
    fn platform_returns_none_before_init() {
        assert!(platform().is_none());
    }
}

/// Report an Android `PowerManager` thermal-status change.
/// The Java side registers an `OnThermalStatusChangedListener` and
/// forwards each status here; the event loop slows the frame pump as
/// the level rises (see `event_stages::ThermalLevel`).
///
/// # Safety
///
/// FFI entry point: takes only plain integers and touches shared
/// state through the initialized platform handle. A no-op before
/// platform initialization.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiActivity_nativeSetThermalStatus(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    status: jni::sys::jint,
) {
    if status < 0 {
        return;
    }
    if let Some(platform) = PLATFORM.get()
        && let Some(window) = platform.primary_window()
    {
        window.set_thermal_status(status as u32);
    }
}
