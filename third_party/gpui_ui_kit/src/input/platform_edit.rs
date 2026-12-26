//! The edits and selections a platform's text input asks a field for (Photon delta 10).
//!
//! GPUI's input handler protocol is AppKit's `NSTextInputClient`, and every backend calls it the
//! same way:
//!
//! - a replacement with no range replaces the text being composed (the marked text) when there
//!   is some, and otherwise the selection;
//! - marking text replaces the same, and the selection that comes with it is counted from the
//!   start of the new marked text, not of the document;
//! - a range that ends inside a character covers that character;
//! - the platform may move the selection (`set_selected_text_range`);
//! - an edit that does not come through these calls (a key, a paste) ends the composition:
//!   what was marked stays as text (`EditState::begin_text_edit`);
//! - the marked text is exactly what the platform marked, a combining mark alone too.
//!
//! These are the rules, apart from the window, so that they can be tested as they are.

use super::InputEntity;
use super::edit_state::EditState;
use std::ops::Range;

impl InputEntity {
    /// The character index a UTF-16 index ends at: an index inside a character is that
    /// character's end, so a range reaching into it covers it.
    fn utf16_to_char_end(text: &str, utf16_idx: usize) -> usize {
        let mut utf16_pos = 0;
        for (char_idx, ch) in text.chars().enumerate() {
            if utf16_idx <= utf16_pos {
                return char_idx;
            }
            utf16_pos += ch.len_utf16();
        }
        text.chars().count()
    }

    /// `replace_text_in_range`: replace `range` (UTF-16) when the platform gives one; otherwise
    /// the marked text if there is any, otherwise the selection. It ends the composition.
    pub(super) fn replace_platform_text(
        state: &mut EditState,
        range: Option<Range<usize>>,
        text: &str,
    ) {
        let range = match range {
            Some(range) => {
                let start = Self::utf16_to_char(&state.text, range.start);
                start..Self::utf16_to_char_end(&state.text, range.end).max(start)
            }
            None => match state.marked_range {
                Some((start, end)) => start..end,
                None => Self::current_selected_char_range(state),
            },
        };
        state.set_marked_range(None);
        Self::replace_char_range(state, range, text);
    }

    /// `replace_and_mark_text_in_range`: replace as [`Self::replace_platform_text`] does, mark
    /// the new text as being composed, and place the selection the platform gives, which it
    /// counts from the start of that text. Marking nothing ends the composition.
    pub(super) fn mark_platform_text(
        state: &mut EditState,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
    ) {
        Self::replace_platform_text(state, range, new_text);
        let end = state.cursor;
        let start = end.saturating_sub(new_text.chars().count());
        state.set_marked_range((start != end).then_some((start, end)));
        if let Some(selected) = new_selected_range {
            let from = start + Self::utf16_to_char(new_text, selected.start);
            let to = start + Self::utf16_to_char_end(new_text, selected.end);
            Self::select_char_range(state, from..to.max(from));
        }
    }

    /// `set_selected_text_range`: the platform moved the selection to `range` (UTF-16).
    pub(super) fn select_platform_range(state: &mut EditState, range: Range<usize>) {
        let start = Self::utf16_to_char(&state.text, range.start);
        let end = Self::utf16_to_char_end(&state.text, range.end).max(start);
        Self::select_char_range(state, start..end);
    }

