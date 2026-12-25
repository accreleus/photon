//! The Android backend of the platform layer (`crate::platform`), for the `NativeActivity` host in
//! `android/` (GPUI's window through the toolkit's `gpui-android`, ADR-0008). Compiled with
//! `cfg(photon_android)` (the `android` targets).
//!
//! What Android has today:
//!
//! - the form: a phone or a tablet, by the display's smallest width ([`form_for`]), in the
//!   device's own words ("this phone", "this tablet", "Android": `device::Form`);
//! - device facts: Android's version and the display, read by the host ([`DeviceInfo::new`]);
//! - list file I/O: `platform::unix_fs`, in the app's private directories, which the host names
//!   once at start-up ([`set_directories`]; `platform::app_dirs`): Android sets no `HOME`;
//! - secure storage: a sealed file per item, under a key of the Android Keystore that the host
//!   reaches ([`secure_vault`], `platform::android_vault`);
//! - the wake assertion: `FLAG_KEEP_SCREEN_ON` through the host's switch, held while a stream
//!   plays ([`WakeAssertion`]);
//! - frame pacing: a timer on GPUI's executors at the requested rate ([`Video`]);
//! - drop shadows: none ([`draws_shadows`]), the same `gpui_wgpu` as iOS and Linux.
//!
//! What Android does not have yet. Each is an explicit "not yet" here, never the stub's, so the
//! slice that brings it (ADR-0008's A2 to A6) replaces it in this file:
//!
//! - video: no surface ([`Video`]), and no media engine, so nothing decodes
//!   ([`DeviceInfo::decoders`]) and the library offers no Launch outside a `fake-engine`
//!   run that is seeded or was launched to use the fake engine;
//! - game input: none ([`Input`]), so the on-screen pad and touch on the picture reach no game;
//! - gamepads: none ([`Gamepads`], [`connected_gamepads`]);
//! - audio and mic devices: no choice of either ([`audio`]);
//! - accessibility settings: the defaults ([`reduce_motion`], [`high_contrast`],
//!   [`system_text_scale`]);
//! - split screen, and a window that changes form: the activity is not resizable (`gradle/`'s
//!   manifest), so the display and the form are read once, when the window opens;
//! - menus: none ([`install_menus`]);
//! - glass: no blur, so every surface is `glass-fallback`, the plain tint ([`blur_available`]);
//! - the PyroWave decoder: none, so WebRTC only ([`pyrowave_decoder`]).

use quasar_client_core::storage::VaultNaming;
use quasar_client_core::timing::Duration;
use std::any::Any;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gpui::{Bounds, Pixels, Window};
use quasar_client_core::input::GamepadSnapshot;
use quasar_client_core::media_candidate::NativeSurface;

use crate::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use crate::model::{Device, Rect, VideoSurface};

/// Game input: not yet. Nothing on the picture or the on-screen pad reaches the game.
///
/// TODO(Android, A2): core's router fed by touch (`model::touch`, as `apple_mobile::Input`), the
/// pads, and a hardware keyboard and mouse.
pub use crate::model::platform::NoGameInput as Input;

pub use super::unix_fs as fs;

/// The backend's name, for logs.
pub const NAME: &str = "android";

// --- the app's directories ----------------------------------------------------------------------

/// The app's private directories, as the host read them from the activity.
#[derive(Debug, Clone)]
struct Directories {
    files: PathBuf,
    cache: PathBuf,
    no_backup: Option<PathBuf>,
}

static DIRECTORIES: OnceLock<Directories> = OnceLock::new();

/// Where the app keeps its files: `Context.getFilesDir()`, `Context.getCacheDir()` and, for the
/// vault alone, `Context.getNoBackupFilesDir()` (without one, no secret is kept). The host calls it
/// once, before anything opens storage; `platform::app_dirs` has no directory until then, and later
/// calls change nothing.
pub fn set_directories(files: &Path, cache: &Path, no_backup: Option<&Path>) {
    let _ = DIRECTORIES.set(Directories {
        files: files.to_owned(),
        cache: cache.to_owned(),
        no_backup: no_backup.map(Path::to_owned),
    });
}

/// The app's files directory, once the host has named it.
pub(super) fn files_dir() -> Option<&'static Path> {
    DIRECTORIES.get().map(|directories| &*directories.files)
}

