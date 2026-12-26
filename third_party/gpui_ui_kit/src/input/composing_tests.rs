//! A composition through the field's own input handler, called as each platform calls it, in a
//! window of gpui's test platform (nothing is drawn on a screen).

use super::{EditState, INPUT_ENTITIES, Input, InputEntity};
use gpui::prelude::*;
use gpui::{
    Context, ElementId, EntityInputHandler, FocusHandle, SharedString, TestAppContext,
    VisualTestContext, Window, div,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

const FIELD: &str = "composing-test-field";

/// One text field whose owner keeps what it is told on every change.
struct Form {
    value: Rc<RefCell<String>>,
    focus: FocusHandle,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let value = Rc::clone(&self.value);
        div().child(
            Input::new(FIELD)
                .focus_handle(self.focus.clone())
                .value(self.value.borrow().clone())
                .on_text_change(move |text, _, _| text.clone_into(&mut value.borrow_mut())),
        )
    }
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    value: Rc<RefCell<String>>,
}

impl<'a> Rig<'a> {
    /// The field, holding `text`, with focus and the caret at its end.
    fn holding(cx: &'a mut TestAppContext, text: &str) -> Self {
        let value = Rc::new(RefCell::new(text.to_owned()));
        let held = Rc::clone(&value);
        let (form, cx) = cx.add_window_view(|_, cx| Form {
            value: held,
            focus: cx.focus_handle(),
        });
        cx.update(|window, cx| {
            window.activate_window();
            form.read(cx).focus.clone().focus(window, cx);
        });
        let mut rig = Rig { cx, value };
        rig.draw();
        rig
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// The owner gives the field the value `text`, and a frame is drawn.
    fn owner_sets(&mut self, text: &str) {
        text.clone_into(&mut self.value.borrow_mut());
        self.cx.update(|window, _| window.refresh());
        self.draw();
    }

    fn handler<R>(
        &mut self,
        call: impl FnOnce(&mut InputEntity, &mut Window, &mut Context<InputEntity>) -> R,
    ) -> R {
        let entity = INPUT_ENTITIES
            .with(|entities| {
                entities
                    .borrow()
                    .get(&ElementId::Name(SharedString::from(FIELD)))
                    .and_then(gpui::WeakEntity::upgrade)
            })
            .expect("the field is drawn");
        let result = self
            .cx
            .update(|window, cx| entity.update(cx, |input, cx| call(input, window, cx)));
        self.draw();
        result
    }

    /// The platform marks `text` as being composed, with no range, and its caret after
    /// `caret` UTF-16 units of it (`setMarkedText:selectedRange:replacementRange:` on a Mac, a
    /// `compositionupdate` in a browser, which gives no caret).
    fn mark(&mut self, text: &str, caret: Option<usize>) {
        let selected = caret.map(|caret| caret..caret);
        self.handler(|input, window, cx| {
            EntityInputHandler::replace_and_mark_text_in_range(
                input, None, text, selected, window, cx,
            );
        });
    }

    /// The platform inserts `text` with no range (`insertText:replacementRange:`, the end of
    /// a browser's composition).
    fn insert(&mut self, text: &str) {
        self.handler(|input, window, cx| {
            EntityInputHandler::replace_text_in_range(input, None, text, window, cx);
        });
    }

    /// Put the caret after `at` characters, with nothing selected.
    fn caret(&mut self, at: usize) {
        self.select(at, at);
    }

    /// Select the characters from `from` to `to`.
    fn select(&mut self, from: usize, to: usize) {
        self.handler(|input, _, _| {
            input.ensure_editing_state();
            let mut state = input.edit_state.borrow_mut();
            state.selection_anchor = (from != to).then_some(from);
            state.cursor = to;
        });
    }

    /// The marked text's place, in UTF-16 units as the platform asks for it.
    fn marked(&mut self) -> Option<Range<usize>> {
        self.handler(|input, window, cx| EntityInputHandler::marked_text_range(input, window, cx))
    }

    /// What the field shows: what its owner was told last.
    fn shows(&self) -> String {
        self.value.borrow().clone()
    }

    fn selection(&mut self) -> Range<usize> {
        self.handler(|input, window, cx| {
            EntityInputHandler::selected_text_range(input, false, window, cx)
                .expect("an enabled field has a selection")
                .range
        })
    }
}

#[gpui::test]
fn a_dead_key_and_its_letter_give_one_character(cx: &mut TestAppContext) {
    // As a Mac calls it: the accent is marked, then the composed letter is inserted.
    let mut rig = Rig::holding(cx, "caf");
    rig.mark("´", Some(1));
    assert_eq!(rig.shows(), "caf´");
    rig.insert("é");
    assert_eq!(rig.shows(), "café");
    assert_eq!(rig.selection(), 4..4);
}

#[gpui::test]
fn a_japanese_word_is_composed_in_place(cx: &mut TestAppContext) {
    // As a Mac's input method calls it: each step marks the whole of what is composed so far.
    let mut rig = Rig::holding(cx, "");
    for (marked, caret) in [("k", 1), ("か", 1), ("かn", 2), ("かな", 2)] {
        rig.mark(marked, Some(caret));
        assert_eq!(rig.shows(), marked);
    }
    rig.insert("かな");
    assert_eq!(rig.shows(), "かな");
    assert_eq!(rig.selection(), 2..2);
}

#[gpui::test]
fn a_browsers_composition_is_refined_in_place_and_committed_once(cx: &mut TestAppContext) {
    // As the browser backend calls it: each update marks the whole word with no caret, and
    // the end inserts it.
    let mut rig = Rig::holding(cx, "ab");
    for marked in ["m", "ma", "mad", "made"] {
        rig.mark(marked, None);
        assert_eq!(rig.shows(), format!("ab{marked}"));
    }
    rig.insert("made");
    assert_eq!(rig.shows(), "abmade");
    assert_eq!(rig.selection(), 6..6);
}

#[gpui::test]
fn two_words_composed_one_after_another_follow_each_other(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "");
    for word in ["made", "up"] {
        for end in 1..=word.len() {
            rig.mark(&word[..end], None);
        }
        rig.insert(word);
    }
    assert_eq!(rig.shows(), "madeup");
}

