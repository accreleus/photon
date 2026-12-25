//! A composition belongs to the text input it began in (PHOTON W6).
//!
//! The browser composes in the hidden element, whichever of the app's text inputs has focus,
//! and reports the composed text as a whole with every update. A composition stays with the
//! text input that had focus at `compositionstart`: when that one goes away, when another
//! takes focus, or when its edit ends while it keeps focus, the composition is dropped: its
//! updates and its end are ignored, and the element is emptied. A composition inside one
//! text input is as before.
//!
//! Keys that the browser gives to a composition stay with it too (issue #321): the app does
//! not act on them. Tab and shortcuts are the app's even then.
//!
//! This module is plain `std`, so its tests run on the host
//! (`scripts/check/check-photon-web.sh`).

/// What the backend knows of the browser's composition. `F` names a text input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Composition<F> {
    /// None is running.
    #[default]
    Idle,
    /// One is running, begun while this text input had focus (`None`: while none had).
    Running(Option<F>),
    /// One is running in the browser, but the text input it began in no longer has focus:
    /// nothing of it is applied until the next one starts.
    Dropped,
}

impl<F: Copy + PartialEq> Composition<F> {
    /// `compositionstart`, or an update with none running, while `focused` has focus.
    pub(crate) fn started(focused: Option<F>) -> Self {
        Composition::Running(focused)
    }

    /// The text input with focus is now `focused`. Returns what the composition is from now
    /// on, and whether this dropped it (the element is then emptied).
    pub(crate) fn with_focus_on(self, focused: Option<F>) -> (Self, bool) {
        match self {
            Composition::Running(began) if began != focused => (Composition::Dropped, true),
            same => (same, false),
        }
    }

    /// Whether an update or the end of the browser's composition is applied to the text input
    /// that has focus.
    pub(crate) fn applies(self) -> bool {
        self != Composition::Dropped
    }
}

/// Whether a composition was left by its text input while that input kept focus. `composed`:
/// the last update put text into the input. `marked`: the input still holds marked text. Text
/// was put in and none is marked any more: the input's edit ended in between (a form that
/// ended where it stands). After an update that composed nothing there is no marked text to
/// look for, so nothing follows from its absence.
pub(crate) fn left_in_place(composed: bool, marked: bool) -> bool {
    composed && !marked
}

/// Whether a key press belongs to the browser's composition (issue #321). Such a key is not
/// the app's: Enter that takes a candidate submits nothing, Escape that cancels one closes
/// nothing, and a letter is not typed by key beside the composed text.
///
/// - The code 229 is the browser's word that an input method took the key: always the
///   composition's.
/// - Any other key pressed while the browser composes (`is_composing`) is the composition's
///   too, except Tab (`tab`, with or without Shift) and a shortcut ([`is_shortcut`]). Some
///   browsers send those plainly while a composition is open, and they are the app's: Tab
///   moves the focus, which ends the composition for the text input it leaves.
pub(crate) fn key_is_the_compositions(
    is_composing: bool,
    key_code: u32,
    tab: bool,
    shortcut: bool,
) -> bool {
    key_code == 229 || (is_composing && !tab && !shortcut)
}

/// Whether a key's modifiers make it a shortcut and not text: Ctrl or Cmd, without Alt (a
/// keyboard's AltGr can report Ctrl and Alt together, and types text).
pub(crate) fn is_shortcut(control: bool, platform: bool, alt: bool) -> bool {
    (control || platform) && !alt
}