/// The app's cache directory, once the host has named it.
pub(super) fn cache_dir() -> Option<&'static Path> {
    DIRECTORIES.get().map(|directories| &*directories.cache)
}

// --- video and frame pacing ---------------------------------------------------------------------

/// No video yet: [`VideoSurface::show_at`] never answers a surface. Its display link is a timer on
/// GPUI's executors.
///
/// TODO(Android, A5): a `SurfaceView` under a transparent GPUI surface, paced by `AChoreographer`.
pub struct Video {
    foreground: gpui::ForegroundExecutor,
    background: gpui::BackgroundExecutor,
}

impl Video {
    pub fn new(cx: &gpui::App) -> Self {
        Video {
            foreground: cx.foreground_executor().clone(),
            background: cx.background_executor().clone(),
        }
    }
}

impl VideoSurface for Video {
    fn set_visible(&self, _: bool) {}

    fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
        None
    }

    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(())
    }

    /// `tick` every `1 / fps` seconds on the UI thread until the handle (the task) is dropped.
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let period = Duration::from_secs_f32(1.0 / fps.max(1.0));
        let background = self.background.clone();
        Box::new(self.foreground.spawn(async move {
            loop {
                background.timer(period).await;
                tick();
            }
        }))
    }
}

// --- device facts --------------------------------------------------------------------------------

pub use super::android_rules::form_for;

/// What the host read of the device, and what the screens call it.
pub struct DeviceInfo {
    facts: DeviceFacts,
    form: Form,
    seeded: bool,
    synthetic_decoders: bool,
}

impl DeviceInfo {
    pub fn new(facts: DeviceFacts, form: Form) -> Self {
        DeviceInfo {
            facts,
            form,
            seeded: false,
            synthetic_decoders: false,
        }
    }

    /// The model is over fixture capabilities (a debug seed): nothing this device says of itself
    /// leaves the process.
    pub fn seeded(self, seeded: bool) -> Self {
        DeviceInfo { seeded, ..self }
    }

    /// Claim decoders for the fake engine without a seed: a debug run against `fake-quasar`, which
    /// the host asks for only when the launch did (`photon.fake_engine`). Without the `fake-engine`
    /// feature it changes nothing.
    pub fn synthetic_decoders(self, synthetic_decoders: bool) -> Self {
        DeviceInfo {
            synthetic_decoders,
            ..self
        }
    }
}

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        Some(self.facts.clone())
    }

    /// Nothing, but in a seeded run of a fake-engine build (`android_rules::decoders` says why), or
    /// one launched to be tested against `fake-quasar` ([`DeviceInfo::synthetic_decoders`]).
    ///
    /// TODO(Android, A5): MediaCodec through core's GStreamer engine (`gstreamer-android`).
    fn decoders(&self) -> Decoders {
        super::android_rules::decoders(
            cfg!(feature = "fake-engine"),
            self.seeded || self.synthetic_decoders,
        )
    }

    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        pyrowave_decoder()
    }

    fn form(&self) -> Form {
        self.form
    }
}

// --- gamepads -----------------------------------------------------------------------------------

/// No controllers yet.
///
/// TODO(Android, A2): `InputDevice` and joystick `MotionEvent`s, one `GamepadSnapshot` per device
/// with a stable id (amendment 80's numbering stays core's).
#[derive(Debug, Default)]
pub struct Gamepads;

impl Gamepads {
    pub fn poll(&mut self) -> Vec<GamepadSnapshot> {
        Vec::new()
    }
}

pub fn connected_gamepads() -> usize {
    0
}

// --- secure storage -----------------------------------------------------------------------------

pub use super::android_vault::{Keystore, KeystoreVault as SecureVault, Look};
/// What [`Keystore::open`] answers in, for the host that implements it.
pub use zeroize::Zeroizing;

static KEYSTORE: OnceLock<Arc<dyn Keystore>> = OnceLock::new();

/// The Android Keystore, as the host reaches it. The host calls it once, before anything opens
/// storage; until then, or if it never does, [`secure_vault`] refuses every secret.
pub fn set_keystore(keystore: Arc<dyn Keystore>) {
    let _ = KEYSTORE.set(keystore);
}