#[gpui::test]
fn a_key_that_edits_ends_the_composition(cx: &mut TestAppContext) {
    // "n" is being composed in the middle of "abcXYZ"; Backspace deletes it; "k" is composed.
    let mut rig = Rig::holding(cx, "abcXYZ");
    rig.caret(3);
    rig.mark("n", None);
    assert_eq!(rig.shows(), "abcnXYZ");
    rig.cx.simulate_keystrokes("backspace");
    rig.draw();
    assert_eq!(rig.shows(), "abcXYZ");
    assert_eq!(rig.marked(), None);
    rig.mark("k", None);
    assert_eq!(rig.shows(), "abckXYZ", "nothing that was there is replaced");
}

#[gpui::test]
fn an_emptied_composition_leaves_no_mark(cx: &mut TestAppContext) {
    // Composed, then emptied again as a Mac cancels a dead key: marked text "" with the
    // selection (0, 0). The caret stays where the composition was.
    let mut rig = Rig::holding(cx, "abc");
    rig.mark("n", Some(1));
    rig.mark("", Some(0));
    assert_eq!(rig.shows(), "abc");
    assert_eq!(rig.marked(), None);
    assert_eq!(rig.selection(), 3..3);

    // The caret is moved and a letter typed: it goes to the caret.
    rig.caret(1);
    rig.insert("x");
    assert_eq!(rig.shows(), "axbc");

    // The same with everything selected: the letter takes the selection's place.
    rig.mark("n", Some(1));
    rig.mark("", Some(0));
    rig.select(0, 4);
    rig.insert("y");
    assert_eq!(rig.shows(), "y");
}

#[gpui::test]
fn a_word_is_composed_in_the_middle_of_a_text(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abXY");
    rig.caret(2);
    for (marked, caret) in [("k", 1), ("か", 1), ("かn", 2), ("かな", 2)] {
        rig.mark(marked, Some(caret));
        assert_eq!(rig.shows(), format!("ab{marked}XY"));
        assert_eq!(rig.marked(), Some(2..2 + marked.chars().count()));
        assert_eq!(rig.selection(), 2 + caret..2 + caret);
    }
    rig.insert("かな");
    assert_eq!(rig.shows(), "abかなXY");
    assert_eq!(rig.selection(), 4..4);
    assert_eq!(rig.marked(), None);
}

