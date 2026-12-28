//! The Android backend of the platform layer (`crate::platform`), for the `NativeActivity` host in
//! `android/` (GPUI's window through the toolkit's `gpui-android`, ADR-0008). Compiled with
//! `cfg(photon_android)` (the `android` targets).
//!
//! What Android has today:
//!
//! - the form: a phone or a tablet, by the display's smallest width ([`form_for`]), in the
//!   device's own words ("this phone", "this tablet", "Android": `device::Form`);
//! - device facts: Android's version and the display, read by the host ([`DeviceInfo::new`]);
//! - accessibility: the font scale, "Remove animations" and "High contrast text", pushed by the host
//!   at start-up and on every change ([`set_accessibility`]);
//! - the system's bars: their icons' contrast, and hidden in a session ([`system_bars`]);
//! - list file I/O: `platform::unix_fs`, in the app's private directories, which the host names
//!   once at start-up ([`set_directories`]; `platform::app_dirs`): Android sets no `HOME`;
//! - secure storage: a sealed file per item, under a key of the Android Keystore that the host
//!   reaches ([`secure_vault`], `platform::android_vault`);
//! - the wake assertion: `FLAG_KEEP_SCREEN_ON` through the host's switch, held while a stream
//!   plays ([`WakeAssertion`]);
//! - the audio focus, held while a stream is on screen ([`audio`], `platform::android_audio_focus`):
//!   the stream is silent while another app has it. Seen on the Android 15 emulator, not on a device
//!   (`android/tests/walk-sound.md`);
//! - a video surface: a `SurfaceView` behind GPUI's window, and a display link on the display's
//!   refreshes ([`Video`]). Its walk has passed on the Android 15 emulator
//!   (`android/tests/walk-video-surface.md`);
//! - the activity's life ([`Foreground`], [`App`]): input stops without the focus; off screen frames
//!   and timers stop, a session playing is left on the host for a return, and the wake hold is given
//!   back, as on iOS. Part of its walk has passed on the Android 15 emulator, none of it on a device
//!   (`android/tests/walk-lifecycle.md`);
//! - game input ([`Input`]): core's router, fed by touch and the on-screen pad (`model::touch`, as
//!   on iOS), controllers ([`Gamepads`]), and a hardware keyboard and mouse while a session has them
//!   captured. The activity reads them and the host offers each event before GPUI sees it ([`Raw`]).
//!   Seen on the Android 15 emulator with virtual controllers, keyboard and mouse, not with real ones
//!   (`android/tests/walk-input.md`);
//! - drop shadows: none ([`draws_shadows`]), the same `gpui_wgpu` as iOS and Linux.
//!
//! What Android does not have yet. Each is an explicit "not yet" here, never the stub's, so the
//! slice that brings it (ADR-0008's A2 to A6) replaces it in this file:
//!
//! - video in an ordinary build: core's GStreamer engine is linked with the feature
//!   `media-gstreamer-android` alone (`photon-build.sh android --gstreamer`). Without it nothing
//!   decodes ([`DeviceInfo::decoders`]) and the library offers no Launch outside a `fake-engine` run
//!   that is seeded or was launched to use the fake engine, whose session has a black picture;
//! - the microphone, with the engine too;
//! - rumble, a controller's battery and its motion sensors; two fingers on a captured touchpad;
//! - audio and mic devices: no choice of either ([`audio`]);
//! - split screen, and a window that changes form (a foldable opened or closed while the app runs,
//!   another "Display size"): the activity is not resizable (`gradle/`'s manifest), and the model
//!   takes the display and the form once, when the window opens. The layout follows the window's size
//!   in every frame ([`layout_for`]);
//! - menus: none ([`install_menus`]);
//! - glass: no blur, so every surface is `glass-fallback`, the plain tint ([`blur_available`]);
//! - the PyroWave decoder: none, so WebRTC only ([`pyrowave_decoder`]).

use quasar_client_core::storage::VaultNaming;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gpui::{Bounds, Pixels, Window};

use crate::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use crate::model::Device;

/// Game input, and the types the host feeds it with.
pub use super::android_input::{Input, Raw};
/// Controllers.
pub use super::android_pads::{connected_gamepads, AxisRange, DeviceDescription, Gamepads};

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

mod video;
pub use video::{
    surface_changed, surface_created, surface_destroyed, AndroidSurfaceTarget, HeldWindow, Lease,
    PxBox, Video, VideoView,
};

/// What the host's debug-only video probe feeds and paints (`android/src/video_probe.rs`).
#[cfg(all(feature = "fake-engine", debug_assertions))]
pub use super::android_probe as probe;

// --- the activity's life -------------------------------------------------------------------------

pub use super::android_lifecycle::{App, Foreground, Leaving};

/// Whether the app is on screen and in front, for the host and for what repeats here. GPUI's thread
/// only.
pub fn foreground() -> &'static Foreground {
    thread_local! {
        static FOREGROUND: &'static Foreground = Box::leak(Box::default());
    }
    FOREGROUND.with(|foreground| *foreground)
}

// --- device facts --------------------------------------------------------------------------------

pub use super::android_claims::Claims;
pub use super::android_rules::{
    form_for, layout_for, reads_test_hooks, shows_video, system_bars, Accessibility, LaunchIntent,
    SystemBars,
};

