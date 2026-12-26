//! What a key stands for in a keyboard layout: the text it types, or that it is a dead key
//! (Photon delta 7, issue #380).
//!
//! A dead key types nothing of its own. It changes the next key: ´ and then e give é. The
//! system's text input does the combining, and it can only do it when the dead key reaches it
//! as a key and not as the finished character "´". So a dead key carries no character
//! (`KeyText::typed`), while the name it has as a key, for a shortcut, stays what it was
//! (`KeyText::shown`).
//!
//! This file is plain `std`: the system's translation is handed in (`Translate`,
//! `UCKeyTranslate`), so the reading and its tests compile on their own
//! (`rustc --edition 2024 --test third_party/gpui_macos/src/key_text.rs -o /tmp/key_text_tests
//! && /tmp/key_text_tests`). The tests ask the system for the layouts it has installed; none
//! of them has to be selected.

use std::ffi::c_void;

/// `UCKeyTranslate` (Carbon, `UnicodeUtilities.h`).
pub(crate) type Translate = unsafe extern "C" fn(
    key_layout: *const c_void,
    virtual_key_code: u16,
    key_action: u16,
    modifier_key_state: u32,
    keyboard_type: u32,
    key_translate_options: u32,
    dead_key_state: *mut u32,
    max_string_length: usize,
    actual_string_length: *mut usize,
    unicode_string: *mut u16,
) -> u32;

/// What a key stands for in a layout, with the modifiers held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyText {
    /// The key types this (nothing, for a key that types nothing).
    Types(String),
    /// A dead key. Holds the mark as it stands alone, which is what the system answers for
    /// the dead key followed by Space.
    Dead(String),
}

impl KeyText {
    /// The character the key press carries: a dead key has none of its own.
    pub(crate) fn typed(self) -> Option<String> {
        match self {
            KeyText::Types(text) => Some(text),
            KeyText::Dead(_) => None,
        }
    }

    /// What the key is called, for a shortcut: a dead key by its mark.
    pub(crate) fn shown(self) -> String {
        match self {
            KeyText::Types(text) | KeyText::Dead(text) => text,
        }
    }

    pub(crate) fn is_dead(&self) -> bool {
        matches!(self, KeyText::Dead(_))
    }
}

/// What the key `code` stands for in `layout` (a `UCKeyboardLayout`) on a keyboard of
/// `keyboard_type`, with `modifiers` held (Carbon's modifier bits, shifted right by 8).
///
/// # Safety
///
/// `layout` points to a keyboard layout's data that stays valid for the call, and
/// `translate` is `UCKeyTranslate`.
pub(crate) unsafe fn key_text(
    translate: Translate,
    layout: *const c_void,
    keyboard_type: u32,
    code: u16,
    modifiers: u32,
) -> KeyText {
    // Values from: https://github.com/phracker/MacOSX-SDKs/blob/master/MacOSX10.6.sdk/System/Library/Frameworks/Carbon.framework/Versions/A/Frameworks/HIToolbox.framework/Versions/A/Headers/Events.h#L126
    const SPACE_KEY: u16 = 49;
    // https://github.com/phracker/MacOSX-SDKs/blob/master/MacOSX10.6.sdk/System/Library/Frameworks/CoreServices.framework/Versions/A/Frameworks/CarbonCore.framework/Versions/A/Headers/UnicodeUtilities.h#L278
    const KEY_ACTION_DOWN: u16 = 0;
    const NO_OPTIONS: u32 = 0;
    const BUFFER_SIZE: usize = 4;

    let mut dead_key_state = 0;
    let mut buffer: [u16; BUFFER_SIZE] = [0; BUFFER_SIZE];
    let mut length: usize = 0;
    let mut press = |code: u16, dead_key_state: &mut u32, length: &mut usize| unsafe {
        translate(
            layout,
            code,
            KEY_ACTION_DOWN,
            modifiers,
            keyboard_type,
            NO_OPTIONS,
            dead_key_state,
            BUFFER_SIZE,
            length,
            buffer.as_mut_ptr(),
        );
    };
    press(code, &mut dead_key_state, &mut length);
    let dead = dead_key_state != 0;
    if dead {
        // The mark as it stands alone: the dead key, then Space.
        press(SPACE_KEY, &mut dead_key_state, &mut length);
    }
    let text = String::from_utf16(&buffer[..length.min(BUFFER_SIZE)]).unwrap_or_default();
    if dead {
        KeyText::Dead(text)
    } else {
        KeyText::Types(text)
    }
}