#[gpui::test]
fn a_composition_takes_the_place_of_the_selection(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abcd");
    rig.select(1, 3);
    rig.mark("x", Some(1));
    assert_eq!(rig.shows(), "axd");
    rig.mark("xy", Some(2));
    assert_eq!(rig.shows(), "axyd");
    rig.insert("xy");
    assert_eq!(rig.shows(), "axyd");
    assert_eq!(rig.selection(), 3..3);
}

#[gpui::test]
fn places_are_counted_in_utf16_units_after_an_emoji(cx: &mut TestAppContext) {
    // The emoji is one character and two UTF-16 units.
    let mut rig = Rig::holding(cx, "\u{1F600}");
    rig.mark("k", Some(1));
    assert_eq!(rig.shows(), "\u{1F600}k");
    assert_eq!(rig.marked(), Some(2..3));
    assert_eq!(rig.selection(), 3..3);
    // Marked text with an emoji in it, and the caret after that emoji.
    rig.mark("\u{1F600}か", Some(2));
    assert_eq!(rig.shows(), "\u{1F600}\u{1F600}か");
    assert_eq!(rig.marked(), Some(2..5));
    assert_eq!(rig.selection(), 4..4);
    rig.insert("か");
    assert_eq!(rig.shows(), "\u{1F600}か");
}

#[gpui::test]
fn the_caret_and_the_selection_inside_marked_text_are_counted_from_its_start(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::holding(cx, "ab");
    rig.mark("かんじ", Some(1));
    assert_eq!(rig.shows(), "abかんじ");
    assert_eq!(rig.selection(), 3..3, "one character into the marked text");
    rig.handler(|input, window, cx| {
        EntityInputHandler::replace_and_mark_text_in_range(
            input,
            None,
            "かんじ",
            Some(1..3),
            window,
            cx,
        );
    });
    assert_eq!(rig.shows(), "abかんじ");
    assert_eq!(rig.selection(), 3..5);
}

#[gpui::test]
fn a_marked_accent_after_a_letter_is_replaced_alone(cx: &mut TestAppContext) {
    // A combining accent is marked after "e" and then refined to another one: the letter,
    // which was there before, stays.
    let mut rig = Rig::holding(cx, "e");
    rig.mark("\u{301}", None);
    assert_eq!(rig.shows(), "e\u{301}");
    assert_eq!(rig.marked(), Some(1..2));
    rig.mark("\u{308}", None);
    assert_eq!(rig.shows(), "e\u{308}");
    rig.insert("\u{308}");
    assert_eq!(rig.shows(), "e\u{308}");
}

#[gpui::test]
fn a_composition_goes_on_when_the_owner_gives_back_the_same_text(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abXY");
    rig.caret(2);
    for marked in ["k", "か", "かn"] {
        rig.mark(marked, None);
        rig.owner_sets(&format!("ab{marked}XY"));
        assert_eq!(rig.marked(), Some(2..2 + marked.chars().count()));
        let end = 2 + marked.chars().count();
        assert_eq!(rig.selection(), end..end);
    }
    rig.insert("かな");
    assert_eq!(rig.shows(), "abかなXY");
    assert_eq!(rig.selection(), 4..4);
}

#[gpui::test]
fn a_composition_ends_when_the_owner_gives_another_text(cx: &mut TestAppContext) {
    // What is composed after it goes to the caret, which stayed at the text's end (#301), and
    // takes nothing of the new text with it.
    let mut rig = Rig::holding(cx, "ab");
    rig.mark("n", None);
    rig.owner_sets("Old name");
    assert_eq!(rig.marked(), None);
    assert_eq!(rig.selection(), 8..8);
    rig.mark("k", None);
    assert_eq!(rig.shows(), "Old namek");
    rig.insert("か");
    assert_eq!(rig.shows(), "Old nameか");
}

#[test]
fn an_edit_ends_the_marking() {
    let mut state = EditState::new("abcn");
    state.set_marked_range(Some((3, 4)));
    state.begin_text_edit();
    assert_eq!(state.marked_range, None);
}

#[gpui::test]
fn a_replacement_with_a_range_is_as_before(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "correct horse");
    rig.handler(|input, window, cx| {
        EntityInputHandler::replace_text_in_range(input, Some(8..13), "battery", window, cx);
    });
    assert_eq!(rig.shows(), "correct battery");
}
