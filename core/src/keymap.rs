//! macOS → Quasar wire input mapping (P9-06 keyboard input, NCR-19 scroll + buttons).
//!
//! `input.md` requires the client to send key events as **Linux evdev keycodes** (the `k`
//! message's `code`); the host passes them straight to the compositor. The macOS shell reads
//! `NSEvent.keyCode` — a **hardware-independent macOS virtual keycode** (`kVK_*` from Carbon
//! `HIToolbox/Events.h`, positional within the ANSI layout) — and must translate it before
//! building an [`crate::input::InputEvent::Key`].
//!
//! That table lives here, in the tested core, rather than in the Swift shell (where `input.md`
//! nominally places it) so there is **one source of truth** a shell cannot get subtly wrong, and
//! so a future platform adds its own `*_from_*` function beside this one. The shell's key handler
//! becomes a thin call: `evdev_from_macos_keycode(event.keyCode)` → send `k` if `Some`.
//!
//! The same argument applies to every other platform → wire conversion, so they live here too:
//! [`scroll_units_from_macos`] (macOS wheel/trackpad deltas → hi-res wheel units) and
//! [`button_from_macos`] (`NSEvent.buttonNumber` → `BTN_*`). Leaving scroll scaling to each shell
//! is how a client ends up scrolling 120x too slowly (POL-15).
//!
//! ## Sources
//! - macOS virtual keycodes: `kVK_ANSI_*` / `kVK_*` in Carbon `HIToolbox/Events.h` (stable since
//!   forever; positional — `kVK_ANSI_A = 0x00` is the physical A-position key regardless of the
//!   active layout).
//! - Linux evdev codes: `KEY_*` in `linux/input-event-codes.h`.
//!
//! ## Coverage & the `None` contract
//! Every standard ANSI key, both keypads, F1–F20, the modifiers, arrows, and navigation cluster
//! are mapped. Keys with no sensible evdev target (the `fn` key, media/brightness keys, JIS-only
//! keys) return `None`, and the shell **drops** them — never sends a fabricated code. `NumLock`
//! (`Clear` on Apple keyboards) and `Insert` (`Help`) follow the conventional PC-keyboard
//! equivalents.

