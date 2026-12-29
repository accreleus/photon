//! A composition ends when the focus moves to another text field (Photon delta 5).
//!
//! AppKit composes in the view's one input context, whichever of the app's text inputs has
//! focus. A composition stays with the text input it began in: when another one takes
//! focus, when none has it, or when the text input ends its edit while it keeps focus (it
//! holds no marked text any more), the context is told to discard its marked text, and what
//! it gives until it has been told is not taken. What was composed so far stays where it was
//! typed. A key that is no part of a composition is always taken.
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
    /// It is to be told for another reason than a composition left behind (the focus moved, or
    /// what it allows changed), and has not been told yet. Text is taken meanwhile.
    due: bool,
}

impl<F: Copy + PartialEq> Composition<F> {
    pub(crate) fn new() -> Self {
        Self {
            focus: None,
            marked: false,
            discarding: false,
            due: false,
        }
    }

    /// The text input with focus is `focus` (`None`: there is none), said after every frame.
    /// Returns whether the input context must now be told to discard what it has: when the
    /// focus moved. With no marked text too (delta 8): it may have its accent menu open, for a
    /// letter that was held in the text input that was left, and the letter picked there would
    /// come to the one that has the focus now.
    pub(crate) fn focus_is(&mut self, focus: Option<F>) -> bool {
        let moved = std::mem::replace(&mut self.focus, focus) != focus;
        self.due |= moved;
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

    /// What the input context allows changed (a secure text field took the keyboard or gave
    /// it up): the context is to discard its marked text, whatever it holds. Unlike a
    /// composition left behind, this refuses no text: a plain key pressed before the context
    /// has been told is taken.
    pub(crate) fn restriction_changed(&mut self) {
        self.due = true;
    }

    /// The input context was told to discard its marked text: nothing is marked in it any
    /// more (the text input's own mark is cleared with it), so the next plain key is taken.
    pub(crate) fn discarded(&mut self) {
        self.discarding = false;
        self.due = false;
        self.marked = false;
    }

    /// Whether the input context is still to be told.
    pub(crate) fn is_discarding(&self) -> bool {
        self.discarding || self.due
    }

    /// Whether the input context is told to discard now. It is told in a key window only
    /// (`key`), where the system hears it; in any other window it stays to be told, and is
    /// told when the window is key again. The caller tells it and then says [`Self::discarded`].
    pub(crate) fn tells_now(&self, key: bool) -> bool {
        key && self.is_discarding()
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
        /// The first one of a table was told long ago.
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
        /// What the input context allows changed.
        Restriction,
        /// The window's state is put to the input context, in a key window or not; whether
        /// the context is told to discard (and then it is).
        Tell(bool, bool),
    }
    use Step::{Discarded, Focus, Insert, Mark, Restriction, Tell, Unmarked, Waiting};

    fn run(name: &str, steps: &[Step]) {
        let mut composition = Composition::new();
        for (at, step) in steps.iter().enumerate() {
            let said = format!("{name}, step {at}: {step:?}");
            match *step {
                Focus(focus, tell) => {
                    assert_eq!(composition.focus_is(focus), tell, "{said}");
                    if at == 0 {
                        composition.discarded();
                    }
                }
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
                Waiting(still) => assert_eq!(composition.is_discarding(), still, "{said}"),
                Unmarked => composition.unmarked(),
                Restriction => composition.restriction_changed(),
                Tell(key, told) => {
                    assert_eq!(composition.tells_now(key), told, "{said}");
                    if told {
                        composition.discarded();
                    }
                }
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
    fn what_the_context_allows_changes() {
        let (a, b) = (Some(1), Some(2));
        run(
            "a dead key, the window's key status lost and regained, then a plain letter",
            &[
                Focus(a, true),
                Mark("´", false, true, false),
                // Lost: the restriction is lifted, and the window is not key, so the context
                // is not told yet.
                Restriction,
                Waiting(true),
                // Regained: restricted again, and told now. Nothing is marked any more.
                Restriction,
                Discarded,
                Waiting(false),
                // The field's own mark went with the discard: the letter is taken.
                Insert(false, true, false),
                Focus(a, false),
            ],
        );
        run(
            "Tab to another text input, a dead key before the next frame, then its letter",
            &[
                Focus(a, true),
                Focus(b, true),
                // The key's own handling tells the context first, so the accent is not discarded.
                Tell(true, true),
                Mark("´", false, true, false),
                Insert(true, true, false),
                Waiting(false),
            ],
        );
        run(
            "Tab from an ordinary text input to a secure one, a dead key at once, its letter",
            &[
                Focus(a, true),
                Focus(b, true),
                Restriction,
                // The key's own handling tells the context first, in a key window.
                Tell(true, true),
                Mark("´", false, true, false),
                Insert(true, true, false),
                // The telling that was scheduled finds nothing more to tell.
                Tell(true, false),
                Waiting(false),
            ],
        );
        run(
            "a plain key before the context was told of a change of what it allows",
            &[
                Focus(a, true),
                Restriction,
                Insert(false, true, false),
                Waiting(true),
                Discarded,
                Waiting(false),
            ],
        );
    }

    #[test]
    fn the_context_is_told_in_a_key_window_only() {
        let (a, b) = (Some(1), Some(2));
        run(
            "a composition left behind in a window that is not key",
            &[
                Focus(a, true),
                Mark("ka", false, true, false),
                Focus(b, true),
                // Not key: not told, and it stays to be told however often that is asked.
                Tell(false, false),
                Tell(false, false),
                Waiting(true),
                Insert(false, false, false),
                // Key again: told, once.
                Tell(true, true),
                Waiting(false),
                Tell(true, false),
                Insert(false, true, false),
            ],
        );
        run(
            "a change of what the context allows in a window that is not key",
            &[
                Focus(a, true),
                Restriction,
                Tell(false, false),
                Waiting(true),
                Tell(true, true),
                Tell(true, false),
            ],
        );
        run(
            "a change of focus that leaves no composition behind: told, once",
            &[
                Focus(a, true),
                Focus(b, true),
                Tell(true, true),
                Focus(None, true),
                Tell(true, true),
                Tell(true, false),
                // The same after a composition that ended by itself.
                Focus(a, true),
                Mark("´", false, true, false),
                Insert(true, true, false),
                Focus(b, true),
                Tell(true, true),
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