/// Whether an `input` or `beforeinput` event of this type is part of a composition.
pub(crate) fn input_is_the_compositions(input_type: &str) -> bool {
    matches!(
        input_type,
        "insertCompositionText"
            | "deleteCompositionText"
            | "insertFromComposition"
            | "deleteByComposition"
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Composition, input_is_the_compositions, is_shortcut, key_is_the_compositions, left_in_place,
    };

    #[test]
    fn a_composition_whose_text_input_ended_its_edit_is_left() {
        // An ordinary composition: every update finds the text of the one before marked.
        assert!(!left_in_place(true, true));
        // The first update, and one after an update that composed nothing.
        assert!(!left_in_place(false, false));
        assert!(!left_in_place(false, true));
        // Text was composed and the input holds no marked text: its edit ended in between.
        assert!(left_in_place(true, false));
    }

    /// A key as the rule sees it: its name here, its code, whether it is Tab, and its Ctrl,
    /// Cmd and Alt.
    type Key = (&'static str, u32, bool, (bool, bool, bool));

    const NONE: (bool, bool, bool) = (false, false, false);
    const KEYS: [Key; 9] = [
        ("Tab", 9, true, NONE),
        ("Shift+Tab", 9, true, NONE),
        ("Ctrl+K", 75, false, (true, false, false)),
        ("Cmd+K", 75, false, (false, true, false)),
        ("Ctrl+Alt+A", 65, false, (true, false, true)),
        ("Enter", 13, false, NONE),
        ("Escape", 27, false, NONE),
        ("ArrowLeft", 37, false, NONE),
        ("A", 65, false, NONE),
    ];

    fn the_compositions(is_composing: bool, code: u32, key: Key) -> bool {
        let (_, _, tab, (control, platform, alt)) = key;
        key_is_the_compositions(is_composing, code, tab, is_shortcut(control, platform, alt))
    }

    #[test]
    fn a_key_with_the_code_229_is_always_the_compositions() {
        for key in KEYS {
            for is_composing in [true, false] {
                assert!(the_compositions(is_composing, 229, key), "{}", key.0);
            }
        }
    }

    #[test]
    fn while_composing_only_tab_and_shortcuts_are_the_apps() {
        for key in KEYS {
            let the_apps = matches!(key.0, "Tab" | "Shift+Tab" | "Ctrl+K" | "Cmd+K");
            assert_eq!(the_compositions(true, key.1, key), !the_apps, "{}", key.0);
        }
    }

    #[test]
    fn with_no_composition_every_key_is_the_apps() {
        for key in KEYS {
            assert!(!the_compositions(false, key.1, key), "{}", key.0);
        }
    }

    #[test]
    fn alt_with_ctrl_types_text_and_is_no_shortcut() {
        assert!(is_shortcut(true, false, false));
        assert!(is_shortcut(false, true, false));
        assert!(is_shortcut(true, true, false));
        assert!(!is_shortcut(true, false, true), "AltGr");
        assert!(!is_shortcut(false, false, true));
        assert!(!is_shortcut(false, false, false));
    }

    #[test]
    fn only_a_compositions_input_types_are_its_own() {
        for input_type in [
            "insertCompositionText",
            "deleteCompositionText",
            "insertFromComposition",
            "deleteByComposition",
        ] {
            assert!(input_is_the_compositions(input_type), "{input_type}");
        }
        for input_type in ["insertText", "insertFromPaste", "deleteContentBackward", ""] {
            assert!(!input_is_the_compositions(input_type), "{input_type}");
        }
    }

    #[test]
    fn a_composition_inside_one_text_input_is_applied_throughout() {
        let composition = Composition::started(Some(1));
        // Drawn again and again for the same text input, as after every frame.
        let (composition, dropped) = composition.with_focus_on(Some(1));
        assert!(!dropped);
        let (composition, dropped) = composition.with_focus_on(Some(1));
        assert!(!dropped);
        assert!(composition.applies());
        assert_eq!(composition, Composition::Running(Some(1)));
    }

    #[test]
    fn another_text_input_taking_focus_drops_the_composition() {
        let (composition, dropped) = Composition::started(Some(1)).with_focus_on(Some(2));
        assert!(dropped, "the element is emptied once");
        assert!(!composition.applies());
        // Later frames, and the first text input coming back, change nothing: it stays dropped
        // until the browser starts another one.
        for focused in [Some(2), Some(1), None] {
            let (still, dropped) = composition.with_focus_on(focused);
            assert_eq!(still, Composition::Dropped);
            assert!(!dropped);
        }
    }

    #[test]
    fn the_text_input_going_away_drops_the_composition() {
        let (composition, dropped) = Composition::started(Some(1)).with_focus_on(None);
        assert!(dropped);
        assert!(!composition.applies());
    }

    #[test]
    fn a_composition_begun_with_no_text_input_is_not_given_to_the_next_one() {
        let (composition, dropped) = Composition::<u32>::started(None).with_focus_on(Some(1));
        assert!(dropped);
        assert!(!composition.applies());
    }

    #[test]
    fn the_next_composition_is_a_new_one() {
        let (dropped, _) = Composition::started(Some(1)).with_focus_on(Some(2));
        assert!(!dropped.applies());
        let next = Composition::started(Some(2));
        assert!(next.applies());
        assert_eq!(next.with_focus_on(Some(2)), (next, false));
    }

    #[test]
    fn with_none_running_a_change_of_focus_drops_nothing() {
        let (composition, dropped) = Composition::<u32>::Idle.with_focus_on(Some(1));
        assert_eq!(composition, Composition::Idle);
        assert!(!dropped);
        assert!(composition.applies());
    }
}
