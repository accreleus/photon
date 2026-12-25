//! Android's key codes, modifiers and mouse buttons as the Linux ones core already takes
//! (`InputPlatform::Linux`): evdev codes, `keymap`'s `LINUX_FLAG_*` and `BTN_*`. Nothing here is
//! Android's, so it is tested on any host.
//!
//! A game goes by a key's place on the keyboard, which `KEYCODE_*` does not say: a French or German
//! layout gives the A where a US keyboard has its Q the code of an A, and the extra key of an ISO
//! keyboard the code of its neighbour. The event's scan code is the place, and it is evdev's own
//! code, so [`position`] takes that. A key no hardware sent (another app's, `adb shell input`) has
//! none, and its place is its key code's on a US keyboard ([`evdev_key`]: Android's `Generic.kl`
//! read backwards).
//!
//! What a key means to Photon (Back, the system's keys) goes by its key code.

use quasar_client_core::input::{InputPlatform, RawInput};
use quasar_client_core::keymap;

/// `KeyEvent.KEYCODE_BACK`: the system's Back.
pub const KEYCODE_BACK: i32 = 4;
/// `KeyEvent.KEYCODE_ESCAPE`: a keyboard's Escape.
pub const KEYCODE_ESCAPE: i32 = 111;

/// The evdev code (`KEY_*`) of an Android key code, or `None` when it is no key of a keyboard's.
pub fn evdev_key(code: i32) -> Option<u32> {
    Some(match code {
        // KEYCODE_0, then KEYCODE_1 to KEYCODE_9.
        7 => 11,
        8..=16 => code as u32 - 6,
        // The arrows: up, down, left, right.
        19 => 103,
        20 => 108,
        21 => 105,
        22 => 106,
        // KEYCODE_A to KEYCODE_Z.
        29 => 30,
        30 => 48,
        31 => 46,
        32 => 32,
        33 => 18,
        34 => 33,
        35 => 34,
        36 => 35,
        37 => 23,
        38 => 36,
        39 => 37,
        40 => 38,
        41 => 50,
        42 => 49,
        43 => 24,
        44 => 25,
        45 => 16,
        46 => 19,
        47 => 31,
        48 => 20,
        49 => 22,
        50 => 47,
        51 => 17,
        52 => 45,
        53 => 21,
        54 => 44,
        55 => 51,                      // comma
        56 => 52,                      // period
        57 => 56,                      // left Alt
        58 => 100,                     // right Alt
        59 => 42,                      // left Shift
        60 => 54,                      // right Shift
        61 => 15,                      // Tab
        62 => 57,                      // Space
        66 => 28,                      // Enter
        67 => 14,                      // Backspace (KEYCODE_DEL)
        68 => 41,                      // grave
        69 => 12,                      // minus
        70 => 13,                      // equals
        71 => 26,                      // left bracket
        72 => 27,                      // right bracket
        73 => 43,                      // backslash
        74 => 39,                      // semicolon
        75 => 40,                      // apostrophe
        76 => 53,                      // slash
        82 => 127,                     // the context menu key (KEY_COMPOSE)
        92 => 104,                     // Page Up
        93 => 109,                     // Page Down
        KEYCODE_ESCAPE => 1,           // Escape
        112 => 111,                    // Delete (KEYCODE_FORWARD_DEL)
        113 => 29,                     // left Control
        114 => 97,                     // right Control
        115 => 58,                     // Caps Lock
        116 => 70,                     // Scroll Lock
        117 => 125,                    // left Meta
        118 => 126,                    // right Meta
        120 => 99,                     // Print Screen (KEYCODE_SYSRQ)
        121 => 119,                    // Pause (KEYCODE_BREAK)
        122 => 102,                    // Home (KEYCODE_MOVE_HOME)
        123 => 107,                    // End (KEYCODE_MOVE_END)
        124 => 110,                    // Insert
        131..=140 => code as u32 - 72, // F1 to F10
        141 => 87,                     // F11
        142 => 88,                     // F12
        143 => 69,                     // Num Lock
        // The number pad: 0, 1 to 9, then its operators.
        144 => 82,
        145 => 79,
        146 => 80,
        147 => 81,
        148 => 75,
        149 => 76,
        150 => 77,
        151 => 71,
        152 => 72,
        153 => 73,
        154 => 98,
        155 => 55,
        156 => 74,
        157 => 78,
        158 => 83,
        159 => 121,
        160 => 96,
        161 => 117,
        // Japanese keyboards: Zenkaku/Hankaku, Muhenkan, Henkan, Katakana/Hiragana, Yen, Ro.
        211 => 85,
        213 => 94,
        214 => 92,
        215 => 93,
        216 => 124,
        217 => 89,
        _ => return None,
    })
}

