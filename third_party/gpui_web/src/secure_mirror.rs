//! What the hidden text element does for a secure text field (PHOTON W6).
//!
//! For an ordinary field the browser's text input works on a hidden `<textarea>`
//! (`ime_mirror.rs`), for a secure text field on a hidden `<input type="password">`: the
//! browser's own password field, which a password manager recognises. The rule
//! a secure text field follows on every backend is written down with the toolkit's
//! `secure_text_input` (`gpui-ui-kit`, `input/secure.rs`).
//!
//! GPUI's field holds the text. Its handler answers how long it is and where the caret is, so
//! the element is filled to that length with a stand-in character
//! and its caret set to match: the browser then inserts and deletes there as in any field, and
//! each edit is taken over into GPUI's field as an ordinary field's is. What the person types
//! with a software keyboard is in the element as typed, as in every web password field. The
//! element is emptied when another field takes focus and when the window loses focus, and it
//! is removed when no secure text field has focus.
//!
//! These are the decisions, apart from the DOM: this module is plain `std`, so its tests run on
//! the host (`scripts/check/check-photon-secure-fields.sh`).

use std::ops::Range;

/// The text input the element stands for: which one, whether it is a secure text field, and
/// whether that field takes a password being chosen and not one there already is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MirrorOwner<F> {
    pub(crate) focus: F,
    pub(crate) secure: bool,
    pub(crate) new_password: bool,
}

/// The element the browser's text input works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElementKind {
    /// The `<textarea>`: an ordinary field, or no field.
    Text,
    /// The `<input type="password">`: a secure text field, for a `new` password or not.
    Password { new: bool },
}

/// The element for the focused text input (`None`: no text input has focus).
pub(crate) fn element_kind<F>(owner: Option<&MirrorOwner<F>>) -> ElementKind {
    match owner {
        Some(owner) if owner.secure => ElementKind::Password {
            new: owner.new_password,
        },
        _ => ElementKind::Text,
    }
}

/// What the element is told when the focused text input may have changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwnerChange {
    /// Empty the element and forget any composition: what it holds was another field's.
    pub(crate) reset: bool,
    /// The kind of element to use from now on, when it changes.
    pub(crate) element: Option<ElementKind>,
}

/// What changes for the element when the focused text input goes from `previous` to `current`.
/// An edit is applied only to the field it was made for, so any change of field empties the
/// element, between two secure fields too.
pub(crate) fn owner_change<F: PartialEq>(
    previous: Option<&MirrorOwner<F>>,
    current: Option<&MirrorOwner<F>>,
) -> OwnerChange {
    let (was, is) = (element_kind(previous), element_kind(current));
    OwnerChange {
        reset: previous != current,
        element: (was != is).then_some(is),
    }
}

/// The password element's attributes, besides `autocomplete`.
pub(crate) const PASSWORD_ATTRIBUTES: [(&str, &str); 4] = [
    ("type", "password"),
    ("autocapitalize", "off"),
    ("autocorrect", "off"),
    ("spellcheck", "false"),
];

/// The password element's `autocomplete`: what the field takes, for the browser and for a
/// password manager.
pub(crate) fn autocomplete(new_password: bool) -> &'static str {
    if new_password {
        "new-password"
    } else {
        "current-password"
    }
}

/// The character that stands in the element for text the backend is not given.
pub(crate) const STAND_IN: char = '•';

/// A secure text field's text in `range` (UTF-16), as the mirror compares it with the element.
/// The field's handler answers the text's length. While the element's own
/// text (`stored`) has that length, it stands: the element is in step and is left alone.
/// Otherwise the text is stood in for by as many stand-in characters as the range holds, and
/// the element is rewritten to them. So the element always has the field's length, and the
/// browser's deletions and its caret mean in it what they mean in the field.
pub(crate) fn stand_in(stored: &str, document_length: usize, range: Range<usize>) -> String {
    let start = range.start.min(document_length);
    let end = range.end.min(document_length).max(start);
    let stored: Vec<u16> = stored.encode_utf16().collect();
    if stored.len() == document_length {
        String::from_utf16_lossy(&stored[start..end])
    } else {
        std::iter::repeat_n(STAND_IN, end - start).collect()
    }
}

/// With a software keyboard: whether a key down is left to the browser, to act on the element,
/// and not handled as a key. A character always is, and so are Backspace and Delete: the
/// element has the field's length, so the browser deletes in it. Enter is left to an ordinary
/// field's element (which reports a line break); a password element has no line to break, so
/// GPUI handles Enter itself there.
pub(crate) fn key_is_left_to_element(secure: bool, key: &str, has_key_char: bool) -> bool {
    has_key_char || matches!(key, "backspace" | "delete") || (key == "enter" && !secure)
}

#[cfg(test)]
mod tests {
    use super::{
        ElementKind, MirrorOwner, OwnerChange, PASSWORD_ATTRIBUTES, STAND_IN, autocomplete,
        element_kind, key_is_left_to_element, owner_change, stand_in,
    };

    fn ordinary(focus: u32) -> MirrorOwner<u32> {
        MirrorOwner {
            focus,
            secure: false,
            new_password: false,
        }
    }

    fn secure(focus: u32, new_password: bool) -> MirrorOwner<u32> {
        MirrorOwner {
            focus,
            secure: true,
            new_password,
        }
    }

    const CURRENT: ElementKind = ElementKind::Password { new: false };
    const NEW: ElementKind = ElementKind::Password { new: true };

