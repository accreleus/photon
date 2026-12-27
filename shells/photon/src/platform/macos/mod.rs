//! The macOS backend of the platform layer (`crate::platform`): AppKit, Core Animation, Metal,
//! IOKit, GameController, AVFoundation and the login keychain. Compiled only with `cfg(photon_macos)`
//! (macOS with the default `platform-macos` feature).
//!
//! - `video_host`: the video `NSView` and its per-player `CAMetalLayer`, below GPUI's view;
//!   `display_link`: the `NSView` display link that paces it; `host::Video` is both as the
//!   model's `VideoSurface`.
//! - `glass_metal`: the glass blur's Metal passes; `backdrop_host`: the `NSVisualEffectView`s
//!   under glass over the picture; `host::GlassBackdrops`: what both need of the window per paint.
//! - `macos_input`: the `NSEvent` monitor and the cursor lock; GameController pads are
//!   `platform::apple_gamepad`, shared with iOS and tvOS; `host::Input` is both around core's
//!   input router, as the model's `GameInput`.
//! - `mac_audio`: the microphone's permission and the outputs; `mac_device`: `NSProcessInfo`,
//!   `NSScreen`, the accessibility settings and the window's frame; `awake`: IOKit's display-sleep
//!   assertion. Secure storage is `platform::keychain`, shared with iOS and tvOS.
//! - `instance`: another Photon running or starting, and handing it a launch link
//!   (`platform::start_lock`).
//! - `open_files`: how many files the app may have open.
//! - The menu bar: GPUI's `set_menus`, which AppKit draws.
//! - `pyrowave`: the PyroWave decoder piece, core's Metal decoder on the WebTransport path.

use std::sync::Arc;

use gpui::{Bounds, Pixels, Window};

pub mod awake;
pub mod backdrop_host;
pub mod display_link;
pub mod glass_metal;
pub mod host;
pub mod instance;
pub mod mac_audio;
pub mod mac_device;
pub mod macos_input;
pub mod open_files;
pub mod pyrowave;
pub mod video_host;

pub use super::apple_gamepad::{connected_count as connected_gamepads, Gamepads};
pub use super::keychain::{secure_vault, SecureVault};
pub use super::unix_fs as fs;
pub use awake::IoPm as WakeAssertion;
pub use host::{DeviceInfo, Input, Video};
pub use mac_device::{high_contrast, reduce_motion, system_text_scale};
pub use pyrowave::decoder as pyrowave_decoder;

/// The backend's name, for logs.
pub const NAME: &str = "macos";

/// The menu bar: AppKit draws what GPUI is given.
pub fn install_menus(cx: &mut gpui::App, menus: Vec<gpui::Menu>) {
    cx.set_menus(menus);
}

/// The microphone and the outputs (AVFoundation, core's device provider).
pub fn audio() -> Arc<dyn crate::model::audio::Audio> {
    Arc::new(mac_audio::MacAudio)
}

/// GPUI's drop shadows draw as they should on the Metal renderer (`theme::Elevation`, the beam's
/// bloom).
pub fn draws_shadows() -> bool {
    true
}

/// The blur runs (`PHOTON_GLASS=off` turns it off, for measuring what it costs). Read once.
pub fn blur_available() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PHOTON_GLASS").map_or(true, |value| value != "off"))
}

/// A glass surface's blur, tint and edge, drawn by the Metal passes in scene order.
pub fn paint_glass(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    let id = glass_metal::draw_for(style, window.scale_factor());
    window.paint_custom(id, painted);
}