    /// Select `range` (characters), on grapheme boundaries; an empty range is a caret.
    fn select_char_range(state: &mut EditState, range: Range<usize>) {
        let length = state.text.chars().count();
        let start = state.snap_to_grapheme(range.start.min(length));
        let end = state.snap_to_grapheme(range.end.min(length)).max(start);
        state.cursor = end;
        if start == end {
            state.clear_selection();
        } else {
            state.selection_anchor = Some(start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EditState, InputEntity};

    /// A field holding `text` with the caret at `caret` (characters), as after a click.
    fn field(text: &str, caret: usize, secure: bool) -> EditState {
        let mut state = EditState::begin(text, secure);
        state.clear_selection();
        state.cursor = caret;
        state
    }

    fn selection(state: &EditState) -> std::ops::Range<usize> {
        InputEntity::current_selected_char_range(state)
    }

    #[test]
    fn a_dead_key_then_a_letter_types_one_character() {
        // As AppKit sends it: the accent is marked, then the composed letter is inserted with
        // no range. In an ordinary field and in a secure one.
        for secure in [false, true] {
            let mut state = field("correct horse", 13, secure);
            InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
            assert_eq!(state.text, "correct horse´");
            assert_eq!(state.marked_range, Some((13, 14)));
            assert_eq!(selection(&state), 14..14);

            InputEntity::replace_platform_text(&mut state, None, "é");
            assert_eq!(state.text, "correct horseé");
            assert_eq!(state.marked_range, None);
            assert_eq!(selection(&state), 14..14);
        }
    }

    #[test]
    fn a_dead_key_in_the_middle_types_where_the_caret_is() {
        let mut state = field("correct horse", 1, false);
        InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
        assert_eq!(state.text, "c´orrect horse");
        assert_eq!(selection(&state), 2..2);
        InputEntity::replace_platform_text(&mut state, None, "é");
        assert_eq!(state.text, "céorrect horse");
        assert_eq!(selection(&state), 2..2);
    }

    #[test]
    fn a_composition_is_refined_in_place_and_then_committed() {
        // As a browser sends it: each update marks the whole of what is composed so far.
        let mut state = field("ab", 1, false);
        InputEntity::mark_platform_text(&mut state, None, "n", None);
        InputEntity::mark_platform_text(&mut state, None, "に", None);
        InputEntity::mark_platform_text(&mut state, None, "にほ", None);
        assert_eq!(state.text, "aにほb");
        assert_eq!(state.marked_range, Some((1, 3)));
        assert_eq!(selection(&state), 3..3);

        InputEntity::replace_platform_text(&mut state, None, "日本");
        assert_eq!(state.text, "a日本b");
        assert_eq!(state.marked_range, None);
        assert_eq!(selection(&state), 3..3);
    }

    #[test]
    fn two_compositions_in_a_row_follow_one_another() {
        let mut state = field("", 0, false);
        for (interim, committed) in [("に", "日"), ("ほ", "本")] {
            InputEntity::mark_platform_text(&mut state, None, interim, Some(1..1));
            InputEntity::replace_platform_text(&mut state, None, committed);
        }
        assert_eq!(state.text, "日本");
        assert_eq!(state.marked_range, None);
        assert_eq!(selection(&state), 2..2);
    }

    #[test]
    fn a_composition_over_a_selection_replaces_it() {
        let mut state = field("correct horse", 13, false);
        state.selection_anchor = Some(8);
        InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
        assert_eq!(state.text, "correct ´");
        assert_eq!(state.marked_range, Some((8, 9)));

        InputEntity::replace_platform_text(&mut state, None, "é");
        assert_eq!(state.text, "correct é");
        assert_eq!(selection(&state), 9..9);
    }

    #[test]
    fn the_marked_selection_is_counted_from_the_marked_text() {
        // A candidate window may select part of what is being composed.
        let mut state = field("ab", 2, false);
        InputEntity::mark_platform_text(&mut state, None, "かんじ", Some(1..3));
        assert_eq!(state.text, "abかんじ");
        assert_eq!(selection(&state), 3..5);
        // And a caret at its start is at its start, not the document's.
        InputEntity::mark_platform_text(&mut state, None, "かんじ", Some(0..0));
        assert_eq!(selection(&state), 2..2);
    }

    #[test]
    fn marking_nothing_ends_the_composition() {
        let mut state = field("ab", 2, false);
        InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
        InputEntity::mark_platform_text(&mut state, None, "", Some(0..0));
        assert_eq!(state.text, "ab");
        assert_eq!(state.marked_range, None);
        assert_eq!(selection(&state), 2..2);
    }

    #[test]
    fn a_key_that_edits_ends_the_composition() {
        // "n" is being composed before "abc"; Backspace (a key) deletes it; "k" is composed.
        let mut state = field("abc", 0, false);
        InputEntity::mark_platform_text(&mut state, None, "n", Some(1..1));
        assert_eq!(state.text, "nabc");
        state.do_backspace();
        assert_eq!(state.text, "abc");
        assert_eq!(state.marked_range, None);

        InputEntity::mark_platform_text(&mut state, None, "k", Some(1..1));
        assert_eq!(state.text, "kabc", "nothing after the caret is replaced");
        assert_eq!(state.marked_range, Some((0, 1)));
    }

    #[test]
    fn every_edit_that_is_not_the_platforms_ends_the_composition() {
        let edits: [fn(&mut EditState); 7] = [
            |state| state.do_backspace(),
            |state| state.do_delete(),
            |state| state.insert_text("zz"),
            |state| state.insert_char('z'),
            |state| state.kill_to_end(),
            |state| state.kill_word_backward(),
            |state| {
                state.select_all();
                state.delete_selection();
            },
        ];
        for edit in edits {
            let mut state = field("ab cd", 2, false);
            InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
            state.cursor = 1;
            edit(&mut state);
            assert_eq!(state.marked_range, None);
        }
    }

    #[test]
    fn a_paste_after_a_click_while_composing_loses_no_character() {
        // "abc", a dead key's accent is marked at the end; a click at the start; a paste;
        // then the letter the dead key was waiting for.
        let mut state = field("abc", 3, false);
        InputEntity::mark_platform_text(&mut state, None, "´", Some(1..1));
        state.start_selection(0);
        state.end_selection();
        assert_eq!(
            state.marked_range,
            Some((3, 4)),
            "a click alone ends nothing"
        );
        state.insert_text("zz");
        assert_eq!(state.text, "zzabc´");
        assert_eq!(state.marked_range, None);

        InputEntity::replace_platform_text(&mut state, None, "e");
        assert_eq!(
            state.text, "zzeabc´",
            "typed at the caret, and a, b and c are all there"
        );
    }

    #[test]
    fn a_combining_mark_is_composed_without_the_character_before_it() {
        // "e", then a combining acute is marked: it joins the "e" in one cluster, and the
        // marked text is still the mark alone, so committing it leaves the "e".
        let mut state = field("e", 1, false);
        InputEntity::mark_platform_text(&mut state, None, "\u{301}", Some(1..1));
        assert_eq!(state.text, "e\u{301}");
        assert_eq!(state.marked_range, Some((1, 2)));
        InputEntity::replace_platform_text(&mut state, None, "\u{301}");
        assert_eq!(state.text, "e\u{301}");

        // The same when the composition is given up.
        InputEntity::mark_platform_text(&mut state, None, "\u{308}", Some(1..1));
        InputEntity::mark_platform_text(&mut state, None, "", None);
        assert_eq!(state.text, "e\u{301}");
    }

    #[test]
    fn a_replacement_with_a_range_is_as_before() {
        let mut state = field("correct horse", 0, false);
        InputEntity::replace_platform_text(&mut state, Some(8..13), "battery");
        assert_eq!(state.text, "correct battery");
        assert_eq!(selection(&state), 15..15);
        // With no range and nothing marked: the selection.
        state.selection_anchor = Some(0);
        InputEntity::replace_platform_text(&mut state, None, "x");
        assert_eq!(state.text, "x");
    }

    #[test]
    fn a_range_ending_inside_a_character_covers_it() {
        // "a😀b" is a, a pair of UTF-16 units, b. Deleting forward one unit from before the
        // pair, or backward one unit from after it, deletes the whole character.
        let mut forward = field("a😀b", 1, false);
        InputEntity::replace_platform_text(&mut forward, Some(1..2), "");
        assert_eq!(forward.text, "ab");

        let mut backward = field("a😀b", 2, false);
        InputEntity::replace_platform_text(&mut backward, Some(2..3), "");
        assert_eq!(backward.text, "ab");

        // An empty range on a boundary deletes nothing.
        let mut nothing = field("a😀b", 1, false);
        InputEntity::replace_platform_text(&mut nothing, Some(1..1), "");
        assert_eq!(nothing.text, "a😀b");
    }

    #[test]
    fn the_platform_moves_the_caret_and_the_selection() {
        let mut state = field("hunter", 6, true);
        InputEntity::select_platform_range(&mut state, 3..3);
        assert_eq!(selection(&state), 3..3);
        assert_eq!(state.selection_anchor, None);
        // What is typed next goes there.
        InputEntity::replace_platform_text(&mut state, None, "a");
        assert_eq!(state.text, "hunater");

        InputEntity::select_platform_range(&mut state, 0..7);
        assert_eq!(selection(&state), 0..7);
        InputEntity::replace_platform_text(&mut state, None, "new");
        assert_eq!(state.text, "new");
    }

    #[test]
    fn a_selection_from_the_platform_lands_on_whole_characters() {
        // e + combining acute, x: UTF-16 index 1 is inside the cluster.
        let mut state = field("e\u{301}x", 0, false);
        InputEntity::select_platform_range(&mut state, 1..1);
        assert_eq!(selection(&state), 0..0, "not inside a cluster");
        // Past the end is the end.
        InputEntity::select_platform_range(&mut state, 2..90);
        assert_eq!(selection(&state), 2..3);
        // Inside a pair of UTF-16 units: the selection covers the character.
        let mut state = field("a😀b", 0, false);
        InputEntity::select_platform_range(&mut state, 1..2);
        assert_eq!(selection(&state), 1..2);
    }
}