#[cfg(test)]
mod tests {
    use super::{KeyText, key_text};
    use std::ffi::{CString, c_char, c_void};

    // The same functions the crate declares in `platform.rs` with its own pointer types.
    #[allow(clashing_extern_declarations)]
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCreateInputSourceList(properties: *const c_void, all_installed: u8) -> *const c_void;
        fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
        fn UCKeyTranslate(
            key_layout: *const c_void,
            virtual_key_code: u16,
            key_action: u16,
            modifier_key_state: u32,
            keyboard_type: u32,
            key_translate_options: u32,
            dead_key_state: *mut u32,
            max_string_length: usize,
            actual_string_length: *mut usize,
            unicode_string: *mut u16,
        ) -> u32;
        fn LMGetKbdType() -> u16;
        static kTISPropertyUnicodeKeyLayoutData: *const c_void;
        static kTISPropertyInputSourceID: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(object: *const c_void);
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    const UTF8: u32 = 0x0800_0100;
    const NONE: u32 = 0;
    const SHIFT: u32 = 2;
    const OPTION: u32 = 8;
    /// Every key of the main block of a keyboard.
    fn keys() -> std::ops::RangeInclusive<u16> {
        0..=50
    }

    /// The system's list of input sources is asked by one thread at a time: two at once end
    /// the process.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// An installed keyboard layout, by its input source id. It need not be selected, or
    /// even switched on in System Settings.
    struct Layout {
        sources: *const c_void,
        data: *const c_void,
        _alone: std::sync::MutexGuard<'static, ()>,
    }

    impl Layout {
        fn named(id: &str) -> Layout {
            let name = CString::new(id).expect("an id");
            let alone = ONE_AT_A_TIME
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            unsafe {
                let name = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
                let filter = CFDictionaryCreate(
                    std::ptr::null(),
                    &kTISPropertyInputSourceID,
                    &name,
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                );
                let sources = TISCreateInputSourceList(filter, 1);
                CFRelease(filter);
                CFRelease(name);
                assert!(
                    !sources.is_null() && CFArrayGetCount(sources) > 0,
                    "the system has no keyboard layout {id}"
                );
                let source = CFArrayGetValueAtIndex(sources, 0);
                let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
                assert!(!data.is_null(), "{id} has no layout data");
                Layout {
                    sources,
                    data: CFDataGetBytePtr(data).cast(),
                    _alone: alone,
                }
            }
        }

        fn key(&self, code: u16, modifiers: u32) -> KeyText {
            unsafe {
                key_text(
                    UCKeyTranslate,
                    self.data,
                    u32::from(LMGetKbdType()),
                    code,
                    modifiers,
                )
            }
        }

        /// Whether a key of the main block is a dead key for `mark` with `modifiers`. The
        /// mark stands first in what the system answers; with Option held it is followed by
        /// what Option and Space type.
        fn dead(&self, mark: &str, modifiers: u32) -> bool {
            keys().any(|code| {
                matches!(self.key(code, modifiers), KeyText::Dead(text) if text.starts_with(mark))
            })
        }

        /// The first key of the main block that is a dead key for `mark` with `modifiers`.
        fn dead_key(&self, mark: &str, modifiers: u32) -> KeyText {
            keys()
                .map(|code| self.key(code, modifiers))
                .find(|key| matches!(key, KeyText::Dead(text) if text.starts_with(mark)))
                .unwrap_or_else(|| panic!("no dead key for {mark}"))
        }

