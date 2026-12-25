//! GPUI's browser platform uses one document-owned canvas and supports one top-level window.
//! Browser WebGPU is preferred by default, with an automatic WebGL2 fallback. Applications can
//! force either backend with `WebBackendPreference`. Opening a second top-level window, or
//! reopening one after it closes, returns `WebWindowError`.

// Local patch (see VENDORED.md): default-lint noise under `-D warnings`; upstream code unchanged.
#![allow(clippy::unnecessary_lazy_evaluations)]

pub mod canvas_fallback;

pub use canvas_fallback::CanvasFontFallback;

// Platform-independent sizing logic; also compiled on the host under
// `cfg(test)` so its unit tests run without a wasm toolchain.
#[cfg(any(target_family = "wasm", test))]
mod canvas_size;
#[cfg(target_family = "wasm")]
mod canvas_text;
// PHOTON (W6): the rule that ties a composition to its text input, tested on the host.
#[cfg(target_family = "wasm")]
mod composition;
#[cfg(target_family = "wasm")]
mod dispatcher;
#[cfg(target_family = "wasm")]
mod display;
#[cfg(target_family = "wasm")]
mod events;
#[cfg(any(target_family = "wasm", test))]
mod glyph_cache;
#[cfg(target_family = "wasm")]
mod http_client;
#[cfg(target_family = "wasm")]
mod ime_mirror;
#[cfg(target_family = "wasm")]
mod keyboard;
#[cfg(target_family = "wasm")]
mod logging;
#[cfg(target_family = "wasm")]
mod platform;
#[cfg(any(target_family = "wasm", test))]
mod run_replacements;
// PHOTON (W7): the rules for a secure text field's hidden element; plain `std`, tested on the host.
#[cfg(any(target_family = "wasm", test))]
mod secure_mirror;
#[cfg(target_family = "wasm")]
mod text_system;
#[cfg(target_family = "wasm")]
mod viewport;
#[cfg(target_family = "wasm")]
mod window;

#[cfg(target_family = "wasm")]
pub use dispatcher::WebDispatcher;
#[cfg(target_family = "wasm")]
pub use display::WebDisplay;
#[cfg(target_family = "wasm")]
pub use gpui_wgpu::WebBackendPreference;
#[cfg(target_family = "wasm")]
pub use http_client::{FetchCredentials, FetchHttpClient};
#[cfg(target_family = "wasm")]
pub use keyboard::WebKeyboardLayout;
#[cfg(target_family = "wasm")]
pub use logging::init_logging;
#[cfg(target_family = "wasm")]
pub use platform::{WebPlatform, WebWindowError};
#[cfg(target_family = "wasm")]
pub use window::WebWindow;
#[cfg(target_family = "wasm")]
pub use window::set_secure_text_input_source;
