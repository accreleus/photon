//! What Android is told about a text field, and what an input method's edits do
//! to one, as plain data: no Android, no GPUI. The Android-only glue
//! (`android::jni`, `android::window`, `accessibility`, `GpuiActivity.java`)
//! performs what is decided here, so the decisions are tested on any host.

use std::ops::Range;

/// The software keyboard a text field asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardType {
    #[default]
    Default,
    EmailAddress,
    Phone,
    NumberPad,
    URL,
    Decimal,
    /// A password: the IME neither shows suggestions for it nor learns it.
    Password,
}

// `android.text.InputType`.
const TYPE_CLASS_TEXT: i32 = 0x1;
const TYPE_CLASS_NUMBER: i32 = 0x2;
const TYPE_CLASS_PHONE: i32 = 0x3;
const TYPE_TEXT_VARIATION_URI: i32 = 0x10;
const TYPE_TEXT_VARIATION_EMAIL_ADDRESS: i32 = 0x20;
const TYPE_TEXT_VARIATION_PASSWORD: i32 = 0x80;
const TYPE_TEXT_FLAG_NO_SUGGESTIONS: i32 = 0x8_0000;
const TYPE_NUMBER_FLAG_DECIMAL: i32 = 0x2000;

// `android.view.inputmethod.EditorInfo`.
const IME_ACTION_NONE: i32 = 0x1;
const IME_FLAG_NO_PERSONALIZED_LEARNING: i32 = 0x100_0000;
const IME_FLAG_NO_EXTRACT_UI: i32 = 0x1000_0000;

/// `EditorInfo.inputType` and `EditorInfo.imeOptions` for a field.
/// `GpuiActivity.java` hands both to the input method as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorOptions {
    pub input_type: i32,
    pub ime_options: i32,
}

pub fn editor_options(keyboard: KeyboardType) -> EditorOptions {
    let input_type = match keyboard {
        KeyboardType::Default => TYPE_CLASS_TEXT,
        KeyboardType::EmailAddress => TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
        KeyboardType::Phone => TYPE_CLASS_PHONE,
        KeyboardType::NumberPad => TYPE_CLASS_NUMBER,
        KeyboardType::URL => TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_URI,
        KeyboardType::Decimal => TYPE_CLASS_NUMBER | TYPE_NUMBER_FLAG_DECIMAL,
        KeyboardType::Password => {
            TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_PASSWORD | TYPE_TEXT_FLAG_NO_SUGGESTIONS
        }
    };
    let private = match keyboard {
        KeyboardType::Password => IME_FLAG_NO_PERSONALIZED_LEARNING,
        _ => 0,
    };
    EditorOptions {
        input_type,
        ime_options: IME_ACTION_NONE | IME_FLAG_NO_EXTRACT_UI | private,
    }
}

/// What accessibility is told of a node that depends on its being a text field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeText {
    pub editable: bool,
    pub password: bool,
    pub value: Option<String>,
}

/// `role` is AccessKit's name for the node's role. A password field's value is
/// one bullet per character whatever the widget put there, which is what
/// Android's own password fields report.
pub fn node_text(role: &str, value: Option<&str>) -> NodeText {
    let password = role == "PasswordInput";
    NodeText {
        editable: password
            || matches!(
                role,
                "TextInput" | "MultilineTextInput" | "SearchInput" | "EmailInput" | "UrlInput"
            ),
        password,
        value: value.map(|value| {
            if password {
                "\u{2022}".repeat(value.chars().count())
            } else {
                value.to_owned()
            }
        }),
    }
}

/// An edit the input method asked for, in its own terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeEvent {
    Commit(String),
    SetComposing(String),
    FinishComposing,
    DeleteSurrounding {
        before: usize,
        after: usize,
    },
    /// Replace the text from `start` to `end`, both relative to the cursor: a
    /// suggestion picked for a word that was already committed.
    ReplaceNear {
        start: i32,
        end: i32,
        text: String,
    },
}

