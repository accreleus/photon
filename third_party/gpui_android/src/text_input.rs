//! What Android is told about a text field, and what an input method's edits do
//! to one, as plain data: no Android, no GPUI. The Android-only glue
//! (`android::jni`, `android::window`, `accessibility`, `GpuiActivity.java`)
//! performs what is decided here, so the decisions are tested on any host.
//!
//! An edit goes: `InputConnection` (Java, UI thread) → [`Request`] →
//! [`TextInput`], which keeps the input method's view of the text and queues an
//! [`ImeEvent`] → GPUI's thread takes the queue at its next frame →
//! [`field_edits`] → the field. All positions are UTF-16.

use std::collections::VecDeque;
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

/// A character's stand-in in a password field: one that takes as many UTF-16
/// units, so that positions and deletions still agree with the field.
fn stand_in(character: char) -> char {
    if character.len_utf16() == 2 {
        '\u{1f784}'
    } else {
        '\u{2022}'
    }
}

/// What an input method asked of its `InputConnection`, as it asked it.
/// Not `Debug`: it holds what was typed.
#[cfg_attr(test, derive(Debug))]
#[derive(Clone, PartialEq, Eq)]
pub enum Request {
    /// `cursor` is Android's `newCursorPosition`: from 1 it counts from the end
    /// of the text, below that from its start.
    Commit {
        text: String,
        cursor: i32,
    },
    Compose {
        text: String,
        cursor: i32,
    },
    ComposeRegion {
        start: i32,
        end: i32,
    },
    FinishComposing,
    Delete {
        before: i32,
        after: i32,
    },
    DeleteCodePoints {
        before: i32,
        after: i32,
    },
    Replace {
        start: i32,
        end: i32,
        text: String,
        cursor: i32,
    },
    Select {
        start: i32,
        end: i32,
    },
    DeleteKey {
        forward: bool,
    },
}

/// What a key event sent through an `InputConnection` means to a text field, or
/// nothing when it is a key like any other (Enter, the arrows, a shortcut).
/// Edits take one route, in the order they were made.
pub fn key_request(key_code: i32, unicode: i32, shortcut: bool) -> Option<Request> {
    const KEYCODE_DEL: i32 = 67;
    const KEYCODE_FORWARD_DEL: i32 = 112;
    if shortcut {
        return None;
    }
    match key_code {
        KEYCODE_DEL => Some(Request::DeleteKey { forward: false }),
        KEYCODE_FORWARD_DEL => Some(Request::DeleteKey { forward: true }),
        // A dead key's accent has the sign bit set, and is no character.
        _ => u32::try_from(unicode)
            .ok()
            .and_then(char::from_u32)
            .filter(|character| !character.is_control())
            .map(|character| Request::Commit {
                text: character.to_string(),
                cursor: 1,
            }),
    }
}

/// What an input method may ask to be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    BeforeCursor(i32),
    AfterCursor(i32),
    Selected,
    All,
}

/// A range relative to the end of the field's selection.
#[cfg_attr(test, derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Near {
    start: i64,
    end: i64,
}

impl Near {
    fn on(self, selection: &Range<usize>) -> Range<usize> {
        let start = offset(selection.end, self.start);
        start..offset(selection.end, self.end).max(start)
    }
}

/// `position + by`, kept within what a position can be.
fn offset(position: usize, by: i64) -> usize {
    let distance = usize::try_from(by.unsigned_abs()).unwrap_or(usize::MAX);
    if by < 0 {
        position.saturating_sub(distance)
    } else {
        position.saturating_add(distance)
    }
}

/// `to - from`.
fn distance(from: usize, to: usize) -> i64 {
    let gap = i64::try_from(from.abs_diff(to)).unwrap_or(i64::MAX);
    if to < from { -gap } else { gap }
}

/// Where new text goes.
#[cfg_attr(test, derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Selection,
    /// Over the composing text; the range is for a field that has none marked.
    Composing(Near),
    Near(Near),
}

/// An edit on its way to the field. Not `Debug`: it holds what was typed.
#[cfg_attr(test, derive(Debug))]
#[derive(Clone, PartialEq, Eq)]
pub enum ImeEvent {
    Insert {
        place: Place,
        text: String,
        composing: bool,
    },
    FinishComposing,
    /// Delete `before` units that end `left` units before the selection, and
    /// `after` units that start `right` units after it. What lies between, the
    /// selection included, stays.
    DeleteAround {
        before: usize,
        left: usize,
        right: usize,
        after: usize,
    },
    Select(Near),
    /// The selection, or without one `units` beside the cursor.
    DeleteKey {
        forward: bool,
        units: usize,
    },
}

