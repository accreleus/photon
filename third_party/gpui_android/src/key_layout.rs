//! What each key types on each keyboard. Android knows, by the layout chosen for
//! the keyboard; it is asked once for a key with the modifiers held, and again
//! after that keyboard has changed.
//!
//! Plain numbers in and out, so its tests run on any host. `android::jni` asks
//! Android (`KeyCharacterMap`), and `text_input` says what a character does.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// More answers than keyboards in use give. Beyond this all are asked for again.
const KEPT: usize = 4096;

/// `KeyEvent.META_SCROLL_LOCK_ON`: no layout looks at it.
const META_SCROLL_LOCK_ON: i32 = 0x40_0000;

/// The answers so far, for every keyboard.
pub struct KeyLayouts(Mutex<Known>);

struct Known {
    /// By device, key code and modifiers.
    characters: BTreeMap<(i32, i32, i32), i32>,
    /// How often a keyboard has changed.
    changes: u64,
}

impl Default for KeyLayouts {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyLayouts {
    pub const fn new() -> Self {
        KeyLayouts(Mutex::new(Known {
            characters: BTreeMap::new(),
            changes: 0,
        }))
    }

    /// `KeyCharacterMap.get(code, meta)` of `device`. `ask` gets it from Android,
    /// and is not called for what is known; nothing it fails to get is kept. Nor
    /// is an answer when a keyboard changed meanwhile: it may be the old layout's.
    pub fn character(
        &self,
        device: i32,
        code: i32,
        meta: i32,
        ask: impl FnOnce() -> Option<i32>,
    ) -> Option<i32> {
        let key = (device, code, meta & !META_SCROLL_LOCK_ON);
        let changes = {
            let known = self.known();
            if let Some(character) = known.characters.get(&key) {
                return Some(*character);
            }
            known.changes
        };
        // Not under the lock: a change is reported on another thread.
        let character = ask()?;
        let mut known = self.known();
        if known.changes == changes {
            if known.characters.len() >= KEPT {
                known.characters.clear();
            }
            known.characters.insert(key, character);
        }
        Some(character)
    }

    /// `device` came, went, or has another layout.
    pub fn changed(&self, device: i32) {
        let mut known = self.known();
        known.changes += 1;
        known.characters.retain(|(of, _, _), _| *of != device);
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const KEYCODE_Y: i32 = 53;
    const SHIFT: i32 = 0x41;

    fn never() -> Option<i32> {
        panic!("this is known")
    }

    #[test]
    fn a_key_is_asked_for_once() {
        let layouts = KeyLayouts::new();
        let get = |device, meta, answer: char| {
            layouts.character(device, KEYCODE_Y, meta, || Some(answer as i32))
        };
        assert_eq!(get(3, 0, 'z'), Some('z' as i32));
        assert_eq!(get(3, SHIFT, 'Z'), Some('Z' as i32));
        assert_eq!(get(4, 0, 'y'), Some('y' as i32), "another keyboard's own");
        assert_eq!(layouts.character(3, 54, 0, || Some('y' as i32)), Some(121));
        for (device, meta, known) in [(3, 0, 'z'), (3, SHIFT, 'Z'), (4, 0, 'y')] {
            for scroll_lock in [0, META_SCROLL_LOCK_ON] {
                let again = layouts.character(device, KEYCODE_Y, meta | scroll_lock, never);
                assert_eq!(again, Some(known as i32));
            }
        }
    }

    #[test]
    fn no_character_is_an_answer_and_a_failure_is_none() {
        let layouts = KeyLayouts::new();
        assert_eq!(layouts.character(3, 131, 0, || None), None);
        assert_eq!(layouts.character(3, 131, 0, || Some(0)), Some(0));
        assert_eq!(layouts.character(3, 131, 0, never), Some(0));
    }

    #[test]
    fn a_changed_keyboard_is_asked_again_and_no_other() {
        let layouts = KeyLayouts::new();
        for device in [3, 4] {
            let _ = layouts.character(device, KEYCODE_Y, 0, || Some('y' as i32));
        }
        layouts.changed(3);
        let german = layouts.character(3, KEYCODE_Y, 0, || Some('z' as i32));
        assert_eq!(german, Some('z' as i32));
        assert_eq!(layouts.character(4, KEYCODE_Y, 0, never), Some('y' as i32));
    }

    #[test]
    fn an_answer_a_change_overtook_is_not_kept() {
        let layouts = KeyLayouts::new();
        let old = layouts.character(3, KEYCODE_Y, 0, || {
            layouts.changed(3);
            Some('y' as i32)
        });
        assert_eq!(old, Some('y' as i32));
        let new = layouts.character(3, KEYCODE_Y, 0, || Some('z' as i32));
        assert_eq!(new, Some('z' as i32));
    }

    #[test]
    fn no_more_than_so_many_are_kept() {
        let layouts = KeyLayouts::new();
        let asked = Cell::new(0);
        for meta in 0..3 * KEPT as i32 {
            layouts.character(3, KEYCODE_Y, meta, || {
                asked.set(asked.get() + 1);
                Some(0)
            });
            assert!(layouts.known().characters.len() <= KEPT);
        }
        assert_eq!(asked.get(), 3 * KEPT);
    }
}