/// Map a macOS virtual keycode (`NSEvent.keyCode`, a `kVK_*` value) to its Linux evdev keycode
/// (`KEY_*`), or `None` when the key has no sensible evdev equivalent (caller drops it).
///
/// The mapping is positional: it reflects the **physical** key, matching evdev's positional codes,
/// so it is correct regardless of the user's active keyboard layout (the layout is applied
/// host-side by the compositor, exactly as for the browser client).
pub fn evdev_from_macos_keycode(vk: u16) -> Option<u32> {
    let code: u32 = match vk {
        // ── letters (kVK_ANSI_*) ─────────────────────────────────────────────
        0x00 => 30, // A  -> KEY_A
        0x0B => 48, // B  -> KEY_B
        0x08 => 46, // C  -> KEY_C
        0x02 => 32, // D  -> KEY_D
        0x0E => 18, // E  -> KEY_E
        0x03 => 33, // F  -> KEY_F
        0x05 => 34, // G  -> KEY_G
        0x04 => 35, // H  -> KEY_H
        0x22 => 23, // I  -> KEY_I
        0x26 => 36, // J  -> KEY_J
        0x28 => 37, // K  -> KEY_K
        0x25 => 38, // L  -> KEY_L
        0x2E => 50, // M  -> KEY_M
        0x2D => 49, // N  -> KEY_N
        0x1F => 24, // O  -> KEY_O
        0x23 => 25, // P  -> KEY_P
        0x0C => 16, // Q  -> KEY_Q
        0x0F => 19, // R  -> KEY_R
        0x01 => 31, // S  -> KEY_S
        0x11 => 20, // T  -> KEY_T
        0x20 => 22, // U  -> KEY_U
        0x09 => 47, // V  -> KEY_V
        0x0D => 17, // W  -> KEY_W
        0x07 => 45, // X  -> KEY_X
        0x10 => 21, // Y  -> KEY_Y
        0x06 => 44, // Z  -> KEY_Z

        // ── digit row ────────────────────────────────────────────────────────
        0x12 => 2,  // 1 -> KEY_1
        0x13 => 3,  // 2 -> KEY_2
        0x14 => 4,  // 3 -> KEY_3
        0x15 => 5,  // 4 -> KEY_4
        0x17 => 6,  // 5 -> KEY_5
        0x16 => 7,  // 6 -> KEY_6
        0x1A => 8,  // 7 -> KEY_7
        0x1C => 9,  // 8 -> KEY_8
        0x19 => 10, // 9 -> KEY_9
        0x1D => 11, // 0 -> KEY_0

        // ── punctuation / symbols ────────────────────────────────────────────
        0x1B => 12, // -  -> KEY_MINUS
        0x18 => 13, // =  -> KEY_EQUAL
        0x21 => 26, // [  -> KEY_LEFTBRACE
        0x1E => 27, // ]  -> KEY_RIGHTBRACE
        0x2A => 43, // \  -> KEY_BACKSLASH
        0x29 => 39, // ;  -> KEY_SEMICOLON
        0x27 => 40, // '  -> KEY_APOSTROPHE
        0x32 => 41, // `  -> KEY_GRAVE
        0x2B => 51, // ,  -> KEY_COMMA
        0x2F => 52, // .  -> KEY_DOT
        0x2C => 53, // /  -> KEY_SLASH
        0x0A => 86, // §/± ISO key -> KEY_102ND

        // ── whitespace / editing ─────────────────────────────────────────────
        0x24 => 28,  // Return       -> KEY_ENTER
        0x30 => 15,  // Tab          -> KEY_TAB
        0x31 => 57,  // Space        -> KEY_SPACE
        0x33 => 14,  // Delete (BS)  -> KEY_BACKSPACE
        0x35 => 1,   // Escape       -> KEY_ESC
        0x75 => 111, // Fwd Delete   -> KEY_DELETE

        // ── modifiers ────────────────────────────────────────────────────────
        0x37 => 125, // Left Command  -> KEY_LEFTMETA
        0x36 => 126, // Right Command -> KEY_RIGHTMETA
        0x38 => 42,  // Left Shift    -> KEY_LEFTSHIFT
        0x3C => 54,  // Right Shift   -> KEY_RIGHTSHIFT
        0x3A => 56,  // Left Option   -> KEY_LEFTALT
        0x3D => 100, // Right Option  -> KEY_RIGHTALT
        0x3B => 29,  // Left Control  -> KEY_LEFTCTRL
        0x3E => 97,  // Right Control -> KEY_RIGHTCTRL
        0x39 => 58,  // Caps Lock     -> KEY_CAPSLOCK

        // ── navigation cluster ───────────────────────────────────────────────
        0x7E => 103, // Up    -> KEY_UP
        0x7D => 108, // Down  -> KEY_DOWN
        0x7B => 105, // Left  -> KEY_LEFT
        0x7C => 106, // Right -> KEY_RIGHT
        0x73 => 102, // Home     -> KEY_HOME
        0x77 => 107, // End      -> KEY_END
        0x74 => 104, // Page Up  -> KEY_PAGEUP
        0x79 => 109, // Page Dn  -> KEY_PAGEDOWN
        0x72 => 110, // Help     -> KEY_INSERT (PC equivalent)

        // ── function row F1–F20 ──────────────────────────────────────────────
        0x7A => 59,  // F1
        0x78 => 60,  // F2
        0x63 => 61,  // F3
        0x76 => 62,  // F4
        0x60 => 63,  // F5
        0x61 => 64,  // F6
        0x62 => 65,  // F7
        0x64 => 66,  // F8
        0x65 => 67,  // F9
        0x6D => 68,  // F10
        0x67 => 87,  // F11
        0x6F => 88,  // F12
        0x69 => 183, // F13
        0x6B => 184, // F14
        0x71 => 185, // F15
        0x6A => 186, // F16
        0x40 => 187, // F17
        0x4F => 188, // F18
        0x50 => 189, // F19
        0x5A => 190, // F20

        // ── keypad ───────────────────────────────────────────────────────────
        0x52 => 82,  // KP 0     -> KEY_KP0
        0x53 => 79,  // KP 1     -> KEY_KP1
        0x54 => 80,  // KP 2     -> KEY_KP2
        0x55 => 81,  // KP 3     -> KEY_KP3
        0x56 => 75,  // KP 4     -> KEY_KP4
        0x57 => 76,  // KP 5     -> KEY_KP5
        0x58 => 77,  // KP 6     -> KEY_KP6
        0x59 => 71,  // KP 7     -> KEY_KP7
        0x5B => 72,  // KP 8     -> KEY_KP8
        0x5C => 73,  // KP 9     -> KEY_KP9
        0x41 => 83,  // KP .     -> KEY_KPDOT
        0x43 => 55,  // KP *     -> KEY_KPASTERISK
        0x45 => 78,  // KP +     -> KEY_KPPLUS
        0x4E => 74,  // KP -     -> KEY_KPMINUS
        0x4B => 98,  // KP /     -> KEY_KPSLASH
        0x4C => 96,  // KP Enter -> KEY_KPENTER
        0x51 => 117, // KP =     -> KEY_KPEQUAL
        0x47 => 69,  // Clear    -> KEY_NUMLOCK (PC equivalent)

        // Unmapped: fn key (0x3F), media/brightness keys, JIS-only keys — the shell drops these.
        _ => return None,
    };
    Some(code)
}