/// What became of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a queued edit waits for a frame: wake the event loop"]
pub enum Outcome {
    /// The connection is not the open one: nothing happened.
    Refused,
    /// Taken, and there is nothing for the field to do.
    Unchanged,
    /// Taken, and an edit is waiting for GPUI's thread.
    Queued,
}

/// The one input connection a window has: the input method's view of the
/// focused field, and the edits that have not reached the field yet.
///
/// The view starts empty, whatever the field holds, and follows the input
/// method's own edits. A password field's view is made of stand-ins only.
///
/// Connections are numbered. A change of field, a hidden keyboard and a paused
/// activity end the open one and drop what it had queued, so an edit reaches the
/// field it was made in or none.
pub struct TextInput {
    keyboard: Option<KeyboardType>,
    opened: i64,
    live: bool,
    view: Vec<u16>,
    selection: Range<usize>,
    composing: Option<Range<usize>>,
    queue: VecDeque<ImeEvent>,
}

impl Default for TextInput {
    fn default() -> Self {
        Self::new()
    }
}

impl TextInput {
    pub const fn new() -> Self {
        TextInput {
            keyboard: None,
            opened: 0,
            live: false,
            view: Vec::new(),
            selection: 0..0,
            composing: None,
            queue: VecDeque::new(),
        }
    }

    /// Another field has focus, or the same one with its cursor elsewhere; or,
    /// with `None`, no field has.
    pub fn focus(&mut self, keyboard: Option<KeyboardType>) {
        self.keyboard = keyboard;
        self.end();
    }

    /// The activity is leaving the foreground. The field keeps focus, and gets a
    /// new connection when the activity is back.
    pub fn suspend(&mut self) {
        self.end();
    }

    fn end(&mut self) {
        self.live = false;
        self.queue.clear();
        self.clear_view();
    }

    fn clear_view(&mut self) {
        self.view.clear();
        self.selection = 0..0;
        self.composing = None;
    }

    /// Open a connection to the focused field, in place of the one before.
    /// Nothing without a field.
    pub fn open(&mut self) -> Option<i64> {
        self.keyboard?;
        // The same field: what was typed before this stays typed.
        if self.composing.is_some() {
            self.queue.push_back(ImeEvent::FinishComposing);
        }
        self.clear_view();
        self.opened += 1;
        self.live = true;
        Some(self.opened)
    }

    /// What `EditorInfo` says of the focused field, if there is one.
    pub fn editor_options(&self) -> Option<EditorOptions> {
        self.keyboard.map(editor_options)
    }

    fn is_open(&self, connection: i64) -> bool {
        self.live && connection == self.opened
    }

    /// The edits for the field, oldest first.
    pub fn take(&mut self) -> Vec<ImeEvent> {
        self.queue.drain(..).collect()
    }

    /// The selection's start and end, for the open connection.
    pub fn selection(&self, connection: i64) -> Option<(usize, usize)> {
        self.is_open(connection)
            .then_some((self.selection.start, self.selection.end))
    }

    /// The answer to a query from the open connection. A password field's holds
    /// stand-ins: the view has nothing else.
    pub fn query(&self, connection: i64, query: Query) -> Option<String> {
        if !self.is_open(connection) {
            return None;
        }
        let length = |asked: i32| usize::try_from(asked).unwrap_or(0);
        let range = match query {
            Query::BeforeCursor(asked) => {
                let end = self.selection.start;
                self.char_end(end.saturating_sub(length(asked)))..end
            }
            Query::AfterCursor(asked) => {
                let start = self.selection.end;
                let end = start.saturating_add(length(asked)).min(self.view.len());
                start..self.char_start(end)
            }
            Query::Selected => self.selection.clone(),
            Query::All => 0..self.view.len(),
        };
        let range = range.start.min(range.end)..range.end;
        Some(String::from_utf16_lossy(&self.view[range]))
    }