/// The same edit in a field's terms. Ranges are UTF-16, as GPUI's are; no
/// range is the field's selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldEdit {
    /// Replace the range with the text, which is then plain text.
    Replace(Option<Range<usize>>, String),
    /// Replace the range with the text, which is then the composing text, with
    /// the cursor after it.
    Compose(Option<Range<usize>>, String),
    /// The composing text becomes plain text where it stands.
    Unmark,
}

/// What `event` does to a field whose composing text is `marked` and whose
/// selection is `selection`. Android's rule: composing and committed text both
/// take the place of the composing text, and only without one that of the
/// selection. A field given no range uses its selection, which is the cursor
/// after the composing text, so the composing text has to be named here.
pub fn field_edit(
    event: ImeEvent,
    marked: Option<Range<usize>>,
    selection: Option<Range<usize>>,
) -> Option<FieldEdit> {
    match event {
        ImeEvent::Commit(text) => Some(FieldEdit::Replace(marked, text)),
        // An input method erases what it was composing by composing nothing.
        ImeEvent::SetComposing(text) if text.is_empty() => {
            marked.map(|marked| FieldEdit::Replace(Some(marked), text))
        }
        ImeEvent::SetComposing(text) => Some(FieldEdit::Compose(marked, text)),
        ImeEvent::FinishComposing => Some(FieldEdit::Unmark),
        ImeEvent::DeleteSurrounding { before, after } => selection.map(|selection| {
            let start = selection.start.saturating_sub(before);
            let end = selection.end.saturating_add(after);
            FieldEdit::Replace(Some(start..end), String::new())
        }),
        ImeEvent::ReplaceNear { start, end, text } => selection.map(|selection| {
            let at = |offset: i32| {
                selection
                    .end
                    .saturating_add_signed(isize::try_from(offset).unwrap_or(0))
            };
            let start = at(start);
            FieldEdit::Replace(Some(start..at(end).max(start)), text)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TYPE_MASK_CLASS: i32 = 0xf;
    const TYPE_MASK_VARIATION: i32 = 0xff0;

    #[test]
    fn a_password_field_has_androids_password_type_and_flags() {
        let options = editor_options(KeyboardType::Password);
        assert_eq!(options.input_type & TYPE_MASK_CLASS, 0x1, "text");
        assert_eq!(options.input_type & TYPE_MASK_VARIATION, 0x80, "password");
        assert_ne!(options.input_type & 0x8_0000, 0, "no suggestions");
        assert_ne!(options.ime_options & 0x100_0000, 0, "no learning");
    }

    #[test]
    fn no_other_field_has_the_password_type_or_flags() {
        for (keyboard, input_type) in [
            (KeyboardType::Default, 0x1),
            (KeyboardType::EmailAddress, 0x21),
            (KeyboardType::Phone, 0x3),
            (KeyboardType::NumberPad, 0x2),
            (KeyboardType::URL, 0x11),
            (KeyboardType::Decimal, 0x2002),
        ] {
            let options = editor_options(keyboard);
            assert_eq!(options.input_type, input_type, "{keyboard:?}");
            assert_eq!(options.ime_options, 0x1000_0001, "{keyboard:?}");
        }
    }

    #[test]
    fn a_password_node_is_marked_and_masked() {
        let node = node_text("PasswordInput", Some("s\u{eb}cret"));
        assert!(node.password && node.editable);
        assert_eq!(node.value.as_deref(), Some("\u{2022}".repeat(6).as_str()));
        assert_eq!(node_text("PasswordInput", None).value, None);
    }

    #[test]
    fn every_other_node_keeps_its_value() {
        for role in [
            "TextInput",
            "MultilineTextInput",
            "SearchInput",
            "EmailInput",
            "UrlInput",
        ] {
            let node = node_text(role, Some("rally"));
            assert!(node.editable && !node.password, "{role}");
            assert_eq!(node.value.as_deref(), Some("rally"), "{role}");
        }
        let node = node_text("Button", Some("rally"));
        assert!(!node.editable && !node.password);
        assert_eq!(node.value.as_deref(), Some("rally"));
    }

    /// A field as GPUI's inputs behave: without a range an edit replaces the
    /// selection, and leaves the cursor after the new text. ASCII only.
    #[derive(Default)]
    struct Field {
        text: String,
        selection: Range<usize>,
        marked: Option<Range<usize>>,
    }

    impl Field {
        fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
            let range = range.unwrap_or(self.selection.clone());
            let range = range.start..range.end.min(self.text.len());
            self.text.replace_range(range.clone(), text);
            let end = range.start + text.len();
            self.selection = end..end;
            self.marked = None;
            range.start..end
        }

        fn receive(&mut self, event: ImeEvent) {
            match field_edit(event, self.marked.clone(), Some(self.selection.clone())) {
                Some(FieldEdit::Replace(range, text)) => {
                    self.replace(range, &text);
                }
                Some(FieldEdit::Compose(range, text)) => {
                    self.marked = Some(self.replace(range, &text));
                }
                Some(FieldEdit::Unmark) => self.marked = None,
                None => {}
            }
        }

        fn compose(&mut self, text: &str) {
            self.receive(ImeEvent::SetComposing(text.to_owned()));
        }

        fn commit(&mut self, text: &str) {
            self.receive(ImeEvent::Commit(text.to_owned()));
        }
    }

    #[test]
    fn a_word_typed_letter_by_letter_is_there_once() {
        let mut field = Field::default();
        for text in ["r", "ra", "ral", "rall", "rally"] {
            field.compose(text);
            assert_eq!(field.text, text);
        }
        field.receive(ImeEvent::FinishComposing);
        field.commit(" ");
        for text in ["f", "fo", "for"] {
            field.compose(text);
        }
        assert_eq!(field.text, "rally for");
        assert_eq!(field.selection, 9..9);
    }

    #[test]
    fn a_picked_suggestion_takes_the_place_of_what_was_composed() {
        let mut field = Field::default();
        field.commit("the ");
        field.compose("ral");
        field.commit("rally ");
        assert_eq!(field.text, "the rally ");
        assert_eq!(field.marked, None);
    }

    #[test]
    fn a_suggestion_replaces_a_word_that_was_committed() {
        let mut field = Field::default();
        for text in ["a ", "n", "i", "g", "h", "t"] {
            field.commit(text);
        }
        field.receive(ImeEvent::ReplaceNear {
            start: -5,
            end: 0,
            text: "might ".to_owned(),
        });
        assert_eq!(field.text, "a might ");
        assert_eq!(field.selection, 8..8);
        // Further back than the field goes: from its start.
        field.receive(ImeEvent::ReplaceNear {
            start: -50,
            end: -6,
            text: String::new(),
        });
        assert_eq!(field.text, "might ");
    }

    #[test]
    fn composing_in_the_middle_leaves_both_sides() {
        let mut field = Field::default();
        field.commit("ab");
        field.selection = 1..1;
        field.compose("x");
        field.compose("xy");
        assert_eq!(field.text, "axyb");
        assert_eq!(field.selection, 3..3);
    }

    #[test]
    fn without_composing_text_the_selection_is_replaced() {
        let mut field = Field::default();
        field.commit("rally");
        field.selection = 0..5;
        field.compose("f");
        assert_eq!(field.text, "f");
    }

    #[test]
    fn composing_nothing_erases_only_what_was_composed() {
        let mut field = Field::default();
        field.commit("a ");
        field.compose("b");
        field.compose("");
        assert_eq!((field.text.as_str(), &field.marked), ("a ", &None));
        field.selection = 0..1;
        field.compose("");
        assert_eq!(field.text, "a ", "nothing was composed: no edit");
    }

    #[test]
    fn deleting_around_the_cursor_is_relative_to_it() {
        let mut field = Field::default();
        field.commit("rally");
        field.receive(ImeEvent::DeleteSurrounding {
            before: 2,
            after: 0,
        });
        assert_eq!(field.text, "ral");
        assert_eq!(
            field_edit(
                ImeEvent::DeleteSurrounding {
                    before: 1,
                    after: 0
                },
                None,
                None
            ),
            None
        );
    }
}
