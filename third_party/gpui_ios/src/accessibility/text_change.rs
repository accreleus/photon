//! What a UIKit element is told about one of its texts (its label, hint or value) when its node
//! changes. A text that goes away has to be taken off the element: UIKit keeps what it was given,
//! and VoiceOver goes on reading it.
//!
//! The module stands alone, so that its tests run on any system:
//! `rustc --edition 2024 --test src/accessibility/text_change.rs -o <program>`, then the program.

/// What is written to the element for one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextChange<'a> {
    /// Nothing: the element has it already.
    Keep,
    /// `nil`: the node has no such text any more.
    Clear,
    Set(&'a str),
}

impl<'a> TextChange<'a> {
    /// `changed`: the diff found another text than before. `text`: the one the node has now.
    pub(crate) fn of(changed: bool, text: Option<&'a str>) -> Self {
        match (changed, text) {
            (false, _) => Self::Keep,
            (true, None) => Self::Clear,
            (true, Some(text)) => Self::Set(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TextChange;

    #[test]
    fn a_text_that_goes_away_is_cleared() {
        assert_eq!(TextChange::of(true, None), TextChange::Clear);
    }

    #[test]
    fn a_new_text_is_set_and_an_unchanged_one_is_kept() {
        assert_eq!(TextChange::of(true, Some("new")), TextChange::Set("new"));
        assert_eq!(TextChange::of(false, Some("old")), TextChange::Keep);
        assert_eq!(TextChange::of(false, None), TextChange::Keep);
    }
}