    /// Take a request from connection `connection`.
    pub fn request(&mut self, connection: i64, request: Request) -> Outcome {
        if !self.is_open(connection) {
            return Outcome::Refused;
        }
        let queued = self.queue.len();
        match request {
            Request::Commit { text, cursor } => {
                let (place, range) = self.composing_place();
                self.insert(place, range, text, cursor, false);
            }
            // An input method erases what it was composing by composing nothing.
            Request::Compose { text, .. } if text.is_empty() && self.composing.is_none() => {}
            Request::Compose { text, cursor } => {
                let (place, range) = self.composing_place();
                let composing = !text.is_empty();
                self.insert(place, range, text, cursor, composing);
            }
            Request::ComposeRegion { start, end } => {
                let within = |position: i32| {
                    let position = usize::try_from(position).unwrap_or(0);
                    position.min(self.view.len())
                };
                let region =
                    self.char_start(within(start.min(end)))..self.char_end(within(start.max(end)));
                if self.composing.take().is_some() {
                    self.queue.push_back(ImeEvent::FinishComposing);
                }
                self.composing = (!region.is_empty()).then_some(region);
            }
            Request::FinishComposing => {
                self.composing = None;
                self.queue.push_back(ImeEvent::FinishComposing);
            }
            Request::Delete { before, after } => {
                let units = |asked: i32| usize::try_from(asked).unwrap_or(0);
                self.delete_around(units(before), units(after));
            }
            Request::DeleteCodePoints { before, after } => {
                let kept = self.kept();
                let count = |asked: i32| usize::try_from(asked).unwrap_or(0);
                let before = units_of(self.view[..kept.start].iter().rev(), count(before));
                let after = units_of(self.view[kept.end..].iter(), count(after));
                self.delete_around(before, after);
            }
            Request::Replace {
                start,
                end,
                text,
                cursor,
            } => {
                let (Ok(start), Ok(end)) = (
                    usize::try_from(start.min(end)),
                    usize::try_from(start.max(end)),
                ) else {
                    return Outcome::Unchanged;
                };
                let length = self.view.len();
                let range = self.char_start(start.min(length))..self.char_end(end.min(length));
                let place = Place::Near(self.near(&range));
                self.insert(place, range, text, cursor, false);
            }
            Request::Select { start, end } => {
                let (Ok(start), Ok(end)) = (
                    usize::try_from(start.min(end)),
                    usize::try_from(start.max(end)),
                ) else {
                    return Outcome::Unchanged;
                };
                // As Android's own fields: a selection the text has no room for
                // is none.
                if end <= self.view.len() {
                    self.select(self.char_start(start)..self.char_end(end));
                }
            }
            Request::DeleteKey { forward } => {
                let range = if !self.selection.is_empty() {
                    self.selection.clone()
                } else if forward {
                    let start = self.selection.end;
                    start..self.char_end((start + 1).min(self.view.len()))
                } else {
                    let end = self.selection.start;
                    self.char_start(end.saturating_sub(1))..end
                };
                // The field may hold text that was there before the view.
                let units = range.len().max(1);
                self.remove(range);
                self.queue.push_back(ImeEvent::DeleteKey { forward, units });
            }
        }
        if self.queue.len() > queued {
            Outcome::Queued
        } else {
            Outcome::Unchanged
        }
    }

    /// `position`, or the start of the character it is inside of.
    fn char_start(&self, position: usize) -> usize {
        position - usize::from(self.splits_a_character(position))
    }

    /// `position`, or the end of the character it is inside of.
    fn char_end(&self, position: usize) -> usize {
        position + usize::from(self.splits_a_character(position))
    }

    fn splits_a_character(&self, position: usize) -> bool {
        position > 0
            && self.view.get(position).copied().is_some_and(is_low)
            && is_high(self.view[position - 1])
    }

    fn near(&self, range: &Range<usize>) -> Near {
        Near {
            start: distance(self.selection.end, range.start),
            end: distance(self.selection.end, range.end),
        }
    }

    /// Composing and committed text take the place of the composing text, and
    /// only without one that of the selection.
    fn composing_place(&self) -> (Place, Range<usize>) {
        match &self.composing {
            Some(composing) => (Place::Composing(self.near(composing)), composing.clone()),
            None => (Place::Selection, self.selection.clone()),
        }
    }

    fn insert(
        &mut self,
        place: Place,
        range: Range<usize>,
        text: String,
        cursor: i32,
        composing: bool,
    ) {
        let start = range.start;
        let end = if self.keyboard == Some(KeyboardType::Password) {
            let stand_ins: String = text.chars().map(stand_in).collect();
            self.splice(range, &stand_ins)
        } else {
            self.splice(range, &text)
        };
        self.selection = end..end;
        self.composing = composing.then_some(start..end);
        self.queue.push_back(ImeEvent::Insert {
            place,
            text,
            composing,
        });
        let cursor = if cursor > 0 {
            offset(end, i64::from(cursor) - 1)
        } else {
            offset(start, i64::from(cursor))
        };
        let cursor = self.char_start(cursor.min(self.view.len()));
        self.select(cursor..cursor);
    }

    /// Returns where the new text ends.
    fn splice(&mut self, range: Range<usize>, text: &str) -> usize {
        let end = range.start + text.encode_utf16().count();
        self.view.splice(range, text.encode_utf16());
        end
    }

