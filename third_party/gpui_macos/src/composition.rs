//! A composition ends when the focus moves to another text field (Photon delta 5).
//!
//! AppKit composes in the view's one input context, whichever of the app's text inputs has
//! focus. A composition stays with the text input it began in: when another one takes
//! focus, when none has it, or when the text input ends its edit while it keeps focus (it
//! holds no marked text any more), the context is told to discard its marked text, and what
//! it gives until it has been told is not taken. What was composed so far stays where it was
//! typed. A key that is no part of a composition is always taken.
//!
//! The context is told of every change of focus, also with no marked text (delta 6): it may
//! have its accent menu open, for the letter that was held in the field that was left, and the
//! letter picked there would come to the field that has the focus now.
//!
//! What AppKit does around a change of focus is known here by reading only, not by a test
//! with real keys.
//!
//! This module is plain `std`; `window.rs` does what it says.

/// What a window knows of the composition in its input context. `F` names a text input.
#[derive(Debug)]
pub(crate) struct Composition<F> {
    /// The text input that has focus.
    focus: Option<F>,
    /// The input context holds marked text, as far as its calls to the view told.
    marked: bool,
    /// The input context is to discard its marked text, and has not been told yet.
    discarding: bool,
    /// The focus moved, and the input context has not been told yet.
    moved: bool,
}

impl<F: Copy + PartialEq> Composition<F> {
    pub(crate) fn new() -> Self {
        Self {
            focus: None,
            marked: false,
            discarding: false,
            moved: false,
        }
    }

    /// The text input with focus is `focus` (`None`: there is none), said after every frame.
    /// Returns whether the input context must now be told to discard what it has: when the
    /// focus moved.
    pub(crate) fn focus_is(&mut self, focus: Option<F>) -> bool {
        let moved = std::mem::replace(&mut self.focus, focus) != focus;
        self.moved |= moved;
        self.leave(moved);
        moved
    }

    /// The input context gives text: marked text that is not empty (`marking`), or text to
    /// insert. `marked_in_field`: the focused text input holds marked text. Returns whether
    /// the text is taken, and whether the input context must now be told to discard.
    pub(crate) fn text(&mut self, marking: bool, marked_in_field: bool) -> (bool, bool) {
        let discard = self.leave(!marked_in_field);
        let taken = !self.discarding;
        if taken {
            self.marked = marking;
        }
        (taken, discard)
    }

    /// The input context said that nothing is marked any more.
    pub(crate) fn unmarked(&mut self) {
        self.marked = false;
    }

    /// The input context was told to discard its marked text.
    pub(crate) fn discarded(&mut self) {
        self.discarding = false;
        self.moved = false;
    }

    /// Whether the input context is still to be told (it is told only in a key window).
    pub(crate) fn is_due(&self) -> bool {
        self.discarding || self.moved
    }

    /// The marked text's text input is `gone`: with marked text in the input context, that
    /// is a composition to discard.
    fn leave(&mut self, gone: bool) -> bool {
        let discard = gone && self.marked;
        if discard {
            self.marked = false;
            self.discarding = true;
        }
        discard
    }
}

#[cfg(test)]
mod tests {
    use super::Composition;

    /// A step of a table: what happens, and what the rule must answer.
    #[derive(Clone, Copy, Debug)]
    enum Step {
        /// A frame ended with this text input focused; whether the input context is to be told.
        Focus(Option<u8>, bool),
        /// Marked text arrives (empty or not) while the field holds marked text or not;
        /// whether it is taken, and whether a discard is due.
        Mark(&'static str, bool, bool, bool),
        /// Text to insert arrives while the field holds marked text or not; the same answers.
        Insert(bool, bool, bool),
        /// The input context was told to discard.
        Discarded,
        /// Whether the input context is still to be told.
        Waiting(bool),
        /// The input context said that nothing is marked any more.
        Unmarked,
    }
    use Step::{Discarded, Focus, Insert, Mark, Unmarked, Waiting};

    fn run(name: &str, steps: &[Step]) {
        let mut composition = Composition::new();
        for (at, step) in steps.iter().enumerate() {
            let said = format!("{name}, step {at}: {step:?}");
            match *step {
                Focus(focus, discard) => assert_eq!(composition.focus_is(focus), discard, "{said}"),
                Mark(text, in_field, taken, discard) => assert_eq!(
                    composition.text(!text.is_empty(), in_field),
                    (taken, discard),
                    "{said}"
                ),
                Insert(in_field, taken, discard) => {
                    assert_eq!(
                        composition.text(false, in_field),
                        (taken, discard),
                        "{said}"
                    );
                }
                Discarded => composition.discarded(),
                Waiting(still) => assert_eq!(composition.is_due(), still, "{said}"),
                Unmarked => composition.unmarked(),
            }
        }
    }

