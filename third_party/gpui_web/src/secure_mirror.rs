//! What the hidden text element does for a secure text field (PHOTON W7).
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
//! element is emptied when another field takes focus, when the window loses focus and when the
//! page is hidden, and it is removed when no secure text field has focus. When the app changes
//! the field's text itself, the element is put in step again.
//!
//! These are the decisions, apart from the DOM: this module is plain `std`, so its tests run on
//! the host (`scripts/check/check-photon-secure-fields.sh`). The edit the browser made in the
//! element (`element_edit`) is worked out here for both kinds of field, so that the tests
//! follow whole sequences with the code that runs in the browser.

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

/// Whether an edit the browser made in the password element takes the place of the whole of
/// the field's text, and is not applied as a difference. Only while the element is still as
/// the window's loss of focus left it: empty, and not written to since. What something else
/// has put there since (a password manager's fill) is then all there is to go by. At any
/// other time the edit is a difference, counted from the field's own selection, so it has its
/// place in the field whatever the element's length.
pub(crate) fn replaces_whole_field(as_blur_left_it: bool) -> bool {
    as_blur_left_it
}

/// Whether the window is here: the document has the focus, the page is shown, and the hidden
/// element in use is the document's active element. All three are asked of the document at
/// the moment the answer is needed, and none is kept: the browser's events only say when to
/// empty the element or to put it in step. The document's focus alone is not enough: it is
/// also true while another frame of the page has it, and the active element is then that
/// frame.
pub(crate) fn window_is_here(
    document_has_focus: bool,
    page_shown: bool,
    element_active: bool,
) -> bool {
    document_has_focus && page_shown && element_active
}

/// Whether the password element is still as the window's loss of focus left it, for an edit
/// in it that is read now. `emptied`: it was emptied while the window was away and has not
/// been written since. While the window is away, any edit finds it so. With the window here
/// again, what the person types into it (`trusted`: the browser's own event) is a
/// difference, as at any other time; a value a script writes there (an event that is not
/// trusted, as a password manager's) still finds the element as it was left, and is the
/// whole of the field's text.
pub(crate) fn still_as_blur_left_it(emptied: bool, window_away: bool, trusted: bool) -> bool {
    emptied && (window_away || !trusted)
}

/// Whether a sync writes the element now. The app keeps nothing in the password element while
/// the window is away (`window_away`, the opposite of [`window_is_here`]), whichever secure
/// text field has the keyboard then: it empties it when the window loses focus or the page is
/// hidden, and writes it only while the window is here. A value the browser writes there
/// meanwhile stays until then. An ordinary field's element is written at any time.
pub(crate) fn sync_writes_element(secure: bool, window_away: bool) -> bool {
    !(secure && window_away)
}

/// Whether text the browser put into the password element is refused, because it holds
/// stand-in characters that are not typed ones: a single character is what a key types, the
/// stand-in character too; more than that with a stand-in among it is the element's own
/// filling come back (the browser's undo could do that), and is never taken for text.
pub(crate) fn brings_stand_ins_back(inserted: &str) -> bool {
    inserted.contains(STAND_IN) && inserted.chars().nth(1).is_some()
}

/// An edit the browser made in the element, as it is applied to the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ElementEdit {
    /// The whole of the field's text is replaced by this.
    Whole(String),
    /// The field's selection is replaced by `inserted`, together with this many UTF-16 units
    /// before its start and after its end.
    Difference {
        removed_before: usize,
        removed_after: usize,
        inserted: String,
    },
    /// Nothing is applied, and the element is written again as the field is.
    Refused,
}