    fn select(&mut self, selection: Range<usize>) {
        if selection != self.selection {
            self.queue
                .push_back(ImeEvent::Select(self.near(&selection)));
            self.selection = selection;
        }
    }

    /// What a deletion around the cursor leaves alone: the selection and the
    /// composing text.
    fn kept(&self) -> Range<usize> {
        let composing = self.composing.as_ref().unwrap_or(&self.selection);
        self.selection.start.min(composing.start)..self.selection.end.max(composing.end)
    }

    /// Delete that many units on each side. More than the view has is still
    /// asked of the field, which may hold text from before the view.
    fn delete_around(&mut self, before: usize, after: usize) {
        let kept = self.kept();
        let first = self.char_start(kept.start.saturating_sub(before));
        let last = self.char_end(kept.end.saturating_add(after).min(self.view.len()));
        let event = ImeEvent::DeleteAround {
            before: before.max(kept.start - first),
            left: self.selection.start - kept.start,
            right: kept.end - self.selection.end,
            after: after.max(last - kept.end),
        };
        self.remove(kept.end..last);
        self.remove(first..kept.start);
        if before > 0 || after > 0 {
            self.queue.push_back(event);
        }
    }

    /// Remove `range` from the view and move what is after it.
    fn remove(&mut self, range: Range<usize>) {
        let moved = |position: usize| {
            if position >= range.end {
                position - range.len()
            } else {
                position.min(range.start)
            }
        };
        self.selection = moved(self.selection.start)..moved(self.selection.end);
        self.composing = self
            .composing
            .take()
            .map(|composing| moved(composing.start)..moved(composing.end))
            .filter(|composing| !composing.is_empty());
        self.view.drain(range);
    }
}

fn is_high(unit: u16) -> bool {
    (0xd800..0xdc00).contains(&unit)
}

fn is_low(unit: u16) -> bool {
    (0xdc00..0xe000).contains(&unit)
}

/// How many units the first `count` code points of `units` take, read in either
/// direction; one for each that is not there.
fn units_of<'a>(units: impl Iterator<Item = &'a u16>, count: usize) -> usize {
    let mut units = units.peekable();
    let mut taken = 0usize;
    for done in 0..count {
        let Some(&first) = units.next() else {
            return taken.saturating_add(count - done);
        };
        taken += 1;
        let pair =
            |&&other: &&u16| (is_high(first) && is_low(other)) || (is_low(first) && is_high(other));
        if units.next_if(pair).is_some() {
            taken += 1;
        }
    }
    taken
}

/// An edit in the field's terms. No range is the field's selection. Every edit
/// but the last leaves the cursor after its text.
#[cfg_attr(test, derive(Debug))]
#[derive(Clone, PartialEq, Eq)]
pub enum FieldEdit {
    /// Replace the range with the text, which is then plain text.
    Replace(Option<Range<usize>>, String),
    /// Replace the range with the text, which is then the composing text.
    Compose(Option<Range<usize>>, String),
    /// The composing text becomes plain text where it stands.
    Unmark,
    Select(Range<usize>),
}