/// The last scan code that is a keyboard's. From `BTN_MISC` (`0x100`) on they are buttons, and past
/// those the keys of remotes and phones.
const LAST_KEYBOARD_SCAN: i32 = 0xff;

/// The evdev code of a key by its place: its scan code, or without a keyboard's its key code's
/// ([`evdev_key`]).
pub fn position(code: i32, scan: i32) -> Option<u32> {
    if (1..=LAST_KEYBOARD_SCAN).contains(&scan) {
        Some(scan as u32)
    } else {
        evdev_key(code)
    }
}

/// `KeyEvent.META_*_LEFT_ON` and `_RIGHT_ON`, with core's flag for each.
const META: [(i32, u64); 8] = [
    (0x10, keymap::LINUX_FLAG_LEFT_ALT),
    (0x20, keymap::LINUX_FLAG_RIGHT_ALT),
    (0x40, keymap::LINUX_FLAG_LEFT_SHIFT),
    (0x80, keymap::LINUX_FLAG_RIGHT_SHIFT),
    (0x2000, keymap::LINUX_FLAG_LEFT_CONTROL),
    (0x4000, keymap::LINUX_FLAG_RIGHT_CONTROL),
    (0x2_0000, keymap::LINUX_FLAG_LEFT_META),
    (0x4_0000, keymap::LINUX_FLAG_RIGHT_META),
];

/// A keyboard's modifiers as core follows them. Android says with every key which are held, side by
/// side, so a modifier let go while another window had the keyboard is not left down here. Caps
/// Lock is followed from its own presses, as on Linux: Android turns its flag on the press or the
/// release, depending on the version, and core sends a press for each change.
#[derive(Debug, Default)]
pub struct Modifiers {
    caps_lock: bool,
}

impl Modifiers {
    /// The key at `keycode` ([`position`]) as core's raw input, with the event's `getMetaState()`.
    /// `None` when it is nothing for core (Caps Lock's release).
    pub fn key(
        &mut self,
        keycode: u32,
        pressed: bool,
        repeat: bool,
        meta: i32,
    ) -> Option<RawInput> {
        let platform = InputPlatform::Linux;
        let mut flags = META
            .iter()
            .filter(|(bit, _)| meta & bit != 0)
            .fold(0, |flags, (_, flag)| flags | flag);
        if keycode == keymap::KEY_CAPSLOCK {
            if !pressed || repeat {
                return None;
            }
            self.caps_lock = !self.caps_lock;
        }
        if self.caps_lock {
            flags |= keymap::LINUX_FLAG_CAPS_LOCK;
        }
        if keycode == keymap::KEY_CAPSLOCK {
            return Some(RawInput::ModifierKey {
                platform,
                keycode,
                flags,
            });
        }
        // The key's own bit follows the key, whatever its event says of it.
        let flags = keymap::linux_flags_after(flags, keycode, pressed);
        let modifier = keymap::linux_modifier_flag(keycode).is_some();
        Some(if modifier && !repeat {
            RawInput::ModifierKey {
                platform,
                keycode,
                flags,
            }
        } else {
            RawInput::Key {
                platform,
                keycode,
                pressed,
                repeat,
                flags,
            }
        })
    }
}

