//! Keys already down when a page opened (the browser build, #186): the key that opened a link is
//! often still held as its page loads, and the browser repeats it there. Nothing on the page was
//! pressed, so neither the repeats nor the release may reach the page.

use std::collections::HashSet;

/// The keys whose press this page has seen.
#[derive(Debug, Default)]
pub struct HeldKeys {
    pressed: HashSet<String>,
}

impl HeldKeys {
    /// The key `code` went down, `repeat` when the system repeats it. Whether the page may have
    /// it: always for a press, for a repeat only of a press the page saw.
    pub fn down(&mut self, code: &str, repeat: bool) -> bool {
        if !repeat {
            self.pressed.insert(code.to_owned());
        }
        self.pressed.contains(code)
    }

    /// The key `code` went up. Whether the page may have it: only after a press it saw.
    pub fn up(&mut self, code: &str) -> bool {
        self.pressed.remove(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_held_since_before_the_page_reaches_it_only_once_pressed_again() {
        let mut keys = HeldKeys::default();
        for code in ["Enter", "Space"] {
            assert!(!keys.down(code, true), "a repeat of a press never seen");
            assert!(!keys.down(code, true));
            assert!(!keys.up(code), "nor its release");
            assert!(!keys.down(code, true), "still not pressed here");
            assert!(keys.down(code, false), "a fresh press");
            assert!(keys.down(code, true), "and its repeats");
            assert!(keys.up(code));
        }
    }

    #[test]
    fn another_keys_press_does_not_let_a_held_one_through() {
        let mut keys = HeldKeys::default();
        assert!(!keys.down("Enter", true));
        assert!(keys.down("ShiftLeft", false));
        assert!(!keys.down("Enter", true));
        assert!(keys.up("ShiftLeft"));
        assert!(!keys.up("Enter"));
    }
}