/// This build's vault, with one line in the log saying where secrets go, or that none is kept.
pub fn secure_vault(naming: VaultNaming) -> SecureVault {
    let no_backup = DIRECTORIES
        .get()
        .and_then(|directories| directories.no_backup.as_deref());
    let vault = SecureVault::new(naming, no_backup, KEYSTORE.get().cloned());
    match vault.refusal() {
        None => crate::log_line!("photon: secrets are sealed by the Android Keystore"),
        Some(why) => crate::log_line!("photon: WARNING: no secret is kept: {why}"),
    }
    vault
}

// --- the wake lock ------------------------------------------------------------------------------

/// Sets or clears `FLAG_KEEP_SCREEN_ON` on the activity's window.
type KeepScreenOn = Box<dyn Fn(bool)>;

thread_local! {
    static KEEP_SCREEN_ON: RefCell<Option<KeepScreenOn>> = const { RefCell::new(None) };
    /// The flag's holds: set while any is out.
    static SCREEN_HOLDS: RefCell<crate::awake::SharedSwitch> =
        RefCell::new(crate::awake::SharedSwitch::default());
}

/// The host's switch, given once on GPUI's thread when the view is created ([`WakeAssertion`] uses
/// it there). It must reach the window on Android's UI thread.
pub fn set_keep_screen_on(switch: impl Fn(bool) + 'static) {
    KEEP_SCREEN_ON.with(|slot| *slot.borrow_mut() = Some(Box::new(switch)));
}

/// The display-sleep assertion: `FLAG_KEEP_SCREEN_ON`, which holds only while the window shows. The
/// flag is the window's, one for every holder, so the holds are counted (`awake::SharedSwitch`): it
/// is set with the first and cleared with the last.
#[derive(Debug, Default)]
pub struct WakeAssertion;

impl crate::awake::AssertionApi for WakeAssertion {
    fn take(&mut self, _: &str) -> Result<u32, String> {
        KEEP_SCREEN_ON.with(|switch| {
            let switch = switch.borrow();
            let switch = switch
                .as_ref()
                .ok_or_else(|| "the host gave no keep-screen-on switch".to_owned())?;
            let (id, turn_on) = SCREEN_HOLDS.with(|holds| holds.borrow_mut().take());
            if turn_on {
                switch(true);
            }
            Ok(id)
        })
    }

    fn release(&mut self, id: u32) {
        let turn_off = SCREEN_HOLDS.with(|holds| holds.borrow_mut().release(id));
        if turn_off {
            KEEP_SCREEN_ON.with(|switch| {
                if let Some(switch) = switch.borrow().as_ref() {
                    switch(false);
                }
            });
        }
    }
}

// --- the rest: not yet --------------------------------------------------------------------------

/// Audio and mic devices: no choice of either yet, and no stream plays sound without an engine.
///
/// TODO(Android, A5).
pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    Arc::new(crate::model::audio::NoAudio)
}

/// Menus: none; every action is reached in the window.
pub fn install_menus(_: &mut gpui::App, _: Vec<gpui::Menu>) {}

/// Reduced motion: not read yet (`Settings.Global.ANIMATOR_DURATION_SCALE`).
///
/// TODO(Android).
pub fn reduce_motion() -> bool {
    false
}

/// High contrast: not read yet.
///
/// TODO(Android).
pub fn high_contrast() -> crate::design::Contrast {
    crate::design::Contrast::default()
}

/// The system's font scale: not read yet (`Configuration.fontScale`).
///
/// TODO(Android).
pub fn system_text_scale() -> f32 {
    1.0
}

/// No drop shadows: gpui-android renders through the pinned `gpui_wgpu`, whose shadow pipeline
/// draws them wrong (`apple_mobile::draws_shadows` says how).
pub fn draws_shadows() -> bool {
    false
}

/// No blur yet: glass is drawn as `glass-fallback`, the plain tinted look (`glass::look`).
pub fn blur_available() -> bool {
    false
}

/// The tint alone (reached only if the blur is ever turned on before it exists here).
pub fn paint_glass(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    super::tint::paint_tint(style, painted, window);
}

/// The PyroWave decoder: not yet (core's is Metal), so every session streams over WebRTC once an
/// engine is linked at all.
pub fn pyrowave_decoder() -> PyroWaveDecoder {
    PyroWaveDecoder::NotYet
}