        /// Whether a key of the main block types `text` with `modifiers`.
        fn types(&self, text: &str, modifiers: u32) -> bool {
            keys().any(|code| self.key(code, modifiers) == KeyText::Types(text.to_owned()))
        }
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            unsafe { CFRelease(self.sources) }
        }
    }

    #[test]
    fn a_dead_key_carries_no_character_and_keeps_its_name() {
        let acute = KeyText::Dead("´".to_owned());
        assert!(acute.is_dead());
        assert_eq!(acute.clone().typed(), None);
        assert_eq!(acute.shown(), "´");
        let e = KeyText::Types("e".to_owned());
        assert!(!e.is_dead());
        assert_eq!(e.clone().typed(), Some("e".to_owned()));
        assert_eq!(e.shown(), "e");
    }

    #[test]
    fn option_e_on_a_us_keyboard_is_dead_and_option_a_types() {
        let us = Layout::named("com.apple.keylayout.US");
        // kVK_ANSI_E is 14, kVK_ANSI_A is 0.
        assert!(
            matches!(us.key(14, OPTION), KeyText::Dead(mark) if mark.starts_with('´')),
            "Option and e: {:?}",
            us.key(14, OPTION)
        );
        assert_eq!(us.key(14, NONE), KeyText::Types("e".to_owned()));
        assert_eq!(us.key(14, SHIFT), KeyText::Types("E".to_owned()));
        assert_eq!(us.key(0, OPTION), KeyText::Types("å".to_owned()));
        assert_eq!(
            us.key(14, OPTION).typed(),
            None,
            "Option and e carry no character"
        );
        assert_eq!(us.key(0, OPTION).typed(), Some("å".to_owned()));
        // The other four with Option: u, i, n and the grave accent.
        for mark in ["¨", "ˆ", "˜", "`"] {
            assert!(us.dead(mark, OPTION), "Option gives a dead {mark}");
        }
        // And none without it.
        assert!(
            keys().all(|code| !us.key(code, NONE).is_dead() && !us.key(code, SHIFT).is_dead()),
            "a US keyboard has no dead key without Option"
        );
    }

    #[test]
    fn a_german_keyboard_has_dead_accents_without_option() {
        let german = Layout::named("com.apple.keylayout.German");
        assert!(german.dead("´", NONE), "the acute accent");
        assert!(german.dead("`", SHIFT), "the grave accent, with Shift");
        assert!(german.dead("^", NONE), "the circumflex");
        // The acute accent's key, as a key press carries it: no character, and for a shortcut
        // the name it always had.
        let acute = german.dead_key("´", NONE);
        assert_eq!(acute.clone().typed(), None);
        assert_eq!(acute.shown(), "´");
        // A letter with a key of its own is typed.
        assert_eq!(KeyText::Types("ö".to_owned()).typed(), Some("ö".to_owned()));
        assert!(german.types("ö", NONE));
        assert!(german.types("ß", NONE));
    }

    #[test]
    fn a_french_keyboard_has_a_dead_circumflex_without_option() {
        let french = Layout::named("com.apple.keylayout.French");
        assert!(french.dead("^", NONE), "the circumflex");
        assert!(french.dead("¨", SHIFT), "the diaeresis, with Shift");
        assert!(french.types("é", NONE));
        assert!(french.types("à", NONE));
    }

    #[test]
    fn a_us_international_keyboard_has_dead_quotes_without_option() {
        let international = Layout::named("com.apple.keylayout.USInternational-PC");
        assert!(international.dead("'", NONE), "the apostrophe");
        assert!(international.dead("`", NONE), "the grave accent");
        assert!(international.dead("\"", SHIFT), "the quotation mark");
        assert!(international.dead("~", SHIFT), "the tilde");
        assert!(international.dead("^", SHIFT), "the circumflex");
        assert!(international.types("e", NONE));
    }
}