/// `MotionEvent.BUTTON_*` as `BTN_*`: primary, secondary, tertiary, back and forward.
pub fn mouse_button(button: u32) -> Option<i64> {
    use quasar_client_core::input::{BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
    Some(i64::from(match button {
        1 => BTN_LEFT,
        2 => BTN_RIGHT,
        4 => BTN_MIDDLE,
        8 => BTN_SIDE,
        16 => BTN_EXTRA,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::keymap::{
        LINUX_FLAG_CAPS_LOCK, LINUX_FLAG_LEFT_CONTROL, LINUX_FLAG_LEFT_SHIFT,
        LINUX_FLAG_RIGHT_SHIFT,
    };
    use std::collections::BTreeMap;

    /// The evdev codes of a row of a US keyboard, which run in the order of its keys.
    fn row(first: u32, keys: &str) -> impl Iterator<Item = (char, u32)> + '_ {
        keys.chars()
            .enumerate()
            .map(move |(index, key)| (key, first + index as u32))
    }

    /// The letters, digits and punctuation, written down the way evdev orders them (by row) and
    /// not the way the table does, so a slip in either shows.
    #[test]
    fn the_typing_keys_are_where_evdev_has_them() {
        let evdev: BTreeMap<char, u32> = row(2, "1234567890-=")
            .chain(row(16, "qwertyuiop[]"))
            .chain(row(30, "asdfghjkl;'`"))
            .chain(row(43, "\\zxcvbnm,./"))
            .collect();
        assert_eq!(evdev.len(), 47);
        let letters = ('a'..='z').zip(29..);
        let digits = ('0'..='9').zip(7..);
        let punctuation = [
            (',', 55),
            ('.', 56),
            ('`', 68),
            ('-', 69),
            ('=', 70),
            ('[', 71),
            (']', 72),
            ('\\', 73),
            (';', 74),
            ('\'', 75),
            ('/', 76),
        ];
        let mut checked = 0;
        for (key, code) in letters.chain(digits).chain(punctuation) {
            assert_eq!(evdev_key(code), Some(evdev[&key]), "{key}");
            checked += 1;
        }
        assert_eq!(checked, evdev.len());
    }

    #[test]
    fn the_other_keys_are_where_evdev_has_them() {
        for (name, code, evdev) in [
            ("Escape", 111, 1),
            ("Enter", 66, 28),
            ("Tab", 61, 15),
            ("Backspace", 67, 14),
            ("Space", 62, 57),
            ("Delete", 112, 111),
            ("Insert", 124, 110),
            ("Home", 122, 102),
            ("End", 123, 107),
            ("Page Up", 92, 104),
            ("Page Down", 93, 109),
            ("Up", 19, 103),
            ("Down", 20, 108),
            ("Left", 21, 105),
            ("Right", 22, 106),
            ("left Control", 113, 29),
            ("right Control", 114, 97),
            ("left Shift", 59, 42),
            ("right Shift", 60, 54),
            ("left Alt", 57, 56),
            ("right Alt", 58, 100),
            ("left Meta", 117, 125),
            ("right Meta", 118, 126),
            ("Caps Lock", 115, 58),
            ("Num Lock", 143, 69),
            ("Scroll Lock", 116, 70),
            ("Print Screen", 120, 99),
            ("Pause", 121, 119),
            ("number pad 0", 144, 82),
            ("number pad 5", 149, 76),
            ("number pad 9", 153, 73),
            ("number pad Enter", 160, 96),
        ] {
            assert_eq!(evdev_key(code), Some(evdev), "{name}");
        }
        let function: Vec<Option<u32>> = (131..=142).map(evdev_key).collect();
        let evdev: Vec<Option<u32>> = (59..=68).chain([87, 88]).map(Some).collect();
        assert_eq!(function, evdev, "F1 to F12");
    }

    #[test]
    fn no_two_keys_are_one_evdev_key() {
        let mut seen = BTreeMap::new();
        for code in 0..400 {
            if let Some(evdev) = evdev_key(code) {
                assert_eq!(seen.insert(evdev, code), None, "{code} is {evdev} too");
            }
        }
    }

    #[test]
    fn the_systems_keys_are_never_the_games() {
        // Home, Back, call, end call, volume, power, camera, media, mute, search, a gamepad's A,
        // app switch, brightness, sleep, wake.
        for code in [
            0, 3, 4, 5, 6, 24, 25, 26, 27, 79, 84, 85, 86, 87, 88, 91, 96, 126, 164, 187, 220, 221,
            223, 224,
        ] {
            assert_eq!(evdev_key(code), None, "{code}");
        }
    }

    fn flags(raw: Option<RawInput>) -> u64 {
        match raw {
            Some(RawInput::Key { flags, .. } | RawInput::ModifierKey { flags, .. }) => flags,
            other => panic!("no key: {other:?}"),
        }
    }

    #[test]
    fn modifiers_come_with_every_key_side_by_side() {
        let mut keyboard = Modifiers::default();
        // Control+Shift+A, each side its own bit.
        assert_eq!(
            keyboard.key(30, true, false, 0x2000 | 0x80 | 0x1001),
            Some(RawInput::Key {
                platform: InputPlatform::Linux,
                keycode: 30,
                pressed: true,
                repeat: false,
                flags: LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_RIGHT_SHIFT,
            })
        );
        // Shift was let go in another window: the next key says so.
        assert_eq!(flags(keyboard.key(30, true, false, 0)), 0);
    }

    /// The modifier's own bit is the key's, on a version whose event leaves it out or keeps it.
    #[test]
    fn a_modifier_change_carries_its_own_side() {
        let mut keyboard = Modifiers::default();
        for meta in [0, 0x41] {
            assert_eq!(
                keyboard.key(42, true, false, meta),
                Some(RawInput::ModifierKey {
                    platform: InputPlatform::Linux,
                    keycode: 42,
                    flags: LINUX_FLAG_LEFT_SHIFT,
                })
            );
            assert_eq!(flags(keyboard.key(42, false, false, meta)), 0);
        }
        // Held down, it repeats: a repeat, which core drops, and no second press.
        assert!(matches!(
            keyboard.key(42, true, true, 0x41),
            Some(RawInput::Key { repeat: true, .. })
        ));
    }

    #[test]
    fn caps_lock_changes_once_per_press() {
        let mut keyboard = Modifiers::default();
        assert_eq!(
            keyboard.key(58, true, false, 0),
            Some(RawInput::ModifierKey {
                platform: InputPlatform::Linux,
                keycode: 58,
                flags: LINUX_FLAG_CAPS_LOCK,
            })
        );
        assert_eq!(keyboard.key(58, true, true, 0), None, "a repeat");
        assert_eq!(keyboard.key(58, false, false, 0x10_0000), None);
        assert_eq!(
            flags(keyboard.key(30, true, false, 0)),
            LINUX_FLAG_CAPS_LOCK
        );
        assert_eq!(flags(keyboard.key(58, true, false, 0x10_0000)), 0);
    }

    /// AOSP's French layout: where a US keyboard has Q, A, W and Z the letters are A, Q, Z and W.
    #[test]
    fn a_key_is_where_it_is_and_not_what_it_types() {
        for (types, code, scan) in [("A", 29, 16), ("Q", 45, 30), ("Z", 54, 17), ("W", 51, 44)] {
            assert_eq!(position(code, scan), Some(scan as u32), "{types}");
            assert_ne!(evdev_key(code), Some(scan as u32), "{types}");
        }
        // The key beside an ISO keyboard's left Shift (KEY_102ND), which Android calls a backslash.
        assert_eq!(position(73, 86), Some(86));
        assert_eq!(position(73, 43), Some(43));
        // F13 has a place and no key code.
        assert_eq!(position(0, 183), Some(183));
    }

    #[test]
    fn a_key_without_a_scan_code_is_its_key_codes() {
        assert_eq!(position(29, 0), Some(30));
        assert_eq!(position(29, -1), Some(30));
        // A gamepad's A and a remote's centre are no places on a keyboard.
        assert_eq!((position(96, 304), position(23, 353)), (None, None));
        assert_eq!(position(24, 0), None);
    }

    #[test]
    fn mouse_buttons_are_linuxs() {
        let codes: Vec<Option<i64>> = [1, 2, 4, 8, 16].map(mouse_button).to_vec();
        assert_eq!(
            codes,
            [0x110, 0x111, 0x112, 0x113, 0x114].map(Some).to_vec()
        );
        // A stylus's buttons are not a mouse's.
        assert_eq!((mouse_button(0), mouse_button(32)), (None, None));
    }
}
