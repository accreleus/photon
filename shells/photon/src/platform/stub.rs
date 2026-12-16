//! The stub backend: every piece of the platform contract, with no OS behind it. It compiles
//! everywhere, so the shared model and views are checked where no backend exists yet. Opt-in only
//! (`cfg(photon_stub)`, the `platform-stub` feature): the portable check builds it on macOS with
//! the macOS backend off, the Linux CI job on Linux. A target with neither a backend nor the
//! feature does not compile. It is the template a port starts from.
//!
//! - video: none (the surface never answers a native surface); frame pacing: a timer on GPUI's
//!   executors at the requested rate;
//! - glass: no blur, so every surface is `glass-fallback`, the plain tinted look (`paint_glass`,
//!   never reached then, draws the tint as a rounded quad);
//! - input and gamepads: none (`model::platform::NoGameInput`);
//! - audio: none (`model::audio::NoAudio`);
//! - secure storage: an in-memory vault; list file I/O: plain `std::fs` (`platform::portable_fs`);
//! - wake/sleep: refused, so the log says the display was not held awake;
//! - menus: none native: a port's shell must reach every menu action in the window (the
//!   palette and the shortcut sheet already do for most);
//! - device facts: unknown, a generic desktop (`Form::Desktop`); accessibility settings: the
//!   defaults;
//! - PyroWave decoder: none, so the launch options never offer Ultra-low latency and every
//!   session streams over WebRTC.

use quasar_client_core::timing::Duration;
use std::any::Any;
use std::sync::Arc;

use gpui::{Bounds, Pixels, Window};
use quasar_client_core::input::GamepadSnapshot;
use quasar_client_core::media_candidate::NativeSurface;

use crate::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use crate::model::{Device, Rect, VideoSurface};

pub use crate::model::platform::NoGameInput as Input;

pub use super::memory_vault::{secure_vault, MemoryVault as SecureVault};
pub use super::portable_fs as fs;

/// The backend's name, for logs.
pub const NAME: &str = "stub";

/// No video. Its display link is a timer on GPUI's executors.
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

/// Nothing is known of the device.
pub struct DeviceInfo;

impl Device for DeviceInfo {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }

    fn decoders(&self) -> Decoders {
        Decoders::Nothing
    }

    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        pyrowave_decoder()
    }

    fn form(&self) -> Form {
        Form::Desktop
    }
}

/// No controllers.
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

/// No display-sleep assertion: every request is refused (and logged once by `awake`).
#[derive(Debug, Default)]
pub struct WakeAssertion;

impl crate::awake::AssertionApi for WakeAssertion {
    fn take(&mut self, _: &str) -> Result<u32, String> {
        Err("no display-sleep assertion on this platform".to_owned())
    }

    fn release(&mut self, _: u32) {}
}

pub fn install_menus(_: &mut gpui::App, _: Vec<gpui::Menu>) {}

pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    Arc::new(crate::model::audio::NoAudio)
}

pub fn reduce_motion() -> bool {
    false
}

pub fn high_contrast() -> crate::design::Contrast {
    crate::design::Contrast::default()
}

pub fn system_text_scale() -> f32 {
    1.0
}

/// Drop shadows as GPUI draws them (nothing here judges a renderer).
pub fn draws_shadows() -> bool {
    true
}

/// No blur: glass is drawn as `glass-fallback`, the plain tinted look (`glass::look`).
pub fn blur_available() -> bool {
    false
}

/// The tint alone (reached only if a port turns the blur on before it has one).
pub fn paint_glass(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    super::tint::paint_tint(style, painted, window);
}

/// The PyroWave decoder: not yet. A port with a GPU compute path brings its own (core's is Metal),
/// and its media engine must play core's WebTransport sessions before it says so.
pub fn pyrowave_decoder() -> PyroWaveDecoder {
    PyroWaveDecoder::NotYet
}