/// Convert a macOS scroll delta (`NSEvent.scrollingDeltaX`/`Y`) to the `input.md` `ms` units.
///
/// ## What the unit actually is
/// The wire unit is the **browser's pixel-mode `WheelEvent` delta**, and it is defined by what the
/// two ends already do rather than by prose:
///
/// * the web client sends `e.deltaX` / `e.deltaY` **unscaled**
///   (`quasar/web/src/input/capture.ts:503-504`), and names those units in
///   `TOUCH_SCROLL_SCALE`'s comment (`:179-182`): "the wheel path's own pixel-deltaMode units";
/// * the host writes the value straight to `REL_WHEEL_HI_RES` and `value / 120.0` to the coarse
///   `REL_WHEEL` (`quasar/node-agent/src/session/virtual_input.rs:830-838`), whose comment states
///   the Linux convention: "Hi-res wheel is in 1/120 of a detent".
///
/// So: **CSS pixels, where 120 ≈ one detent.** A native client that wants to feel like the web
/// client has to produce the same number the browser would for the same physical gesture.
///
/// ## The two macOS sources
/// `hasPreciseScrollingDeltas` distinguishes them, and Chrome's own Cocoa→blink conversion is the
/// reference (`web_input_event_builders_mac.mm`):
///
/// * **precise** (trackpad, Magic Mouse) — `scrollingDelta` is already in points, which are CSS
///   pixels at 1x. Forwarded **1:1**; a fractional delta stays fractional.
/// * **classic wheel** — `scrollingDelta` is in *lines*, so it is scaled by
///   [`WHEEL_PIXELS_PER_LINE`], the same 40 Chrome uses (`kScrollbarPixelsPerCocoaTick`).
///
/// The result is deliberately **not** rounded: sub-pixel motion is the entire reason the wire unit
/// is high-resolution, and the host owns the accumulate-and-quantize step.
pub fn scroll_units_from_macos(delta: f64, has_precise_deltas: bool) -> f64 {
    if has_precise_deltas {
        delta
    } else {
        delta * WHEEL_PIXELS_PER_LINE
    }
}

/// CSS pixels per line of classic-wheel scroll on macOS.
///
/// Chrome's `kScrollbarPixelsPerCocoaTick`. It is a platform convention, not a measurement: AppKit
/// reports whole lines for a non-precise wheel and every browser picks a pixels-per-line figure to
/// turn them into `WheelEvent.deltaY`. Matching Chrome's is what makes a wheel notch feel the same
/// in Photon as in the web client, which is the only calibration the host is tuned against.
pub const WHEEL_PIXELS_PER_LINE: f64 = 40.0;

/// Map an `NSEvent.buttonNumber` to its Linux `BTN_*` input code, or `None` for a button with no
/// evdev equivalent (which the router drops rather than fabricating a code for).
///
/// macOS numbers buttons 0 = left, 1 = right, 2 = middle, then 3 and 4 for the side buttons most
/// mice put under the thumb (back/forward in every browser, POL-32), and on up for mice with more.
/// Buttons 2 to 7 map onto the consecutive Linux codes `BTN_MIDDLE` (`0x112`) to `BTN_TASK`
/// (`0x117`), the end of the mouse range.
///
/// The one button table. It used to exist twice and disagree: this function stopped at 4, and
/// the macOS shell's `MouseButtonMapping.swift` mapped up to 7 (`0x112 + (n - 2)`, `:42-54`). The
/// wider Swift table is kept: it is the reference client's, and buttons 5 to 7 have real codes.
/// Exported over FFI ([`crate::ffi::button_from_macos`]), where it maps 5 to 7 as well,
/// intentionally.
pub fn button_from_macos(button_number: i64) -> Option<u32> {
    match button_number {
        0 => Some(crate::input::BTN_LEFT),
        1 => Some(crate::input::BTN_RIGHT),
        2..=7 => Some(crate::input::BTN_MIDDLE + (button_number - 2) as u32),
        _ => None,
    }
}

// --- macOS modifier flags --------------------------------------------------------------------
//
// `NSEvent.modifierFlags.rawValue` carries two things: the device-independent bits AppKit
// documents (`NSEventModifierFlagShift` …), which say "some shift is down", and the
// device-dependent `NX_DEVICE*KEYMASK` bits from IOKit's `IOLLEvent.h`, which say which one. A
// `flagsChanged` event names the modifier key that changed but not whether it went down or up;
// that key's own device-dependent bit does.

/// `NSEventModifierFlagCapsLock`.
pub const MACOS_FLAG_CAPS_LOCK: u64 = 1 << 16;
/// `NSEventModifierFlagShift`.
pub const MACOS_FLAG_SHIFT: u64 = 1 << 17;
/// `NSEventModifierFlagControl`.
pub const MACOS_FLAG_CONTROL: u64 = 1 << 18;
/// `NSEventModifierFlagOption`.
pub const MACOS_FLAG_OPTION: u64 = 1 << 19;
/// `NSEventModifierFlagCommand`.
pub const MACOS_FLAG_COMMAND: u64 = 1 << 20;
/// `kVK_CapsLock`: a lock, not a held key; see [`crate::input_capture`] ("Keyboard").
pub const MACOS_KEYCODE_CAPS_LOCK: u16 = 0x39;
/// `kVK_ANSI_Q`.
pub const MACOS_KEYCODE_Q: u16 = 0x0C;

/// The side-independent modifiers from `NSEvent.modifierFlags.rawValue`.
pub fn modifiers_from_macos(flags: u64) -> crate::input::Modifiers {
    crate::input::Modifiers {
        control: flags & MACOS_FLAG_CONTROL != 0,
        alt: flags & MACOS_FLAG_OPTION != 0,
        shift: flags & MACOS_FLAG_SHIFT != 0,
        meta: flags & MACOS_FLAG_COMMAND != 0,
    }
}