/// The edit that turned the element's text from `old` (as last synced or adopted) into `new`.
///
/// `secure`: the element is the password element. `as_blur_left_it`: see
/// [`replaces_whole_field`]. `post_edit_caret`: the element's caret now.
/// `stored_selection`: the element's selection before the edit. All in UTF-16 units.
pub(crate) fn element_edit(
    secure: bool,
    as_blur_left_it: bool,
    old: &str,
    new: &str,
    post_edit_caret: Option<usize>,
    stored_selection: (usize, usize),
) -> ElementEdit {
    if secure && replaces_whole_field(as_blur_left_it) {
        return if brings_stand_ins_back(new) {
            ElementEdit::Refused
        } else {
            ElementEdit::Whole(new.to_string())
        };
    }

    let old_units: Vec<u16> = old.encode_utf16().collect();
    let new_units: Vec<u16> = new.encode_utf16().collect();

    // A prefix/suffix diff is ambiguous when the inserted text
    // shares characters with what follows it (inserting "pactor "
    // before "pact" also reads as inserting "or pact" four units
    // later). The edit's true position is not ambiguous: the browser
    // leaves the caret at the end of an IME edit, so the suffix is
    // anchored as "everything after the post-edit caret", and the
    // prefix is capped to fit. Greedy matching is only a fallback
    // for edits where the anchored suffix doesn't verify.
    let anchored_suffix_length = post_edit_caret
        .map(|caret| new_units.len().saturating_sub(caret))
        .filter(|&suffix_length| {
            suffix_length <= old_units.len()
                && old_units[old_units.len() - suffix_length..]
                    == new_units[new_units.len() - suffix_length..]
        });
    let suffix_length = anchored_suffix_length.unwrap_or_else(|| {
        old_units
            .iter()
            .rev()
            .zip(new_units.iter().rev())
            .take_while(|(old_unit, new_unit)| old_unit == new_unit)
            .count()
    });
    let prefix_length = old_units
        .iter()
        .zip(&new_units)
        .take_while(|(old_unit, new_unit)| old_unit == new_unit)
        .count()
        .min(old_units.len() - suffix_length)
        .min(new_units.len() - suffix_length);

    let inserted =
        String::from_utf16_lossy(&new_units[prefix_length..new_units.len() - suffix_length]);
    if secure && brings_stand_ins_back(&inserted) {
        return ElementEdit::Refused;
    }
    let replaced_old_end = old_units.len() - suffix_length;

    // The edit's shape relative to the element's pre-edit selection.
    // The element is private to the IME and these syncs, so the
    // stored selection is exact.
    let (element_selection_start, element_selection_end) = stored_selection;
    ElementEdit::Difference {
        removed_before: element_selection_start.saturating_sub(prefix_length),
        removed_after: replaced_old_end.saturating_sub(element_selection_end),
        inserted,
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
        ElementEdit, ElementKind, MirrorOwner, OwnerChange, PASSWORD_ATTRIBUTES, STAND_IN,
        autocomplete, brings_stand_ins_back, element_edit, element_kind, key_is_left_to_element,
        owner_change, replaces_whole_field, stand_in, still_as_blur_left_it, sync_writes_element,
        window_is_here,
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

    /// A page with one focused secure text field, as the backend keeps it: the field (GPUI's,
    /// with its text and selection), the password element (the browser's), and what the
    /// backend remembers of the element. Every decision is this module's own code; the rest
    /// is what `events.rs` and `ime_mirror.rs` do with it, for a field shorter than the
    /// mirrored window.
    struct Page {
        field: Vec<u16>,
        field_selection: (usize, usize),
        element: Vec<u16>,
        element_caret: usize,
        stored: String,
        stored_selection: (usize, usize),
        as_blur_left_it: bool,
        /// What the document says when it is asked (`ImeMirror::window_is_away`).
        document_has_focus: bool,
        page_shown: bool,
        element_active: bool,
        /// What the field holds marked, and where the browser composes in the element, while
        /// a composition is open.
        marked: Option<(usize, usize)>,
        composed: Option<(usize, usize)>,
    }

    impl Page {
        fn new() -> Self {
            Self {
                field: Vec::new(),
                field_selection: (0, 0),
                element: Vec::new(),
                element_caret: 0,
                stored: String::new(),
                stored_selection: (0, 0),
                as_blur_left_it: false,
                document_has_focus: true,
                page_shown: true,
                element_active: true,
                marked: None,
                composed: None,
            }
        }

        fn field(&self) -> String {
            String::from_utf16_lossy(&self.field)
        }

        fn element(&self) -> String {
            String::from_utf16_lossy(&self.element)
        }

        /// `ImeMirror::window_is_away`.
        fn away(&self) -> bool {
            !window_is_here(
                self.document_has_focus,
                self.page_shown,
                self.element_active,
            )
        }

        /// `ime_mirror::sync`: the element is written to the field's length and selection,
        /// unless the window is away.
        fn sync(&mut self) {
            if !sync_writes_element(true, self.away()) {
                return;
            }
            self.as_blur_left_it = false;
            let length = self.field.len();
            self.stored = stand_in(&self.stored, length, 0..length);
            self.element = self.stored.encode_utf16().collect();
            self.element_caret = self.field_selection.1;
            self.stored_selection = self.field_selection;
        }

        /// A frame is drawn: the field's handler is installed again, and the element is put
        /// in step with it (`WebWindowInner::text_input_is`).
        fn frame(&mut self) {
            self.sync();
        }

        /// The window has focus again (its `focus` event): the element is filled to the
        /// field's length.
        fn window_focus(&mut self) {
            self.document_has_focus = true;
            self.element_active = true;
            self.sync();
        }

        /// Another frame of the page takes the focus: the document keeps it, the active
        /// element is that frame, and the window's `blur` event empties the element.
        fn another_frame_takes_focus(&mut self) {
            self.element_active = false;
            self.empty_while_away();
        }

        /// The element gets the focus by a call (the backend's own after a tap on the field,
        /// or a script's). The window's own `focus` event is not heard for it; the document
        /// is as it is, and the sync that fills the element runs later (`frame`).
        fn backend_focuses_element(&mut self) {
            self.document_has_focus = true;
            self.element_active = true;
        }

        /// The page is hidden (`visibilitychange`): the element is emptied.
        fn page_hides(&mut self) {
            self.page_shown = false;
            self.empty_while_away();
        }

        /// The page is shown again: the element is filled to the field's length.
        fn page_shows(&mut self) {
            self.page_shown = true;
            self.sync();
        }

        /// `ImeMirror::empty_while_away`: the event empties the element.
        fn empty_while_away(&mut self) {
            self.clear();
        }

        /// `ImeMirror::clear`: the element and what is remembered of it are emptied. Emptied
        /// while the window is away, it stays so until the window is back.
        fn clear(&mut self) {
            self.element.clear();
            self.element_caret = 0;
            self.stored.clear();
            self.stored_selection = (0, 0);
            self.as_blur_left_it = self.away();
        }

        /// Another secure text field, holding `text`, takes the keyboard
        /// (`WebWindowInner::note_input_owner`), and the frame's sync follows.
        fn another_field(&mut self, text: &str) {
            self.field = text.encode_utf16().collect();
            self.field_selection = (self.field.len(), self.field.len());
            self.clear();
            self.sync();
        }

        /// The app writes the field itself; the next frame installs its handler again, which
        /// is when the backend notices (`synced`: and the sync it schedules has run).
        fn app_sets(&mut self, text: &str, synced: bool) {
            self.field = text.encode_utf16().collect();
            self.field_selection = (self.field.len(), self.field.len());
            if synced {
                self.sync();
            }
        }

        /// The `paste` event: the text goes to the field, not to the element.
        fn paste(&mut self, text: &str, synced: bool) {
            let (start, end) = self.field_selection;
            let pasted: Vec<u16> = text.encode_utf16().collect();
            let caret = start + pasted.len();
            self.field.splice(start..end, pasted);
            self.field_selection = (caret, caret);
            if synced {
                self.sync();
            }
        }

        /// `compositionupdate`: the browser composes `text` in the element, and the field
        /// marks it in place of what it had marked, or at its selection.
        fn composes(&mut self, text: &str) {
            let composed: Vec<u16> = text.encode_utf16().collect();
            let (start, end) = self
                .composed
                .unwrap_or((self.element_caret, self.element_caret));
            self.element.splice(start..end, composed.iter().copied());
            self.element_caret = start + composed.len();
            self.composed = Some((start, self.element_caret));

            let (start, end) = self.marked.unwrap_or(self.field_selection);
            self.field.splice(start..end, composed.iter().copied());
            let caret = start + composed.len();
            self.marked = Some((start, caret));
            self.field_selection = (caret, caret);
        }

        /// Enter (`events.rs`, `register_keydown`). A key pressed while the browser composes
        /// is the composition's (W6, `composition::key_is_the_compositions`): the app is given
        /// nothing. Any other Enter gives the app the field's text.
        fn enter(&mut self) -> Option<String> {
            self.composed.is_none().then(|| self.field())
        }

        /// `compositionend`: `data` takes the place of what the field still holds marked,
        /// and of nothing when it holds no marked text any more.
        fn composition_ends(&mut self, data: &str) {
            self.composed = None;
            if let Some((start, end)) = self.marked.take() {
                let data: Vec<u16> = data.encode_utf16().collect();
                let caret = start + data.len();
                self.field.splice(start..end, data);
                self.field_selection = (caret, caret);
            }
            self.stored = self.element();
            self.stored_selection = (self.element_caret, self.element_caret);
            self.as_blur_left_it = false;
            self.sync();
        }

        /// The window loses focus (its `blur` event): the element is emptied.
        fn window_blur(&mut self) {
            self.document_has_focus = false;
            self.empty_while_away();
        }

        /// Backspace in the element, which the browser acts on (a software keyboard), and the
        /// `input` event follows.
        fn browser_deletes_back(&mut self) {
            if self.element_caret > 0 {
                self.element_caret -= 1;
                self.element.remove(self.element_caret);
                self.input(true);
            }
        }

        /// The browser inserts `text` at the element's caret (a software keyboard, a dead
        /// key), and the `input` event follows.
        fn browser_types(&mut self, text: &str) {
            let typed: Vec<u16> = text.encode_utf16().collect();
            let caret = self.element_caret;
            self.element_caret = caret + typed.len();
            self.element.splice(caret..caret, typed);
            self.input(true);
        }

        /// A script writes the element's whole value (a password manager), and the `input`
        /// event it sends follows: not one of the browser's own.
        fn browser_sets(&mut self, value: &str) {
            self.element = value.encode_utf16().collect();
            self.element_caret = self.element.len();
            self.input(false);
        }

        /// `events.rs`, `register_input`.
        fn input(&mut self, trusted: bool) {
            let new = self.element();
            if new == self.stored {
                return;
            }
            let edit = element_edit(
                true,
                still_as_blur_left_it(self.as_blur_left_it, self.away(), trusted),
                &self.stored,
                &new,
                Some(self.element_caret),
                self.stored_selection,
            );
            let (range, text) = match edit {
                ElementEdit::Whole(text) => (0..self.field.len(), text),
                ElementEdit::Difference {
                    removed_before,
                    removed_after,
                    inserted,
                } => {
                    let (start, end) = self.field_selection;
                    let end = (end + removed_after).min(self.field.len());
                    (start.saturating_sub(removed_before)..end, inserted)
                }
                ElementEdit::Refused => {
                    self.sync();
                    return;
                }
            };
            let text: Vec<u16> = text.encode_utf16().collect();
            let caret = range.start + text.len();
            self.field.splice(range, text);
            self.field_selection = (caret, caret);
            // `adopt_element_state`.
            self.stored = new;
            self.stored_selection = (self.element_caret, self.element_caret);
            self.as_blur_left_it = false;
        }
    }

    /// A page whose field holds `password`, typed with a software keyboard.
    fn typed(password: &str) -> Page {
        let mut page = Page::new();
        for character in password.chars() {
            page.browser_types(&character.to_string());
        }
        assert_eq!(page.field(), password);
        page
    }

    #[test]
    fn a_field_the_app_emptied_takes_what_is_typed_next_and_nothing_else() {
        // A sign-in is refused: the app empties the field, which keeps focus. "x" is typed.
        for synced in [true, false] {
            let mut page = typed("S3cret!");
            page.app_sets("", synced);
            if synced {
                assert_eq!(page.element(), "", "the element is emptied with the field");
            }
            page.browser_types("x");
            assert_eq!(page.field(), "x", "synced: {synced}");
        }
    }

    #[test]
    fn a_paste_is_kept_when_a_character_is_typed_after_it() {
        // The browser's Paste goes to the field; then a character arrives in the element.
        for synced in [true, false] {
            let mut page = Page::new();
            page.paste("Tr0ub4dor", synced);
            page.browser_types("é");
            assert_eq!(page.field(), "Tr0ub4doré", "synced: {synced}");
        }
        // And in the middle of what was there.
        let mut page = typed("abcd");
        page.field_selection = (2, 2);
        page.sync();
        page.paste("XY", true);
        page.browser_types("z");
        assert_eq!(page.field(), "abXYzcd");
    }

    #[test]
    fn a_value_written_after_the_window_lost_focus_is_the_fields_text() {
        // A password manager's own window takes focus; then it writes the element.
        let mut page = typed("old-one");
        page.window_blur();
        assert_eq!(page.element(), "");
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");
        // What is typed after it is a difference again.
        page.browser_types("x");
        assert_eq!(page.field(), "S3cret!x");
    }

    #[test]
    fn a_value_written_over_an_element_in_step_is_the_fields_text() {
        // The window has focus again and the element was filled to the field's length
        // before the manager writes it; and a manager that never took focus.
        let mut page = typed("old-one");
        page.window_blur();
        page.window_focus();
        assert_eq!(page.element(), STAND_IN.to_string().repeat(7));
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");

        let mut page = typed("old-one");
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");
    }

    #[test]
    fn a_password_element_is_empty_while_the_window_has_no_focus() {
        // Frames are drawn, and a sync runs.
        let mut page = typed("hunter22");
        page.window_blur();
        page.frame();
        page.sync();
        assert_eq!(page.element(), "");
        // Another secure text field takes the keyboard.
        page.another_field("old-one");
        page.frame();
        assert_eq!(page.element(), "");
        assert_eq!(page.field(), "old-one");
        // With the window's focus back it is written to the field's length.
        page.window_focus();
        assert_eq!(page.element(), STAND_IN.to_string().repeat(7));
        assert_eq!(page.field(), "old-one");

        assert!(!sync_writes_element(true, true));
        assert!(sync_writes_element(true, false));
        assert!(
            sync_writes_element(false, true),
            "an ordinary field's element is written at any time"
        );
    }

    #[test]
    fn the_window_is_here_with_the_focus_shown_and_the_element_active() {
        assert!(window_is_here(true, true, true));
        // The browser's window is not the one in front.
        assert!(!window_is_here(false, true, true));
        // The page is hidden.
        assert!(!window_is_here(true, false, true));
        // Another frame of the page has the focus: the document still says it has it.
        assert!(!window_is_here(true, true, false));

        // Emptied and away: as the loss of focus left it, for any edit. Here again: for a
        // value a script writes, and not for what the person types. Written since: no more.
        assert!(still_as_blur_left_it(true, true, true));
        assert!(still_as_blur_left_it(true, true, false));
        assert!(still_as_blur_left_it(true, false, false));
        assert!(!still_as_blur_left_it(true, false, true));
        assert!(!still_as_blur_left_it(false, true, false));
        assert!(!still_as_blur_left_it(false, false, false));
    }

    #[test]
    fn the_document_is_asked_and_no_event_has_to_say_it() {
        // Another frame of the page takes the focus; then a tap on the field, for which the
        // backend gives the element the focus itself and no `focus` event of the window is
        // heard. What is typed next is typed into the field, before a frame and after one.
        let mut page = typed("hunter");
        page.another_frame_takes_focus();
        page.frame();
        assert_eq!(page.element(), "");
        page.backend_focuses_element();
        page.browser_types("x");
        assert_eq!(page.field(), "hunterx");
        page.frame();
        assert_eq!(page.element().encode_utf16().count(), 7);
        page.browser_deletes_back();
        assert_eq!(page.field(), "hunter");

        // A page that begins without the focus: nothing is written until it has it.
        let mut page = Page::new();
        page.document_has_focus = false;
        page.app_sets("hunter22", true);
        page.frame();
        assert_eq!(page.element(), "");
        page.window_focus();
        assert_eq!(page.element(), STAND_IN.to_string().repeat(8));

        // A hidden page, and one shown again.
        let mut page = typed("hunter22");
        page.page_hides();
        page.frame();
        assert_eq!(page.element(), "");
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");
        page.page_shows();
        assert_eq!(page.element(), "S3cret!", "what was written there stayed");
        page.browser_types("x");
        assert_eq!(page.field(), "S3cret!x");
    }

    #[test]
    fn a_value_a_script_writes_before_the_element_is_filled_again_is_the_fields_text() {
        // The window is here again and the sync that fills the element has not run yet: a
        // password manager gives the element the focus and writes it in one step.
        let mut page = typed("old-one");
        page.window_blur();
        page.backend_focuses_element();
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");
        page.browser_types("x");
        assert_eq!(page.field(), "S3cret!x");

        // What the person types in that moment is a difference.
        let mut page = typed("old-one");
        page.window_blur();
        page.backend_focuses_element();
        page.browser_types("x");
        assert_eq!(page.field(), "old-onex");
    }

    #[test]
    fn a_value_written_while_the_window_has_no_focus_is_the_fields_text() {
        // With frames drawn before it and after it; and the next value written is the
        // field's text in its turn.
        let mut page = typed("hunter22");
        page.window_blur();
        page.frame();
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");
        page.frame();
        assert_eq!(page.element(), "S3cret!");
        page.browser_sets("0ther-one");
        assert_eq!(page.field(), "0ther-one");

        // In another secure text field that took the keyboard then.
        let mut page = typed("hunter22");
        page.window_blur();
        page.another_field("old-one");
        page.frame();
        page.browser_sets("S3cret!");
        assert_eq!(page.field(), "S3cret!");

        // With the window's focus back, the element is in step with the field (it holds what
        // was written, of the field's length), and an edit is a difference again.
        page.window_focus();
        assert_eq!(page.element(), "S3cret!");
        page.browser_types("x");
        assert_eq!(page.field(), "S3cret!x");
    }

    #[test]
    fn enter_while_composing_is_the_compositions_and_the_next_enter_sends_the_password() {
        let mut page = typed("S3cret");
        page.composes("ka");
        page.composes("kan");
        assert_eq!(page.enter(), None, "nothing is sent");
        // The browser's composition takes the key and ends: every letter stays in the field.
        page.composition_ends("kan");
        assert_eq!(page.field(), "S3cretkan");
        // The next Enter sends the password, once and whole.
        assert_eq!(page.enter().as_deref(), Some("S3cretkan"));
        // The form empties the field, and the element is empty with it.
        page.app_sets("", true);
        assert_eq!(page.field(), "");
        assert_eq!(page.element(), "");

        // A new composition in the same field works at once.
        page.composes("n");
        page.composition_ends("ん");
        assert_eq!(page.field(), "ん");
        assert_eq!(page.enter().as_deref(), Some("ん"));
    }

    #[test]
    fn only_an_element_as_the_blur_left_it_replaces_the_whole_field() {
        assert!(replaces_whole_field(true));
        assert!(!replaces_whole_field(false));
    }

    #[test]
    fn stand_in_characters_that_come_back_are_refused() {
        // The app emptied the field and the element; the browser puts the element's old
        // filling back.
        let mut page = typed("hunter");
        page.field_selection = (0, 0);
        page.app_sets("hunter22", true);
        assert_eq!(page.element(), STAND_IN.to_string().repeat(8));
        page.app_sets("", true);
        page.browser_sets(&STAND_IN.to_string().repeat(8));
        assert_eq!(page.field(), "");
        assert_eq!(page.element(), "", "written again as the field is");

        // Typed text with the old filling around it is refused whole.
        page.browser_sets("hu••••er");
        assert_eq!(page.field(), "");
        // After the window lost focus too.
        page.window_blur();
        page.browser_sets("••••••");
        assert_eq!(page.field(), "");

        assert!(brings_stand_ins_back("••"));
        assert!(brings_stand_ins_back("a•"));
        assert!(!brings_stand_ins_back("S3cret!"));
        assert!(!brings_stand_ins_back(""));
    }

    #[test]
    fn a_typed_stand_in_character_is_a_character() {
        // The character itself can be part of a password, typed as any other.
        assert!(!brings_stand_ins_back("•"));
        let mut page = typed("ab");
        page.app_sets("ab", true);
        page.browser_types("•");
        page.browser_types("c");
        assert_eq!(page.field(), "ab•c");
    }

    #[test]
    fn an_ordinary_fields_edit_is_a_difference_at_the_caret() {
        // Typing, deleting and a replaced word, in the `<textarea>`.
        assert_eq!(
            element_edit(false, false, "pact", "pactor pact", Some(7), (0, 0)),
            ElementEdit::Difference {
                removed_before: 0,
                removed_after: 0,
                inserted: "pactor ".to_string(),
            }
        );
        assert_eq!(
            element_edit(false, false, "hello", "hell", Some(4), (5, 5)),
            ElementEdit::Difference {
                removed_before: 1,
                removed_after: 0,
                inserted: String::new(),
            }
        );
        assert_eq!(
            element_edit(false, false, "teh cat", "the cat", Some(3), (3, 3)),
            ElementEdit::Difference {
                removed_before: 2,
                removed_after: 0,
                inserted: "he".to_string(),
            }
        );
        // An ordinary field is never replaced whole and refuses nothing.
        assert_eq!(
            element_edit(false, true, "", "••", Some(2), (0, 0)),
            ElementEdit::Difference {
                removed_before: 0,
                removed_after: 0,
                inserted: "••".to_string(),
            }
        );
    }
}
