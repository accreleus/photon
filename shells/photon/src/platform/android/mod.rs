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
//! - frame pacing: a timer on GPUI's executors at the requested rate ([`Video`]);
//! - drop shadows: none ([`draws_shadows`]), the same `gpui_wgpu` as iOS and Linux.
//!
//! What Android does not have yet. Each is an explicit "not yet" here, never the stub's, so the
//! slice that brings it (ADR-0008's A2 to A6) replaces it in this file:
//!
//! - video: no surface ([`Video`]), and no media engine, so nothing decodes
//!   ([`DeviceInfo::decoders`]) and the library offers no Launch outside a `fake-engine` build;
//! - game input: none ([`Input`]), so the on-screen pad and touch on the picture reach no game;
//! - gamepads: none ([`Gamepads`], [`connected_gamepads`]);
//! - secure storage: in memory for the life of the process, with a logged warning
//!   ([`secure_vault`]), so a sign-in is not kept between runs;
//! - audio and mic devices: no choice of either ([`audio`]);
//! - the wake assertion: refused ([`WakeAssertion`]), so the display sleeps as usual;
//! - accessibility settings: the defaults ([`reduce_motion`], [`high_contrast`],
//!   [`system_text_scale`]);
//! - menus: none ([`install_menus`]);
//! - glass: no blur, so every surface is `glass-fallback`, the plain tint ([`blur_available`]);
//! - the PyroWave decoder: none, so WebRTC only ([`pyrowave_decoder`]).

use quasar_client_core::storage::VaultNaming;
use quasar_client_core::timing::Duration;
use std::any::Any;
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

pub use super::memory_vault::MemoryVault as SecureVault;
pub use super::unix_fs as fs;

/// The backend's name, for logs.
pub const NAME: &str = "android";

// --- the app's directories ----------------------------------------------------------------------

/// The app's private directories, as the host read them from the activity.
#[derive(Debug, Clone)]
struct Directories {
    files: PathBuf,
    cache: PathBuf,
}

static DIRECTORIES: OnceLock<Directories> = OnceLock::new();

/// Where the app keeps its files: `Context.getFilesDir()` and `Context.getCacheDir()`. The host
/// calls it once, before anything opens storage; `platform::app_dirs` has no directory until then,
/// and later calls change nothing.
pub fn set_directories(files: &Path, cache: &Path) {
    let _ = DIRECTORIES.set(Directories {
        files: files.to_owned(),
        cache: cache.to_owned(),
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

/// The smallest width, in density-independent pixels, Android itself calls a tablet (the `sw600dp`
/// resource qualifier).
const TABLET_SMALLEST_WIDTH_DP: f32 = 600.0;

/// What the screens call a device whose display is `width` by `height` density-independent pixels,
/// whichever way it is held: a tablet from `sw600dp` up, else a phone. An unknown size (zero) is a
/// phone.
pub fn form_for(width: f32, height: f32) -> Form {
    if width.min(height) >= TABLET_SMALLEST_WIDTH_DP {
        Form::Pad
    } else {
        Form::Phone
    }
}

/// What the host read of the device, and what the screens call it.
pub struct DeviceInfo {
    facts: DeviceFacts,
    form: Form,
}

impl DeviceInfo {
    pub fn new(facts: DeviceFacts, form: Form) -> Self {
        DeviceInfo { facts, form }
    }
}

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        Some(self.facts.clone())
    }

    /// Nothing: no media engine is linked on Android yet, so core offers no Launch and the report
    /// claims no codec.
    ///
    /// Debug builds with the fake engine (`fake-engine`) say VideoToolbox, as iOS's do, so a
    /// Launch is offered: the fake engine plays whatever it is assigned with synthetic frames, and
    /// with a seed the report only reaches the canned control plane.
    ///
    /// TODO(Android, A5): MediaCodec through core's GStreamer engine (`gstreamer-android`).
    fn decoders(&self) -> Decoders {
        if cfg!(feature = "fake-engine") {
            Decoders::VideoToolbox
        } else {
            Decoders::Nothing
        }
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

/// Secrets in memory for the life of the process, said once in the log: nothing is written to
/// disk, so nothing weaker than the Keystore ever holds a token, and the person signs in again
/// after a restart.
///
/// TODO(Android, A3): a private file whose key is wrapped by the Android Keystore.
pub fn secure_vault(naming: VaultNaming) -> SecureVault {
    crate::log_line!(
        "photon: WARNING: Android has no secure storage yet; secrets are kept in memory only and \
         sign-ins are forgotten when the app stops"
    );
    super::memory_vault::secure_vault(naming)
}

// --- the rest: not yet --------------------------------------------------------------------------

/// No display-sleep assertion yet: every request is refused (and logged once by `awake`).
///
/// TODO(Android, A3): `FLAG_KEEP_SCREEN_ON` on the activity's window.
#[derive(Debug, Default)]
pub struct WakeAssertion;

impl crate::awake::AssertionApi for WakeAssertion {
    fn take(&mut self, _: &str) -> Result<u32, String> {
        Err("no display-sleep assertion on Android yet".to_owned())
    }

    fn release(&mut self, _: u32) {}
}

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
/// TODO(Android, A3).
pub fn reduce_motion() -> bool {
    false
}

/// High contrast: not read yet.
///
/// TODO(Android, A3).
pub fn high_contrast() -> crate::design::Contrast {
    crate::design::Contrast::default()
}

/// The system's font scale: not read yet (`Configuration.fontScale`).
///
/// TODO(Android, A3).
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