/// Whether the modifier key `keycode` is down after a `flagsChanged` event with `flags`, from its
/// own device-dependent bit (`NX_DEVICELCTLKEYMASK` = `0x01` and so on). `None` for a key that is
/// not a held modifier: Caps Lock (a lock), `fn` (no evdev code), anything else.
///
/// The device-dependent bit rather than the device-independent one, because holding both shifts
/// and releasing one leaves `NSEventModifierFlagShift` set: only the left/right bit says which key
/// moved (the macOS shell's `handleFlagsChanged`, `InputCapture.swift:345-380`).
pub fn modifier_down_from_macos(keycode: u16, flags: u64) -> Option<bool> {
    let mask: u64 = match keycode {
        0x3B => 0x0001, // Left Control  NX_DEVICELCTLKEYMASK
        0x38 => 0x0002, // Left Shift    NX_DEVICELSHIFTKEYMASK
        0x3C => 0x0004, // Right Shift   NX_DEVICERSHIFTKEYMASK
        0x37 => 0x0008, // Left Command  NX_DEVICELCMDKEYMASK
        0x36 => 0x0010, // Right Command NX_DEVICERCMDKEYMASK
        0x3A => 0x0020, // Left Option   NX_DEVICELALTKEYMASK
        0x3D => 0x0040, // Right Option  NX_DEVICERALTKEYMASK
        0x3E => 0x2000, // Right Control NX_DEVICERCTLKEYMASK
        _ => return None,
    };
    Some(flags & mask != 0)
}

// --- Linux (Wayland) --------------------------------------------------------------------------
//
// `wl_keyboard.key` carries the evdev code itself (XKB's keycode is that plus 8), so a Linux key
// needs no table. Wayland reports modifiers only as XKB masks whose bit positions belong to the
// keymap, and never says which side was pressed, so the shell keeps its own flags from the
// modifier keys it saw go down and up (`LINUX_FLAG_*`, [`linux_flags_after`]): one bit per key,
// both sides apart, as macOS's device-dependent bits are, and Caps Lock as a lock it toggles.

/// The highest evdev key code (`KEY_MAX`). A larger code is no key this protocol can carry.
pub const EVDEV_KEY_MAX: u32 = 0x2ff;
/// `KEY_CAPSLOCK`.
pub const KEY_CAPSLOCK: u32 = 58;

/// Left Control held (`KEY_LEFTCTRL`, 29).
pub const LINUX_FLAG_LEFT_CONTROL: u64 = 1 << 0;
/// Right Control held (`KEY_RIGHTCTRL`, 97).
pub const LINUX_FLAG_RIGHT_CONTROL: u64 = 1 << 1;
/// Left Shift held (`KEY_LEFTSHIFT`, 42).
pub const LINUX_FLAG_LEFT_SHIFT: u64 = 1 << 2;
/// Right Shift held (`KEY_RIGHTSHIFT`, 54).
pub const LINUX_FLAG_RIGHT_SHIFT: u64 = 1 << 3;
/// Left Alt held (`KEY_LEFTALT`, 56).
pub const LINUX_FLAG_LEFT_ALT: u64 = 1 << 4;
/// Right Alt (AltGr) held (`KEY_RIGHTALT`, 100).
pub const LINUX_FLAG_RIGHT_ALT: u64 = 1 << 5;
/// Left Super held (`KEY_LEFTMETA`, 125).
pub const LINUX_FLAG_LEFT_META: u64 = 1 << 6;
/// Right Super held (`KEY_RIGHTMETA`, 126).
pub const LINUX_FLAG_RIGHT_META: u64 = 1 << 7;
/// Caps Lock is on, as the shell toggled it on each Caps Lock press.
pub const LINUX_FLAG_CAPS_LOCK: u64 = 1 << 8;

/// The held-key bit of a Linux modifier key, or `None` for a key that is not a held modifier
/// (Caps Lock is a lock; see [`LINUX_FLAG_CAPS_LOCK`]).
pub fn linux_modifier_flag(code: u32) -> Option<u64> {
    Some(match code {
        29 => LINUX_FLAG_LEFT_CONTROL,
        97 => LINUX_FLAG_RIGHT_CONTROL,
        42 => LINUX_FLAG_LEFT_SHIFT,
        54 => LINUX_FLAG_RIGHT_SHIFT,
        56 => LINUX_FLAG_LEFT_ALT,
        100 => LINUX_FLAG_RIGHT_ALT,
        125 => LINUX_FLAG_LEFT_META,
        126 => LINUX_FLAG_RIGHT_META,
        _ => return None,
    })
}

/// The shell's Linux flags after evdev key `code` went down (`pressed`) or up: a modifier's own
/// bit follows it, a Caps Lock press toggles the lock (its release changes nothing), any other key
/// leaves them as they were.
pub fn linux_flags_after(flags: u64, code: u32, pressed: bool) -> u64 {
    if code == KEY_CAPSLOCK {
        return if pressed {
            flags ^ LINUX_FLAG_CAPS_LOCK
        } else {
            flags
        };
    }
    match linux_modifier_flag(code) {
        Some(bit) if pressed => flags | bit,
        Some(bit) => flags & !bit,
        None => flags,
    }
}