/// What `event` does to a field whose composing text is `marked` and whose
/// selection is `selection`, one after the other.
pub fn field_edits(
    event: ImeEvent,
    marked: Option<Range<usize>>,
    selection: Option<Range<usize>>,
) -> Vec<FieldEdit> {
    let nothing = String::new;
    let Some(selection) = selection else {
        // Nothing to be relative to: a field that takes no text.
        return match event {
            ImeEvent::FinishComposing => vec![FieldEdit::Unmark],
            _ => Vec::new(),
        };
    };
    match event {
        ImeEvent::Insert {
            place,
            text,
            composing,
        } => {
            let range = match place {
                Place::Selection => None,
                Place::Composing(near) => Some(marked.unwrap_or_else(|| near.on(&selection))),
                Place::Near(near) => Some(near.on(&selection)),
            };
            vec![if composing {
                FieldEdit::Compose(range, text)
            } else {
                FieldEdit::Replace(range, text)
            }]
        }
        ImeEvent::FinishComposing => vec![FieldEdit::Unmark],
        ImeEvent::DeleteAround {
            before,
            left,
            right,
            after,
        } => {
            let mut edits = Vec::new();
            // The far side first: it moves nothing on the near one.
            let start = selection.end.saturating_add(right);
            if after > 0 {
                let end = start.saturating_add(after);
                edits.push(FieldEdit::Replace(Some(start..end), nothing()));
            }
            let end = selection.start.saturating_sub(left);
            let start = end.saturating_sub(before);
            if start < end {
                edits.push(FieldEdit::Replace(Some(start..end), nothing()));
            }
            // The deletions left the cursor where they were.
            if !selection.is_empty() || left > 0 || right > 0 {
                let removed = end - start;
                edits.push(FieldEdit::Select(
                    selection.start - removed..selection.end - removed,
                ));
            }
            edits
        }
        ImeEvent::Select(near) => vec![FieldEdit::Select(near.on(&selection))],
        ImeEvent::DeleteKey { forward, units } => {
            let range = if !selection.is_empty() {
                selection
            } else if forward {
                selection.end..selection.end.saturating_add(units)
            } else {
                selection.start.saturating_sub(units)..selection.start
            };
            if range.is_empty() {
                return Vec::new();
            }
            vec![FieldEdit::Replace(Some(range), nothing())]
        }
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
    /// selection, and leaves the cursor after the new text.
    #[derive(Default)]
    struct Field {
        text: Vec<u16>,
        selection: Range<usize>,
        marked: Option<Range<usize>>,
    }

    impl Field {
        fn holding(text: &str, selection: Range<usize>) -> Self {
            Field {
                text: text.encode_utf16().collect(),
                selection,
                marked: None,
            }
        }

        fn text(&self) -> String {
            String::from_utf16(&self.text).expect("a character was split")
        }

        fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
            let range = range.unwrap_or(self.selection.clone());
            let end = range.end.min(self.text.len());
            let start = range.start.min(end);
            self.text.splice(start..end, text.encode_utf16());
            let end = start + text.encode_utf16().count();
            self.selection = end..end;
            self.marked = None;
            start..end
        }

        fn receive(&mut self, event: ImeEvent) {
            for edit in field_edits(event, self.marked.clone(), Some(self.selection.clone())) {
                match edit {
                    FieldEdit::Replace(range, text) => {
                        self.replace(range, &text);
                    }
                    FieldEdit::Compose(range, text) => {
                        self.marked = Some(self.replace(range, &text));
                    }
                    FieldEdit::Unmark => self.marked = None,
                    FieldEdit::Select(range) => {
                        assert!(range.end <= self.text.len(), "{range:?}");
                        self.selection = range;
                    }
                }
            }
        }
    }

    /// An input method, its connection and the field behind it.
    struct Session {
        input: TextInput,
        connection: i64,
        field: Field,
    }

    impl Session {
        fn on(keyboard: KeyboardType, field: Field) -> Self {
            let mut input = TextInput::new();
            input.focus(Some(keyboard));
            let connection = input.open().expect("a field has focus");
            Session {
                input,
                connection,
                field,
            }
        }

        fn new() -> Self {
            Session::on(KeyboardType::Default, Field::default())
        }

        fn ask(&mut self, request: Request) {
            assert_ne!(
                self.input.request(self.connection, request),
                Outcome::Refused
            );
            for event in self.input.take() {
                self.field.receive(event);
            }
        }

        fn commit(&mut self, text: &str) {
            self.ask(Request::Commit {
                text: text.to_owned(),
                cursor: 1,
            });
        }

        fn compose(&mut self, text: &str) {
            self.ask(Request::Compose {
                text: text.to_owned(),
                cursor: 1,
            });
        }

        fn query(&self, query: Query) -> String {
            self.input
                .query(self.connection, query)
                .expect("the connection is open")
        }

        /// The view is what the field holds, and so is its selection.
        fn agrees(&self) {
            assert_eq!(self.query(Query::All), self.field.text());
            assert_eq!(self.input.selection, self.field.selection);
        }
    }

    const QUERIES: [Query; 4] = [
        Query::BeforeCursor(100),
        Query::AfterCursor(100),
        Query::Selected,
        Query::All,
    ];

    // --- what the input method gets back ----------------------------------

    #[test]
    fn a_password_field_answers_every_query_with_stand_ins() {
        let mut session = Session::on(KeyboardType::Password, Field::default());
        session.commit("hun");
        session.compose("ter\u{1f511}2");
        session.ask(Request::Select { start: 2, end: 4 });
        assert_eq!(session.field.text(), "hunter\u{1f511}2");
        for query in QUERIES {
            let answer = session.query(query);
            assert!(!answer.is_empty(), "{query:?}");
            assert!(
                answer.chars().all(|c| c == '\u{2022}' || c == '\u{1f784}'),
                "{query:?}"
            );
        }
        // As long as the text is, so positions agree.
        assert_eq!(session.query(Query::All).encode_utf16().count(), 9);
        let kept = String::from_utf16(&session.input.view).unwrap();
        assert!(
            !kept.contains(|c: char| c.is_ascii()),
            "nothing else is kept"
        );
    }

    #[test]
    fn a_password_field_is_edited_like_any_other() {
        let mut session = Session::on(KeyboardType::Password, Field::default());
        session.commit("a\u{1f511}b");
        session.ask(Request::DeleteKey { forward: false });
        session.ask(Request::DeleteKey { forward: false });
        assert_eq!(session.field.text(), "a");
        session.commit("bcd");
        session.ask(Request::Replace {
            start: 1,
            end: 3,
            text: "x".to_owned(),
            cursor: 1,
        });
        assert_eq!(session.field.text(), "axd");
        assert_eq!(session.input.selection, session.field.selection);
    }

    #[test]
    fn any_other_field_answers_with_its_text() {
        for keyboard in [
            KeyboardType::Default,
            KeyboardType::EmailAddress,
            KeyboardType::URL,
        ] {
            let mut session = Session::on(keyboard, Field::default());
            session.commit("night");
            session.ask(Request::Select { start: 1, end: 3 });
            let answers = QUERIES.map(|query| session.query(query));
            assert_eq!(answers, ["n", "ht", "ig", "night"]);
        }
    }

    #[test]
    fn a_query_is_as_long_as_asked_and_splits_no_character() {
        let mut session = Session::new();
        session.commit("a\u{1f511}b\u{1f511}c");
        session.ask(Request::Select { start: 3, end: 3 });
        assert_eq!(session.query(Query::BeforeCursor(1)), "");
        assert_eq!(session.query(Query::BeforeCursor(2)), "\u{1f511}");
        assert_eq!(session.query(Query::AfterCursor(2)), "b");
        assert_eq!(session.query(Query::AfterCursor(3)), "b\u{1f511}");
        assert_eq!(session.query(Query::BeforeCursor(-1)), "");
        assert_eq!(session.query(Query::AfterCursor(i32::MAX)), "b\u{1f511}c");
    }

    // --- which field an edit reaches --------------------------------------

    #[test]
    fn an_edit_made_before_a_change_of_field_is_dropped() {
        for change in [
            (|input| input.focus(Some(KeyboardType::EmailAddress))) as fn(&mut TextInput),
            // The same kind of field is another field all the same.
            |input| input.focus(Some(KeyboardType::Password)),
            |input| input.focus(None),
            |input| input.suspend(),
        ] {
            let mut input = TextInput::new();
            input.focus(Some(KeyboardType::Password));
            let old = input.open().unwrap();
            let typed = |text: &str| Request::Commit {
                text: text.to_owned(),
                cursor: 1,
            };
            assert_eq!(input.request(old, typed("hunter2")), Outcome::Queued);
            change(&mut input);
            assert_eq!(input.take(), [], "queued before the change");
            // The old connection goes on until the input method has a new one.
            assert_eq!(input.request(old, typed("3")), Outcome::Refused);
            let new = input.open();
            assert_eq!(input.request(old, typed("4")), Outcome::Refused);
            for query in QUERIES {
                assert_eq!(input.query(old, query), None);
                if let Some(new) = new {
                    assert_eq!(input.query(new, query).as_deref(), Some(""));
                }
            }
            assert_eq!(input.selection(old), None);
            assert_eq!(input.take(), []);
        }
    }

    #[test]
    fn a_new_connection_to_the_same_field_loses_nothing() {
        let mut session = Session::new();
        let request = Request::Compose {
            text: "nig".to_owned(),
            cursor: 1,
        };
        let _ = session.input.request(session.connection, request);
        session.connection = session.input.open().unwrap();
        session.commit("ht");
        assert_eq!(session.field.text(), "night");
        assert_eq!(session.field.marked, None);
    }

    #[test]
    fn a_connection_says_what_the_focused_field_is() {
        let mut input = TextInput::new();
        assert_eq!(input.open(), None, "no field yet");
        assert_eq!(input.editor_options(), None);
        input.focus(Some(KeyboardType::EmailAddress));
        assert!(input.open().is_some());
        input.focus(Some(KeyboardType::Password));
        let opened = input.open().unwrap();
        let password = Some(editor_options(KeyboardType::Password));
        assert_eq!(input.editor_options(), password);
        input.suspend();
        let back = input.open().expect("the field still has focus");
        assert_eq!(input.editor_options(), password);
        assert_ne!(back, opened);
        input.focus(None);
        assert_eq!(input.open(), None);
        assert_eq!(input.editor_options(), None);
    }

    #[test]
    fn every_edit_asks_for_a_frame() {
        let text = || "x".to_owned();
        for request in [
            Request::Commit {
                text: text(),
                cursor: 1,
            },
            Request::Compose {
                text: text(),
                cursor: 1,
            },
            Request::FinishComposing,
            Request::Delete {
                before: 1,
                after: 0,
            },
            Request::DeleteCodePoints {
                before: 0,
                after: 1,
            },
            Request::Replace {
                start: 0,
                end: 0,
                text: text(),
                cursor: 1,
            },
            Request::DeleteKey { forward: false },
        ] {
            let mut session = Session::new();
            let asked = format!("{request:?}");
            let outcome = session.input.request(session.connection, request);
            assert_eq!(outcome, Outcome::Queued, "{asked}");
        }
    }

    // --- the edits --------------------------------------------------------

    #[test]
    fn a_word_typed_letter_by_letter_is_there_once() {
        let mut session = Session::new();
        for text in ["r", "ra", "ral", "rall", "rally"] {
            session.compose(text);
            assert_eq!(session.field.text(), text);
        }
        session.ask(Request::FinishComposing);
        session.commit(" ");
        for text in ["f", "fo", "for"] {
            session.compose(text);
        }
        assert_eq!(session.field.text(), "rally for");
        session.agrees();
    }

    #[test]
    fn a_picked_suggestion_takes_the_place_of_what_was_composed() {
        let mut session = Session::new();
        session.commit("the ");
        session.compose("ral");
        session.commit("rally ");
        assert_eq!(session.field.text(), "the rally ");
        assert_eq!(session.field.marked, None);
        session.agrees();
    }

    #[test]
    fn a_suggestion_replaces_a_word_that_was_committed() {
        // The field held text of its own, which the input method never saw.
        let mut session = Session::on(KeyboardType::Default, Field::holding("a ", 2..2));
        for text in ["n", "i", "g", "h", "t"] {
            session.commit(text);
        }
        session.ask(Request::Replace {
            start: 0,
            end: 5,
            text: "might ".to_owned(),
            cursor: 1,
        });
        assert_eq!(session.field.text(), "a might ");
        assert_eq!(session.query(Query::All), "might ");
        session.commit("x");
        assert_eq!(session.field.text(), "a might x");
    }

    #[test]
    fn composing_in_the_middle_leaves_both_sides() {
        let mut session = Session::on(KeyboardType::Default, Field::holding("ab", 1..1));
        session.compose("x");
        session.compose("xy");
        assert_eq!(session.field.text(), "axyb");
        assert_eq!(session.field.selection, 3..3);
    }

    #[test]
    fn a_word_taken_back_into_composition_is_replaced() {
        let mut session = Session::new();
        session.commit("the raly");
        session.ask(Request::ComposeRegion { start: 4, end: 8 });
        session.compose("rally");
        assert_eq!(session.field.text(), "the rally");
        assert_eq!(session.field.marked, Some(4..9));
        session.agrees();
    }

    #[test]
    fn without_composing_text_the_fields_selection_is_replaced() {
        let mut session = Session::on(KeyboardType::Default, Field::holding("rally", 0..5));
        session.compose("f");
        assert_eq!(session.field.text(), "f");
    }

    #[test]
    fn composing_nothing_erases_only_what_was_composed() {
        let mut session = Session::new();
        session.commit("a ");
        session.compose("b");
        session.compose("");
        assert_eq!(session.field.text(), "a ");
        assert_eq!(session.field.marked, None);
        session.field.selection = 0..1;
        session.compose("");
        assert_eq!(session.field.text(), "a ", "nothing was composed: no edit");
    }

    #[test]
    fn deleting_around_a_selection_leaves_the_selection() {
        // Selected in the field itself: the input method was not told.
        let mut session = Session::on(KeyboardType::Default, Field::holding("abcd", 1..3));
        session.ask(Request::Delete {
            before: 1,
            after: 1,
        });
        assert_eq!(session.field.text(), "bc");
        assert_eq!(session.field.selection, 0..2);
        // Selected by the input method.
        let mut session = Session::new();
        session.commit("abcd");
        session.ask(Request::Select { start: 1, end: 3 });
        session.ask(Request::Delete {
            before: 1,
            after: 1,
        });
        assert_eq!(session.field.text(), "bc");
        session.agrees();
    }

    #[test]
    fn deleting_around_the_cursor_leaves_the_composing_text() {
        let mut session = Session::new();
        session.commit("ab");
        session.compose("xy");
        session.ask(Request::Delete {
            before: 1,
            after: 0,
        });
        assert_eq!(session.field.text(), "axy");
        session.compose("xyz");
        assert_eq!(session.field.text(), "axyz");
        session.agrees();
    }

    #[test]
    fn a_deletion_reaches_text_from_before_the_connection() {
        for request in [
            Request::Delete {
                before: 2,
                after: 0,
            },
            Request::DeleteCodePoints {
                before: 2,
                after: 0,
            },
        ] {
            let mut session = Session::on(KeyboardType::Default, Field::holding("rally", 5..5));
            session.ask(request);
            assert_eq!(session.field.text(), "ral");
        }
        let mut session = Session::on(KeyboardType::Default, Field::holding("rally", 5..5));
        session.ask(Request::DeleteKey { forward: false });
        assert_eq!(session.field.text(), "rall");
        session.ask(Request::DeleteKey { forward: true });
        assert_eq!(session.field.text(), "rall");
    }

    #[test]
    fn the_cursor_goes_where_the_input_method_puts_it() {
        let mut session = Session::new();
        let commit = |text: &str, cursor| Request::Commit {
            text: text.to_owned(),
            cursor,
        };
        session.ask(commit("()", 1));
        session.ask(Request::Select { start: 1, end: 1 });
        session.ask(commit("ab", 2));
        assert_eq!(
            (session.field.text(), session.input.selection.start),
            ("(ab)".into(), 4)
        );
        session.ask(commit("cd", 0));
        assert_eq!(
            (session.field.text(), session.input.selection.start),
            ("(ab)cd".into(), 4)
        );
        session.agrees();
        // Beyond either end of the text is that end.
        session.ask(commit("e", i32::MIN));
        assert_eq!(session.input.selection, 0..0);
        session.ask(commit("f", i32::MAX));
        assert_eq!(session.field.text(), "f(ab)ecd");
        assert_eq!(session.input.selection, 8..8);
        session.agrees();
    }

    #[test]
    fn positions_that_make_no_sense_change_nothing_and_do_not_overflow() {
        let mut session = Session::new();
        session.commit("night");
        for request in [
            Request::Select { start: -1, end: 2 },
            Request::Select {
                start: 0,
                end: i32::MAX,
            },
            Request::Replace {
                start: i32::MIN,
                end: i32::MAX,
                text: "x".to_owned(),
                cursor: 1,
            },
            Request::Delete {
                before: i32::MIN,
                after: -1,
            },
            Request::DeleteCodePoints {
                before: -1,
                after: i32::MIN,
            },
        ] {
            session.ask(request);
            assert_eq!(session.field.text(), "night");
            session.agrees();
        }
        session.ask(Request::DeleteCodePoints {
            before: i32::MAX,
            after: i32::MAX,
        });
        assert_eq!(session.field.text(), "");
        session.agrees();
    }

    #[test]
    fn keys_an_input_method_sends_are_edits() {
        let commit = |text: &str| {
            Some(Request::Commit {
                text: text.to_owned(),
                cursor: 1,
            })
        };
        assert_eq!(
            key_request(67, 0, false),
            Some(Request::DeleteKey { forward: false })
        );
        assert_eq!(
            key_request(112, 0, false),
            Some(Request::DeleteKey { forward: true })
        );
        assert_eq!(key_request(29, 'a' as i32, false), commit("a"));
        assert_eq!(key_request(66, '\n' as i32, false), None, "Enter");
        assert_eq!(key_request(21, 0, false), None, "an arrow");
        assert_eq!(key_request(29, 'a' as i32, true), None, "a shortcut");
        assert_eq!(key_request(1, i32::MIN | 0x301, false), None, "an accent");
    }

    /// Whatever an input method asks, in whatever order, its view of the text
    /// and the field stay the same, and no character is split.
    #[test]
    fn the_view_and_the_field_never_part() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = |below: i32| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            i32::try_from(state % u64::try_from(below).unwrap()).unwrap()
        };
        const TEXTS: [&str; 6] = ["", "a", "bc", "\u{1f511}", "d\u{eb}\u{1f511}f", "\u{4f60}"];
        for _ in 0..400 {
            let mut session = Session::new();
            for _ in 0..40 {
                let text = TEXTS[usize::try_from(next(6)).unwrap()].to_owned();
                let (start, end, cursor) = (next(14) - 1, next(14) - 1, next(8) - 3);
                let request = match next(9) {
                    0 => Request::Commit { text, cursor },
                    1 | 2 => Request::Compose { text, cursor },
                    3 => Request::ComposeRegion { start, end },
                    4 => Request::FinishComposing,
                    5 => Request::Delete {
                        before: start / 4,
                        after: end / 4,
                    },
                    6 => Request::DeleteCodePoints {
                        before: start / 4,
                        after: end / 4,
                    },
                    7 => Request::Replace {
                        start,
                        end,
                        text,
                        cursor,
                    },
                    _ if next(2) == 0 => Request::DeleteKey {
                        forward: next(2) == 0,
                    },
                    _ => Request::Select { start, end },
                };
                session.ask(request);
                session.agrees();
            }
        }
    }
}