    #[test]
    fn a_composition_stays_with_its_text_input() {
        let (a, b) = (Some(1), Some(2));
        run(
            "an ordinary composition, redrawn between its steps",
            &[
                Focus(a, true),
                Mark("k", false, true, false),
                Focus(a, false),
                Mark("ka", true, true, false),
                Focus(a, false),
                Insert(true, true, false),
                Focus(a, false),
            ],
        );
        run(
            "a dead key, and one that is cancelled",
            &[
                Focus(a, true),
                Mark("´", false, true, false),
                Insert(true, true, false),
                Mark("´", false, true, false),
                Mark("", true, true, false),
                Insert(false, true, false),
                Focus(b, true),
            ],
        );
        run(
            "plain keys and a letter picked from the accent menu are always taken",
            &[
                Focus(a, true),
                Insert(false, true, false),
                Focus(b, true),
                Insert(false, true, false),
                Focus(None, true),
                Insert(false, true, false),
            ],
        );
        run(
            "a letter is held, and the focus moves while its accent menu is open",
            &[
                Focus(a, true),
                Discarded,
                Insert(false, true, false),
                Focus(a, false),
                Waiting(false),
                // Told, though nothing is marked: that closes the menu. Letters are taken.
                Focus(b, true),
                Waiting(true),
                Insert(false, true, false),
                Discarded,
                Waiting(false),
            ],
        );
        run(
            "another text input takes focus while a word is composed",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                // What the input context still gives before it was told is not taken.
                Mark("kan", false, false, false),
                Insert(false, false, false),
                Focus(b, false),
                Discarded,
                // The next word is the new text input's own.
                Mark("n", false, true, false),
                Insert(true, true, false),
            ],
        );
        run(
            "a dead key marked in one text input, focus to another, then a plain letter",
            &[
                Focus(a, true),
                Mark("´", false, true, false),
                Focus(b, true),
                Discarded,
                // The letter is typed into the text input that has focus, by itself.
                Insert(false, true, false),
                Focus(b, false),
            ],
        );
        run(
            "the same, with the letter's key handled before the input context was told",
            &[
                Focus(a, true),
                Mark("´", false, true, false),
                Focus(b, true),
                // The input context still composes: this is the accent with the letter.
                Insert(false, false, false),
                Discarded,
                Insert(false, true, false),
            ],
        );
        run(
            "the focus moves in a window that is not key: told when it is key again",
            &[
                Focus(a, true),
                Discarded,
                Mark("ka", false, true, false),
                Waiting(false),
                Focus(b, true),
                // The window is not key, so the input context is not told yet; frames go on.
                Focus(b, false),
                Waiting(true),
                // Key again: the old word, if it comes first, is not taken; then it is told.
                Mark("kan", false, false, false),
                Waiting(true),
                Discarded,
                Waiting(false),
                Insert(false, true, false),
            ],
        );
        run(
            "text that the input context gives while it is being told is not taken",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                // Told now; its word comes back as text to insert before that call returns.
                Insert(false, false, false),
                Discarded,
                Insert(false, true, false),
            ],
        );
        run(
            "the focus goes to another text input and back before the input context is told",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                // Back again: one discard is owed, not two, and the old word is not taken up.
                Focus(a, true),
                Waiting(true),
                Mark("kan", false, false, false),
                Discarded,
                Waiting(false),
                Mark("n", false, true, false),
            ],
        );
        run(
            "the focus moves a second time before the input context is told",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                Focus(None, true),
                Focus(Some(3), true),
                Waiting(true),
                Insert(false, false, false),
                Discarded,
                Waiting(false),
                Insert(false, true, false),
            ],
        );
        run(
            "the input context unmarks while it is still to be told",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                Unmarked,
                // It is told all the same, and nothing is taken before that.
                Waiting(true),
                Insert(false, false, false),
                Discarded,
                Insert(false, true, false),
            ],
        );
        run(
            "no text input has focus any more",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(None, true),
                Discarded,
                Focus(a, true),
                Insert(false, true, false),
            ],
        );
        run(
            "the text input ended its edit and kept focus",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(a, false),
                // The field holds no marked text any more: this is the old word going on.
                Mark("kan", false, false, true),
                Insert(false, false, false),
                Discarded,
                Mark("n", false, true, false),
            ],
        );
    }

    #[test]
    fn marked_text_that_the_input_context_ended_itself_blocks_nothing() {
        let mut composition = Composition::new();
        assert!(composition.focus_is(Some(1)));
        assert_eq!(composition.text(true, false), (true, false));
        composition.unmarked();
        assert!(composition.focus_is(Some(2)));
        assert_eq!(composition.text(false, false), (true, false));
    }
}