/// The side-independent modifiers from the shell's Linux flags.
pub fn modifiers_from_linux(flags: u64) -> Modifiers {
    let any = |bits: u64| flags & bits != 0;
    Modifiers {
        control: any(LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_RIGHT_CONTROL),
        alt: any(LINUX_FLAG_LEFT_ALT | LINUX_FLAG_RIGHT_ALT),
        shift: any(LINUX_FLAG_LEFT_SHIFT | LINUX_FLAG_RIGHT_SHIFT),
        meta: any(LINUX_FLAG_LEFT_META | LINUX_FLAG_RIGHT_META),
    }
}

/// An evdev code as the wire's, or `None` for the reserved 0 or past [`EVDEV_KEY_MAX`] (dropped,
/// never approximated).
pub fn evdev_from_linux_keycode(code: u32) -> Option<u32> {
    (1..=EVDEV_KEY_MAX).contains(&code).then_some(code)
}

/// A `wl_pointer.button` code as the wire's: the mouse range, `BTN_LEFT` (`0x110`) to `BTN_TASK`
/// (`0x117`), as macOS's buttons 0 to 7 map; anything else is dropped.
pub fn button_from_linux(code: i64) -> Option<u32> {
    let code = u32::try_from(code).ok()?;
    (crate::input::BTN_LEFT..=crate::input::BTN_LEFT + 7)
        .contains(&code)
        .then_some(code)
}

/// Wire units per wheel detent on Linux: `input.md`'s, where 120 is one notch (what the host
/// writes to `REL_WHEEL_HI_RES`; the GTK shell's figure).
pub const LINUX_UNITS_PER_DETENT: f64 = 120.0;

/// A Linux scroll delta in wire units: wheel detents (`axis_value120 / 120`, `precise` false)
/// times [`LINUX_UNITS_PER_DETENT`]; a touchpad's surface pixels (`precise`) 1:1, as macOS's
/// precise deltas are. Sign unchanged (Wayland's +y is down, as GTK's was). Never rounded.
pub fn scroll_units_from_linux(delta: f64, precise: bool) -> f64 {
    if precise {
        delta
    } else {
        delta * LINUX_UNITS_PER_DETENT
    }
}

// --- per-platform dispatch, for the router --------------------------------------------------------

use crate::input::{InputPlatform, Modifiers};

/// The platform's keycode as a Linux evdev code, or `None` to drop the key.
pub fn evdev_from_keycode(platform: InputPlatform, keycode: u32) -> Option<u32> {
    match platform {
        InputPlatform::Macos => u16::try_from(keycode)
            .ok()
            .and_then(evdev_from_macos_keycode),
        InputPlatform::Linux => evdev_from_linux_keycode(keycode),
    }
}

/// The platform's raw modifier flags, side-independent.
pub fn modifiers(platform: InputPlatform, flags: u64) -> Modifiers {
    match platform {
        InputPlatform::Macos => modifiers_from_macos(flags),
        InputPlatform::Linux => modifiers_from_linux(flags),
    }
}

/// Whether the modifier key `keycode` is down after a modifier change. See
/// [`modifier_down_from_macos`].
pub fn modifier_down(platform: InputPlatform, keycode: u32, flags: u64) -> Option<bool> {
    match platform {
        InputPlatform::Macos => u16::try_from(keycode)
            .ok()
            .and_then(|vk| modifier_down_from_macos(vk, flags)),
        InputPlatform::Linux => linux_modifier_flag(keycode).map(|bit| flags & bit != 0),
    }
}

/// For a Caps Lock change, whether the lock is now on; `None` when `keycode` is not Caps Lock.
pub fn caps_lock_change(platform: InputPlatform, keycode: u32, flags: u64) -> Option<bool> {
    match platform {
        InputPlatform::Macos => (keycode == u32::from(MACOS_KEYCODE_CAPS_LOCK))
            .then_some(flags & MACOS_FLAG_CAPS_LOCK != 0),
        InputPlatform::Linux => {
            (keycode == KEY_CAPSLOCK).then_some(flags & LINUX_FLAG_CAPS_LOCK != 0)
        }
    }
}

/// The client's own shortcuts, which go to the local UI even while input is captured: on macOS,
/// Command-Q (quit). Everything else, Command combinations included, reaches the game while
/// captured, as on the macOS reference client. Command-Tab and the like never reach an app.
///
/// Linux has none. Its Quit is Control-Q, and Control is a game key (crouch), so a captured
/// Control-Q is the game's like any other key; quitting while captured goes through release (the
/// release chord) or the HUD. Command is no game key on a Mac, which is why ⌘Q can stay the UI's.
pub fn is_client_shortcut(platform: InputPlatform, keycode: u32, modifiers: Modifiers) -> bool {
    match platform {
        InputPlatform::Macos => keycode == u32::from(MACOS_KEYCODE_Q) && modifiers.meta,
        InputPlatform::Linux => false,
    }
}

/// A mouse button number as its `BTN_*` code. See [`button_from_macos`].
pub fn button_code(platform: InputPlatform, button: i64) -> Option<u32> {
    match platform {
        InputPlatform::Macos => button_from_macos(button),
        InputPlatform::Linux => button_from_linux(button),
    }
}