/// What the host read of the device, and what the screens call it.
pub struct DeviceInfo {
    facts: DeviceFacts,
    form: Form,
    seeded: bool,
    synthetic: Claims,
}

impl DeviceInfo {
    pub fn new(facts: DeviceFacts, form: Form) -> Self {
        DeviceInfo {
            facts,
            form,
            seeded: false,
            synthetic: Claims::default(),
        }
    }

    /// The model is over fixture capabilities (a debug seed): nothing this device says of itself
    /// leaves the process.
    pub fn seeded(self, seeded: bool) -> Self {
        DeviceInfo { seeded, ..self }
    }

    /// Claim decoders for the fake engine without a seed, as far as `synthetic` allows: a debug run
    /// against `fake-quasar`, which the host asks for only when the launch did
    /// (`photon.fake_engine`). Without the `fake-engine` feature it changes nothing.
    pub fn synthetic_decoders(self, synthetic: Claims) -> Self {
        DeviceInfo { synthetic, ..self }
    }
}

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        Some(self.facts.clone())
    }

    /// With core's engine (`media-gstreamer-android`), and outside a seeded run, what MediaCodec has
    /// decoded. Without it nothing, but in a seeded run of a fake-engine build (`android_rules::decoders` says why), or
    /// one launched to be tested against `fake-quasar` ([`DeviceInfo::synthetic_decoders`]) with no
    /// server open but one on this machine.
    fn decoders(&self) -> Decoders {
        // The fake engine plays every session of a build that has it, whatever else is linked.
        #[cfg(all(feature = "media-gstreamer-android", not(feature = "fake-engine")))]
        if !self.seeded {
            return Decoders::MediaCodec(crate::device::MediaCodecReport {
                first: |facts, measured| {
                    mediacodec_report(facts, measured, &engine::decode_support())
                },
                again: |facts, measured| {
                    mediacodec_report(facts, measured, &engine::decode_support_again())
                },
            });
        }
        super::android_rules::decoders(
            cfg!(feature = "fake-engine"),
            self.seeded || self.synthetic.may_claim(),
        )
    }

    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        pyrowave_decoder()
    }

    fn form(&self) -> Form {
        self.form
    }
}

#[cfg(all(feature = "media-gstreamer-android", not(feature = "fake-engine")))]
use quasar_client_core::media_gstreamer::android as engine;

/// The report of core's engine: the decoders it proved. On the worker.
#[cfg(all(feature = "media-gstreamer-android", not(feature = "fake-engine")))]
fn mediacodec_report(
    facts: DeviceFacts,
    measured: quasar_client_core::capability::Measurements,
    decode: &quasar_client_core::capability::AndroidDecode,
) -> quasar_client_core::capability::Capabilities {
    quasar_client_core::capability::Capabilities::android_mediacodec(
        facts.client_name,
        facts.os,
        facts.display,
        measured,
        Vec::new(),
        decode,
    )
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

// --- sound ---------------------------------------------------------------------------------------

use super::android_audio_focus::FocusAudio;
pub use super::android_audio_focus::{Answer, FocusApi};

static AUDIO: OnceLock<Arc<FocusAudio>> = OnceLock::new();

/// The system's audio focus, as the host reaches it. The host calls it once, before the view is
/// made; until then, or if it never does, nobody asks for the focus.
pub fn set_audio_focus(api: Arc<dyn FocusApi>) {
    let _ = AUDIO.set(Arc::new(FocusAudio::new(api)));
}

/// The system's word on request `request`, one of `AudioManager.AUDIOFOCUS_*`. On any thread.
pub fn audio_focus_changed(request: i32, change: i32) {
    if let Some(audio) = AUDIO.get() {
        audio.changed(request, change);
    }
}

/// The audio focus, held while a stream is on screen. No choice of a device and no microphone yet:
/// the engine's sound goes where the system routes it.
///
/// TODO(Android, A5): the microphone.
pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    match AUDIO.get() {
        Some(audio) => Arc::clone(audio) as Arc<dyn crate::model::audio::Audio>,
        None => Arc::new(crate::model::audio::NoAudio),
    }
}

// --- the person's settings ------------------------------------------------------------------------

thread_local! {
    static ACCESSIBILITY: Cell<Accessibility> = Cell::new(Accessibility::default());
}

/// What the host read of the person's settings. Returns whether anything changed. GPUI's thread only.
pub fn set_accessibility(settings: Accessibility) -> bool {
    ACCESSIBILITY.with(|cell| cell.replace(settings)) != settings
}

/// "Remove animations" (`Settings.Global.ANIMATOR_DURATION_SCALE` at 0), as the host last said.
pub fn reduce_motion() -> bool {
    ACCESSIBILITY.with(Cell::get).reduce_motion
}

/// "High contrast text", as the host last said.
pub fn high_contrast() -> crate::design::Contrast {
    ACCESSIBILITY.with(Cell::get).contrast
}

/// The system's font size (`Configuration.fontScale`), as the host last said.
pub fn system_text_scale() -> f32 {
    ACCESSIBILITY.with(Cell::get).text_scale
}

// --- the rest: not yet --------------------------------------------------------------------------

/// Menus: none; every action is reached in the window.
pub fn install_menus(_: &mut gpui::App, _: Vec<gpui::Menu>) {}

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
