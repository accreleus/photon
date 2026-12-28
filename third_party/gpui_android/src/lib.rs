// Derived from gpui-mobile, Apache-2.0; modified, see PHOTON.md.

//! Android platform backend for GPUI.
//!
//! This crate is initially ported from `itsbalamurali/gpui-mobile` and keeps
//! the Android backend separate from the existing iOS backend so we can test
//! GPUI on Android without perturbing the working iOS showcase.

pub use gpui;

pub mod event_stages;
pub mod insets;
pub mod key_layout;
pub mod momentum;
pub mod packages;
pub mod platform_view;
pub mod raw_input;
pub mod text_input;

pub use text_input::KeyboardType;

#[cfg(any(target_os = "android", test))]
mod accessibility;
#[cfg(target_os = "android")]
pub mod android;
#[cfg(any(target_os = "android", test))]
mod font_weight;
#[cfg(any(target_os = "android", test))]
pub mod lifecycle;
#[cfg(any(target_os = "android", test))]
mod reader_cursor;

#[cfg(target_os = "android")]
pub fn current_platform(headless: bool) -> std::rc::Rc<dyn gpui::Platform> {
    android::current_platform(headless)
}

#[cfg(not(target_os = "android"))]
pub fn current_platform(_headless: bool) -> std::rc::Rc<dyn gpui::Platform> {
    panic!("gpui-android can only create a platform on Android")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusBarContentStyle {
    Light,
    #[default]
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemChromeStyle {
    pub status_bar_color: Option<u32>,
    pub status_bar_style: StatusBarContentStyle,
    pub navigation_bar_color: Option<u32>,
}

impl Default for SystemChromeStyle {
    fn default() -> Self {
        Self {
            status_bar_color: None,
            status_bar_style: StatusBarContentStyle::Dark,
            navigation_bar_color: None,
        }
    }
}

pub fn set_system_chrome(style: &SystemChromeStyle) {
    #[cfg(target_os = "android")]
    {
        android::jni::set_system_chrome(style);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = style;
    }
}

pub fn show_keyboard() {
    show_keyboard_with_type(KeyboardType::Default);
}

/// Raise the software keyboard for the text field that has focus. Call it with
/// every change of the focused field, also between two of one type, and when a
/// tap moves the cursor within one: it starts a new input connection, and what
/// was typed for the field before does not reach the new one.
pub fn show_keyboard_with_type(keyboard_type: KeyboardType) {
    #[cfg(target_os = "android")]
    {
        android::jni::show_keyboard_android(keyboard_type);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = keyboard_type;
    }
}

thread_local! {
    static SECURE_SOURCE: std::cell::Cell<Option<fn(gpui::WindowId) -> bool>> =
        const { std::cell::Cell::new(None) };
}

/// Say how this backend learns that the text input with keyboard focus in a window is a
/// password field: the app passes the toolkit's `secure_text_input` before it opens a
/// window (`gpui-ui-kit`'s `input/secure.rs` has the rule). Such a field is one to the
/// input method, whatever keyboard was asked for, and its text is not asked for. On
/// GPUI's thread.
pub fn set_secure_text_input_source(source: fn(gpui::WindowId) -> bool) {
    SECURE_SOURCE.set(Some(source));
}

/// What the source says of `window`, whose input handler is being installed. Without a
/// source no field's text is asked for, which is an error of the app's.
#[cfg(target_os = "android")]
pub(crate) fn secure_text_input(window: gpui::WindowId) -> Option<bool> {
    static SAID: AtomicBool = AtomicBool::new(false);
    let source = SECURE_SOURCE.get();
    if source.is_none() && !SAID.swap(true, Ordering::Relaxed) {
        log::error!(
            "gpui-android: no secure text input source is set (set_secure_text_input_source): \
             the input method is told of no field's text"
        );
    }
    debug_assert!(source.is_some(), "no secure text input source is set");
    source.map(|secure| secure(window))
}

/// Dismiss the software keyboard: no text field has focus.
pub fn hide_keyboard() {
    #[cfg(target_os = "android")]
    {
        android::jni::hide_keyboard_android();
    }
}

#[cfg(target_os = "android")]
use parking_lot::Mutex;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

type TextInputCallbackFn = Box<dyn FnMut(&str)>;

pub static TEXT_INPUT_DIRTY: AtomicBool = AtomicBool::new(false);

/// The input connection and its queue. The UI thread adds to it, GPUI's takes.
#[cfg(target_os = "android")]
pub(crate) static TEXT_INPUT: Mutex<text_input::TextInput<Option<gpui::FocusId>>> =
    Mutex::new(text_input::TextInput::new());

thread_local! {
    static TEXT_INPUT_CALLBACK: RefCell<Option<TextInputCallbackFn>> = RefCell::new(None);
}

pub fn set_text_input_callback(callback: Option<TextInputCallbackFn>) {
    TEXT_INPUT_CALLBACK.with(|cb| {
        *cb.borrow_mut() = callback;
    });
}

pub fn dispatch_text_input(text: &str) -> bool {
    TEXT_INPUT_CALLBACK.with(|cb| {
        if let Some(callback) = cb.borrow_mut().as_mut() {
            callback(text);
            TEXT_INPUT_DIRTY.store(true, Ordering::Release);
            true
        } else {
            false
        }
    })
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn credential_alias(service: &str, username: &str) -> String {
    // Stable FNV-1a: aliases must survive process restarts and app upgrades.
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in service
        .as_bytes()
        .iter()
        .chain([0xff].iter())
        .chain(username.as_bytes())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("gpui_{hash:016x}")
}

#[cfg(test)]
mod credential_alias_tests {
    use super::credential_alias;

    #[test]
    fn credential_alias_is_stable_and_namespaces_service_and_username() {
        assert_eq!(
            credential_alias("https://example.com", "alice"),
            credential_alias("https://example.com", "alice")
        );
        assert_ne!(
            credential_alias("https://example.com", "alice"),
            credential_alias("https://example.com", "bob")
        );
        assert_ne!(
            credential_alias("https://example.com", "alice"),
            credential_alias("https://other.example", "alice")
        );
    }
}