/// A scroll delta in wire units. See [`scroll_units_from_macos`].
pub fn scroll_units(platform: InputPlatform, delta: f64, precise: bool) -> f64 {
    match platform {
        InputPlatform::Macos => scroll_units_from_macos(delta, precise),
        InputPlatform::Linux => scroll_units_from_linux(delta, precise),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_map_to_evdev() {
        assert_eq!(evdev_from_macos_keycode(0x00), Some(30)); // A -> KEY_A
        assert_eq!(evdev_from_macos_keycode(0x06), Some(44)); // Z -> KEY_Z
        assert_eq!(evdev_from_macos_keycode(0x0C), Some(16)); // Q -> KEY_Q
        assert_eq!(evdev_from_macos_keycode(0x2E), Some(50)); // M -> KEY_M
    }

    #[test]
    fn digits_and_symbols_map() {
        assert_eq!(evdev_from_macos_keycode(0x12), Some(2)); // 1 -> KEY_1
        assert_eq!(evdev_from_macos_keycode(0x1D), Some(11)); // 0 -> KEY_0
        assert_eq!(evdev_from_macos_keycode(0x1B), Some(12)); // - -> KEY_MINUS
        assert_eq!(evdev_from_macos_keycode(0x32), Some(41)); // ` -> KEY_GRAVE
    }

    #[test]
    fn whitespace_and_editing_map() {
        assert_eq!(evdev_from_macos_keycode(0x24), Some(28)); // Return -> KEY_ENTER
        assert_eq!(evdev_from_macos_keycode(0x31), Some(57)); // Space  -> KEY_SPACE
        assert_eq!(evdev_from_macos_keycode(0x33), Some(14)); // Delete -> KEY_BACKSPACE
        assert_eq!(evdev_from_macos_keycode(0x35), Some(1)); // Escape  -> KEY_ESC
    }

    #[test]
    fn modifiers_distinguish_left_and_right() {
        assert_eq!(evdev_from_macos_keycode(0x3B), Some(29)); // LCtrl -> KEY_LEFTCTRL
        assert_eq!(evdev_from_macos_keycode(0x3E), Some(97)); // RCtrl -> KEY_RIGHTCTRL
        assert_eq!(evdev_from_macos_keycode(0x38), Some(42)); // LShift
        assert_eq!(evdev_from_macos_keycode(0x3C), Some(54)); // RShift
        assert_eq!(evdev_from_macos_keycode(0x37), Some(125)); // LCmd -> KEY_LEFTMETA
    }

    #[test]
    fn arrows_and_function_keys_map() {
        assert_eq!(evdev_from_macos_keycode(0x7E), Some(103)); // Up
        assert_eq!(evdev_from_macos_keycode(0x7B), Some(105)); // Left
        assert_eq!(evdev_from_macos_keycode(0x7A), Some(59)); // F1 -> KEY_F1
        assert_eq!(evdev_from_macos_keycode(0x6F), Some(88)); // F12 -> KEY_F12
    }

    #[test]
    fn keypad_maps() {
        assert_eq!(evdev_from_macos_keycode(0x52), Some(82)); // KP0
        assert_eq!(evdev_from_macos_keycode(0x4C), Some(96)); // KP Enter
        assert_eq!(evdev_from_macos_keycode(0x45), Some(78)); // KP +
    }

    #[test]
    fn a_precise_delta_is_forwarded_unchanged() {
        // The wire unit *is* the browser's pixel-mode delta, and a macOS precise delta is already
        // in points = CSS pixels. Anything other than 1:1 makes Photon scroll at a different speed
        // from the web client against the same host (P92-9).
        assert_eq!(scroll_units_from_macos(12.0, true), 12.0);
        assert_eq!(scroll_units_from_macos(-3.5, true), -3.5);
        assert_eq!(scroll_units_from_macos(0.0, true), 0.0);
    }

    #[test]
    fn a_precise_delta_keeps_its_fraction() {
        // The sub-unit case an i32 wire type destroyed entirely (POL-15). The host accumulates it.
        let tiny = scroll_units_from_macos(0.25, true);
        assert_eq!(tiny, 0.25);
        assert!(tiny > 0.0 && tiny < 1.0);
    }

    #[test]
    fn a_classic_wheel_line_is_scaled_to_pixels() {
        // AppKit reports whole lines for a non-precise wheel; the wire wants pixels.
        assert_eq!(scroll_units_from_macos(1.0, false), WHEEL_PIXELS_PER_LINE);
        assert_eq!(scroll_units_from_macos(-3.0, false), -120.0);
        assert_eq!(WHEEL_PIXELS_PER_LINE, 40.0);
    }

    #[test]
    fn captured_macos_deltas_land_where_the_host_expects_them() {
        // Values as macOS actually reports them, checked against what the host does with the
        // result: `REL_WHEEL = round(units / 120)` and `REL_WHEEL_HI_RES = round(units)`
        // (quasar/node-agent/src/session/virtual_input.rs:830-838).
        fn coarse_detents(units: f64) -> i32 {
            (units / 120.0).round() as i32
        }

        // One classic wheel notch: AppKit reports one line.
        let notch = scroll_units_from_macos(1.0, false);
        assert_eq!(notch, 40.0);
        assert_eq!(
            coarse_detents(notch),
            0,
            "one notch is under half a detent, so the coarse axis stays put and the hi-res axis \
             carries it - the same thing the web client produces on macOS"
        );
        // Three notches cross the detent boundary, as they do in the browser.
        assert_eq!(coarse_detents(scroll_units_from_macos(3.0, false)), 1);

        // A slow trackpad drag: a few points per event, fractional.
        assert_eq!(scroll_units_from_macos(2.5, true), 2.5);
        assert_eq!(coarse_detents(2.5), 0);
        // A flick: macOS reports large point deltas, which cross detents on their own.
        assert_eq!(coarse_detents(scroll_units_from_macos(240.0, true)), 2);
    }

    #[test]
    fn scroll_scaling_is_sign_preserving_and_linear() {
        for precise in [true, false] {
            for delta in [-7.5f64, -1.0, -0.25, 0.25, 1.0, 7.5] {
                let scaled = scroll_units_from_macos(delta, precise);
                assert_eq!(scaled.signum(), delta.signum());
                assert!(
                    (scroll_units_from_macos(delta * 2.0, precise) - scaled * 2.0).abs() < 1e-9
                );
            }
        }
    }

    #[test]
    fn mouse_buttons_map_including_the_side_pair() {
        use crate::input::{BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
        assert_eq!(button_from_macos(0), Some(BTN_LEFT));
        assert_eq!(button_from_macos(1), Some(BTN_RIGHT));
        assert_eq!(button_from_macos(2), Some(BTN_MIDDLE));
        assert_eq!(button_from_macos(3), Some(BTN_SIDE));
        assert_eq!(button_from_macos(4), Some(BTN_EXTRA));
        // An unmodelled button is dropped, never fabricated.
        assert_eq!(button_from_macos(8), None);
        assert_eq!(button_from_macos(-1), None);
    }

    #[test]
    fn disagreement_buttons_five_to_seven_map_as_the_swift_table_did() {
        // Core stopped at 4; `MouseButtonMapping.swift` went to 7 (`0x112 + n - 2`). One table now,
        // the wider one.
        use crate::input::{BTN_BACK, BTN_FORWARD, BTN_TASK};
        assert_eq!(button_from_macos(5), Some(BTN_FORWARD));
        assert_eq!(button_from_macos(6), Some(BTN_BACK));
        assert_eq!(button_from_macos(7), Some(BTN_TASK));
        assert_eq!(BTN_TASK, 0x117);
        for n in 2..=7 {
            assert_eq!(button_from_macos(n), Some(0x112 + (n as u32 - 2)));
        }
    }

    #[test]
    fn modifier_presses_come_from_the_device_dependent_bit() {
        // Left shift down: its own bit (0x02) plus the device-independent shift bit.
        assert_eq!(
            modifier_down_from_macos(0x38, MACOS_FLAG_SHIFT | 0x02),
            Some(true)
        );
        // Both shifts held, the right one released: the device-independent bit stays set, the
        // right shift's own bit (0x04) is clear, so this is a release of the right shift.
        assert_eq!(
            modifier_down_from_macos(0x3C, MACOS_FLAG_SHIFT | 0x02),
            Some(false)
        );
        assert_eq!(modifier_down_from_macos(0x3E, 0x2000), Some(true)); // right control
        assert_eq!(modifier_down_from_macos(0x3D, 0x40), Some(true)); // right option
        assert_eq!(modifier_down_from_macos(0x36, 0x10), Some(true)); // right command
        assert_eq!(modifier_down_from_macos(0x37, 0), Some(false)); // left command up
                                                                    // Caps Lock is a lock and fn has no evdev code: neither is a held modifier.
        assert_eq!(modifier_down_from_macos(MACOS_KEYCODE_CAPS_LOCK, 0), None);
        assert_eq!(modifier_down_from_macos(0x3F, 0), None);
    }

    #[test]
    fn side_independent_modifiers_decode() {
        let all = MACOS_FLAG_CONTROL | MACOS_FLAG_OPTION | MACOS_FLAG_SHIFT | MACOS_FLAG_COMMAND;
        let m = modifiers_from_macos(all);
        assert!(m.control && m.alt && m.shift && m.meta);
        assert_eq!(modifiers_from_macos(0), crate::input::Modifiers::default());
    }

    #[test]
    fn command_q_is_the_only_client_shortcut() {
        let cmd = modifiers_from_macos(MACOS_FLAG_COMMAND);
        let q = u32::from(MACOS_KEYCODE_Q);
        assert!(is_client_shortcut(InputPlatform::Macos, q, cmd));
        assert!(!is_client_shortcut(
            InputPlatform::Macos,
            q,
            crate::input::Modifiers::default()
        ));
        // Command-W, Command-Tab-like combinations and the rest reach the game while captured.
        assert!(!is_client_shortcut(InputPlatform::Macos, 0x0D, cmd));
        assert!(!is_client_shortcut(InputPlatform::Macos, 0x30, cmd));
    }

    #[test]
    fn linux_keys_are_their_own_evdev_codes() {
        assert_eq!(evdev_from_keycode(InputPlatform::Linux, 30), Some(30)); // KEY_A
        assert_eq!(evdev_from_keycode(InputPlatform::Linux, 1), Some(1)); // KEY_ESC
        assert_eq!(evdev_from_keycode(InputPlatform::Linux, 0x2ff), Some(0x2ff));
        assert_eq!(
            evdev_from_keycode(InputPlatform::Linux, 0),
            None,
            "reserved"
        );
        assert_eq!(
            evdev_from_keycode(InputPlatform::Linux, 0x300),
            None,
            "past KEY_MAX"
        );
    }

    #[test]
    fn linux_flags_follow_each_modifier_key_and_toggle_caps_lock() {
        let mut flags = 0;
        flags = linux_flags_after(flags, 29, true); // left Control
        flags = linux_flags_after(flags, 54, true); // right Shift
        flags = linux_flags_after(flags, 30, true); // A: no change
        assert_eq!(flags, LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_RIGHT_SHIFT);
        let m = modifiers(InputPlatform::Linux, flags);
        assert!(m.control && m.shift && !m.alt && !m.meta);
        assert_eq!(modifier_down(InputPlatform::Linux, 54, flags), Some(true));
        assert_eq!(modifier_down(InputPlatform::Linux, 42, flags), Some(false));
        // Both shifts held, one let go: still shifted, and the right one is down.
        flags = linux_flags_after(flags, 42, true);
        flags = linux_flags_after(flags, 42, false);
        assert!(modifiers(InputPlatform::Linux, flags).shift);
        // Caps Lock toggles on its press only, and is no held modifier.
        flags = linux_flags_after(flags, KEY_CAPSLOCK, true);
        assert_eq!(
            caps_lock_change(InputPlatform::Linux, KEY_CAPSLOCK, flags),
            Some(true)
        );
        flags = linux_flags_after(flags, KEY_CAPSLOCK, false);
        assert_eq!(
            caps_lock_change(InputPlatform::Linux, KEY_CAPSLOCK, flags),
            Some(true)
        );
        flags = linux_flags_after(flags, KEY_CAPSLOCK, true);
        assert_eq!(
            caps_lock_change(InputPlatform::Linux, KEY_CAPSLOCK, flags),
            Some(false)
        );
        assert_eq!(
            modifier_down(InputPlatform::Linux, KEY_CAPSLOCK, flags),
            None
        );
        assert_eq!(caps_lock_change(InputPlatform::Linux, 30, flags), None);
    }

    #[test]
    fn linux_buttons_and_scroll() {
        assert_eq!(button_code(InputPlatform::Linux, 0x110), Some(0x110));
        assert_eq!(button_code(InputPlatform::Linux, 0x113), Some(0x113)); // BTN_SIDE
        assert_eq!(button_code(InputPlatform::Linux, 0x117), Some(0x117));
        assert_eq!(button_code(InputPlatform::Linux, 0x118), None);
        assert_eq!(button_code(InputPlatform::Linux, 0x10f), None);
        assert_eq!(button_code(InputPlatform::Linux, -1), None);
        // A wheel notch is one host detent; a touchpad's pixels go 1:1, fractions kept.
        assert_eq!(scroll_units(InputPlatform::Linux, 1.0, false), 120.0);
        assert_eq!(scroll_units(InputPlatform::Linux, -0.5, false), -60.0);
        assert_eq!(scroll_units(InputPlatform::Linux, 2.25, true), 2.25);
    }

    #[test]
    fn linux_has_no_client_shortcut() {
        // Control-Q is the app's Quit, but Control crouches: captured, it is the game's.
        let control = modifiers_from_linux(LINUX_FLAG_LEFT_CONTROL);
        assert!(!is_client_shortcut(InputPlatform::Linux, 16, control));
        let chord = modifiers_from_linux(
            LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_LEFT_ALT | LINUX_FLAG_RIGHT_SHIFT,
        );
        assert!(!is_client_shortcut(InputPlatform::Linux, 16, chord));
    }

    #[test]
    fn unmapped_keys_return_none() {
        assert_eq!(evdev_from_macos_keycode(0x3F), None); // fn key
        assert_eq!(evdev_from_macos_keycode(0xFFFF), None); // out of range
    }

    #[test]
    fn mapping_has_no_output_collisions() {
        // Every mapped macOS keycode must resolve to a distinct evdev code — a collision would
        // mean two physical keys are indistinguishable to the host. Sweep the whole u16 keycode
        // space and assert uniqueness of the Some(_) outputs.
        use std::collections::HashMap;
        let mut seen: HashMap<u32, u16> = HashMap::new();
        for vk in 0u16..=0xFF {
            if let Some(code) = evdev_from_macos_keycode(vk) {
                if let Some(prev) = seen.insert(code, vk) {
                    panic!("evdev {code} produced by both vk {prev:#x} and vk {vk:#x}");
                }
            }
        }
        // Sanity: we mapped a substantial, complete-keyboard set.
        assert!(
            seen.len() >= 110,
            "expected >=110 mapped keys, got {}",
            seen.len()
        );
    }
}