    #[test]
    fn a_secure_field_uses_the_password_element_and_nothing_else_does() {
        assert_eq!(element_kind(Some(&secure(1, false))), CURRENT);
        assert_eq!(element_kind(Some(&secure(1, true))), NEW);
        assert_eq!(element_kind(Some(&ordinary(1))), ElementKind::Text);
        assert_eq!(element_kind::<u32>(None), ElementKind::Text);
        // An ordinary field is never a new password's, whatever it says.
        let odd = MirrorOwner {
            new_password: true,
            ..ordinary(1)
        };
        assert_eq!(element_kind(Some(&odd)), ElementKind::Text);
    }

    #[test]
    fn the_same_field_changes_nothing() {
        let nothing = OwnerChange {
            reset: false,
            element: None,
        };
        assert_eq!(
            owner_change(Some(&ordinary(1)), Some(&ordinary(1))),
            nothing
        );
        assert_eq!(
            owner_change(Some(&secure(1, true)), Some(&secure(1, true))),
            nothing
        );
        assert_eq!(owner_change::<u32>(None, None), nothing);
    }

    #[test]
    fn focus_reaching_a_secure_field_empties_the_element_and_swaps_it() {
        let expected = OwnerChange {
            reset: true,
            element: Some(CURRENT),
        };
        assert_eq!(owner_change(None, Some(&secure(2, false))), expected);
        assert_eq!(
            owner_change(Some(&ordinary(1)), Some(&secure(2, false))),
            expected
        );
    }

    #[test]
    fn focus_leaving_a_secure_field_empties_the_element_and_swaps_it_back() {
        let expected = OwnerChange {
            reset: true,
            element: Some(ElementKind::Text),
        };
        assert_eq!(owner_change(Some(&secure(2, false)), None), expected);
        assert_eq!(
            owner_change(Some(&secure(2, true)), Some(&ordinary(1))),
            expected
        );
    }

    #[test]
    fn moving_between_two_fields_of_a_kind_empties_the_element_and_keeps_it() {
        // New password to its confirmation: the same kind of element, another field.
        let emptied = OwnerChange {
            reset: true,
            element: None,
        };
        assert_eq!(
            owner_change(Some(&secure(2, true)), Some(&secure(3, true))),
            emptied
        );
        assert_eq!(
            owner_change(Some(&ordinary(1)), Some(&ordinary(4))),
            emptied
        );
    }

    #[test]
    fn moving_from_the_current_password_to_a_new_one_says_which_it_is() {
        assert_eq!(
            owner_change(Some(&secure(1, false)), Some(&secure(2, true))),
            OwnerChange {
                reset: true,
                element: Some(NEW)
            }
        );
    }

    #[test]
    fn the_password_element_is_a_password_field_with_no_text_assistance() {
        let value = |name: &str| {
            PASSWORD_ATTRIBUTES
                .iter()
                .find(|(attribute, _)| *attribute == name)
                .map(|(_, value)| *value)
        };
        assert_eq!(value("type"), Some("password"));
        assert_eq!(value("autocapitalize"), Some("off"));
        assert_eq!(value("autocorrect"), Some("off"));
        assert_eq!(value("spellcheck"), Some("false"));
        assert_eq!(autocomplete(false), "current-password");
        assert_eq!(autocomplete(true), "new-password");
    }

    #[test]
    fn a_secure_fields_text_is_stood_in_for_at_its_length() {
        // A field that already holds eight units, an element that holds nothing yet.
        assert_eq!(stand_in("", 8, 0..8), STAND_IN.to_string().repeat(8));
        // Whatever the element holds, if its length is not the field's.
        assert_eq!(stand_in("abc", 5, 0..5), STAND_IN.to_string().repeat(5));
        assert_eq!(stand_in("abcdef", 2, 0..2), STAND_IN.to_string().repeat(2));
        // No character of the field is in it: there is none to put there.
        assert!(stand_in("", 8, 0..8).chars().all(|c| c == STAND_IN));
    }

    #[test]
    fn an_element_in_step_with_the_field_is_left_as_it_is() {
        // Typed with a software keyboard: the element has the field's length already.
        assert_eq!(stand_in("••••x", 5, 0..5), "••••x");
        assert_eq!(stand_in("", 0, 0..0), "");
    }

    #[test]
    fn the_stand_in_is_cut_to_the_range_and_to_the_field() {
        assert_eq!(stand_in("", 8, 2..5), STAND_IN.to_string().repeat(3));
        assert_eq!(stand_in("abcde", 5, 1..3), "bc");
        // Past the end there is nothing: this is how the mirror learns where the text ends.
        assert_eq!(stand_in("abcde", 5, 5..6), "");
        assert_eq!(stand_in("", 8, 8..9), "");
        assert_eq!(stand_in("", 8, 6..600), STAND_IN.to_string().repeat(2));
        // Lengths are UTF-16, as GPUI's and the element's are.
        assert_eq!(stand_in("a😀b", 4, 0..4), "a😀b");
        assert_eq!(stand_in("a😀b", 4, 3..4), "b");
    }

    #[test]
    fn a_software_keyboard_deletes_in_the_element_for_every_field() {
        for secure in [false, true] {
            assert!(key_is_left_to_element(secure, "backspace", false));
            assert!(key_is_left_to_element(secure, "delete", false));
            assert!(key_is_left_to_element(secure, "a", true));
            assert!(!key_is_left_to_element(secure, "left", false));
        }
    }

    #[test]
    fn enter_is_a_key_in_a_secure_field_and_the_elements_in_an_ordinary_one() {
        assert!(!key_is_left_to_element(true, "enter", false));
        assert!(key_is_left_to_element(false, "enter", false));
    }
}
