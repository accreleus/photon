// `KeyboardType` is derived from gpui-mobile, Apache-2.0; modified, see PHOTON.md.

//! What Android is told about a text field, and what an input method's edits do
//! to one, as plain data: no Android, no GPUI. The Android-only glue
//! (`android::jni`, `android::window`, `accessibility`, `GpuiActivity.java`)
//! performs what is decided here, so the decisions are tested on any host.
//!
//! An edit goes: `InputConnection` (Java, UI thread) → [`Request`] →
//! [`TextInput`], which keeps the input method's view of the text and queues an
//! [`ImeEvent`] → [`frame`], on GPUI's thread, which draws and only then hands it
//! on → [`field_edits`] → the field. All positions are UTF-16.

use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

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
    /// A key that is no edit: Enter, an arrow, a shortcut.
    Key(Key),
}

/// A key pressed or let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// The keyboard it is on (`KeyEvent.getDeviceId()`).
    pub device: i32,
    pub code: i32,
    pub down: bool,
    /// Pressed again only because it is held.
    pub repeat: bool,
    /// `KeyEvent.getMetaState()`.
    pub meta: i32,
    /// The character it types, as whoever sent it says; 0 for none, or for the
    /// accent of a dead key ([`typed_character`]).
    pub unicode: u32,
    /// The accent a dead key puts on the next character ([`dead_accent`]); 0 on
    /// any other key.
    pub accent: u32,
    /// The character or the accent it types with nothing held
    /// ([`plain_character`]), which is what the key is on this keyboard's
    /// layout; 0 where that is not known.
    pub plain: u32,
}

/// `KeyCharacterMap.VIRTUAL_KEYBOARD`: a key of no keyboard there is.
const VIRTUAL_KEYBOARD: i32 = -1;

// `android.view.KeyEvent`.
const KEYCODE_UNKNOWN: i32 = 0;
const KEYCODE_BACK: i32 = 4;
const KEYCODE_STAR: i32 = 17;
const KEYCODE_POUND: i32 = 18;
const KEYCODE_DPAD_UP: i32 = 19;
const KEYCODE_DPAD_DOWN: i32 = 20;
const KEYCODE_DPAD_LEFT: i32 = 21;
const KEYCODE_DPAD_RIGHT: i32 = 22;
const KEYCODE_A: i32 = 29;
const KEYCODE_PERIOD: i32 = 56;
const KEYCODE_TAB: i32 = 61;
const KEYCODE_ENTER: i32 = 66;
const KEYCODE_DEL: i32 = 67;
const KEYCODE_GRAVE: i32 = 68;
const KEYCODE_AT: i32 = 77;
const KEYCODE_PAGE_UP: i32 = 92;
const KEYCODE_PAGE_DOWN: i32 = 93;
const KEYCODE_ESCAPE: i32 = 111;
const KEYCODE_FORWARD_DEL: i32 = 112;
const KEYCODE_MOVE_HOME: i32 = 122;
const KEYCODE_MOVE_END: i32 = 123;
const KEYCODE_INSERT: i32 = 124;
const META_ALT_ON: i32 = 0x02;
const META_ALT_LEFT_ON: i32 = 0x10;
const META_ALT_RIGHT_ON: i32 = 0x20;
const META_CTRL_ON: i32 = 0x1000;
const META_META_ON: i32 = 0x1_0000;
const META_NUM_LOCK_ON: i32 = 0x20_0000;

impl Key {
    /// The character it types into a text field. None for Enter, Tab and the
    /// other keys whose character is a control character, and none with Ctrl,
    /// Alt or Meta held, unless Alt is AltGr. GPUI gives a field such a key
    /// before the key bindings, and any other key to the bindings first.
    pub fn character(self) -> Option<char> {
        let alt = self.meta & META_ALT_ON != 0 && !self.has_alt_gr();
        if alt || self.meta & (META_CTRL_ON | META_META_ON) != 0 {
            return None;
        }
        self.printable()
    }

    fn printable(self) -> Option<char> {
        char::from_u32(self.unicode).filter(|character| !character.is_control())
    }

    /// Whether the Alt that is held is the right one and chose the character,
    /// as on a German layout with E for the euro sign. That Alt is spent: the
    /// keystroke is the character's, without it, as on Linux.
    pub fn has_alt_gr(self) -> bool {
        self.holds_alt_gr() && self.printable().is_some()
    }

    fn holds_alt_gr(self) -> bool {
        const OTHERS: i32 = META_ALT_LEFT_ON | META_CTRL_ON | META_META_ON;
        self.meta & (META_ALT_RIGHT_ON | OTHERS) == META_ALT_RIGHT_ON
    }

    /// Whether it is a dead key: its accent waits for the next character. With
    /// Ctrl, Alt or Meta held it is a shortcut instead.
    fn is_dead(self) -> bool {
        let held = self.meta & (META_ALT_ON | META_CTRL_ON | META_META_ON) != 0;
        self.accent != 0 && (!held || self.holds_alt_gr())
    }

    /// Shift and the like, and the locks: they change what other keys do.
    fn is_modifier(self) -> bool {
        matches!(self.code, 57..=60 | 113..=119 | 143)
    }

    /// What the key bindings call it, where the layout says: a letter or a sign
    /// goes by what it types on this keyboard, so that Ctrl-A is on the key that
    /// types an A. Where that is no ASCII character, as on a Cyrillic layout, it
    /// goes by its key code, and so do the digits, which a French layout has
    /// behind Shift.
    pub fn layout_name(self) -> Option<String> {
        let by_layout = matches!(
            self.code,
            KEYCODE_STAR
                | KEYCODE_POUND
                | KEYCODE_A..=KEYCODE_PERIOD
                | KEYCODE_GRAVE..=KEYCODE_AT
        );
        char::from_u32(self.plain)
            .filter(|character| by_layout && character.is_ascii_graphic())
            .map(|character| character.to_ascii_lowercase().to_string())
    }

    /// A key of the numeric keypad does without Num Lock what is written below
    /// its digit. The one in the middle does nothing.
    pub fn on_the_keypad(self) -> Key {
        let typed = self.unicode | self.accent | self.plain;
        if typed != 0 || self.meta & META_NUM_LOCK_ON != 0 {
            return self;
        }
        let code = match self.code {
            144 => KEYCODE_INSERT,
            145 => KEYCODE_MOVE_END,
            146 => KEYCODE_DPAD_DOWN,
            147 => KEYCODE_PAGE_DOWN,
            148 => KEYCODE_DPAD_LEFT,
            149 => KEYCODE_UNKNOWN,
            150 => KEYCODE_DPAD_RIGHT,
            151 => KEYCODE_MOVE_HOME,
            152 => KEYCODE_DPAD_UP,
            153 => KEYCODE_PAGE_UP,
            158 => KEYCODE_FORWARD_DEL,
            code => code,
        };
        Key { code, ..self }
    }

    /// Whether the window gets this press. A held key types on in a text field,
    /// the next one too if the focus moves there, and only if its press typed
    /// ([`TextInput::lets_through`]). It deletes and moves on anywhere. Any other
    /// acts once, however long it is held: Enter, Space on a button, Escape, a shortcut. Nothing behind this
    /// tells a repeat from a press, so one that acts must not get there.
    fn passes(self, in_text_field: bool) -> bool {
        if !self.down || !self.repeat {
            return true;
        }
        if self.character().is_some() {
            return in_text_field;
        }
        // Alt or Meta with an arrow is a shortcut: Back, for one.
        self.meta & (META_ALT_ON | META_META_ON) == 0
            && matches!(
                self.code,
                KEYCODE_DEL | KEYCODE_FORWARD_DEL | KEYCODE_TAB | KEYCODE_DPAD_UP
                    ..=KEYCODE_DPAD_RIGHT
                        | KEYCODE_PAGE_UP
                        | KEYCODE_PAGE_DOWN
                        | KEYCODE_MOVE_HOME
                        | KEYCODE_MOVE_END
            )
    }

    /// `Keystroke::key_char` for a key named `name`. A key of which nothing is
    /// known but its code types its name, if that is a character.
    pub fn key_char(self, name: &str) -> Option<String> {
        const HELD: i32 = META_ALT_ON | META_CTRL_ON | META_META_ON;
        if self.unicode | self.accent | self.plain != 0 || self.meta & HELD != 0 {
            return self.character().map(String::from);
        }
        let shift = self.meta & 0x01 != 0;
        match name {
            "space" => Some(" ".to_owned()),
            _ if name.chars().count() != 1 => None,
            _ if shift => Some(name.to_uppercase()),
            _ => Some(name.to_owned()),
        }
    }
}

/// The character Android says a key types, as [`Key::unicode`] has it: 0 for the
/// accent of a dead key, which is negative, and for a private-use one. Android's
/// generic key map gives those for what is no character: U+EF01, which asks for
/// a table of symbols, for the SYM key and for the right Alt with Space.
pub fn typed_character(unicode: i32) -> u32 {
    match u32::try_from(unicode) {
        Ok(0xe000..=0xf8ff | 0xf_0000..) | Err(_) => 0,
        Ok(character) => character,
    }
}

/// The accent of a dead key, as [`Key::accent`] has it, from what Android says
/// the key types: `KeyCharacterMap.COMBINING_ACCENT` and the accent. 0 for any
/// other key.
pub fn dead_accent(unicode: i32) -> u32 {
    if unicode < 0 {
        typed_character(unicode & i32::MAX)
    } else {
        0
    }
}

/// What Android says a key types with nothing held, as [`Key::plain`] has it.
pub fn plain_character(unicode: i32) -> u32 {
    typed_character(unicode) | dead_accent(unicode)
}

/// The accent of a dead key typed by itself, with Space or the same key again.
/// Android has letters that look like three of them in the place of the ASCII
/// signs; a password's `^` is the sign, and so it is on macOS and Linux. An
/// acute or a diaeresis stays what it is, as in Android's own fields.
fn accent_alone(accent: u32) -> Option<char> {
    match char::from_u32(accent)? {
        '\u{2cb}' => Some('`'),
        '\u{2c6}' => Some('^'),
        '\u{2dc}' => Some('~'),
        accent => Some(accent),
    }
}

/// The character that a waiting accent and a key's own make. Android is asked
/// for it outside the lock, so it says for which accent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Joined {
    pub accent: u32,
    /// 0 when they make none.
    pub character: u32,
}

/// What a press comes to once the accent of a dead key before it is counted in.
struct Pressed {
    /// Typed before the key.
    first: Option<char>,
    key: Option<Key>,
}

/// What a key event sent through an `InputConnection` is to a text field.
/// Nothing for the release of a key whose press was an edit, nor for a repeat
/// that is not to act again.
pub fn key_request(key: Key) -> Option<Request> {
    if !key.passes(true) {
        return None;
    }
    let held = key.meta & (META_ALT_ON | META_CTRL_ON | META_META_ON) != 0;
    let edit = match key.code {
        KEYCODE_DEL if !held => Some(Request::DeleteKey { forward: false }),
        KEYCODE_FORWARD_DEL if !held => Some(Request::DeleteKey { forward: true }),
        _ => key.character().map(|character| Request::Commit {
            text: character.to_string(),
            cursor: 1,
        }),
    };
    match edit {
        Some(edit) => key.down.then_some(edit),
        None => Some(Request::Key(key)),
    }
}

/// What an input method may ask to be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    BeforeCursor(i32),
    AfterCursor(i32),
    Selected,
}

/// The text around the selection, and the selection in it, from one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Surrounding {
    pub text: String,
    /// The selection, from the start of `text`.
    pub start: i32,
    pub end: i32,
    /// Where `text` starts in the view.
    pub offset: i32,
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
    /// Over the composing text, wherever the cursor is now; without one, over the
    /// selection. This is what was composed, which may be less than the field marks: a
    /// field marks whole characters, as a person sees them.
    Composition,
    Near(Near),
}

/// How far a deletion goes: so many units, and then so many code points that the
/// view does not have. How many units those are, the field's text says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    units: usize,
    code_points: usize,
    asked: Asked,
}

/// What the input method asked to have deleted, whatever its view held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Units(usize),
    CodePoints(usize),
}

impl Reach {
    fn units(units: usize) -> Self {
        Reach {
            units,
            code_points: 0,
            asked: Asked::Units(units),
        }
    }

    /// So many code points, none of which the view has.
    fn code_points(code_points: usize) -> Self {
        Reach {
            units: 0,
            code_points,
            asked: Asked::CodePoints(code_points),
        }
    }

    /// The same deletion without the view, which no longer holds.
    fn unseen(self) -> Self {
        match self.asked {
            Asked::Units(units) => Reach::units(units),
            Asked::CodePoints(code_points) => Reach::code_points(code_points),
        }
    }

    fn is_none(self) -> bool {
        self.units == 0 && self.code_points == 0
    }

    /// Where a deletion backwards from `end` starts.
    fn before(self, end: usize, text: Text) -> usize {
        let end = end.saturating_sub(self.units);
        if self.code_points == 0 {
            return end;
        }
        // A code point is two units at most.
        let from = end.saturating_sub(self.code_points.saturating_mul(2));
        let units = text(from..end).map_or(self.code_points, |text| {
            let last = text.chars().rev().take(self.code_points);
            last.map(char::len_utf16).sum()
        });
        end.saturating_sub(units)
    }

    /// Where a deletion forwards from `start` ends.
    fn after(self, start: usize, text: Text) -> usize {
        let start = start.saturating_add(self.units);
        if self.code_points == 0 {
            return start;
        }
        let to = start.saturating_add(self.code_points.saturating_mul(2));
        let units = text(start..to).map_or(self.code_points, |text| {
            let first = text.chars().take(self.code_points);
            first.map(char::len_utf16).sum()
        });
        start.saturating_add(units)
    }
}

/// What a deletion on both sides leaves alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// The selection, and so many units before it and after it.
    Beside { left: usize, right: usize },
    /// The selection and the field's composing text, from an input method whose
    /// positions no longer hold.
    Marked,
}

/// Reads a range of the field's text.
pub type Text<'a> = &'a mut dyn FnMut(Range<usize>) -> Option<String>;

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
    /// Text that is there becomes the composing text.
    Region(Near),
    /// The same, by its place in the field.
    RegionAt {
        start: usize,
        end: usize,
    },
    /// The same, and where that is, is not known.
    RegionSomewhere,
    /// Delete `before` and `after` around what stays.
    DeleteAround {
        before: Reach,
        kept: Kept,
        after: Reach,
    },
    Select(Near),
    /// The selection, or without one what is beside the cursor.
    DeleteKey {
        forward: bool,
        reach: Reach,
    },
    Key(Key),
}

/// The composing text, in the field as it is now. Every edit says what it is after
/// that ([`field_edits`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Word {
    /// There is none.
    #[default]
    None,
    /// It is there.
    At(Range<usize>),
    /// There is one by the input method's account, and its place is not known. What
    /// is composed or committed for it goes nowhere.
    Somewhere,
}

/// What of a field shows that something other than the input method changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldState {
    /// A hash of the text.
    pub text: u64,
    pub selection: Option<Range<usize>>,
}

impl FieldState {
    /// The selection first: asking for it is what makes a field that has just
    /// got focus take up its text.
    pub fn read<H>(
        field: &mut H,
        selection: impl FnOnce(&mut H) -> Option<Range<usize>>,
        text: impl FnOnce(&mut H) -> u64,
    ) -> Self {
        let selection = selection(field);
        FieldState {
            text: text(field),
            selection,
        }
    }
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

/// A new input connection: its number, and what `EditorInfo` says of its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened {
    pub connection: i64,
    pub options: EditorOptions,
}

/// The one input connection a window has: the input method's view of the
/// focused field, and the edits that have not reached the field yet.
///
/// The view starts as the field's text, with the selection where the field has it,
/// and follows the input method's own edits. The text is what GPUI's thread read
/// last: `open` is called on another, which cannot ask the field. Where it is not
/// known, for a field that has not been drawn yet, the view starts empty, and the
/// input method opens another connection once it is ([`TextInput::follow`]).
///
/// A password's text is never asked for: neither of a field that was given focus as
/// one ([`TextInput::wants_text`]) nor of one that says so itself, whatever it was
/// given focus as ([`TextInput::is_secret`]). Its view starts empty and is made of
/// stand-ins only.
///
/// Connections are numbered, and an edit is queued with the number of its
/// connection. `F` is GPUI's identity of a field: an edit is delivered to the
/// field its connection was opened for, or not at all.
///
/// The view is only good for as long as nothing else changes the field. When
/// something moves its selection, the open connection goes on *blind*, without a
/// view and with no edit by position, until the input method has opened another.
/// When something changes its text, the input method's view is out of date: the
/// connection ends there, and what is queued with it. A key the window was given
/// is no such thing ([`hand_on`]). An input method that has typed nothing into its
/// connection keeps it then: its view takes up the field's text, and it is told where
/// the cursor is, as by Android's own fields ([`TextInput::take_moved`]).
pub struct TextInput<F> {
    keyboard: Option<KeyboardType>,
    opened: i64,
    live: bool,
    blind: bool,
    view: Vec<u16>,
    selection: Range<usize>,
    composing: Option<Range<usize>>,
    /// As of the last edit delivered.
    word: Word,
    queue: VecDeque<(i64, ImeEvent)>,
    /// The field being edited and how it was left, once it has been drawn.
    field: Option<F>,
    state: Option<FieldState>,
    /// The field's text when it was as `state` says. None where it is not known, and
    /// for a password.
    text: Option<Vec<u16>>,
    /// The view is all of the field's text, and not only what was typed into it.
    whole: bool,
    /// The input method has changed the text through the open connection.
    typed: bool,
    /// How the field was when the input method was last told where the cursor is.
    told: Option<FieldState>,
    /// The cursor has moved since, and the view with it.
    moved: bool,
    changing: Option<Changing>,
    /// A key changed the field, and the input method was composing nothing. It is
    /// given another connection with the next frame, or after the word that it has
    /// begun by then.
    stale: bool,
    /// The last frame had no field in it.
    absent: bool,
    /// The accent of a dead key, which waits for the next character of the
    /// same keyboard; or 0.
    accent: u32,
    accent_of: i32,
    /// The key that typed last, by keyboard and code, as long as it is held.
    typing: Option<(i32, i32)>,
    restart: bool,
}

/// A field was given focus and has not been drawn, so which it is is not known.
#[derive(Clone, Copy)]
struct Changing {
    /// Connections up to this one were to the field drawn last.
    drawn: i64,
    /// Those after that and up to this one were to a field never drawn.
    passed: i64,
}

impl<F: Copy + PartialEq> Default for TextInput<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F> TextInput<F> {
    pub const fn new() -> Self {
        TextInput {
            keyboard: None,
            opened: 0,
            live: false,
            blind: false,
            view: Vec::new(),
            selection: 0..0,
            composing: None,
            word: Word::None,
            queue: VecDeque::new(),
            field: None,
            state: None,
            text: None,
            whole: false,
            typed: false,
            told: None,
            moved: false,
            changing: None,
            stale: false,
            absent: false,
            accent: 0,
            accent_of: VIRTUAL_KEYBOARD,
            typing: None,
            restart: false,
        }
    }
}

impl<F: Copy + PartialEq> TextInput<F> {
    /// Another field has focus, or the same one with its cursor elsewhere; or,
    /// with `None`, no field has. Which it is shows when it is drawn
    /// ([`TextInput::drawn`]); no edit is delivered before that.
    pub fn focus(&mut self, keyboard: Option<KeyboardType>) {
        self.keyboard = keyboard;
        self.text = None;
        self.stale = false;
        self.accent = 0;
        self.go_blind();
        if keyboard.is_none() {
            self.live = false;
            self.queue.clear();
            self.field = None;
            self.state = None;
            self.changing = None;
            self.absent = false;
            self.word = Word::None;
            self.restart = false;
            // Whatever has the keys now, a game say, may keep the release.
            self.typing = None;
            return;
        }
        let drawn = self.changing.map_or(self.opened, |changing| changing.drawn);
        self.queue.retain(|(connection, _)| *connection <= drawn);
        self.changing = Some(Changing {
            drawn,
            passed: self.opened,
        });
    }

    /// The activity is leaving the foreground, and takes no more edits. The
    /// field keeps focus and what was typed in it, and gets a new connection
    /// when the activity is back.
    pub fn suspend(&mut self) {
        self.keys_left();
        self.go_blind();
        self.live = false;
    }

    /// The keys go elsewhere: the notification shade, a system's dialog or another
    /// app beside this one has them. What is held now types nothing once they are
    /// back, and no accent waits for them. The field and its connection stay.
    pub fn keys_left(&mut self) {
        self.accent = 0;
        self.typing = None;
    }

    /// Keyboard `device` was unplugged or switched off: no key of it is held.
    pub fn device_gone(&mut self, device: i32) {
        if self.typing.is_some_and(|(of, _)| of == device) {
            self.typing = None;
        }
        if self.accent_of == device {
            self.accent = 0;
        }
    }

    fn go_blind(&mut self) {
        self.blind = true;
        self.clear_view();
    }

    fn clear_view(&mut self) {
        self.view.clear();
        self.selection = 0..0;
        self.composing = None;
        self.whole = false;
        self.moved = false;
    }

    /// Whether anything waits that changes the text or the selection. A key may, which
    /// shows once the window has it.
    fn edits_wait(&self) -> bool {
        let edit =
            |event: &ImeEvent| !matches!(event, ImeEvent::FinishComposing | ImeEvent::Key(_));
        self.queue.iter().any(|(_, event)| edit(event))
    }

    /// The field's text and selection, as far as they are known.
    fn known(&self) -> Option<(&Vec<u16>, &Range<usize>)> {
        let text = self.text.as_ref()?;
        let selection = self.state.as_ref()?.selection.as_ref()?;
        let within = selection.start <= selection.end && selection.end <= text.len();
        within.then_some((text, selection))
    }

    /// What the view of a new connection starts as. One that is still good has what
    /// waits in it already.
    fn beginning(&self) -> Option<(Vec<u16>, Range<usize>)> {
        if self.whole && !self.blind {
            return Some((self.view.clone(), self.selection.clone()));
        }
        if self.changing.is_some() || self.edits_wait() {
            return None;
        }
        let (text, selection) = self.known()?;
        Some((text.clone(), selection.clone()))
    }

    /// Open a connection to the focused field, in place of the one before.
    /// Nothing without a field.
    pub fn open(&mut self) -> Option<Opened> {
        let options = editor_options(self.keyboard?);
        let beginning = self.beginning();
        self.clear_view();
        if let Some((text, selection)) = beginning {
            self.told = self.state.as_ref().map(|state| FieldState {
                text: state.text,
                selection: Some(selection.clone()),
            });
            self.view = text;
            self.selection = selection;
            self.whole = true;
        }
        self.typed = false;
        // The same field, for all this knows: what was typed stays typed.
        self.finish();
        self.opened += 1;
        self.live = true;
        self.blind = false;
        self.stale = false;
        self.restart = false;
        Some(Opened {
            connection: self.opened,
            options,
        })
    }

    /// The word once all that waits is delivered. Of one that is somewhere in the
    /// field then, only that counts and not where.
    fn word_at_last(&self) -> Word {
        let after = |word, (_, event): &(i64, ImeEvent)| match event {
            ImeEvent::Insert {
                place: Place::Composition,
                composing: true,
                ..
            } if word == Word::Somewhere => word,
            ImeEvent::Insert {
                composing: true, ..
            }
            | ImeEvent::Region(_)
            | ImeEvent::RegionAt { .. } => Word::At(0..0),
            ImeEvent::RegionSomewhere => Word::Somewhere,
            ImeEvent::Insert { .. } | ImeEvent::FinishComposing => Word::None,
            // A deletion may leave none. That shows when it is delivered.
            _ => word,
        };
        self.queue.iter().fold(self.word.clone(), after)
    }

    /// Whether a word is under way, which is finished before another connection opens.
    fn is_writing(&self) -> bool {
        matches!(self.word_at_last(), Word::At(_))
    }

    /// What is being composed stays, and is no longer composed.
    fn finish(&mut self) {
        if self.word_at_last() != Word::None {
            self.push(ImeEvent::FinishComposing);
        }
    }

    fn push(&mut self, event: ImeEvent) {
        self.queue.push_back((self.opened, event));
    }

    /// How much is queued.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// Whether there is anything to take. Asked before the field is read, which
    /// is not without effect: a field takes up its text for it.
    fn is_ready(&self) -> bool {
        !self.queue.is_empty() && self.changing.is_none()
    }

    /// Whether a text field has focus.
    pub fn has_field(&self) -> bool {
        self.keyboard.is_some()
    }

    /// The edits for `field`, which is as `state` says, oldest first and up to
    /// the first key.
    pub fn take(&mut self, field: F, state: FieldState) -> Vec<ImeEvent> {
        if !self.is_ready() {
            return Vec::new();
        }
        if self.field != Some(field) {
            self.queue.clear();
            return Vec::new();
        }
        self.notice(state);
        let mut events = Vec::new();
        while let Some((_, event)) = self.queue.pop_front() {
            let key = matches!(event, ImeEvent::Key(_));
            events.push(event);
            if key {
                break;
            }
        }
        events
    }

    /// The edits taken last left the field like this.
    pub fn applied(&mut self, state: FieldState) {
        self.now(state);
    }

    /// The field is as `state` says. Returns how it was.
    fn now(&mut self, state: FieldState) -> Option<FieldState> {
        if !self.has_text_of(&state) {
            self.text = None;
        }
        self.state.replace(state)
    }

    /// Whether the text of `field`, which has just been read, is to be handed to
    /// [`TextInput::learn`]. Never a password's: it is not to be taken from its field.
    fn wants_text(&self, field: F) -> bool {
        self.keyboard
            .is_some_and(|keyboard| keyboard != KeyboardType::Password)
            && self.changing.is_none()
            && self.field == Some(field)
            && self.state.is_some()
            && self.text.is_none()
    }

    /// `field`, which was just read, says that it is a password. What it was given
    /// focus as may be of another field, or late. From here on it is one, and an input
    /// method that has a connection to it as anything else is given another.
    fn is_secret(&mut self, field: F) {
        let told = self
            .keyboard
            .is_none_or(|keyboard| keyboard == KeyboardType::Password);
        if told || self.changing.is_some() || self.field != Some(field) {
            return;
        }
        self.keyboard = Some(KeyboardType::Password);
        self.text = None;
        self.go_blind();
        self.stale = false;
        self.restart |= self.live;
    }

    /// The text of `field`, as it was just read.
    fn learn(&mut self, field: F, text: &str) {
        if self.wants_text(field) {
            self.text = Some(text.encode_utf16().collect());
        }
    }

    /// Have the open connection go by the field where the two differ. Nothing where
    /// the field's text is not known, nor as long as an edit waits.
    fn follow(&mut self) {
        if !self.live || self.blind || self.edits_wait() {
            return;
        }
        let Some((text, selection)) = self.known() else {
            return;
        };
        if self.view == *text && self.selection == *selection {
            if !self.whole {
                self.whole = true;
                self.told = self.state.clone();
            }
            return;
        }
        let word = self.composing.is_some() || self.word_at_last() != Word::None;
        if self.whole && !self.typed && !word && !self.moves_unseen() {
            let (text, selection) = (text.clone(), selection.clone());
            self.view = text;
            self.selection = selection;
            self.moved = true;
            return;
        }
        if self.is_writing() {
            // After the word.
            return;
        }
        self.go_blind();
        self.stale = false;
        self.restart = true;
    }

    /// Whether the text is another than the input method was told of and the cursor is
    /// where it was, as after a deletion forwards. Android does not pass that on.
    fn moves_unseen(&self) -> bool {
        match (&self.told, &self.state) {
            (Some(told), Some(state)) => {
                told.text != state.text && told.selection == state.selection
            }
            _ => true,
        }
    }

    /// Whether the input method is to be told where the cursor is now
    /// ([`TextInput::placed`]).
    pub fn take_moved(&mut self) -> bool {
        let moved = std::mem::take(&mut self.moved) && self.live;
        if moved {
            self.told = self.state.clone();
        }
        moved
    }

    /// The selection that the input method is told of now, for
    /// `InputMethodManager.updateSelection`. Called on the thread that its requests
    /// come on. Nothing when it has typed or marked a word since the key: it is not
    /// told of another place in the middle of that, and has another connection after
    /// the word.
    pub fn placed(&mut self) -> Option<[i32; 2]> {
        if !self.live || !self.whole {
            return None;
        }
        if self.typed || self.composing.is_some() {
            self.stale = true;
            return None;
        }
        let units = |position: usize| i32::try_from(position).ok();
        Some([units(self.selection.start)?, units(self.selection.end)?])
    }

    /// What `EditorInfo` says of the text of new connection `connection`: all of it,
    /// and the selection. Nothing where it is not known, and for a password.
    pub fn initial(&self, connection: i64) -> Option<Surrounding> {
        if !self.whole {
            return None;
        }
        self.surrounding(connection, i32::MAX, i32::MAX)
    }

    /// A frame was drawn, with this field in it. Returns whether the input
    /// method has to open another connection.
    pub fn drawn(&mut self, field: Option<(F, FieldState)>) -> bool {
        if let Some((field, state)) = field
            && self.keyboard.is_some()
        {
            let same = self.field == Some(field);
            let back = std::mem::take(&mut self.absent);
            if let Some(changing) = self.changing.take() {
                let same_text = self.has_text_of(&state);
                let known = self.now(state);
                self.field = Some(field);
                if same && !same_text {
                    self.end();
                } else {
                    self.changed(changing, same);
                    self.go_by_the_field(changing.drawn, known);
                }
            } else if same {
                self.notice(state);
            }
            if back {
                // It starts with a new connection.
                self.end();
            }
        }
        if self.stale && self.live && !self.is_writing() {
            self.stale = false;
            self.restart = true;
        }
        std::mem::take(&mut self.restart)
    }

    /// The field given focus was drawn, and is the `same` as before or another.
    fn changed(&mut self, changing: Changing, same: bool) {
        let Changing { drawn, passed } = changing;
        self.queue
            .retain(|(connection, _)| *connection > passed || (same && *connection <= drawn));
        if !same {
            self.word = Word::None;
        }
        if self.opened == passed && !(same && passed == drawn) {
            // The open connection is to a field that has lost focus.
            self.live = false;
        }
    }

    fn has_text_of(&self, state: &FieldState) -> bool {
        self.state
            .as_ref()
            .is_some_and(|known| known.text == state.text)
    }

    /// The field is as `state` says. When the input method's edits did not leave
    /// it so, its positions hold no longer.
    fn notice(&mut self, state: FieldState) {
        if self.state.as_ref() == Some(&state) {
            return;
        }
        let same_text = self.has_text_of(&state);
        let known = self.now(state);
        if !same_text {
            self.end();
            return;
        }
        self.go_by_the_field(self.opened, known);
        if self.live && (!self.blind || self.stale) {
            self.go_blind();
            self.stale = false;
            self.restart = true;
        }
    }

    /// The selection may not be where the connections up to `connection` have it:
    /// it was as `known` says. Drop what goes by it.
    fn go_by_the_field(&mut self, connection: i64, known: Option<FieldState>) {
        if known == self.state {
            return;
        }
        // Where a region is counts from the selection before, as long as nothing
        // comes between. After anything else that is not known; and text is put
        // only in a place that is known.
        let mut from = known.and_then(|known| known.selection);
        self.queue.retain_mut(|(of, event)| {
            if *of > connection {
                return true;
            }
            let from = match event {
                ImeEvent::FinishComposing => return true,
                _ => from.take(),
            };
            match event {
                ImeEvent::Select(_) => return false,
                // It ends the word all the same.
                ImeEvent::Insert {
                    place: Place::Near(_),
                    ..
                } => *event = ImeEvent::FinishComposing,
                ImeEvent::Region(near) => {
                    *event = from.map_or(ImeEvent::RegionSomewhere, |selection| {
                        let Range { start, end } = near.on(&selection);
                        ImeEvent::RegionAt { start, end }
                    });
                }
                // Measured in a view that is not the field's text.
                ImeEvent::DeleteKey { reach, .. } => *reach = reach.unseen(),
                ImeEvent::DeleteAround {
                    before,
                    kept,
                    after,
                } => {
                    *before = before.unseen();
                    *kept = Kept::Marked;
                    *after = after.unseen();
                }
                _ => {}
            }
            true
        });
    }

    /// The field is like this before the window is given a key.
    fn seen(&mut self, field: F, state: FieldState) {
        if self.changing.is_none() && self.field == Some(field) {
            self.notice(state);
        }
    }

    /// The window was given `key`, which left the field like this. It is not the
    /// input method's doing, but its composition and what it types go on.
    fn keyed(&mut self, field: F, key: Key, state: FieldState) {
        if self.changing.is_some()
            || self.field != Some(field)
            || self.state.as_ref() == Some(&state)
        {
            return;
        }
        let same_text = self.has_text_of(&state);
        let known = self.now(state);
        // A character typed behind the composing text does not move it. Of
        // anything else (a deletion, a paste, an undo) that is not known.
        let behind = |place: &Range<usize>| {
            let selection = known.as_ref().and_then(|known| known.selection.as_ref());
            selection.is_some_and(|selection| selection.start >= place.end)
        };
        let stays =
            |place: &Range<usize>| same_text || (key.character().is_some() && behind(place));
        if matches!(&self.word, Word::At(place) if !stays(place)) {
            self.word = Word::Somewhere;
        }
        if !same_text {
            // Nor is it of a region that waits.
            for (_, event) in &mut self.queue {
                if matches!(event, ImeEvent::Region(_) | ImeEvent::RegionAt { .. }) {
                    *event = ImeEvent::RegionSomewhere;
                }
            }
        }
        self.go_by_the_field(self.opened, known);
        // An input method that has typed nothing into its connection has nothing
        // that could be out of date, or is told where the cursor is now (`follow`):
        // one connection does for many keys. A word that is under way, if only marked,
        // is ended first, by another connection; and a view that counts on edits which
        // still wait is not one of this text.
        let out_of_date = if self.blind {
            self.stale
        } else if self.whole {
            self.typed || self.composing.is_some() || self.edits_wait()
        } else {
            !self.view.is_empty()
        };
        if self.live && out_of_date {
            let writing = self.is_writing();
            self.go_blind();
            self.restart |= writing;
            self.stale = !writing;
        }
    }

    /// Nothing that waits is for the field as it is now, and where a word is in it is
    /// not known.
    fn lose(&mut self) {
        if self.word_at_last() != Word::None {
            self.word = Word::Somewhere;
        }
        self.queue.clear();
    }

    /// The input method's view is out of date: something else changed the text.
    /// The connection ends, and the input method starts over with the text as it is.
    fn end(&mut self) {
        self.lose();
        self.go_blind();
        self.stale = false;
        // Without a connection there is nothing to start over, or it is on its way.
        self.restart |= self.live;
        self.live = false;
    }

    /// The field was not in the frame: nothing that waits is for anything. The
    /// connection ends once, and not again before the field is back.
    fn gone(&mut self) {
        self.lose();
        self.text = None;
        if !std::mem::replace(&mut self.absent, true) {
            self.end();
        }
    }

    /// Whether requests from `connection` are taken.
    pub fn is_open(&self, connection: i64) -> bool {
        self.live && connection == self.opened
    }

    /// The selection with up to `before` units in front of it and `after` behind.
    /// Nothing for a connection that is not open, or for lengths below zero.
    pub fn surrounding(&self, connection: i64, before: i32, after: i32) -> Option<Surrounding> {
        if before < 0 || after < 0 {
            return None;
        }
        let front = self.query(connection, Query::BeforeCursor(before))?;
        let selected = self.query(connection, Query::Selected)?;
        let behind = self.query(connection, Query::AfterCursor(after))?;
        let units = |text: &str| i32::try_from(text.encode_utf16().count()).ok();
        let start = units(&front)?;
        Some(Surrounding {
            start,
            end: start.checked_add(units(&selected)?)?,
            offset: i32::try_from(self.selection.start)
                .ok()?
                .checked_sub(start)?,
            text: front + &selected + &behind,
        })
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
        };
        let range = range.start.min(range.end)..range.end;
        Some(String::from_utf16_lossy(&self.view[range]))
    }

    /// Take a request from connection `connection`.
    pub fn request(&mut self, connection: i64, request: Request) -> Outcome {
        if !self.is_open(connection) {
            return Outcome::Refused;
        }
        if !matches!(
            request,
            Request::FinishComposing | Request::ComposeRegion { .. } | Request::Select { .. }
        ) {
            // An accent is for what its own keyboard types next.
            self.accent = 0;
        }
        let queued = self.queue.len();
        // Told of no action and no lines, some input methods commit this for
        // their Enter key.
        if matches!(&request, Request::Commit { text, .. } if text == "\n") {
            self.enter();
        } else if self.blind {
            self.request_blind(request);
        } else {
            self.request_seeing(request);
        }
        if self.queue.len() > queued {
            Outcome::Queued
        } else {
            Outcome::Unchanged
        }
    }

    /// The accent that waits for the next character of keyboard `device`; or 0.
    pub fn accent(&self, device: i32) -> u32 {
        if device == self.accent_of {
            self.accent
        } else {
            0
        }
    }

    /// Take a key event sent through connection `connection`. `joined` is what
    /// the key makes with the accent that waited ([`TextInput::accent`]).
    pub fn request_key(&mut self, connection: i64, key: Key, joined: Option<Joined>) -> Outcome {
        if !self.is_open(connection) {
            return Outcome::Refused;
        }
        let key = key.on_the_keypad();
        if !self.lets_through(key, true) {
            return Outcome::Unchanged;
        }
        let Pressed { first, key } = self.press(key, joined);
        // One that waits now is not over with the text before it.
        let accent = self.accent;
        let first = first.map(|character| Request::Commit {
            text: character.to_string(),
            cursor: 1,
        });
        let mut outcome = Outcome::Unchanged;
        for request in first.into_iter().chain(key.and_then(key_request)) {
            if self.request(connection, request) == Outcome::Queued {
                outcome = Outcome::Queued;
            }
        }
        self.accent = accent;
        outcome
    }

    /// Whether the window gets `key` ([`Key::passes`]). A repeat types only if the
    /// press did, in whatever field: Space held on a button that opens a field
    /// presses the button and leaves the field empty, and what is still held when
    /// the activity is back types nothing. A press that types nothing ends what
    /// its own keyboard typed, not another's: the on-screen Backspace leaves a
    /// letter held on a hardware keyboard alone.
    fn lets_through(&mut self, key: Key, in_text_field: bool) -> bool {
        let held = (key.device, key.code);
        if key.down && key.repeat {
            return key.passes(in_text_field && self.typing == Some(held));
        }
        if key.down {
            if in_text_field && key.character().is_some() {
                self.typing = Some(held);
            } else if self.typing.is_some_and(|(of, _)| of == key.device) {
                self.typing = None;
            }
        } else if self.typing == Some(held) {
            self.typing = None;
        }
        true
    }

    /// Count the accent of a dead key in. As on macOS and Linux: it joins the
    /// next character; Space or the same key again types it alone; and before a
    /// character it does not join, or a key that types none, it is typed first.
    /// Another keyboard's key drops it.
    fn press(&mut self, key: Key, joined: Option<Joined>) -> Pressed {
        let nothing = Pressed {
            first: None,
            key: None,
        };
        let only = |key| Pressed {
            first: None,
            key: Some(key),
        };
        if !key.down || key.is_modifier() {
            return only(key);
        }
        let waiting = self.accent(key.device);
        self.accent = 0;
        if key.is_dead() && key.accent != waiting {
            self.accent = key.accent;
            self.accent_of = key.device;
        }
        if waiting == 0 {
            return if key.is_dead() { nothing } else { only(key) };
        }
        // Of another accent than waits now, it is not what was typed.
        let joined = joined
            .filter(|joined| joined.accent == waiting)
            .and_then(|joined| char::from_u32(joined.character))
            .filter(|joined| !joined.is_control());
        match (key.character(), joined) {
            (Some(' '), _) => Pressed {
                first: accent_alone(waiting),
                key: None,
            },
            (Some(_), Some(joined)) => only(Key {
                unicode: u32::from(joined),
                ..key
            }),
            _ => Pressed {
                first: accent_alone(waiting),
                key: (!key.is_dead()).then_some(key),
            },
        }
    }

    /// Enter pressed and let go. What was being composed stays.
    fn enter(&mut self) {
        self.composing = None;
        self.finish();
        for down in [true, false] {
            self.push(ImeEvent::Key(Key {
                device: VIRTUAL_KEYBOARD,
                code: KEYCODE_ENTER,
                down,
                repeat: false,
                meta: 0,
                unicode: u32::from('\n'),
                accent: 0,
                plain: 0,
            }));
        }
    }

    /// A request from an input method whose positions no longer hold: what it
    /// types and deletes is for where the cursor is.
    fn request_blind(&mut self, request: Request) {
        let event = match request {
            Request::Commit { text, .. } => ImeEvent::Insert {
                place: Place::Composition,
                text,
                composing: false,
            },
            Request::Compose { text, .. } => ImeEvent::Insert {
                place: Place::Composition,
                composing: !text.is_empty(),
                text,
            },
            Request::FinishComposing => ImeEvent::FinishComposing,
            Request::Delete { before, after } => {
                self.push_delete(
                    Reach::units(count(before)),
                    Kept::Marked,
                    Reach::units(count(after)),
                );
                return;
            }
            Request::DeleteCodePoints { before, after } => {
                let unseen = |asked| Reach::code_points(count(asked));
                self.push_delete(unseen(before), Kept::Marked, unseen(after));
                return;
            }
            Request::DeleteKey { forward } => ImeEvent::DeleteKey {
                forward,
                reach: Reach::code_points(1),
            },
            Request::Key(key) => ImeEvent::Key(key),
            // Only text whose place is known is replaced. An empty region is how a
            // word is ended.
            Request::ComposeRegion { start, end } if start != end => ImeEvent::RegionSomewhere,
            Request::ComposeRegion { .. } | Request::Replace { .. } => ImeEvent::FinishComposing,
            Request::Select { .. } => return,
        };
        self.push(event);
    }

    fn request_seeing(&mut self, request: Request) {
        let changes_text = !matches!(
            request,
            Request::ComposeRegion { .. }
                | Request::FinishComposing
                | Request::Select { .. }
                | Request::Key(_)
        );
        let queued = self.queue.len();
        self.edit_view(request);
        self.typed |= changes_text && self.queue.len() > queued;
    }

    fn edit_view(&mut self, request: Request) {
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
                    self.push(ImeEvent::FinishComposing);
                }
                if !region.is_empty() {
                    self.push(ImeEvent::Region(self.near(&region)));
                    self.composing = Some(region);
                }
            }
            Request::FinishComposing => {
                self.composing = None;
                self.push(ImeEvent::FinishComposing);
            }
            Request::Delete { before, after } => {
                self.delete_around(Reach::units(count(before)), Reach::units(count(after)));
            }
            Request::DeleteCodePoints { before, after } => {
                let kept = self.kept();
                let before = reach_of(self.view[..kept.start].iter().rev(), count(before));
                let after = reach_of(self.view[kept.end..].iter(), count(after));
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
                    return;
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
                    return;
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
                let reach = Reach {
                    units: range.len(),
                    // The field may hold text that was there before the view.
                    code_points: usize::from(range.is_empty()),
                    asked: Asked::CodePoints(1),
                };
                let composed = self.composing.is_some();
                self.remove(range);
                self.push(ImeEvent::DeleteKey { forward, reach });
                if composed && self.composing.is_none() {
                    // That was the last of the word.
                    self.push(ImeEvent::FinishComposing);
                }
            }
            Request::Key(key) => self.push(ImeEvent::Key(key)),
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
            Some(composing) => (Place::Composition, composing.clone()),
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
        self.push(ImeEvent::Insert {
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
            self.push(ImeEvent::Select(self.near(&selection)));
            self.selection = selection;
        }
    }

    /// What a deletion around the cursor leaves alone: the selection and the
    /// composing text.
    fn kept(&self) -> Range<usize> {
        let composing = self.composing.as_ref().unwrap_or(&self.selection);
        self.selection.start.min(composing.start)..self.selection.end.max(composing.end)
    }

    /// Delete that much on each side. More than the view has is still asked of
    /// the field, which may hold text from before the view.
    fn delete_around(&mut self, before: Reach, after: Reach) {
        let kept = self.kept();
        let first = self.char_start(kept.start.saturating_sub(before.units));
        let last = self.char_end(kept.end.saturating_add(after.units).min(self.view.len()));
        let before = Reach {
            units: before.units.max(kept.start - first),
            ..before
        };
        let after = Reach {
            units: after.units.max(last - kept.end),
            ..after
        };
        let beside = Kept::Beside {
            left: self.selection.start - kept.start,
            right: kept.end - self.selection.end,
        };
        self.remove(kept.end..last);
        self.remove(first..kept.start);
        self.push_delete(before, beside, after);
    }

    fn push_delete(&mut self, before: Reach, kept: Kept, after: Reach) {
        if !before.is_none() || !after.is_none() {
            self.push(ImeEvent::DeleteAround {
                before,
                kept,
                after,
            });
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

/// A number an input method asked for; none when it is negative.
fn count(asked: i32) -> usize {
    usize::try_from(asked).unwrap_or(0)
}

/// How far the first `count` code points of `units` go, read in either
/// direction, and how many are not there.
fn reach_of<'a>(units: impl Iterator<Item = &'a u16>, count: usize) -> Reach {
    let asked = Asked::CodePoints(count);
    let mut units = units.peekable();
    let mut taken = 0;
    for done in 0..count {
        let Some(&first) = units.next() else {
            return Reach {
                units: taken,
                code_points: count - done,
                asked,
            };
        };
        taken += 1;
        let pair =
            |&&other: &&u16| (is_high(first) && is_low(other)) || (is_low(first) && is_high(other));
        if units.next_if(pair).is_some() {
            taken += 1;
        }
    }
    Reach {
        units: taken,
        code_points: 0,
        asked,
    }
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

/// What `event` does to a field whose composing text is `word` and whose selection
/// is `selection`, one after the other; and what the composing text is after that.
/// The bridge keeps that itself: the field's own mark goes with a moved cursor, and
/// may be wider.
pub fn field_edits(
    event: ImeEvent,
    word: Word,
    selection: Option<Range<usize>>,
    text_at: Text,
) -> (Vec<FieldEdit>, Word) {
    let place = match &word {
        Word::At(place) => Some(place.clone()),
        Word::None | Word::Somewhere => None,
    };
    let inserts = match &event {
        ImeEvent::FinishComposing => return (vec![FieldEdit::Unmark], Word::None),
        ImeEvent::Region(near) => {
            let region = selection.map(|selection| near.on(&selection));
            return (Vec::new(), region.map_or(Word::Somewhere, Word::At));
        }
        ImeEvent::RegionAt { start, end } => return (Vec::new(), Word::At(*start..*end)),
        ImeEvent::RegionSomewhere => return (vec![FieldEdit::Unmark], Word::Somewhere),
        ImeEvent::Insert {
            place: Place::Composition,
            text,
            composing,
        } => {
            match word {
                Word::Somewhere if *composing => return (Vec::new(), word),
                Word::Somewhere => return (Vec::new(), Word::None),
                // It takes no selection's place.
                Word::None if text.is_empty() => return (Vec::new(), word),
                _ => {}
            }
            Some(*composing)
        }
        ImeEvent::Insert { composing, .. } => Some(*composing),
        _ => None,
    };
    let edits = edits_of(event, place, selection.clone(), text_at);
    let after = match inserts {
        Some(false) => Word::None,
        Some(true) => edits
            .first()
            .and_then(|edit| edit.puts(selection))
            .map_or(Word::None, Word::At),
        None => edits.iter().fold(word, |word, edit| edit.moves(word)),
    };
    (edits, after)
}

impl FieldEdit {
    /// Where the text it puts in is.
    fn puts(&self, selection: Option<Range<usize>>) -> Option<Range<usize>> {
        let (FieldEdit::Replace(range, text) | FieldEdit::Compose(range, text)) = self else {
            return None;
        };
        let start = range.clone().or(selection)?.start;
        Some(start..start + text.encode_utf16().count())
    }

    /// What `word` is after this, which deletes what may be beside it or some of it.
    fn moves(&self, word: Word) -> Word {
        let (FieldEdit::Replace(Some(gone), _), Word::At(place)) = (self, &word) else {
            return word;
        };
        let moved = |position: usize| {
            if position >= gone.end {
                position - gone.len()
            } else {
                position.min(gone.start)
            }
        };
        let place = moved(place.start)..moved(place.end);
        if place.is_empty() {
            Word::None
        } else {
            Word::At(place)
        }
    }
}

fn edits_of(
    event: ImeEvent,
    marked: Option<Range<usize>>,
    selection: Option<Range<usize>>,
    text_at: Text,
) -> Vec<FieldEdit> {
    let nothing = String::new;
    let Some(selection) = selection else {
        // Nothing to be relative to: a field that takes no text.
        return Vec::new();
    };
    match event {
        ImeEvent::Insert {
            place,
            text,
            composing,
        } => {
            let range = match place {
                Place::Selection => None,
                Place::Composition => marked,
                Place::Near(near) => Some(near.on(&selection)),
            };
            vec![if composing {
                FieldEdit::Compose(range, text)
            } else {
                FieldEdit::Replace(range, text)
            }]
        }
        ImeEvent::DeleteAround {
            before,
            kept,
            after,
        } => {
            let kept = match (kept, marked) {
                (Kept::Beside { left, right }, _) => {
                    selection.start.saturating_sub(left)..selection.end.saturating_add(right)
                }
                (Kept::Marked, Some(marked)) => {
                    selection.start.min(marked.start)..selection.end.max(marked.end)
                }
                (Kept::Marked, None) => selection.clone(),
            };
            let mut edits = Vec::new();
            // The far side first: it moves nothing on the near one.
            let start = kept.end;
            if !after.is_none() {
                let end = after.after(start, text_at);
                edits.push(FieldEdit::Replace(Some(start..end), nothing()));
            }
            let end = kept.start;
            let start = before.before(end, text_at);
            if start < end {
                edits.push(FieldEdit::Replace(Some(start..end), nothing()));
            }
            // The deletions left the cursor where they were.
            if !kept.is_empty() {
                let removed = end - start;
                edits.push(FieldEdit::Select(
                    selection.start - removed..selection.end - removed,
                ));
            }
            edits
        }
        ImeEvent::Select(near) => vec![FieldEdit::Select(near.on(&selection))],
        // `field_edits` has done those, and a key is the window's.
        ImeEvent::FinishComposing
        | ImeEvent::Region(_)
        | ImeEvent::RegionAt { .. }
        | ImeEvent::RegionSomewhere
        | ImeEvent::Key(_) => Vec::new(),
        ImeEvent::DeleteKey { forward, reach } => {
            let range = if !selection.is_empty() {
                selection
            } else if forward {
                selection.end..reach.after(selection.end, text_at)
            } else {
                reach.before(selection.start, text_at)..selection.start
            };
            if range.is_empty() {
                return Vec::new();
            }
            vec![FieldEdit::Replace(Some(range), nothing())]
        }
    }
}

/// A window, to [`frame`].
pub trait Target {
    type Field: Copy + PartialEq;

    /// Locked for no longer than `f` takes.
    fn input<R>(&mut self, f: impl FnOnce(&mut TextInput<Self::Field>) -> R) -> R;

    /// Whether the last frame has a field that takes text. The field is not read
    /// for it: a field that is read begins an edit.
    fn shows_field(&mut self) -> bool;

    /// The field that takes text now, and how it is.
    fn field(&mut self) -> Option<(Self::Field, FieldState)>;

    /// Whether that field says that it is a password. None when it cannot say: then its
    /// text is not asked for either.
    fn is_password(&mut self) -> Option<bool>;

    /// The text of that field. Not called for a password.
    fn text(&mut self) -> Option<String>;

    /// Do to that field, whose composing text is `word`, what [`field_edits`] says
    /// of `event`. Returns what the composing text is then.
    fn edit(&mut self, event: ImeEvent, word: Word) -> Word;

    /// Give the window a key. Returns what the window calls it, if anything.
    /// Called by [`Target::key`] alone.
    fn dispatch(&mut self, key: Key) -> Option<String>;

    /// Give the window a key, with [`escape_press`] saying what it is.
    fn key(&mut self, key: Key) -> Option<String> {
        let _dispatched = Dispatched::begin(key);
        self.dispatch(key)
    }

    /// The character that `accent` and `character` make, or 0
    /// (`KeyCharacterMap.getDeadChar`).
    fn join(&mut self, accent: u32, character: u32) -> u32;
}

/// A press of the key that GPUI calls Escape: a keyboard's, or the system's Back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscapePress {
    /// The system's Back.
    pub back: bool,
    /// A repeat of a key that is held down, not a press of its own.
    pub held: bool,
}

thread_local! {
    static ESCAPE_PRESS: Cell<Option<EscapePress>> = const { Cell::new(None) };
}

/// The press of Escape or Back that is being dispatched now, on this thread.
///
/// GPUI has one name for the two. A host for which they differ asks this from a
/// keystroke interceptor or observer: it answers for the time that one key's GPUI
/// event is dispatched, and `None` at any other. Text and keys that an input
/// method had queued before it are dispatched for themselves.
///
/// The input method is offered the keys of the native queue first and takes the
/// Back that hides it. One that it sends itself, through its connection, is the
/// system's Back as well.
pub fn escape_press() -> Option<EscapePress> {
    ESCAPE_PRESS.get()
}

/// `key` is dispatched while this lives.
struct Dispatched(Option<EscapePress>);

impl Dispatched {
    fn begin(key: Key) -> Self {
        let press = matches!(key.code, KEYCODE_BACK | KEYCODE_ESCAPE) && key.down;
        Dispatched(ESCAPE_PRESS.replace(press.then_some(EscapePress {
            back: key.code == KEYCODE_BACK,
            held: key.repeat,
        })))
    }
}

impl Drop for Dispatched {
    fn drop(&mut self) {
        ESCAPE_PRESS.set(self.0);
    }
}

/// Hand on what the input method asked for, in its order, up to a key that is
/// pressed: what that does has to be drawn first. Returns whether there was
/// anything. The field must be as it was just drawn: see [`frame`].
fn deliver(target: &mut impl Target) -> bool {
    let mut delivered = false;
    while target.input(|input| input.is_ready()) {
        let Some((field, state)) = target.field() else {
            break;
        };
        let events = target.input(|input| input.take(field, state));
        if events.is_empty() {
            break;
        }
        delivered = true;
        let mut edited = false;
        for event in events {
            if let ImeEvent::Key(key) = event {
                // What the key does to the field is not the input method's.
                record(target, std::mem::take(&mut edited));
                hand_on(target, key);
                if key.down {
                    return true;
                }
            } else {
                let word = target.input(|input| input.word.clone());
                let word = target.edit(event, word);
                target.input(|input| input.word = word);
                edited = true;
            }
        }
        record(target, edited);
    }
    delivered
}

fn record(target: &mut impl Target, edited: bool) {
    if edited && let Some((field, state)) = target.field() {
        target.input(|input| input.applied(state));
        follow(target, field);
    }
}

/// The input method's view goes by `field`, which has just been read.
fn follow<T: Target>(target: &mut T, field: T::Field) {
    match target.is_password() {
        Some(true) => target.input(|input| input.is_secret(field)),
        Some(false) if target.input(|input| input.wants_text(field)) => {
            if let Some(text) = target.text() {
                target.input(|input| input.learn(field, &text));
            }
        }
        _ => {}
    }
    target.input(TextInput::follow);
}

/// A key from a keyboard of the device's own. What was typed before it goes
/// first: see [`before_event`].
pub fn deliver_key(target: &mut impl Target, key: Key) {
    let key = key.on_the_keypad();
    let waiting = target.input(|input| input.accent(key.device));
    let types = key.character().is_some();
    let depends = key.down && (types || key.repeat || key.accent != 0 || waiting != 0);
    // By the field on the screen, and not by the input method's connection, which
    // may be there without one.
    let in_field = depends && target.shows_field();
    if !target.input(|input| input.lets_through(key, in_field)) {
        return;
    }
    if !in_field {
        if key.down && !key.is_modifier() {
            // Nothing for an accent to go on, whichever keyboard's it is.
            target.input(|input| input.accent = 0);
        }
        hand_on(target, key);
        return;
    }
    let joined = (waiting != 0 && types).then(|| Joined {
        accent: waiting,
        character: target.join(waiting, key.unicode),
    });
    let Pressed { first, key } = target.input(|input| input.press(key, joined));
    if let Some(character) = first {
        for down in [true, false] {
            hand_on(
                target,
                Key {
                    device: VIRTUAL_KEYBOARD,
                    code: KEYCODE_UNKNOWN,
                    down,
                    repeat: false,
                    meta: 0,
                    unicode: u32::from(character),
                    accent: 0,
                    plain: 0,
                },
            );
        }
    }
    if let Some(key) = key {
        hand_on(target, key);
    }
}

/// Give the window a key. What it does to the field there and then, as it types,
/// deletes, pastes or undoes, is not taken for a change by something else.
pub fn hand_on(target: &mut impl Target, key: Key) {
    // What came before a key that types is not the key's doing. It is asked for
    // while a word is followed, which stays where it is when the key types behind it.
    if key.down
        && key.character().is_some()
        && target.input(|input| input.has_field() && matches!(input.word, Word::At(_)))
        && let Some((field, state)) = target.field()
    {
        target.input(|input| input.seen(field, state));
    }
    let name = target.key(key);
    // The field is not read after a key that may end its edit, or leave it: a
    // field that is read begins one. By the key's name, as the field goes too.
    let leaves = matches!(name.as_deref(), Some("enter" | "escape" | "tab" | "back"));
    if key.down
        && !leaves
        && target.input(|input| input.has_field())
        && let Some((field, state)) = target.field()
    {
        target.input(|input| input.keyed(field, key, state));
        follow(target, field);
    }
}

/// What a window does after a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfterFrame {
    /// Whether it was drawn at all.
    pub drawn: bool,
    /// Have the input method open another connection.
    pub restart: bool,
    /// Draw another frame: this one does not show everything yet.
    pub again: bool,
}

/// Whether GPUI drew: it does not in every frame it is asked for.
#[derive(Debug, Default)]
pub struct Drawing(AtomicBool);

impl Drawing {
    /// GPUI begins to draw.
    pub fn begins(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A frame: have GPUI `draw` it, then hand on what the input method asked for.
///
/// After the drawing, for the new frame says which field has the focus and how it
/// is. While GPUI does not draw (`drawing`), what waits goes on waiting.
pub fn frame<T: Target>(
    target: &mut T,
    drawing: &Drawing,
    draw: impl FnOnce(&mut T),
) -> AfterFrame {
    drawing.0.store(false, Ordering::Relaxed);
    draw(target);
    let drawn = drawing.0.load(Ordering::Relaxed);
    if !drawn {
        return AfterFrame {
            drawn,
            restart: false,
            again: target.input(|input| input.waiting() > 0),
        };
    }
    if !target.input(|input| input.has_field()) {
        return AfterFrame {
            drawn,
            restart: false,
            again: false,
        };
    }
    let field = target.field();
    if field.is_none() {
        target.input(TextInput::gone);
    }
    let shown = field.as_ref().map(|(field, _)| *field);
    let mut restart = target.input(|input| input.drawn(field));
    if let Some(field) = shown {
        follow(target, field);
        restart |= target.input(|input| std::mem::take(&mut input.restart));
    }
    let delivered = deliver(target);
    AfterFrame {
        drawn,
        restart,
        again: delivered || target.input(|input| input.waiting() > 0),
    }
}

/// How many frames an event waits for at most.
const FRAMES_BEFORE_AN_EVENT: usize = 8;

/// Before the window gets an event: what was typed before it goes first. That
/// takes a frame ([`frame`]), one more after every key among the text, and one
/// that shows what the text did, as a button that needs text is enabled by it.
/// `waiting` says how much is left, and `frame` nothing when there is none now.
/// Then the event goes before the text.
pub fn before_event(waiting: usize, mut frame: impl FnMut() -> Option<AfterFrame>) {
    if waiting == 0 {
        return;
    }
    for _ in 0..FRAMES_BEFORE_AN_EVENT {
        if !frame().is_some_and(|after| after.drawn && after.again) {
            return;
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

        /// As GPUI's inputs: a mark goes out to whole characters as a person
        /// sees them, so to the start of the one an accent belongs to.
        fn mark(&mut self, range: Range<usize>) {
            let whole = |mut position: usize| {
                let accent = |at: usize| matches!(self.text.get(at), Some(0x300..0x370));
                while position > 0 && accent(position) {
                    position -= 1;
                }
                position
            };
            let start = whole(range.start);
            self.marked = Some(start..whole(range.end).max(start));
        }

        fn receive(&mut self, event: ImeEvent, word: Word) -> Word {
            let text = self.text.clone();
            let mut text_at = |range: Range<usize>| {
                let end = range.end.min(text.len());
                // As GPUI's inputs: a character that is split is given whole.
                let split = (0xdc00..0xe000).contains(text.get(range.start).unwrap_or(&0));
                let start = range.start - usize::from(split && range.start > 0);
                Some(String::from_utf16_lossy(&text[start.min(end)..end]))
            };
            let selection = Some(self.selection.clone());
            let (edits, word) = field_edits(event, word, selection, &mut text_at);
            for edit in edits {
                match edit {
                    FieldEdit::Replace(range, text) => {
                        self.replace(range, &text);
                    }
                    FieldEdit::Compose(range, text) => {
                        let composed = self.replace(range, &text);
                        self.mark(composed);
                    }
                    FieldEdit::Unmark => self.marked = None,
                    FieldEdit::Select(range) => {
                        assert!(range.end <= self.text.len(), "{range:?}");
                        self.selection = range;
                        // As GPUI's inputs, which have no other way to do it.
                        self.marked = None;
                    }
                }
            }
            word
        }
    }

    /// An input method, its connection, and a window with fields in it.
    struct Session {
        input: TextInput<u32>,
        connection: i64,
        field: Field,
        /// Which field that is; the others are in `others`.
        id: u32,
        others: Vec<(u32, Field)>,
        /// No text field has focus.
        fieldless: bool,
        /// What the field held when a key reached the window.
        keys: Vec<(i32, String)>,
        /// How often the field was read, and how often before the last key.
        reads: (usize, usize),
        /// No field was drawn, and the app has not said so.
        nowhere: bool,
        /// What a key other than those of a text field does to the field.
        acts: fn(&mut Field, Key),
        /// What [`escape_press`] said at each of them.
        escapes: Vec<Option<EscapePress>>,
        /// The field tells its text, as every one on Android but a password. Off, the
        /// tests are of a connection that begins without it.
        tells: bool,
        /// How often it was asked for that.
        asked: usize,
        /// The fields that say that they are a password; or none can say.
        passwords: Option<Vec<u32>>,
        /// It takes no more than that.
        room: usize,
    }

    /// With `GPUI_TEXT_KNOWN=1` the field tells its text in all tests.
    /// `check-photon-android.sh` runs them both ways.
    fn text_is_known() -> bool {
        std::env::var_os("GPUI_TEXT_KNOWN").is_some()
    }

    /// What the view holds: what was typed through the connection, or all of the field.
    fn typed_or_all(typed: &'static str, all: &'static str) -> &'static str {
        if text_is_known() { all } else { typed }
    }

    impl Target for Session {
        type Field = u32;

        fn input<R>(&mut self, f: impl FnOnce(&mut TextInput<u32>) -> R) -> R {
            f(&mut self.input)
        }

        fn shows_field(&mut self) -> bool {
            !self.fieldless && !self.nowhere
        }

        fn field(&mut self) -> Option<(u32, FieldState)> {
            if self.fieldless {
                return None;
            }
            self.reads.0 += 1;
            if self.nowhere {
                return None;
            }
            let text = self.field.text.iter().fold(7u64, |hash, unit| {
                hash.wrapping_mul(0x100_0000_01b3) ^ u64::from(*unit)
            });
            let selection = Some(self.field.selection.clone());
            Some((self.id, FieldState { text, selection }))
        }

        fn is_password(&mut self) -> Option<bool> {
            Some(self.passwords.as_ref()?.contains(&self.id))
        }

        fn text(&mut self) -> Option<String> {
            self.asked += 1;
            self.tells.then(|| self.field.text())
        }

        fn edit(&mut self, event: ImeEvent, word: Word) -> Word {
            let word = self.field.receive(event, word);
            if self.field.text.len() > self.room {
                self.field.text.truncate(self.room);
                self.field.selection = self.room..self.room;
            }
            word
        }

        fn dispatch(&mut self, key: Key) -> Option<String> {
            self.reads.1 = self.reads.0;
            if key.down {
                self.escapes.push(escape_press());
                self.keys.push((key.code, self.field.text()));
                (self.acts)(&mut self.field, key);
                // As GPUI does with a character it prefers to the bindings.
                if let Some(character) = key.character().filter(|_| self.shows_field()) {
                    self.field.replace(None, &character.to_string());
                }
            }
            // As `android::keyboard` names them.
            let name = match key.code {
                23 | 66 | 160 => "enter",
                4 | 111 => "escape",
                61 => "tab",
                _ => return None,
            };
            Some(name.to_owned())
        }

        fn join(&mut self, accent: u32, character: u32) -> u32 {
            join(accent, character)
        }
    }

    const ENTER: Key = Key {
        device: 0,
        code: 66,
        down: true,
        repeat: false,
        meta: 0,
        unicode: '\n' as u32,
        accent: 0,
        plain: 0,
    };

    impl Session {
        fn on(keyboard: KeyboardType, field: Field) -> Self {
            Session::telling(text_is_known(), keyboard, field)
        }

        fn telling(tells: bool, keyboard: KeyboardType, field: Field) -> Self {
            let mut session = Session {
                input: TextInput::new(),
                connection: 0,
                field,
                id: 1,
                others: Vec::new(),
                fieldless: false,
                keys: Vec::new(),
                reads: (0, 0),
                nowhere: false,
                acts: |_, _| (),
                escapes: Vec::new(),
                tells,
                asked: 0,
                passwords: Some(Vec::new()),
                room: usize::MAX,
            };
            session.input.focus(Some(keyboard));
            session.draw();
            session.reopen();
            session
        }

        fn new() -> Self {
            Session::on(KeyboardType::Default, Field::default())
        }

        fn reopen(&mut self) {
            self.connection = self.input.open().expect("a field has focus").connection;
        }

        /// Give field `id` focus, and draw it.
        fn go_to(&mut self, id: u32, keyboard: KeyboardType) {
            self.input.focus(Some(keyboard));
            self.show(id);
            self.draw();
        }

        /// Something that takes no text has focus.
        fn lose_the_field(&mut self) {
            self.fieldless = true;
            self.input.focus(None);
            let _ = self.draw();
        }

        fn show(&mut self, id: u32) {
            if id != self.id {
                let at = self.others.iter().position(|(other, _)| *other == id);
                let field = at.map_or_else(Field::default, |at| self.others.remove(at).1);
                let left = std::mem::replace(&mut self.field, field);
                self.others.push((self.id, left));
                self.id = id;
            }
        }

        fn draw(&mut self) -> AfterFrame {
            self.draw_with(|_| ())
        }

        /// A frame that shows what `change` does.
        fn draw_with(&mut self, change: impl FnOnce(&mut Self)) -> AfterFrame {
            let drawing = Drawing::default();
            frame(self, &drawing, |session| {
                drawing.begins();
                change(session);
            })
        }

        /// A request that waits for the next frame.
        fn send(&mut self, request: Request) -> Outcome {
            self.input.request(self.connection, request)
        }

        /// A request, and the frame after it.
        fn ask(&mut self, request: Request) {
            assert_ne!(self.send(request), Outcome::Refused);
            assert!(
                !self.draw().restart,
                "only the input method changed the field"
            );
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

        fn all(&self) -> String {
            let all = self.input.surrounding(self.connection, i32::MAX, i32::MAX);
            all.expect("the connection is open").text
        }

        /// The view is what the field holds, and so is its selection.
        fn agrees(&self) {
            assert_eq!(self.all(), self.field.text());
            assert_eq!(self.input.selection, self.field.selection);
            let word = self.input.composing.clone().map_or(Word::None, Word::At);
            assert_eq!(word, self.input.word);
        }
    }

    const QUERIES: [Query; 3] = [
        Query::BeforeCursor(100),
        Query::AfterCursor(100),
        Query::Selected,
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
        assert_eq!(session.all().encode_utf16().count(), 9);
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
            assert_eq!(answers, ["n", "ht", "ig"]);
            assert_eq!(session.all(), "night");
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

    fn typed(text: &str) -> Request {
        Request::Commit {
            text: text.to_owned(),
            cursor: 1,
        }
    }

    #[test]
    fn an_edit_never_reaches_another_field() {
        // The same kind of field is another field all the same.
        for keyboard in [KeyboardType::EmailAddress, KeyboardType::Password] {
            let mut session = Session::on(KeyboardType::Password, Field::default());
            let old = session.connection;
            let _ = session.send(typed("hunter2"));
            session.input.focus(Some(keyboard));
            // The old connection goes on until the input method has a new one.
            let _ = session.send(typed("3"));
            // Not even while the field before is the one that takes text.
            deliver(&mut session);
            assert_eq!(session.field.text(), "");
            session.show(2);
            session.draw();
            assert_eq!(session.send(typed("4")), Outcome::Refused);
            session.reopen();
            assert_eq!(session.input.request(old, typed("5")), Outcome::Refused);
            for query in QUERIES {
                assert_eq!(session.input.query(old, query), None);
                assert_eq!(session.query(query), "");
            }
            assert_eq!(session.input.surrounding(old, 9, 9), None);
            session.commit("x");
            assert_eq!(session.field.text(), "x");
            assert_eq!(session.others[0].1.text(), "");
        }
    }

    #[test]
    fn an_edit_for_the_new_field_waits_until_it_is_drawn() {
        let mut session = Session::new();
        let _ = session.send(typed("old"));
        session.input.focus(Some(KeyboardType::Default));
        session.reopen();
        let _ = session.send(typed("new"));
        deliver(&mut session);
        assert_eq!(session.field.text(), "", "the field before is still there");
        session.show(2);
        session.draw();
        deliver(&mut session);
        assert_eq!(session.field.text(), "new");
        // By way of a field that was never drawn.
        session.input.focus(Some(KeyboardType::Default));
        session.reopen();
        let _ = session.send(typed("passed"));
        session.input.focus(Some(KeyboardType::Default));
        let _ = session.send(typed("too"));
        session.draw();
        deliver(&mut session);
        assert_eq!(session.field.text(), "new");
    }

    #[test]
    fn a_field_that_was_not_announced_gets_nothing() {
        let mut session = Session::new();
        let _ = session.send(typed("a"));
        session.show(2);
        deliver(&mut session);
        session.draw();
        deliver(&mut session);
        assert_eq!(session.field.text(), "");
        assert_eq!(session.others[0].1.text(), "");
    }

    #[test]
    fn without_a_field_nothing_is_kept() {
        let mut session = Session::new();
        let _ = session.send(typed("a"));
        session.input.focus(None);
        assert_eq!(session.send(typed("b")), Outcome::Refused);
        assert!(session.input.waiting() == 0);
        session.go_to(1, KeyboardType::Default);
        deliver(&mut session);
        assert_eq!(session.field.text(), "");
    }

    /// `GpuiActivity` is a text editor to Android as long as there is a field.
    #[test]
    fn there_is_a_field_from_its_focus_to_the_loss_of_it() {
        let mut input = TextInput::<u32>::new();
        assert!(!input.has_field() && input.open().is_none(), "at the start");
        input.focus(Some(KeyboardType::Password));
        assert!(input.has_field() && input.open().is_some());
        // Off screen it keeps its focus, and is there again on the return.
        input.suspend();
        assert!(input.has_field() && input.open().is_some());
        input.focus(None);
        assert!(!input.has_field() && input.open().is_none(), "and its kind");
    }

    #[test]
    fn a_tap_in_the_same_field_loses_nothing() {
        let mut session = Session::new();
        session.commit("ab");
        let _ = session.send(typed("c"));
        // The tap finds the text typed before it.
        deliver(&mut session);
        session.field.selection = 0..0;
        let _ = session.send(typed("d"));
        session.input.focus(Some(KeyboardType::Default));
        let _ = session.send(typed("e"));
        session.draw();
        let _ = session.send(typed("f"));
        session.reopen();
        let _ = session.send(typed("g"));
        deliver(&mut session);
        assert_eq!(session.field.text(), "defgabc");
    }

    #[test]
    fn a_pause_loses_nothing_and_takes_nothing_more() {
        let mut session = Session::new();
        session.compose("nig");
        let _ = session.send(Request::Compose {
            text: "nigh".to_owned(),
            cursor: 1,
        });
        session.input.suspend();
        assert_eq!(session.send(typed("x")), Outcome::Refused);
        for query in QUERIES {
            assert_eq!(session.input.query(session.connection, query), None);
        }
        session.reopen();
        let _ = session.send(typed("t"));
        deliver(&mut session);
        assert_eq!(session.field.text(), "night");
        assert_eq!(session.field.marked, None);
    }

    #[test]
    fn a_new_connection_to_the_same_field_loses_nothing() {
        let mut session = Session::new();
        let _ = session.send(Request::Compose {
            text: "nig".to_owned(),
            cursor: 1,
        });
        session.reopen();
        session.commit("ht");
        assert_eq!(session.field.text(), "night");
        assert_eq!(session.field.marked, None);
    }

    // --- keys, and what else changes a field ------------------------------

    #[test]
    fn an_edit_goes_to_the_field_as_it_was_just_drawn() {
        // The next frame may show no field, another field, or this one emptied.
        for (change, left) in [
            (
                (|session| session.input.focus(None)) as fn(&mut Session),
                "rally",
            ),
            (
                |session| {
                    session.input.focus(Some(KeyboardType::Default));
                    session.show(2);
                },
                "",
            ),
            (|session| session.field = Field::default(), ""),
        ] {
            let mut session = Session::new();
            session.compose("rally");
            let _ = session.send(typed("rally car"));
            let _ = session.send(Request::Key(ENTER));
            let _ = session.draw_with(change);
            assert_eq!(session.field.text(), left);
            assert!(
                session
                    .others
                    .iter()
                    .all(|(_, field)| field.text() == "rally")
            );
            assert_eq!(session.keys, []);
            assert_eq!(session.input.waiting(), 0);
        }
    }

    #[test]
    fn a_frame_that_was_not_drawn_delivers_nothing() {
        let mut session = Session::new();
        let _ = session.send(typed("a"));
        for _ in 0..2 {
            // Even right after one that was drawn.
            let drawing = Drawing::default();
            drawing.begins();
            let after = frame(&mut session, &drawing, |_| ());
            assert!(!after.drawn && after.again && !after.restart);
            assert_eq!(session.field.text(), "");
        }
        assert!(session.draw().again, "what it typed is to be drawn");
        assert_eq!(session.field.text(), "a");
        let before = session.reads.0;
        assert!(!session.draw().again);
        assert_eq!(session.reads.0, before + 1, "for the frame, and no more");
    }

    #[test]
    fn an_event_finds_the_text_typed_before_it_and_what_that_did() {
        let mut session = Session::new();
        for request in [typed("a"), Request::Key(ENTER), typed("b")] {
            let _ = session.send(request);
        }
        let mut shown = Vec::new();
        before_event(session.input.waiting(), || {
            shown.push(session.field.text());
            Some(session.draw())
        });
        // The last frame is one that shows the text.
        assert_eq!(shown, ["", "a", "ab"]);
        before_event(session.input.waiting(), || panic!("nothing is waiting"));
        // No end of them when there is no frame now, when it is not drawn, or
        // when each asks for another.
        let after = |drawn| AfterFrame {
            drawn,
            restart: false,
            again: true,
        };
        for (result, most) in [
            (None, 1),
            (Some(after(false)), 1),
            (Some(after(true)), FRAMES_BEFORE_AN_EVENT),
        ] {
            let mut asked = 0;
            before_event(1, || {
                asked += 1;
                result
            });
            assert_eq!(asked, most);
        }
    }

    #[test]
    fn a_field_that_is_back_starts_with_a_new_connection() {
        for reopened in [false, true] {
            let mut session = Session::new();
            session.compose("rally");
            session.nowhere = true;
            assert!(session.draw().restart);
            assert_eq!(session.send(typed("x")), Outcome::Refused);
            assert!(!session.draw().restart, "once");
            if reopened {
                session.reopen();
                let _ = session.send(typed("x"));
                let after = session.draw();
                assert!(!after.restart && !after.again, "not while it is gone");
            }
            session.nowhere = false;
            assert_eq!(session.draw().restart, reopened);
            assert_eq!(session.send(typed("x")), Outcome::Refused);
            session.reopen();
            assert_eq!(session.all(), typed_or_all("", "rally"));
            session.compose("s");
            session.commit("st");
            assert_eq!(session.field.text(), "rallyst");
            assert_eq!(session.all(), typed_or_all("st", "rallyst"));
        }
    }

    #[test]
    fn a_field_is_not_read_after_a_key_that_may_leave_it() {
        // The centre of a D-pad is an Enter too.
        for (code, read) in [
            (23, 0),
            (66, 0),
            (160, 0),
            (4, 0),
            (111, 0),
            (61, 0),
            (21, 1),
        ] {
            let mut session = Session::new();
            let before = session.reads.0;
            hand_on(&mut session, device_key(code, 0, '\0'));
            assert_eq!(session.reads.0 - before, read, "{code}");
        }
    }

    #[test]
    fn nothing_waits_for_a_field_that_is_gone() {
        let mut session = Session::new();
        let _ = session.send(typed("a"));
        session.nowhere = true;
        let after = session.draw();
        assert!(after.drawn && !after.again);
        assert_eq!(session.input.waiting(), 0);
        assert_eq!(session.field.text(), "");
    }

    #[test]
    fn enter_finds_the_text_typed_before_it_and_not_what_comes_after() {
        let mut session = Session::new();
        let _ = session.send(typed("rally"));
        let _ = session.send(Request::Key(ENTER));
        let _ = session.send(typed("x"));
        let after = session.draw();
        assert_eq!(session.keys, [(66, "rally".to_owned())]);
        assert_eq!(session.field.text(), "rally", "the key's frame comes first");
        // The field is not read after a key that may end its edit.
        assert_eq!(session.reads.0, session.reads.1);
        assert!(after.again, "there is more for it");
        let _ = session.draw();
        assert_eq!(session.field.text(), "rallyx");
    }

    /// An Escape that an input method had queued is an Escape, and the Back it
    /// was delivered ahead of is the only Back.
    #[test]
    fn back_is_told_from_an_escape_queued_before_it() {
        let was = |back, held| Some(EscapePress { back, held });
        let (back, escape) = (press(4, 0, '\0'), press(111, 0, '\0'));
        let mut session = Session::new();
        let _ = session.send(typed("a"));
        let _ = session.send(Request::Key(escape));
        // The frame that the native queue's key has drawn before it.
        let _ = session.draw();
        hand_on(&mut session, back);
        assert_eq!(
            session.keys,
            [(111, "a".to_owned()), (4, "a".to_owned())],
            "in their order"
        );
        assert_eq!(session.escapes, [was(false, false), was(true, false)]);
        assert_eq!(escape_press(), None, "over with the dispatch");
        // One that the input method sends itself is the system's too.
        session.draw();
        session.escapes.clear();
        let _ = session.send(Request::Key(back));
        deliver(&mut session);
        assert_eq!(session.escapes, [was(true, false)]);
        // Held; any other key; and a release.
        session.escapes.clear();
        for key in [back, escape] {
            session.key(Key {
                repeat: true,
                ..key
            });
        }
        session.key(ENTER);
        assert_eq!(session.escapes, [was(true, true), was(false, true), None]);
        let released = Dispatched::begin(Key {
            down: false,
            ..back
        });
        assert_eq!(escape_press(), None);
        drop(released);
    }

    #[test]
    fn what_follows_a_key_that_changes_the_field_is_not_for_the_next() {
        let mut session = Session::new();
        let _ = session.send(Request::Key(ENTER));
        let _ = session.send(typed("x"));
        deliver(&mut session);
        session.go_to(2, KeyboardType::Default);
        deliver(&mut session);
        assert_eq!(session.field.text(), "");
    }

    #[test]
    fn an_ended_connection_sends_no_keys() {
        for end in [
            (|session| session.go_to(2, KeyboardType::Default)) as fn(&mut Session),
            |session| session.input.focus(None),
            |session| session.input.suspend(),
            |session| {
                let _ = session.input.open();
            },
        ] {
            let mut session = Session::new();
            end(&mut session);
            assert_eq!(session.send(Request::Key(ENTER)), Outcome::Refused);
            deliver(&mut session);
            assert_eq!(session.keys, []);
        }
    }

    #[test]
    fn a_cursor_moved_by_anything_else_starts_a_new_connection() {
        let mut session = Session::new();
        session.commit("night");
        session.field.selection = 0..0;
        assert!(session.draw().restart, "the view is out of date");
        assert!(!session.draw().restart, "asked for once");
        // Until then positions are refused, and typing goes on.
        for query in QUERIES {
            assert_eq!(session.query(query), "");
        }
        for request in [
            Request::Replace {
                start: 0,
                end: 5,
                text: "might".to_owned(),
                cursor: 1,
            },
            Request::Select { start: 0, end: 5 },
        ] {
            session.ask(request);
            assert_eq!(session.field.text(), "night");
        }
        session.compose("x");
        session.compose("xy");
        session.commit("xyz");
        assert_eq!(session.field.text(), "xyznight");
        // Composing nothing leaves what was selected meanwhile.
        session.field.selection = 3..8;
        let _ = session.draw();
        session.compose("");
        assert_eq!(session.field.text(), "xyznight");
        session.field.selection = 3..3;
        let _ = session.draw();
        session.reopen();
        session.commit("a");
        assert_eq!(session.field.text(), "xyzanight");
        assert_eq!(session.all(), typed_or_all("a", "xyzanight"));
    }

    #[test]
    fn a_text_changed_by_anything_else_ends_the_connection() {
        let compose = |text: &str| Request::Compose {
            text: text.to_owned(),
            cursor: 1,
        };
        let whole = || Request::ComposeRegion { start: 0, end: 5 };
        // Requests of an input method whose view is out of date.
        let late = [
            vec![typed("rally")],
            vec![compose("rally car")],
            vec![Request::FinishComposing, typed("rally")],
            vec![compose(""), typed("rally")],
            vec![whole(), typed("rally")],
        ];
        for (late, (blind, queued)) in late.iter().flat_map(|late| {
            [(false, false), (false, true), (true, false), (true, true)].map(|how| (late, how))
        }) {
            for composing in [false, true] {
                let mut session = Session::new();
                if composing {
                    session.compose("rally");
                } else {
                    session.commit("rally");
                }
                if blind {
                    session.field.selection = 0..0;
                    assert!(session.draw().restart);
                }
                if queued {
                    for request in late.clone() {
                        let _ = session.send(request);
                    }
                }
                let after = session.draw_with(|session| session.field = Field::default());
                assert!(after.restart, "the input method starts over");
                assert_eq!(session.field.text(), "");
                for request in late.clone() {
                    // A request on an ended connection.
                    assert_eq!(session.send(request), Outcome::Refused);
                    let _ = session.draw();
                    assert_eq!(session.field.text(), "");
                }
                // An ended connection answers nothing, and a new one starts empty.
                assert_eq!(session.input.surrounding(session.connection, 9, 9), None);
                session.reopen();
                assert_eq!(session.all(), "");
                session.compose("n");
                session.commit("new");
                assert_eq!(session.field.text(), "new");
                assert_eq!(session.all(), "new");
            }
        }
    }

    /// A key of the device's own.
    fn device_key(code: i32, meta: i32, unicode: char) -> Key {
        Key {
            device: 0,
            code,
            down: true,
            meta,
            unicode: u32::from(unicode),
            repeat: false,
            accent: 0,
            plain: 0,
        }
    }

    #[test]
    fn a_key_that_types_is_no_change_by_something_else() {
        let mut session = Session::new();
        session.commit("ab");
        for (code, character) in [(31, 'c'), (62, ' '), (8, '1')] {
            hand_on(&mut session, device_key(code, 0, character));
            // What the input method asks for meanwhile arrives, and one new
            // connection does for all the keys.
            let _ = session.send(typed("x"));
            let after = session.draw();
            assert_eq!(after.restart, character == 'c', "once");
        }
        assert_eq!(session.field.text(), "abcx x1x");
        session.reopen();
        session.commit("y");
        assert_eq!(session.all(), typed_or_all("y", "abcx x1xy"));
        // Any number of keys, a held one say, need one connection.
        for asked in [1, 0] {
            let restarts = (0..20).filter(|_| {
                hand_on(&mut session, device_key(31, 0, 'c'));
                let restart = session.draw().restart;
                if restart {
                    session.reopen();
                }
                restart
            });
            assert_eq!(restarts.count(), asked);
        }
        session.input.suspend();
        hand_on(&mut session, device_key(31, 0, 'c'));
        session.field = Field::default();
        assert!(!session.draw().restart, "there is none to start over");
    }

    /// An input method that composes a word and offers one for it. It has its own
    /// idea of the word, until it is told of another connection.
    struct Typist {
        word: String,
        told: usize,
    }

    impl Typist {
        fn new() -> Self {
            Typist {
                word: String::new(),
                told: 0,
            }
        }

        /// A frame, and another connection when that asks for one.
        fn frame(&mut self, session: &mut Session) {
            if session.draw().restart {
                session.reopen();
                self.told += 1;
                self.word = session
                    .query(Query::BeforeCursor(64))
                    .rsplit(' ')
                    .next()
                    .unwrap()
                    .to_owned();
                if text_is_known() && !self.word.is_empty() {
                    // Of text that stands there it marks the word before it goes on with
                    // it, as in Android's own fields; else it would be there twice.
                    let end = i32::try_from(session.input.selection.start).unwrap();
                    let start = end - i32::try_from(self.word.encode_utf16().count()).unwrap();
                    let _ = session.send(Request::ComposeRegion { start, end });
                }
            }
        }

        fn types(&mut self, session: &mut Session, letter: char) {
            self.word.push(letter);
            let taken = session.send(Request::Compose {
                text: self.word.clone(),
                cursor: 1,
            });
            assert_ne!(taken, Outcome::Refused);
        }

        /// It offers the word with a capital, and longer.
        fn picks(&mut self, session: &mut Session) {
            let mut letters = self.word.chars();
            let first = letters.next().unwrap().to_uppercase();
            let word = format!("{first}{}lo ", letters.as_str());
            assert_ne!(session.send(typed(&word)), Outcome::Refused);
            self.word.clear();
        }
    }

    /// Text, and what Ctrl+A and Backspace on the device's own keyboard make of it.
    fn emptied(session: &mut Session, typist: &mut Typist, composing: bool, frames: [bool; 2]) {
        const CTRL: i32 = 0x1000;
        for letter in "rally".chars() {
            typist.types(session, letter);
            typist.frame(session);
        }
        if !composing {
            assert_ne!(session.send(typed("rally ")), Outcome::Refused);
            typist.word.clear();
            typist.frame(session);
        }
        session.acts = |field, key| match key.code {
            29 => field.selection = 0..field.text.len(),
            _ => {
                field.replace(None, "");
            }
        };
        for (key, frame) in [device_key(29, CTRL, '\0'), device_key(67, 0, '\0')]
            .into_iter()
            .zip(frames)
        {
            hand_on(session, key);
            if frame {
                typist.frame(session);
            }
        }
        assert_eq!(session.field.text(), "");
    }

    #[test]
    fn a_word_begun_after_a_key_is_whole() {
        // Whether a frame comes between the two keys, and before the first letter.
        for (composing, frames) in [
            (false, [true, true]),
            (false, [false, true]),
            (false, [true, false]),
            (false, [false, false]),
            (true, [true, true]),
            (true, [false, true]),
            (true, [true, false]),
        ] {
            let (mut session, mut typist) = (Session::new(), Typist::new());
            emptied(&mut session, &mut typist, composing, frames);
            for letter in "hel".chars() {
                typist.types(&mut session, letter);
                typist.frame(&mut session);
            }
            let (word, field) = (typist.word.clone(), session.field.text());
            typist.picks(&mut session);
            typist.frame(&mut session);
            let after = session.field.text();
            assert_eq!(
                (word.as_str(), field.as_str(), after.as_str()),
                ("hel", "hel", "Hello "),
                "the word, the field, and the field with a suggestion; \
                 composing: {composing}, frames: {frames:?}"
            );
            // And it is up to date by the next word.
            let _ = session.draw();
            assert!(!session.input.blind && !session.input.stale);
        }
    }

    #[test]
    fn two_keyboards_by_turns_type_each_letter_once() {
        let (mut session, mut typist) = (Session::new(), Typist::new());
        for (at, letter) in "qwertyuiop".chars().enumerate() {
            if at % 2 == 0 {
                hand_on(&mut session, device_key(29, 0, letter));
            } else {
                typist.types(&mut session, letter);
            }
            typist.frame(&mut session);
        }
        assert_eq!(session.field.text(), "qwertyuiop");
        // Once for every change from the screen to the device's own keyboard.
        assert_eq!(typist.told, 4);
    }

    #[test]
    fn a_word_begun_after_a_key_is_finished_first() {
        let begun = || {
            let mut session = Session::new();
            session.commit("a");
            hand_on(&mut session, device_key(62, 0, ' '));
            for text in ["h", "he"] {
                session.compose(text);
            }
            session
        };
        let compose = |text: &str| Request::Compose {
            text: text.to_owned(),
            cursor: 1,
        };
        for (last, text) in [
            (typed("hello"), "a hello"),
            (Request::FinishComposing, "a he"),
            (compose(""), "a "),
        ] {
            let mut session = begun();
            let _ = session.send(compose("he"));
            assert!(!session.draw().restart);
            let _ = session.send(last);
            assert!(session.draw().restart);
            assert_eq!(session.field.text(), text);
        }
        // Or something other than the input method goes on.
        let mut session = begun();
        session.field.selection = 1..1;
        assert!(session.draw().restart);
        let mut session = begun();
        hand_on(&mut session, device_key(8, 0, '1'));
        assert!(session.draw().restart);
        assert_eq!(session.field.text(), "a he1");
    }

    #[test]
    fn every_way_of_ending_a_word_ends_it() {
        let compose = |text: &str| Request::Compose {
            text: text.to_owned(),
            cursor: 1,
        };
        let backspace = || Request::DeleteKey { forward: false };
        let before = |before| Request::Delete { before, after: 0 };
        let code_points = |before| Request::DeleteCodePoints { before, after: 0 };
        for (ways, text) in [
            (vec![Request::FinishComposing], "one helw"),
            // An empty region.
            (
                vec![Request::ComposeRegion { start: 3, end: 3 }],
                "one helw",
            ),
            (vec![typed("hel")], "one helw"),
            // Enter.
            (vec![typed("\n")], "one helw"),
            (vec![compose("")], "one w"),
            (vec![backspace(), backspace(), backspace()], "one w"),
            (vec![Request::FinishComposing, before(3)], "one w"),
            (vec![Request::FinishComposing, code_points(3)], "one w"),
        ] {
            for frames in [false, true] {
                let mut session = Session::new();
                session.commit("one");
                hand_on(&mut session, device_key(62, 0, ' '));
                let _ = session.send(compose("hel"));
                assert!(!session.draw().restart, "a word is under way");
                let mut restarts = 0;
                for way in ways.clone() {
                    let _ = session.send(way);
                    if frames {
                        restarts += usize::from(session.draw().restart);
                    }
                }
                restarts += usize::from(session.draw().restart);
                restarts += usize::from(session.draw().restart);
                assert_eq!(restarts, 1, "{ways:?}");
                let _ = session.send(compose("w"));
                let _ = session.draw();
                assert_eq!(session.field.text(), text, "{ways:?}");
            }
        }
    }

    #[test]
    fn a_region_elsewhere_ends_the_word_before_it() {
        const CTRL: i32 = 0x1000;
        let moves: [fn(&mut Session); 3] = [
            |session| {
                session.acts = |field, _| field.selection = 0..0;
                hand_on(session, device_key(21, CTRL, '\0'));
            },
            |session| {
                session.field.selection = 1..1;
                assert!(session.draw().restart);
            },
            |session| hand_on(session, device_key(8, 0, '1')),
        ];
        for moves in moves {
            for frame in [false, true] {
                let mut session = Session::new();
                session.commit("one ");
                session.compose("two");
                moves(&mut session);
                if frame {
                    let _ = session.draw();
                }
                let before = session.field.text();
                let _ = session.send(Request::ComposeRegion { start: 0, end: 3 });
                for composing in [true, false] {
                    let text = "ones".to_owned();
                    let _ = session.send(if composing {
                        Request::Compose { text, cursor: 1 }
                    } else {
                        Request::Commit { text, cursor: 1 }
                    });
                    let _ = session.draw();
                    assert_eq!(session.field.text(), before);
                }
            }
        }
    }

    #[test]
    fn a_word_whose_place_is_not_known_waits_for_nothing() {
        let mut session = Session::new();
        session.commit("one two");
        hand_on(&mut session, device_key(62, 0, ' '));
        let _ = session.send(Request::ComposeRegion { start: 4, end: 7 });
        let mut restarts = Vec::new();
        for text in ["twos", "twoso", "twosom"] {
            let _ = session.send(Request::Compose {
                text: text.to_owned(),
                cursor: 1,
            });
            restarts.push(session.draw().restart);
        }
        assert_eq!(restarts, [true, false, false]);
        assert_eq!(session.field.text(), "one two ");
    }

    #[test]
    fn a_word_that_is_deleted_whole_is_over_wherever_the_deletion_goes() {
        let mut session = Session::new();
        session.compose("a");
        let _ = session.send(Request::DeleteKey { forward: false });
        // The cursor is elsewhere by the time.
        assert!(
            session
                .draw_with(|session| session.field.selection = 0..0)
                .restart
        );
        session.compose("b");
        assert_eq!(session.field.text(), "ba");
    }

    #[test]
    fn a_word_is_of_one_field() {
        // The other field's connection is open before that field is drawn, or after.
        for early in [false, true] {
            let mut session = Session::new();
            session.others.push((2, Field::holding("abcdef", 6..6)));
            session.compose("two");
            session.input.focus(Some(KeyboardType::Default));
            if early {
                session.reopen();
            }
            session.show(2);
            // The early one began without the field's text, where there is one to tell.
            let owed = session.draw().restart;
            assert_eq!(owed, early && text_is_known());
            if !early {
                session.reopen();
            }
            session.field.selection = 0..0;
            // Asked for once.
            assert_eq!(session.draw().restart, !owed);
            session.compose("x");
            assert_eq!(session.field.text(), "xabcdef");
        }
    }

    #[test]
    fn a_new_connection_leaves_no_mark_of_the_word_before_it() {
        let mut session = Session::new();
        session.compose("two");
        session.field.text.push(u16::from(b'x'));
        assert!(session.draw().restart);
        session.reopen();
        let _ = session.draw();
        assert_eq!(session.field.marked, None);
        assert_eq!(session.field.text(), "twox");
    }

    #[test]
    fn a_word_keeps_its_place_only_for_what_a_key_did() {
        // The cursor moves into the word, and then a key types there.
        let mut session = Session::new();
        session.compose("rally");
        session.field.selection = 2..2;
        hand_on(&mut session, device_key(62, 0, ' '));
        let _ = session.send(Request::Compose {
            text: "rallye".to_owned(),
            cursor: 1,
        });
        assert!(session.draw().restart);
        assert_eq!(session.field.text(), "ra lly");
    }

    #[test]
    fn without_a_connection_none_is_given_in_its_place() {
        let mut session = Session::new();
        session.commit("a");
        hand_on(&mut session, device_key(62, 0, ' '));
        session.input.suspend();
        assert!(!session.draw().restart);
        session.reopen();
        assert!(!session.draw().restart);
    }

    #[test]
    fn a_region_whose_place_is_not_known_takes_no_text() {
        // The key's frame, or the cursor moved by something else.
        for (by_key, frame) in [(true, false), (true, true), (false, true)] {
            for composed in [false, true] {
                let mut session = Session::new();
                session.commit("one twoo");
                session.acts = |field, _| {
                    field.replace(Some(7..8), "");
                };
                if by_key {
                    hand_on(&mut session, device_key(67, 0, '\0'));
                } else {
                    session.field.selection = 3..3;
                }
                let mut restarts = frame && session.draw().restart;
                let before = session.field.text();
                let region = Request::ComposeRegion { start: 4, end: 7 };
                assert_eq!(session.send(region), Outcome::Queued);
                if composed {
                    let _ = session.send(Request::Compose {
                        text: "twos".to_owned(),
                        cursor: 1,
                    });
                }
                let _ = session.send(typed("twos"));
                for _ in 0..2 {
                    let again = session.draw().restart;
                    assert!(!(restarts && again), "once");
                    restarts |= again;
                }
                assert!(restarts);
                assert_eq!(session.field.text(), before, "{by_key} {frame}");
                session.reopen();
                session.commit("s");
                assert_eq!(session.field.text().len(), before.len() + 1);
            }
        }
    }

    #[test]
    fn a_key_typed_behind_a_composition_leaves_it() {
        for (code, character) in [(62, ' '), (8, '1')] {
            let mut session = Session::new();
            session.commit("a");
            session.compose("nig");
            hand_on(&mut session, device_key(code, 0, character));
            let _ = session.send(Request::Compose {
                text: "nigh".to_owned(),
                cursor: 1,
            });
            assert!(session.draw().restart);
            let _ = session.send(typed("night"));
            assert!(!session.draw().restart, "once");
            assert_eq!(session.field.text(), format!("anight{character}"));
        }
    }

    #[test]
    fn a_paste_or_an_undo_ends_the_composition_and_not_the_connection() {
        const CTRL: i32 = 0x1000;
        let paste = |field: &mut Field, _: Key| {
            field.replace(None, "pasted");
        };
        let undo = |field: &mut Field, _: Key| *field = Field::holding("b", 1..1);
        for (code, acts, left) in [
            (50, paste as fn(&mut Field, Key), "bnigpasted"),
            (54, undo as fn(&mut Field, Key), "b"),
        ] {
            for composing in [false, true] {
                let mut session = Session::new();
                session.commit("b");
                if composing {
                    session.compose("nig");
                } else {
                    session.commit("nig");
                }
                session.acts = acts;
                hand_on(&mut session, device_key(code, CTRL, '\0'));
                assert_eq!(session.field.text(), left);
                let _ = session.send(if composing {
                    typed("night")
                } else {
                    typed("x")
                });
                assert!(session.draw().restart);
                let after = if composing { "" } else { "x" };
                assert_eq!(session.field.text(), format!("{left}{after}"));
                let _ = session.send(typed("y"));
                assert!(!session.draw().restart, "once");
                assert_eq!(session.field.text(), format!("{left}{after}y"));
            }
        }
    }

    #[test]
    fn a_key_that_changes_the_text_drops_a_waiting_region() {
        const CTRL: i32 = 0x1000;
        // Ctrl and Backspace, behind "two".
        let erase = device_key(67, CTRL, '\0');
        for through_connection in [true, false] {
            for same_frame in [true, false] {
                let mut session = Session::new();
                session.commit("one two three four");
                session.ask(Request::Select { start: 7, end: 7 });
                session.acts = |field, _| {
                    field.replace(Some(4..7), "");
                };
                let compose = Request::Compose {
                    text: "rally".to_owned(),
                    cursor: 1,
                };
                if through_connection {
                    let _ = session.send(Request::Key(erase));
                }
                // "three"
                let _ = session.send(Request::ComposeRegion { start: 8, end: 13 });
                if !through_connection {
                    hand_on(&mut session, erase);
                }
                if same_frame {
                    let _ = session.send(compose.clone());
                }
                let restarts = [session.draw().restart, session.draw().restart];
                assert!(restarts.contains(&true), "the view is out of date");
                if !same_frame {
                    let _ = session.send(compose);
                    let _ = session.draw();
                }
                assert_eq!(
                    session.field.text(),
                    "one  three four",
                    "{through_connection} {same_frame}"
                );
                session.reopen();
                session.commit("x");
                assert_eq!(session.field.text(), "one x three four");
            }
        }
    }

    #[test]
    fn a_change_that_a_key_brings_about_later_is_one_by_something_else() {
        let mut session = Session::new();
        session.commit("rally");
        hand_on(&mut session, ENTER);
        let after = session.draw_with(|session| session.field = Field::default());
        assert!(after.restart);
        assert_eq!(session.send(typed("rally")), Outcome::Refused);
    }

    #[test]
    fn a_region_takes_text_only_while_its_place_is_known() {
        let compose = |text: &str| Request::Compose {
            text: text.to_owned(),
            cursor: 1,
        };
        for (at, first, region, text, tap, left) in [
            (
                2,
                Request::Select { start: 5, end: 5 },
                (3, 5),
                "XX",
                4,
                "abcde",
            ),
            (5, typed("X"), (3, 6), "Y", 2, "abXcde"),
        ] {
            let mut session = Session::new();
            session.commit("abcde");
            session.ask(Request::Select { start: at, end: at });
            for request in [
                first,
                Request::ComposeRegion {
                    start: region.0,
                    end: region.1,
                },
                compose(text),
            ] {
                let _ = session.send(request);
            }
            let _ = session.draw_with(|session| session.field.selection = tap..tap);
            assert_eq!(session.field.text(), left);
        }
    }

    /// Whatever is asked in the frame in which something else moves the cursor,
    /// only text that was composed or taken into the composition goes.
    #[test]
    fn a_moved_cursor_leaves_other_text_alone() {
        const TEXT: &str = "abcdefgh";
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |below: i32| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            i32::try_from(state % u64::try_from(below).unwrap()).unwrap()
        };
        for _ in 0..20_000 {
            let mut session = Session::new();
            session.commit(TEXT);
            // Every character is there once, which tells them apart.
            let mut fresh = 0x4e00;
            let mut new = |length: i32| -> String {
                (0..length)
                    .map(|_| {
                        fresh += 1;
                        char::from_u32(fresh).unwrap()
                    })
                    .collect()
            };
            let mut mine = String::new();
            for step in 0..next(3) + next(6) {
                let (start, end) = (next(10), next(10));
                let cursor = next(4) - 1;
                let request = match next(6) {
                    0 | 1 => Request::Compose {
                        text: new(next(3)),
                        cursor,
                    },
                    2 => {
                        let view = session.input.view.clone();
                        let at = |position: i32| usize::try_from(position).unwrap().min(view.len());
                        let taken = &view[at(start.min(end))..at(start.max(end))];
                        mine.push_str(&String::from_utf16(taken).unwrap());
                        Request::ComposeRegion { start, end }
                    }
                    3 => Request::Select { start, end: start },
                    4 => Request::FinishComposing,
                    _ => Request::Commit {
                        text: new(1),
                        cursor,
                    },
                };
                if step < 2 {
                    session.ask(request);
                } else {
                    let _ = session.send(request);
                }
            }
            if let Word::At(place) = session.input.word.clone() {
                mine.push_str(&String::from_utf16(&session.field.text[place]).unwrap());
            }
            let before = session.field.text();
            let at = usize::try_from(next(12))
                .unwrap()
                .min(session.field.text.len());
            let told = next(2) == 0;
            let _ = session.draw_with(|session| {
                session.field.selection = at..at;
                if told {
                    session.input.focus(Some(KeyboardType::Default));
                }
            });
            let after = session.field.text();
            let others = |text: &str, of: &str| -> String {
                let kept = |character: &char| of.contains(*character) && !mine.contains(*character);
                text.chars().filter(kept).collect()
            };
            assert_eq!(
                others(&after, &before),
                others(&before, &before),
                "{before} {after}"
            );
        }
    }

    /// Numbers that look random, the same in every run.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 % u64::try_from(limit).unwrap()).unwrap()
        }

        fn one_in(&mut self, times: usize) -> bool {
            self.below(times) == 0
        }

        fn position(&mut self) -> i32 {
            i32::try_from(self.below(8)).unwrap()
        }
    }

    /// An input method as Android's documents have it, and the user of both
    /// keyboards. Every character it types is there once, which tells them apart.
    struct Writer {
        session: Session,
        fresh: u32,
        /// The composing text, by its own account; it may be of text it has marked.
        word: String,
        /// Whether it has one, by what it has asked for.
        composes: bool,
        /// What was composing text at any time since the last frame.
        own: String,
        /// More than the composing text may go with the next frame.
        deletes: bool,
        /// It is to be given another connection, and nothing has happened since
        /// that would want one more.
        owed: Option<bool>,
        log: Vec<String>,
    }

    impl Writer {
        fn new(dice: &mut Dice) -> Self {
            Writer::telling(text_is_known(), dice)
        }

        fn telling(tells: bool, dice: &mut Dice) -> Self {
            let text = &"ABCDEFGH"[..dice.below(9)];
            let at = dice.below(text.len() + 1);
            Writer {
                session: Session::telling(
                    tells,
                    KeyboardType::Default,
                    Field::holding(text, at..at),
                ),
                fresh: 0x4e00,
                word: String::new(),
                composes: false,
                own: String::new(),
                deletes: false,
                owed: None,
                log: vec![format!("{text} {at}")],
            }
        }

        fn new_text(&mut self, length: usize) -> String {
            let first = self.fresh + 1;
            self.fresh += u32::try_from(length).unwrap();
            (first..=self.fresh).filter_map(char::from_u32).collect()
        }

        fn asks(&mut self, request: Request) {
            self.log.push(format!("{request:?}"));
            let _ = self.session.send(request);
        }

        fn composes(&mut self, text: String, cursor: i32) {
            self.composes = !text.is_empty();
            self.word.clone_from(&text);
            self.own.push_str(&text);
            self.asks(Request::Compose { text, cursor });
        }

        fn ends_its_word(&mut self) {
            self.composes = false;
            self.word.clear();
        }

        fn marks(&mut self, start: i32, end: i32) {
            let view = &self.session.input.view;
            let at = |position: i32| usize::try_from(position).unwrap().min(view.len());
            let (from, to) = (at(start.min(end)), at(start.max(end)));
            self.word = String::from_utf16(&view[from..to]).unwrap();
            self.own.push_str(&self.word);
            self.composes = start != end;
            self.asks(Request::ComposeRegion { start, end });
        }

        fn presses(&mut self, code: i32, meta: i32, character: char) {
            self.log.push(format!("key {code} {meta} {character:?}"));
            self.owed = self.owed.map(|_| true);
            self.deletes = true;
            self.session.acts = |field, key| {
                let (at, end) = (field.selection.clone(), field.text.len());
                match (key.code, key.meta) {
                    (29, 0x1000) => field.selection = 0..end,
                    (50, 0x1000) => {
                        field.replace(None, "+-");
                    }
                    (54, 0x1000) => *field = Field::holding("WXYZ", 2..2),
                    (67, _) if at.is_empty() => {
                        field.replace(Some(at.start.saturating_sub(1)..at.start), "");
                    }
                    (112, _) if at.is_empty() => {
                        field.replace(Some(at.start..end.min(at.start + 1)), "");
                    }
                    (67 | 112, _) => {
                        field.replace(None, "");
                    }
                    (21, _) => field.selection = at.start.saturating_sub(1)..at.start,
                    (22, _) => field.selection = at.end..end.min(at.end + 1),
                    _ => {}
                }
                if matches!(key.code, 21 | 22) {
                    let at = if key.code == 21 {
                        field.selection.start
                    } else {
                        field.selection.end
                    };
                    field.selection = at..at;
                }
            };
            hand_on(&mut self.session, device_key(code, meta, character));
        }

        /// Any key of the device's own keyboard.
        fn presses_any(&mut self, dice: &mut Dice) {
            match dice.below(10) {
                0 | 1 => {
                    let letter = self.new_text(1).chars().next().unwrap();
                    self.presses(30, 0, letter);
                }
                2 => self.presses(62, 0, ' '),
                key => {
                    let (code, meta) = [
                        (67, 0),
                        (112, 0),
                        (21, 0),
                        (22, 0),
                        (29, 0x1000),
                        (50, 0x1000),
                        (54, 0x1000),
                    ][key - 3];
                    self.presses(code, meta, '\0');
                }
            }
        }

        fn is_told(&mut self) {
            self.log.push("another connection".to_owned());
            self.session.reopen();
            self.owed = None;
            self.ends_its_word();
        }

        fn frame(&mut self) {
            self.log.push("frame".to_owned());
            let before = self.session.field.text();
            let selected = !self.session.field.selection.is_empty();
            let restart = self.session.draw().restart;
            assert!(!restart || self.owed != Some(false), "asked for once");
            if restart {
                self.owed = Some(false);
            }
            let after = self.session.field.text();
            if !std::mem::take(&mut self.deletes) && !selected {
                for character in before.chars().filter(|one| !self.own.contains(*one)) {
                    assert!(after.contains(character), "{before} {after}");
                }
            }
            self.own.clone_from(&self.word);
            self.log
                .push(format!("  {after} {:?}", self.session.field.selection));
        }

        /// Frames, and nothing else meanwhile: whatever waits has come.
        fn rests(&mut self) {
            for _ in 0..3 {
                self.frame();
            }
            let input = &self.session.input;
            assert_eq!(input.waiting(), 0);
            if !self.composes {
                assert!(!input.live || !input.stale, "no word is under way");
            }
            if input.blind && input.live && !input.stale {
                assert!(self.owed.is_some(), "it is given another connection");
            }
        }

        /// Anything an input method, a person or the app may do.
        fn does_anything(&mut self, dice: &mut Dice) {
            let cursor = dice.position() - 1;
            let (start, end) = (dice.position(), dice.position());
            match dice.below(25) {
                0..=2 => {
                    let mut text = self.word.clone();
                    text.push_str(&self.new_text(1));
                    self.composes(text, cursor);
                }
                3 => {
                    let text = self.new_text(3);
                    self.composes(text, 1);
                }
                4 => self.composes(String::new(), 1),
                5 | 6 => {
                    let text = self.word.clone() + &self.new_text(1);
                    self.ends_its_word();
                    self.asks(Request::Commit { text, cursor });
                }
                7 => {
                    self.ends_its_word();
                    self.asks(typed(""));
                }
                8 => {
                    self.ends_its_word();
                    self.asks(Request::FinishComposing);
                }
                9 | 10 => self.marks(start, end),
                11 => self.marks(start, start),
                12 => self.asks(Request::Select { start, end: start }),
                13 => {
                    self.deletes = true;
                    self.asks(Request::DeleteKey {
                        forward: dice.one_in(3),
                    });
                }
                14 => {
                    self.deletes = true;
                    self.asks(Request::Delete {
                        before: start / 3,
                        after: end / 5,
                    });
                }
                15 => {
                    self.deletes = true;
                    self.asks(Request::DeleteCodePoints {
                        before: start / 3,
                        after: end / 5,
                    });
                }
                16 => {
                    self.ends_its_word();
                    self.deletes = true;
                    let text = self.new_text(1);
                    self.asks(Request::Replace {
                        start,
                        end,
                        text,
                        cursor,
                    });
                }
                17 | 18 => self.presses_any(dice),
                19 => {
                    let at = dice.below(9).min(self.session.field.text.len());
                    self.log.push(format!("tap {at}"));
                    self.owed = self.owed.map(|_| true);
                    self.session.field.selection = at..at;
                    if dice.one_in(2) {
                        // As the app does, which opens another connection for it.
                        self.session.input.focus(Some(KeyboardType::Default));
                        self.owed = Some(true);
                    }
                }
                20 => {
                    self.log.push("the app changes the text".to_owned());
                    self.owed = self.owed.map(|_| true);
                    self.deletes = true;
                    self.session.field = Field::holding("QRST", 2..2);
                }
                21 => self.is_told(),
                22 => {
                    self.log.push("left".to_owned());
                    self.session.input.suspend();
                    let owed = self.session.input.restart;
                    assert!(!self.session.draw().restart || owed, "there is none");
                    self.deletes = true;
                    self.is_told();
                }
                23 => {
                    self.log.push("the field is away".to_owned());
                    for nowhere in [true, false] {
                        self.session.nowhere = nowhere;
                        self.owed = self.owed.map(|_| true);
                        self.deletes = true;
                        self.frame();
                    }
                }
                _ => self.frame(),
            }
            if dice.one_in(2) {
                self.frame();
            }
            if self.owed.is_some() && dice.one_in(3) {
                self.is_told();
            }
        }

        /// A letter typed on the screen; by a slip another one first, taken back in
        /// one of the ways there are.
        fn types(&mut self, dice: &mut Dice, letter: char, composing: bool) {
            for (character, slip) in [('x', true), (letter, false)] {
                if slip && !dice.one_in(4) {
                    continue;
                }
                if composing {
                    let text = self.word.clone() + &character.to_string();
                    self.composes(text, 1);
                } else {
                    self.asks(typed(&character.to_string()));
                }
                self.may_draw(dice);
                if !slip {
                    continue;
                }
                match dice.below(4) {
                    0 if !self.word.is_empty() => {
                        self.word.pop();
                        self.composes(self.word.clone(), 1);
                    }
                    1 | 2 => {
                        self.ends_its_word();
                        self.asks(Request::FinishComposing);
                        self.may_draw(dice);
                        self.asks(if dice.one_in(2) {
                            Request::Delete {
                                before: 1,
                                after: 0,
                            }
                        } else {
                            Request::DeleteCodePoints {
                                before: 1,
                                after: 0,
                            }
                        });
                    }
                    _ => {
                        self.word.pop();
                        self.composes = !self.word.is_empty();
                        self.asks(Request::DeleteKey { forward: false });
                    }
                }
                self.may_draw(dice);
            }
        }

        fn may_draw(&mut self, dice: &mut Dice) {
            if dice.one_in(3) {
                return;
            }
            self.deletes = true;
            self.frame();
            if self.owed.is_some() && dice.one_in(2) {
                self.is_told();
            }
        }

        /// The last key of the device's own keyboard, and then a word on the screen.
        fn writes_a_word(&mut self, dice: &mut Dice) {
            self.rests();
            if self.owed.is_some() || !self.session.input.live {
                self.is_told();
            }
            if dice.one_in(2) {
                let text = self.new_text(2);
                self.composes(text, 1);
                self.rests();
            }
            self.presses_any(dice);
            // One that was composing is told before it goes on. Another need not be.
            if self.composes || dice.one_in(2) {
                self.frame();
                if self.owed.is_some() && (self.composes || dice.one_in(2)) {
                    self.is_told();
                }
            }
            if self.composes {
                self.ends_its_word();
                self.asks(Request::FinishComposing);
                self.frame();
            }
            let field = &self.session.field;
            let (front, behind) = (
                String::from_utf16(&field.text[..field.selection.start]).unwrap(),
                String::from_utf16(&field.text[field.selection.end..]).unwrap(),
            );
            self.log.push("-- the word".to_owned());
            let composing = !dice.one_in(4);
            for letter in "hello".chars() {
                self.types(dice, letter, composing);
                if composing && dice.one_in(8) {
                    // It ends the word, and begins another right behind it.
                    self.ends_its_word();
                    self.asks(if dice.one_in(2) {
                        Request::ComposeRegion { start: 3, end: 3 }
                    } else {
                        Request::FinishComposing
                    });
                    self.may_draw(dice);
                }
            }
            let text = std::mem::take(&mut self.word) + " ";
            self.ends_its_word();
            self.asks(typed(&text));
            self.deletes = true;
            self.rests();
            assert_eq!(self.session.field.text(), format!("{front}hello {behind}"));
        }
    }

    /// Whatever went before, and whenever frames and connections come: a word that
    /// is typed after the last key of the device's own keyboard is whole; it leaves
    /// other text alone; and another connection comes when no word is under way.
    #[test]
    fn a_word_is_whole_whatever_went_before() {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        for round in 0..100_000 {
            let mut writer = Writer::new(&mut dice);
            let steps = dice.below(12);
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for _ in 0..steps {
                    writer.does_anything(&mut dice);
                }
                writer.writes_a_word(&mut dice);
            }));
            assert!(done.is_ok(), "round {round}:\n{}", writer.log.join("\n"));
        }
    }

    #[test]
    fn a_text_changed_as_its_field_gets_focus_again_ends_the_connection() {
        let mut session = Session::new();
        session.compose("rally");
        let after = session.draw_with(|session| {
            session.field = Field::default();
            session.input.focus(Some(KeyboardType::Default));
        });
        assert!(after.restart);
        assert_eq!(session.send(typed("rally")), Outcome::Refused);
        session.reopen();
        session.commit("n");
        assert_eq!(session.field.text(), "n");
    }

    #[test]
    fn a_composition_goes_on_after_a_tap_in_its_field() {
        const WORD: &str = "\u{306b}\u{307b}\u{3093}";
        const LONGER: &str = "\u{306b}\u{307b}\u{3093}\u{3054}";
        const PICKED: &str = "\u{65e5}\u{672c}\u{8a9e}";
        let compose = |text: &str, cursor| Request::Compose {
            text: text.to_owned(),
            cursor,
        };
        // As it was composed: plainly, with the cursor before it, from text that
        // was there, and that one not delivered before the tap shows.
        for how in 0..4 {
            // Where the tap puts the cursor, and whether the app tells of it.
            for (at, told) in (0..=5).flat_map(|at| [(at, false), (at, true)]) {
                let mut session = Session::on(KeyboardType::Default, Field::default());
                session.commit("ab");
                session.ask(Request::Select { start: 1, end: 1 });
                let region = Request::ComposeRegion { start: 1, end: 4 };
                match how {
                    0 => session.ask(compose(WORD, 1)),
                    1 => session.ask(compose(WORD, 0)),
                    2 => {
                        session.commit(WORD);
                        session.ask(region);
                    }
                    _ => {
                        session.commit(WORD);
                        let _ = session.send(region);
                    }
                }
                let mut tap = |session: &mut Session| {
                    session.field.selection = at..at;
                    if told {
                        session.input.focus(Some(KeyboardType::Default));
                    }
                };
                let _ = session.draw_with(&mut tap);
                assert_eq!(session.field.text(), format!("a{WORD}b"));
                let _ = session.send(compose(LONGER, 1));
                let _ = session.draw();
                assert_eq!(session.field.text(), format!("a{LONGER}b"), "{how} {at}");
                let _ = session.draw_with(&mut tap);
                let _ = session.send(typed(PICKED));
                let _ = session.draw();
                assert_eq!(session.field.text(), format!("a{PICKED}b"), "{how} {at}");
                // Then a new connection, and a new word at the cursor.
                session.reopen();
                session.compose("c");
                session.commit("cd");
                assert_eq!(session.field.text(), format!("a{PICKED}cdb"));
            }
        }
    }

    #[test]
    fn an_edit_queued_before_such_a_change_goes_by_the_field() {
        let mut session = Session::new();
        session.commit("night");
        let _ = session.send(Request::Replace {
            start: 0,
            end: 5,
            text: "might".to_owned(),
            cursor: 1,
        });
        let _ = session.send(Request::Delete {
            before: 1,
            after: 0,
        });
        session.field.selection = 3..3;
        assert!(session.draw().restart);
        assert_eq!(session.field.text(), "niht", "nothing by position");
    }

    #[test]
    fn a_connection_comes_with_its_own_fields_options() {
        let mut input = TextInput::<u32>::new();
        assert_eq!(input.open(), None, "no field yet");
        let mut before = 0;
        for keyboard in [
            KeyboardType::EmailAddress,
            KeyboardType::Password,
            KeyboardType::Default,
        ] {
            input.focus(Some(keyboard));
            let opened = input.open().unwrap();
            assert_eq!(opened.options, editor_options(keyboard));
            input.suspend();
            let back = input.open().expect("the field still has focus");
            assert_eq!(back.options, opened.options);
            assert!(before < opened.connection && opened.connection < back.connection);
            before = back.connection;
        }
        input.focus(None);
        assert_eq!(input.open(), None);
    }

    #[test]
    fn the_text_around_the_cursor_is_of_one_moment() {
        let mut session = Session::new();
        session.commit("a\u{1f511}night");
        session.ask(Request::Select { start: 4, end: 6 });
        let around = |session: &Session, before, after| {
            session.input.surrounding(session.connection, before, after)
        };
        assert_eq!(
            around(&session, 1, 1),
            Some(Surrounding {
                text: "nigh".to_owned(),
                start: 1,
                end: 3,
                offset: 3,
            })
        );
        // Not half of the key: the offset is that of the text that is given.
        assert_eq!(around(&session, 2, 0).unwrap().offset, 3);
        let all = around(&session, i32::MAX, i32::MAX).unwrap();
        assert_eq!((all.offset, all.start, all.end), (0, 4, 6));
        assert_eq!(all.text, "a\u{1f511}night");
        for (before, after) in [(-1, 1), (1, -1), (i32::MIN, i32::MIN)] {
            assert_eq!(around(&session, before, after), None);
        }
        // Whatever the lengths, the parts agree with each other.
        for before in 0..9 {
            for after in 0..9 {
                let Some(around) = around(&session, before, after) else {
                    panic!("the connection is open")
                };
                let units = i32::try_from(around.text.encode_utf16().count()).unwrap();
                assert!(0 <= around.start && around.start <= around.end);
                assert!(around.end <= units && around.offset >= 0);
                assert_eq!(around.offset + around.start, 4);
            }
        }
        // The connection ends.
        session.input.focus(Some(KeyboardType::Password));
        session.reopen();
        let new = session.connection;
        session.connection -= 1;
        assert_eq!(around(&session, 9, 9), None);
        session.connection = new;
        assert_eq!(around(&session, 9, 9).unwrap().text, "");
        session.input.suspend();
        assert_eq!(around(&session, 9, 9), None);
    }

    // --- what a key types --------------------------------------------------

    fn press(code: i32, meta: i32, unicode: char) -> Key {
        Key {
            device: 0,
            code,
            down: true,
            repeat: false,
            meta,
            unicode: u32::from(unicode),
            accent: 0,
            plain: 0,
        }
    }

    #[test]
    fn only_a_printable_character_comes_before_the_key_bindings() {
        for (key, name, character) in [
            (press(66, 0, '\n'), "enter", None),
            (press(160, 0, '\n'), "enter", None),
            (press(61, 0, '\t'), "tab", None),
            (press(61, 0x41, '\t'), "tab", None),
            (press(111, 0, '\u{1b}'), "escape", None),
            (press(67, 0, '\u{8}'), "backspace", None),
            (press(112, 0, '\u{7f}'), "delete", None),
            (press(21, 0, '\0'), "left", None),
            (press(29, 0, 'a'), "a", Some('a')),
            (press(29, 0x41, 'A'), "a", Some('A')),
            (press(62, 0, ' '), "space", Some(' ')),
            // Ctrl-C, whatever character comes with it.
            (press(31, 0x3000, '\0'), "c", None),
            (press(31, 0x3000, '\u{3}'), "c", None),
            (press(31, 0x3000, 'c'), "c", None),
            (press(31, 0x3_0000, 'c'), "c", None),
            // Alt-E, and AltGr-E on a German layout.
            (press(33, 0x12, 'e'), "e", None),
            (press(33, 0x22, '\u{20ac}'), "e", Some('\u{20ac}')),
            // The right Alt where it chooses nothing, both, and with Ctrl.
            (press(33, 0x22, '\0'), "e", None),
            (press(33, 0x32, '\u{20ac}'), "e", None),
            (press(33, 0x3022, '\u{20ac}'), "e", None),
            (press(0, 0, '\u{1f511}'), "\u{1f511}", Some('\u{1f511}')),
        ] {
            assert_eq!(key.character(), character, "{key:?}");
            assert_eq!(key.key_char(name), character.map(String::from), "{key:?}");
        }
        assert!(
            press(33, 0x22, '\u{20ac}').has_alt_gr(),
            "and its Alt is spent"
        );
        assert!(!press(33, 0x22, '\0').has_alt_gr());
        assert!(!press(33, 0x12, 'e').has_alt_gr());
        assert!(!press(33, 0x3022, '\u{20ac}').has_alt_gr());
    }

    #[test]
    fn a_held_key_types_and_moves_on_and_acts_once() {
        const ALWAYS: (bool, bool) = (true, true);
        const IN_A_FIELD: (bool, bool) = (true, false);
        const ONCE: (bool, bool) = (false, false);
        for (key, passes) in [
            // Letters, a digit, Space, and AltGr with E for the euro sign.
            (press(29, 0, 'a'), IN_A_FIELD),
            (press(29, 0x41, 'A'), IN_A_FIELD),
            (press(8, 0, '1'), IN_A_FIELD),
            (press(62, 0, ' '), IN_A_FIELD),
            (press(33, 0x22, '\u{20ac}'), IN_A_FIELD),
            // Backspace, Delete, the arrows, Home and End, the pages, Tab.
            (press(67, 0, '\u{8}'), ALWAYS),
            (press(112, 0, '\u{7f}'), ALWAYS),
            (press(19, 0, '\0'), ALWAYS),
            (press(20, 0, '\0'), ALWAYS),
            (press(21, 0, '\0'), ALWAYS),
            (press(22, 0, '\0'), ALWAYS),
            (press(122, 0, '\0'), ALWAYS),
            (press(123, 0, '\0'), ALWAYS),
            (press(92, 0, '\0'), ALWAYS),
            (press(93, 0, '\0'), ALWAYS),
            (press(61, 0x41, '\t'), ALWAYS),
            // By words, and selecting.
            (press(21, 0x3000, '\0'), ALWAYS),
            (press(22, 0x41, '\0'), ALWAYS),
            // Both Enters, the middle of a D-pad, Escape, F5, Insert, Menu.
            (press(66, 0, '\n'), ONCE),
            (press(160, 0, '\n'), ONCE),
            (press(23, 0, '\0'), ONCE),
            (press(111, 0, '\u{1b}'), ONCE),
            (press(135, 0, '\0'), ONCE),
            (press(124, 0, '\0'), ONCE),
            (press(82, 0, '\0'), ONCE),
            // Ctrl-V, Meta-V, Alt-Left.
            (press(50, 0x3000, 'v'), ONCE),
            (press(50, 0x3_0000, 'v'), ONCE),
            (press(21, 0x12, '\0'), ONCE),
        ] {
            let held = Key {
                repeat: true,
                ..key
            };
            assert!(key.passes(true) && key.passes(false), "the first {key:?}");
            assert_eq!((held.passes(true), held.passes(false)), passes, "{key:?}");
            let release = Key {
                down: false,
                ..held
            };
            assert!(release.passes(true) && release.passes(false), "{key:?}");
            // The same from an input method, which always has a field.
            assert_eq!(key_request(held).is_some(), passes.0, "{key:?}");
        }
    }

    #[test]
    fn a_held_key_reaches_the_window_as_long_as_it_may_act() {
        let hold = |session: &mut Session, key: Key| {
            session.keys.clear();
            for repeat in [false, true, true] {
                deliver_key(session, Key { repeat, ..key });
            }
            session.keys.len()
        };
        let mut session = Session::new();
        assert_eq!(hold(&mut session, press(29, 0, 'a')), 3);
        assert_eq!(hold(&mut session, press(62, 0, ' ')), 3);
        assert_eq!(session.field.text(), "aaa   ");
        assert_eq!(hold(&mut session, ENTER), 1);
        assert_eq!(hold(&mut session, press(67, 0, '\0')), 3);
        // A button has focus.
        session.lose_the_field();
        assert_eq!(hold(&mut session, press(62, 0, ' ')), 1);
        assert_eq!(hold(&mut session, press(29, 0, 'a')), 1);
        assert_eq!(hold(&mut session, ENTER), 1);
        assert_eq!(hold(&mut session, press(20, 0, '\0')), 3);
        // What was typed before a repeat that is dropped is not.
        session.fieldless = false;
        session.go_to(1, KeyboardType::Default);
        session.reopen();
        let _ = session.send(typed("x"));
        let _ = session.draw();
        let reads = session.reads.0;
        deliver_key(
            &mut session,
            Key {
                repeat: true,
                ..ENTER
            },
        );
        assert_eq!(session.reads.0, reads, "a dropped key reads nothing");
        assert_eq!(session.field.text(), "aaa   x");
    }

    // --- what a keyboard's layout says -------------------------------------

    const ACUTE: char = '\u{b4}';
    const GRAVE: char = '\u{2cb}';
    const CIRCUMFLEX: char = '\u{2c6}';
    const TILDE: char = '\u{2dc}';
    const UMLAUT: char = '\u{a8}';

    /// As Android's `getDeadChar`, for what is typed here.
    fn join(accent: u32, character: u32) -> u32 {
        let pair = (char::from_u32(accent), char::from_u32(character));
        u32::from(match (pair.0.unwrap(), pair.1.unwrap()) {
            (ACUTE, 'e') => '\u{e9}',
            (ACUTE, 'E') => '\u{c9}',
            (GRAVE, 'a') => '\u{e0}',
            (CIRCUMFLEX, 'e') => '\u{ea}',
            (TILDE, 'n') => '\u{f1}',
            (UMLAUT, 'u') => '\u{fc}',
            _ => return 0,
        })
    }

    #[derive(Debug, Clone, Copy)]
    enum Layout {
        Us,
        German,
        French,
        Russian,
        TurkishF,
    }

    const SHIFT: i32 = 0x41;
    const ALT_GR: i32 = 0x22;
    const CTRL: i32 = 0x3000;
    const CAPS_LOCK: i32 = 0x10_0000;
    const NUM_LOCK: i32 = 0x20_0000;

    /// Some keys of a layout, as AOSP's `keyboard_layout_*.kcm` have them, in
    /// the form `KeyCharacterMap.get` answers: key code, alone, with Shift, with
    /// AltGr. Most layouts say which key has which code too, so that a letter has
    /// its own: the key right of the T is a Z in German. Turkish F does not.
    fn keys_of(layout: Layout) -> Vec<(i32, i32, i32, i32)> {
        fn dead(accent: char) -> i32 {
            i32::MIN | accent as i32
        }
        fn c(character: char) -> i32 {
            character as i32
        }
        match layout {
            Layout::Us => vec![
                (29, c('a'), c('A'), 0),
                (9, c('2'), c('@'), 0),
                (74, c(';'), c(':'), 0),
                (71, c('['), c('{'), 0),
            ],
            Layout::German => vec![
                (29, c('a'), c('A'), 0),
                (33, c('e'), c('E'), c('\u{20ac}')),
                (45, c('q'), c('Q'), c('@')),
                (49, c('u'), c('U'), 0),
                (54, c('z'), c('Z'), 0),
                (9, c('2'), c('"'), c('\u{b2}')),
                (74, c('\u{f6}'), c('\u{d6}'), 0),
                (76, c('\u{df}'), c('?'), c('\\')),
                (69, c('-'), c('_'), 0),
                (73, c('#'), c('\''), 0),
                (68, dead(CIRCUMFLEX), c('\u{b0}'), 0),
                (70, dead(ACUTE), dead(GRAVE), 0),
            ],
            Layout::French => vec![
                (29, c('a'), c('A'), 0),
                (33, c('e'), c('E'), c('\u{20ac}')),
                (42, c('n'), c('N'), 0),
                (9, c('\u{e9}'), c('2'), dead(TILDE)),
                (71, dead(CIRCUMFLEX), dead(UMLAUT), 0),
                (73, c('*'), c('\u{b5}'), 0),
            ],
            Layout::Russian => vec![(31, c('\u{441}'), c('\u{421}'), c('c'))],
            Layout::TurkishF => vec![
                (34, c('a'), c('A'), c('\u{aa}')),
                (50, c('c'), c('C'), 0),
                (55, c('x'), c('X'), c('`')),
                (56, c(','), c(';'), 0),
            ],
        }
    }

    fn on(layout: Layout, code: i32, meta: i32) -> Key {
        let keys = keys_of(layout);
        let &(_, plain, shifted, alt_gr) = keys
            .iter()
            .find(|key| key.0 == code)
            .unwrap_or(&(code, 0, 0, 0));
        // Caps Lock is as Shift in these layouts, but for a few keys.
        let locks = match layout {
            Layout::Us => code != 9 && code != 74 && code != 71,
            Layout::German => !matches!(code, 68..=70),
            Layout::French | Layout::Russian => true,
            Layout::TurkishF => !matches!(code, 55 | 56),
        };
        let capital = (meta & SHIFT != 0) != (meta & CAPS_LOCK != 0 && locks);
        let raw = match meta & (0x32 | CTRL) {
            0 if capital => shifted,
            0 => plain,
            ALT_GR => alt_gr,
            // Nothing is typed with Ctrl, says Android.
            _ => 0,
        };
        Key {
            device: 0,
            code,
            down: true,
            repeat: false,
            meta,
            unicode: typed_character(raw),
            accent: dead_accent(raw),
            plain: plain_character(plain),
        }
    }

    const SPACE: Key = Key {
        device: 0,
        code: 62,
        down: true,
        repeat: false,
        meta: 0,
        unicode: ' ' as u32,
        accent: 0,
        plain: ' ' as u32,
    };

    /// Press and let go, on the native queue or through the connection.
    fn type_key(session: &mut Session, native: bool, key: Key) {
        for key in [key, Key { down: false, ..key }] {
            if native {
                deliver_key(session, key);
            } else {
                let waiting = session.input.accent(key.device);
                let joined = key
                    .character()
                    .filter(|_| waiting != 0)
                    .map(|character| Joined {
                        accent: waiting,
                        character: join(waiting, u32::from(character)),
                    });
                let taken = session.input.request_key(session.connection, key, joined);
                assert_ne!(taken, Outcome::Refused);
                deliver(session);
            }
            session.draw();
            if !session.input.is_open(session.connection) || session.input.blind {
                session.reopen();
            }
        }
    }

    #[test]
    fn a_key_types_what_its_layout_says() {
        use Layout::*;
        for (layout, code, meta, character) in [
            (Us, 9, SHIFT, Some('@')),
            (German, 9, SHIFT, Some('"')),
            (French, 9, 0, Some('\u{e9}')),
            (French, 9, SHIFT, Some('2')),
            (German, 54, 0, Some('z')),
            (German, 74, SHIFT, Some('\u{d6}')),
            (German, 74, CAPS_LOCK, Some('\u{d6}')),
            (German, 74, CAPS_LOCK | SHIFT, Some('\u{f6}')),
            (German, 9, CAPS_LOCK, Some('"')),
            (German, 69, CAPS_LOCK, Some('-')),
            (German, 73, 0, Some('#')),
            (TurkishF, 34, 0, Some('a')),
            (German, 45, ALT_GR, Some('@')),
            (German, 33, ALT_GR, Some('\u{20ac}')),
            (Russian, 31, 0, Some('\u{441}')),
            // No character on that level, and Ctrl.
            (German, 29, ALT_GR, None),
            (German, 45, CTRL, None),
            // A dead key by itself.
            (German, 68, 0, None),
            (French, 9, ALT_GR, None),
        ] {
            let key = on(layout, code, meta);
            assert_eq!(key.character(), character, "{layout:?} {code} {meta:#x}");
            let text = character.map(String::from);
            assert_eq!(key.key_char("x"), text, "{layout:?}: never by its name");
        }
        // A key that is dead alone and nothing with Shift.
        let nothing = Key {
            plain: plain_character(i32::MIN | CIRCUMFLEX as i32),
            ..press(68, SHIFT, '\0')
        };
        assert_eq!(nothing.key_char("`"), None);
    }

    #[test]
    fn key_bindings_go_by_the_letter_of_the_layout() {
        use Layout::*;
        for (layout, code, name) in [
            (Us, 29, Some("a")),
            (Us, 74, Some(";")),
            (German, 54, Some("z")),
            (German, 69, Some("-")),
            (French, 29, Some("a")),
            // The key code says a backslash; an F, a V, a comma, a full stop.
            (German, 73, Some("#")),
            (French, 73, Some("*")),
            (TurkishF, 34, Some("a")),
            (TurkishF, 50, Some("c")),
            (TurkishF, 55, Some("x")),
            (TurkishF, 56, Some(",")),
            // By the key code: no ASCII, a dead key, a digit, nothing known.
            (Russian, 31, None),
            (German, 74, None),
            (German, 76, None),
            (French, 71, None),
            (French, 9, None),
            (Us, 9, None),
            (Us, 30, None),
        ] {
            for meta in [0, SHIFT, CTRL, CAPS_LOCK, CTRL | SHIFT] {
                let named = on(layout, code, meta).layout_name();
                assert_eq!(named.as_deref(), name, "{layout:?} {code} {meta:#x}");
            }
        }
        // A layout that types a capital without Shift still has the key's name;
        // and Space, Enter and the keypad have names of their own.
        let named = |code, plain: char| {
            Key {
                plain: u32::from(plain),
                ..press(code, 0, '\0')
            }
            .layout_name()
        };
        assert_eq!(named(29, 'Q').as_deref(), Some("q"));
        for (code, plain) in [(62, ' '), (66, '\n'), (155, '*'), (0, 'a')] {
            assert_eq!(named(code, plain), None, "{code}");
        }
    }

    #[test]
    fn a_dead_key_goes_on_the_next_character() {
        use Layout::*;
        let dead = |layout, code, meta| on(layout, code, meta);
        let shift_down = press(59, SHIFT, '\0');
        for (keys, text) in [
            (vec![dead(German, 70, 0), on(German, 33, 0)], "\u{e9}"),
            // Shift for the capital comes between.
            (
                vec![dead(German, 70, 0), shift_down, on(German, 33, SHIFT)],
                "\u{c9}",
            ),
            (vec![dead(German, 70, SHIFT), on(German, 29, 0)], "\u{e0}"),
            (vec![dead(French, 71, 0), on(French, 33, 0)], "\u{ea}"),
            (vec![dead(French, 9, ALT_GR), on(French, 42, 0)], "\u{f1}"),
            (vec![dead(French, 71, SHIFT), on(German, 49, 0)], "\u{fc}"),
            // Space, or the same key again: the accent, as ASCII has it.
            (vec![dead(German, 68, 0), SPACE], "^"),
            (vec![dead(German, 68, 0), dead(German, 68, 0)], "^"),
            (vec![dead(German, 70, SHIFT), SPACE], "`"),
            (vec![dead(French, 9, ALT_GR), SPACE], "~"),
            (vec![dead(German, 70, 0), SPACE], "\u{b4}"),
            (vec![dead(German, 68, 0), SPACE, SPACE], "^ "),
            (
                vec![dead(German, 68, 0), dead(German, 68, 0), on(German, 33, 0)],
                "^e",
            ),
            // One it does not join, and another accent.
            (vec![dead(German, 68, 0), on(German, 45, 0)], "^q"),
            (
                vec![dead(German, 68, 0), dead(German, 70, 0), on(German, 33, 0)],
                "^\u{e9}",
            ),
            // Joined once.
            (
                vec![dead(German, 70, 0), on(German, 33, 0), on(German, 33, 0)],
                "\u{e9}e",
            ),
        ] {
            for keyboard in [KeyboardType::Default, KeyboardType::Password] {
                for native in [true, false] {
                    let mut session = Session::on(keyboard, Field::default());
                    for key in &keys {
                        type_key(&mut session, native, *key);
                    }
                    assert_eq!(session.field.text(), text, "{native} {keys:?}");
                    assert_eq!(session.input.accent(0), 0);
                }
            }
        }
    }

    #[test]
    fn a_waiting_accent_is_typed_before_a_key_that_acts() {
        for native in [true, false] {
            let mut session = Session::new();
            session.commit("a");
            type_key(&mut session, native, on(Layout::German, 68, 0));
            assert_eq!(session.field.text(), "a", "it waits");
            assert_eq!(session.keys, []);
            type_key(&mut session, native, ENTER);
            session.draw();
            deliver(&mut session);
            assert_eq!(session.keys.last(), Some(&(66, "a^".to_owned())));
            // Backspace takes it back.
            type_key(&mut session, false, on(Layout::German, 68, 0));
            type_key(&mut session, false, press(67, 0, '\0'));
            assert_eq!(session.field.text(), "a^");
        }
    }

    #[test]
    fn a_dead_key_held_is_one() {
        for native in [true, false] {
            let mut session = Session::new();
            let circumflex = on(Layout::German, 68, 0);
            let held = Key {
                repeat: true,
                ..circumflex
            };
            for key in [circumflex, held, held] {
                if native {
                    deliver_key(&mut session, key);
                } else {
                    let _ = session.input.request_key(session.connection, key, None);
                }
            }
            // And the letter, held, is itself again.
            let e = on(Layout::German, 33, 0);
            for (repeat, waiting) in [(false, CIRCUMFLEX), (true, '\0')] {
                let key = Key { repeat, ..e };
                if native {
                    deliver_key(&mut session, key);
                } else {
                    let accent = session.input.accent(0);
                    assert_eq!(accent, u32::from(waiting));
                    let joined = (!repeat).then_some(Joined {
                        accent,
                        character: u32::from('\u{ea}'),
                    });
                    let _ = session.input.request_key(session.connection, key, joined);
                }
            }
            deliver(&mut session);
            assert_eq!(session.field.text(), "\u{ea}e");
        }
    }

    #[test]
    fn an_accent_waits_in_its_own_field_and_for_its_own_keyboard() {
        let acute = on(Layout::German, 70, 0);
        let e = on(Layout::German, 33, 0);
        // Another field, and the same one with the cursor elsewhere.
        for id in [1, 2] {
            let mut session = Session::new();
            deliver_key(&mut session, acute);
            session.go_to(id, KeyboardType::Password);
            deliver_key(&mut session, e);
            assert_eq!(session.field.text(), "e");
        }
        // The activity was left, or only its window lost the focus.
        for leave in [TextInput::suspend, TextInput::keys_left] {
            let mut session = Session::new();
            deliver_key(&mut session, acute);
            leave(&mut session.input);
            deliver_key(&mut session, e);
            assert_eq!(session.field.text(), "e");
        }
        // Without a pause the input method goes on where it was.
        let mut session = Session::new();
        session.compose("a");
        session.input.keys_left();
        session.compose("ab");
        assert_eq!(session.field.text(), "ab");
        // The on-screen keyboard typed or deleted.
        for (request, text) in [
            (typed("x"), "abxe"),
            (Request::DeleteKey { forward: false }, "ae"),
            (
                Request::Compose {
                    text: "x".to_owned(),
                    cursor: 1,
                },
                "abxe",
            ),
        ] {
            let mut session = Session::new();
            session.commit("ab");
            deliver_key(&mut session, acute);
            session.ask(request);
            session.ask(Request::FinishComposing);
            deliver_key(&mut session, e);
            assert_eq!(session.field.text(), text);
        }
        // It only looked, or put its composing text down.
        let mut session = Session::new();
        session.compose("ab");
        deliver_key(&mut session, acute);
        session.ask(Request::FinishComposing);
        deliver_key(&mut session, e);
        assert_eq!(session.field.text(), "ab\u{e9}");
        // No connection but the open one has a say.
        deliver_key(&mut session, acute);
        let old = session.connection - 1;
        assert_eq!(session.input.request(old, typed("x")), Outcome::Refused);
        assert_eq!(session.input.request_key(old, e, None), Outcome::Refused);
        assert_eq!(session.input.accent(0), u32::from(ACUTE));
    }

    #[test]
    fn an_accent_is_its_own_keyboards() {
        let acute = on(Layout::German, 70, 0);
        let e = on(Layout::German, 33, 0);
        let other = |key| Key { device: 1, ..key };
        for native in [true, false] {
            let typed = |keys: &[Key]| {
                let mut session = Session::new();
                for key in keys {
                    type_key(&mut session, native, *key);
                }
                for device in [0, 1] {
                    assert_eq!(session.input.accent(device), 0);
                }
                session.field.text()
            };
            assert_eq!(typed(&[other(acute), other(e)]), "\u{e9}");
            // Another keyboard's letter goes without it, and it is over.
            assert_eq!(typed(&[acute, other(e), e]), "ee");
            assert_eq!(typed(&[acute, other(press(21, 0, '\0')), e]), "e");
            // Its accent takes the place of the first one.
            assert_eq!(typed(&[acute, other(acute), other(e)]), "\u{e9}");
            // Unplugged and back.
            let mut session = Session::new();
            type_key(&mut session, native, acute);
            session.input.device_gone(1);
            assert_eq!(session.input.accent(0), u32::from(ACUTE));
            session.input.device_gone(0);
            assert_eq!(session.input.accent(0), 0);
            // Its Shift is no character.
            let shift = other(press(59, SHIFT, '\0'));
            assert_eq!(typed(&[acute, shift, e]), "\u{e9}");
        }
    }

    #[test]
    fn a_letter_joined_to_an_accent_that_changed_meanwhile_is_dropped() {
        let e = on(Layout::German, 33, 0);
        let joined = Some(Joined {
            accent: u32::from(ACUTE),
            character: u32::from('\u{e9}'),
        });
        // Between the two looks at the field's state the other thread pressed
        // another dead key, or typed; or did nothing.
        for (meanwhile, text) in [
            (Some(on(Layout::German, 68, 0)), "\u{b4}^e"),
            (Some(on(Layout::German, 45, 0)), "\u{b4}qe"),
            (None, "\u{e9}"),
        ] {
            let mut session = Session::new();
            deliver_key(&mut session, on(Layout::German, 70, 0));
            if let Some(key) = meanwhile {
                deliver_key(&mut session, key);
                session.draw();
                session.reopen();
            }
            let taken = session.input.request_key(session.connection, e, joined);
            assert_eq!(taken, Outcome::Queued);
            deliver(&mut session);
            assert_eq!(session.field.text(), text);
        }
    }

    #[test]
    fn a_dead_key_without_a_text_field_is_any_key() {
        let mut session = Session::new();
        session.lose_the_field();
        let circumflex = on(Layout::German, 68, 0);
        deliver_key(&mut session, circumflex);
        deliver_key(&mut session, on(Layout::German, 33, 0));
        let codes: Vec<i32> = session.keys.iter().map(|key| key.0).collect();
        assert_eq!(codes, [68, 33]);
        assert_eq!(session.input.accent(0), 0);
        // Nor does one wait until there is a field again.
        session.fieldless = false;
        session.go_to(1, KeyboardType::Default);
        deliver_key(&mut session, circumflex);
        session.lose_the_field();
        deliver_key(&mut session, ENTER);
        session.fieldless = false;
        session.go_to(1, KeyboardType::Default);
        deliver_key(&mut session, on(Layout::German, 33, 0));
        assert_eq!(session.field.text(), "e");
        // With Ctrl it is a shortcut in a field too.
        let shortcut = Key {
            meta: CTRL,
            ..circumflex
        };
        deliver_key(&mut session, shortcut);
        assert_eq!(session.keys.last().unwrap().0, 68);
        assert_eq!(session.input.accent(0), 0);
    }

    #[test]
    fn only_a_dead_key_has_an_accent() {
        assert_eq!(dead_accent(i32::MIN | 0xb4), 0xb4);
        for none in [0, 0xb4, -1, i32::MIN, i32::MIN | 0xef01, i32::MIN | 0xd800] {
            assert_eq!(char::from_u32(dead_accent(none)).unwrap_or('\0'), '\0');
        }
    }

    #[test]
    fn the_keypad_follows_num_lock() {
        let digit = |code: i32| char::from_digit(u32::try_from(code - 144).unwrap(), 10).unwrap();
        // Insert, End, Down, Page Down, Left, none, Right, Home, Up, Page Up.
        let moves = [124, 123, 20, 93, 21, 0, 22, 122, 19, 92];
        for (code, moved) in (144..=153).zip(moves) {
            let off = press(code, 0, '\0');
            assert_eq!(off.on_the_keypad().code, moved);
            assert_eq!(off.on_the_keypad().character(), None);
            let selecting = press(code, SHIFT, '\0').on_the_keypad();
            assert_eq!((selecting.code, selecting.meta), (moved, SHIFT));
            let release = Key { down: false, ..off };
            assert_eq!(release.on_the_keypad().code, moved, "and is let go");
            let on = press(code, NUM_LOCK, digit(code));
            assert_eq!(on.on_the_keypad(), on);
            // Ctrl with a digit is a shortcut on that digit.
            let shortcut = press(code, NUM_LOCK | CTRL, '\0');
            assert_eq!(shortcut.on_the_keypad(), shortcut);
        }
        assert_eq!(press(158, 0, '\0').on_the_keypad().code, 112);
        for key in [
            // The decimal comma of a German layout, plus, Enter, a letter.
            press(158, NUM_LOCK, ','),
            press(157, 0, '+'),
            press(160, 0, '\n'),
            press(29, 0, '\0'),
        ] {
            assert_eq!(key.on_the_keypad(), key);
        }
        for native in [true, false] {
            let mut session = Session::new();
            type_key(&mut session, native, press(145, NUM_LOCK, '1'));
            type_key(&mut session, native, press(158, NUM_LOCK, ','));
            type_key(&mut session, native, press(149, NUM_LOCK, '5'));
            type_key(&mut session, native, press(145, 0, '\0'));
            session.draw();
            deliver(&mut session);
            assert_eq!(session.field.text(), "1,5");
            assert_eq!(session.keys.last().unwrap().0, 123);
        }
    }

    #[test]
    fn a_held_key_does_not_follow_the_focus_into_a_field() {
        let again = Key {
            repeat: true,
            ..SPACE
        };
        let release = Key {
            down: false,
            ..SPACE
        };
        // Space on a button, which opens a field and gives it the focus.
        let opened = || {
            let mut session = Session::new();
            session.fieldless = true;
            deliver_key(&mut session, SPACE);
            session.fieldless = false;
            session.go_to(2, KeyboardType::Default);
            session.reopen();
            session
        };
        for native in [true, false] {
            let mut session = opened();
            let mut give = |key| {
                if native {
                    deliver_key(&mut session, key);
                } else {
                    let taken = session.input.request_key(session.connection, key, None);
                    assert_ne!(taken, Outcome::Refused, "taken, and nothing done");
                    deliver(&mut session);
                }
                session.field.text()
            };
            assert_eq!([again, again].map(&mut give), ["", ""], "{native}");
            // Pressed anew it types, and goes on.
            assert_eq!(give(release), "");
            assert_eq!([SPACE, again].map(&mut give), [" ", "  "]);
        }
        // From one field to the next it goes on; an arrow does from anywhere.
        let mut session = Session::new();
        deliver_key(&mut session, SPACE);
        session.go_to(2, KeyboardType::Default);
        deliver_key(&mut session, again);
        assert_eq!(session.field.text(), " ");
        let mut session = opened();
        let down = press(20, 0, '\0');
        session.fieldless = true;
        deliver_key(&mut session, down);
        session.fieldless = false;
        deliver_key(
            &mut session,
            Key {
                repeat: true,
                ..down
            },
        );
        assert_eq!(session.keys.len(), 3);
    }

    #[test]
    fn a_key_held_while_a_field_is_gone_does_not_type_when_it_is_back() {
        let again = Key {
            repeat: true,
            ..SPACE
        };
        let mut session = Session::new();
        session.compose("rally");
        session.nowhere = true;
        assert!(session.draw().restart);
        deliver_key(&mut session, SPACE);
        session.nowhere = false;
        let _ = session.draw();
        session.reopen();
        deliver_key(&mut session, again);
        assert_eq!(session.field.text(), "rally");
        // Pressed anew it types, and so does the new connection.
        for key in [
            Key {
                down: false,
                ..SPACE
            },
            SPACE,
            again,
        ] {
            deliver_key(&mut session, key);
        }
        let _ = session.send(typed("x"));
        assert!(!session.draw().restart);
        assert_eq!(session.field.text(), "rally  x");
    }

    #[test]
    fn only_the_key_that_types_goes_on_typing() {
        let a = press(29, 0, 'a');
        let held = |key| Key {
            repeat: true,
            ..key
        };
        let typed = |between: fn(&mut Session)| {
            let mut session = Session::new();
            deliver_key(&mut session, a);
            between(&mut session);
            deliver_key(&mut session, held(a));
            session.field.text()
        };
        assert_eq!(typed(|_| ()), "aa");
        // Let go, which nothing told of; the activity left; the keyboard gone.
        let release = |session: &mut Session| {
            let a = press(29, 0, 'a');
            deliver_key(session, Key { down: false, ..a });
        };
        assert_eq!(typed(release), "a");
        assert_eq!(typed(|session| session.input.suspend()), "a");
        assert_eq!(typed(|session| session.input.keys_left()), "a");
        assert_eq!(typed(|session| session.input.device_gone(0)), "a");
        // What another key or another keyboard does.
        assert_eq!(typed(|session| session.input.device_gone(1)), "aa");
        let other = |session: &mut Session| {
            let a = press(29, 0, 'a');
            deliver_key(
                session,
                Key {
                    device: 1,
                    down: false,
                    ..a
                },
            );
        };
        assert_eq!(typed(other), "aa");
        assert_eq!(typed(|session| deliver_key(session, SPACE)), "a ");
        assert_eq!(typed(|session| deliver_key(session, ENTER)), "a");
        // The on-screen keyboard's Backspace, through the connection.
        let backspace = |session: &mut Session| {
            let key = Key {
                device: VIRTUAL_KEYBOARD,
                ..press(67, 0, '\0')
            };
            for key in [key, Key { down: false, ..key }] {
                let taken = session.input.request_key(session.connection, key, None);
                assert_ne!(taken, Outcome::Refused);
            }
            deliver(session);
            assert_eq!(session.field.text(), "");
        };
        assert_eq!(typed(backspace), "a", "and the held letter goes on");
        // A click gave the keys to a game, which kept the release; then a field
        // got the focus without a key.
        let game = |session: &mut Session| {
            session.input.focus(None);
            session.go_to(2, KeyboardType::Default);
        };
        assert_eq!(typed(game), "");
        // Control let go before the letter: a shortcut types nothing later.
        let mut session = Session::new();
        deliver_key(&mut session, press(50, CTRL, '\0'));
        deliver_key(&mut session, held(press(50, 0, 'v')));
        assert_eq!(session.field.text(), "");
        for key in [press(50, CTRL, '\0'), held(press(50, 0, 'v'))] {
            let _ = session.input.request_key(session.connection, key, None);
        }
        deliver(&mut session);
        session.draw();
        deliver(&mut session);
        assert_eq!(session.field.text(), "");
    }

    #[test]
    fn a_private_use_character_is_none() {
        for none in [
            -0x60, 0, 0xe000, 0xef00, 0xef01, 0xf8ff, 0xf_0000, 0x10_fffd,
        ] {
            assert_eq!(typed_character(none), 0, "{none:#x}");
        }
        for character in [
            'a',
            '\n',
            ' ',
            '\u{20ac}',
            '\u{d7ff}',
            '\u{f900}',
            '\u{1f511}',
        ] {
            let unicode = u32::from(character);
            assert_eq!(typed_character(unicode.cast_signed()), unicode);
        }
        // Right Alt with Space: not typed, and its Alt is not spent.
        let space = Key {
            unicode: typed_character(0xef01),
            ..press(62, 0x22, '\0')
        };
        assert!(!space.has_alt_gr());
        assert_eq!(space.character(), None);
        assert_eq!(space.key_char("space"), None);
        assert_eq!(key_request(space), Some(Request::Key(space)));
    }

    #[test]
    fn a_key_without_its_character_types_its_name() {
        let typed = |meta, name| press(1, meta, '\0').key_char(name);
        assert_eq!(typed(0, "a").as_deref(), Some("a"));
        assert_eq!(typed(0x41, "a").as_deref(), Some("A"));
        assert_eq!(typed(0, "space").as_deref(), Some(" "));
        assert_eq!(typed(0, "enter"), None);
        assert_eq!(typed(0x1000, "c"), None);
    }

    #[test]
    fn enter_is_a_key_once_however_it_comes() {
        for request in [typed("\n"), Request::Key(ENTER)] {
            let mut session = Session::new();
            session.compose("hunter2");
            if matches!(request, Request::Key(_)) {
                session.ask(Request::FinishComposing);
            }
            let _ = session.send(request);
            let _ = session.send(typed("x"));
            for _ in 0..3 {
                deliver(&mut session);
                session.draw();
            }
            assert_eq!(session.keys, [(66, "hunter2".to_owned())]);
            assert_eq!(session.field.text(), "hunter2x", "no line of its own");
        }
        // As part of a text it is text.
        let mut session = Session::new();
        session.commit("a\nb");
        assert_eq!(session.field.text(), "a\nb");
        assert_eq!(session.keys, []);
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
            Request::Key(ENTER),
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
        // The field held text of its own. Where the input method never saw it, its
        // places count from the first letter it typed.
        let mut session = Session::on(KeyboardType::Default, Field::holding("a ", 2..2));
        let start = if text_is_known() { 2 } else { 0 };
        for text in ["n", "i", "g", "h", "t"] {
            session.commit(text);
        }
        session.ask(Request::Replace {
            start,
            end: start + 5,
            text: "might ".to_owned(),
            cursor: 1,
        });
        assert_eq!(session.field.text(), "a might ");
        assert_eq!(session.all(), typed_or_all("might ", "a might "));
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
    fn a_composed_accent_leaves_the_letter_it_joins() {
        for last in ["\u{301}", "\u{e9}", ""] {
            let mut session = Session::new();
            session.commit("the");
            session.compose("\u{300}");
            assert_eq!(session.field.marked, Some(2..4), "the field widens it");
            session.compose("\u{301}");
            assert_eq!(session.field.text(), "the\u{301}");
            session.commit(last);
            assert_eq!(session.field.text(), format!("the{last}"));
            session.agrees();
        }
        // In front of an accent the field's mark holds nothing.
        let mut session = Session::on(KeyboardType::Default, Field::holding("\u{301}", 0..0));
        session.compose("a");
        assert_eq!(session.field.marked, Some(0..0));
        session.commit("e");
        assert_eq!(session.field.text(), "e\u{301}");
    }

    #[test]
    fn composing_nothing_erases_only_what_was_composed() {
        let mut session = Session::new();
        session.commit("a ");
        session.compose("b");
        session.compose("");
        assert_eq!(session.field.text(), "a ");
        assert_eq!(session.field.marked, None);
        session.ask(Request::Select { start: 0, end: 1 });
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
        let release = |key| Key { down: false, ..key };
        let delete = |forward| Some(Request::DeleteKey { forward });
        assert_eq!(key_request(press(67, 0, '\0')), delete(false));
        assert_eq!(key_request(press(112, 0, '\0')), delete(true));
        assert_eq!(key_request(press(29, 0, 'a')), commit("a"));
        assert_eq!(key_request(press(29, 1, 'A')), commit("A"), "Shift");
        // A character no key of this device types, from the host that sent it.
        assert_eq!(key_request(press(0, 0, '\u{1f511}')), commit("\u{1f511}"));
        assert_eq!(
            key_request(press(33, 0x22, '\u{20ac}')),
            commit("\u{20ac}"),
            "AltGr"
        );
        assert_eq!(key_request(release(press(29, 0, 'a'))), None);
        for key in [
            ENTER,
            release(ENTER),
            press(21, 0, '\0'),
            // Ctrl-A, Alt-Delete.
            press(29, 0x1000, 'a'),
            press(67, 0x02, '\0'),
        ] {
            assert_eq!(key_request(key), Some(Request::Key(key)));
        }
    }

    #[test]
    fn a_field_that_just_got_focus_is_read_once_it_has_its_text() {
        // As GPUI's inputs: the text is there once the selection was asked for.
        let read = |editing: &mut bool| {
            FieldState::read(
                editing,
                |editing| {
                    *editing = true;
                    Some(0..0)
                },
                |editing| u64::from(*editing),
            )
        };
        let mut editing = false;
        let first = read(&mut editing);
        assert_eq!(first, read(&mut editing), "nothing changed the field");
    }

    #[test]
    fn code_points_the_view_does_not_have_are_counted_in_the_field() {
        // A key; and a family: five code points, of which two join the others.
        const KEYS: &str = "\u{1f511}\u{1f511}\u{1f511}";
        const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        for blind in [false, true] {
            for (text, code_points, left) in [
                (KEYS, 2, "\u{1f511}"),
                (FAMILY, 5, ""),
                (FAMILY, 2, "\u{1f468}\u{200d}\u{1f469}"),
                ("a\u{1f511}b", 2, "a"),
                ("ab", i32::MAX, ""),
            ] {
                let units = text.encode_utf16().count();
                for (at, before, after) in [(units, code_points, 0), (0, 0, code_points)] {
                    let field = Field::holding(text, at..at);
                    let mut session = Session::on(KeyboardType::Default, field);
                    if blind {
                        let away = units - at;
                        session.field.selection = away..away;
                        assert!(session.draw().restart);
                        session.field.selection = at..at;
                        let _ = session.draw();
                    }
                    session.ask(Request::DeleteCodePoints { before, after });
                    let left = if after == 0 {
                        left.to_owned()
                    } else {
                        text.chars().skip(usize::try_from(after).unwrap()).collect()
                    };
                    assert_eq!(session.field.text(), left, "{blind} {before} {after}");
                }
            }
            // The key, one press at a time.
            let mut session = Session::on(KeyboardType::Default, Field::holding(KEYS, 6..6));
            if blind {
                session.field.selection = 4..4;
                assert!(session.draw().restart);
            }
            session.ask(Request::DeleteKey { forward: false });
            assert_eq!(session.field.text().chars().count(), 2);
            session.ask(Request::DeleteKey { forward: false });
            assert_eq!(session.field.text(), "\u{1f511}");
        }
    }

    #[test]
    fn a_deletion_asked_before_an_outside_change_showed_is_measured_in_the_field() {
        const KEY: &str = "\u{1f511}";
        let back = Request::DeleteKey { forward: false };
        let on = Request::DeleteKey { forward: true };
        let points = |before, after| Request::DeleteCodePoints { before, after };
        let units = |before, after| Request::Delete { before, after };
        for keyboard in [KeyboardType::Default, KeyboardType::Password] {
            for (typed, moved, request, left) in [
                // An arrow of a hardware keyboard, and then the on-screen
                // Backspace or Delete before a frame showed the arrow.
                ("ab\u{1f511}", 2, back.clone(), "a\u{1f511}"),
                ("a\u{1f511}b", 3, back.clone(), "ab"),
                ("ab\u{1f511}c", 1, on.clone(), "a\u{1f511}c"),
                ("ab\u{1f511}", 2, points(1, 0), "a\u{1f511}"),
                ("a\u{1f511}bc", 3, points(2, 1), "c"),
                // Units are units, whatever character ended the text.
                ("abc\u{1f511}", 3, units(1, 0), "ab\u{1f511}"),
            ] {
                let mut session = Session::on(keyboard, Field::default());
                session.commit(typed);
                session.field.selection = moved..moved;
                assert_eq!(session.send(request.clone()), Outcome::Queued);
                deliver(&mut session);
                assert_eq!(session.field.text(), left, "{typed} {request:?}");
                assert!(session.draw().restart);
            }
        }
        // Behind the cursor.
        let mut session = Session::new();
        session.commit("a\u{1f511}bc");
        session.ask(Request::Select { start: 1, end: 1 });
        session.field.selection = 3..3;
        let _ = session.send(points(0, 1));
        deliver(&mut session);
        assert_eq!(session.field.text(), "a\u{1f511}c");
        // What was composed stays, as in Android's own fields.
        let mut session = Session::on(KeyboardType::Default, Field::default());
        session.commit(&format!("a{KEY}b"));
        session.compose("xy");
        session.field.selection = 5..5;
        let _ = session.send(points(2, 0));
        deliver(&mut session);
        assert_eq!(session.field.text(), "axy");
        assert_eq!(session.field.selection, 2..2);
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

    // --- a field with text in it (#436) -----------------------------------

    /// A connection to a field that tells its text.
    fn knowing(text: &str, selection: Range<usize>) -> Session {
        let field = Field::holding(text, selection);
        let mut session = Session::telling(true, KeyboardType::Default, field);
        session.acts = acts;
        session
    }

    /// Backspace, Left and Delete on a keyboard of the device's own.
    fn acts(field: &mut Field, key: Key) {
        let at = field.selection.start;
        match key.code {
            KEYCODE_DEL => {
                field.replace(Some(at.saturating_sub(1)..at), "");
            }
            KEYCODE_FORWARD_DEL => {
                field.replace(Some(at..at + 1), "");
            }
            KEYCODE_DPAD_LEFT => field.selection = at.saturating_sub(1)..at.saturating_sub(1),
            _ => {}
        }
    }

    fn plain_key(session: &mut Session, code: i32) {
        hand_on(session, device_key(code, 0, '\0'));
    }

    fn letter_key(session: &mut Session, letter: char) {
        hand_on(session, device_key(KEYCODE_A, 0, letter));
    }

    /// What `EditorInfo` has of the open connection: the text and the selection.
    fn initial(session: &Session) -> Option<(String, i32, i32)> {
        let initial = session.input.initial(session.connection)?;
        assert_eq!(initial.offset, 0, "all of the text");
        Some((initial.text, initial.start, initial.end))
    }

    /// What the window does after a frame that asks for no other connection.
    fn told(session: &mut Session) -> Option<[i32; 2]> {
        if session.input.take_moved() {
            session.input.placed()
        } else {
            None
        }
    }

    /// An input method that goes by the text around the cursor, as Android's do: it
    /// asks for that when a connection opens and when it is told of another place, and
    /// takes the word before the cursor back into composition with its next letter.
    #[derive(Default)]
    struct Reader {
        word: Option<String>,
        opened: usize,
        told: usize,
    }

    impl Reader {
        fn frame(&mut self, session: &mut Session) {
            if session.draw().restart {
                let _ = session.input.take_moved();
                session.reopen();
                self.opened += 1;
                self.word = None;
            } else if told(session).is_some() {
                self.told += 1;
                self.word = None;
            }
        }

        fn types(&mut self, session: &mut Session, letter: char) {
            if self.word.is_none() {
                let around = session.input.surrounding(session.connection, 64, 64);
                let around = around.expect("the connection is open");
                let before: String = String::from_utf16(
                    &around.text.encode_utf16().collect::<Vec<_>>()
                        [..usize::try_from(around.start).unwrap()],
                )
                .unwrap();
                let word = before.rsplit(' ').next().unwrap().to_owned();
                let end = around.offset + around.start;
                let start = end - i32::try_from(word.encode_utf16().count()).unwrap();
                if start < end {
                    let region = Request::ComposeRegion { start, end };
                    assert_ne!(session.send(region), Outcome::Refused);
                }
                self.word = Some(word);
            }
            let word = self.word.as_mut().unwrap();
            word.push(letter);
            let compose = Request::Compose {
                text: word.clone(),
                cursor: 1,
            };
            assert_ne!(session.send(compose), Outcome::Refused);
        }

        /// Each with a frame after it.
        fn writes(&mut self, session: &mut Session, text: &str) {
            for letter in text.chars() {
                if letter == ' ' {
                    self.word = None;
                    assert_ne!(session.send(Request::FinishComposing), Outcome::Refused);
                    assert_ne!(session.send(typed(" ")), Outcome::Refused);
                } else {
                    self.types(session, letter);
                }
                self.frame(session);
            }
        }
    }

    #[test]
    fn a_new_connection_says_what_stands_in_the_field() {
        for keyboard in [
            KeyboardType::Default,
            KeyboardType::EmailAddress,
            KeyboardType::URL,
        ] {
            for (text, selection, before, selected, after) in [
                ("one two", 7..7, "one two", "", ""),
                ("one two", 0..0, "", "", "one two"),
                ("one two", 4..4, "one ", "", "two"),
                ("one two", 5..5, "one t", "", "wo"),
                ("one two", 4..7, "one ", "two", ""),
                // Two units, and on each side of them.
                ("a\u{1f511}b", 1..1, "a", "", "\u{1f511}b"),
                ("a\u{1f511}b", 3..3, "a\u{1f511}", "", "b"),
                ("a\u{1f511}b", 1..3, "a", "\u{1f511}", "b"),
                ("", 0..0, "", "", ""),
            ] {
                let field = Field::holding(text, selection.clone());
                let session = Session::telling(true, keyboard, field);
                let units = |position| i32::try_from(position).unwrap();
                let said = (
                    text.to_owned(),
                    units(selection.start),
                    units(selection.end),
                );
                assert_eq!(initial(&session), Some(said), "{text} {selection:?}");
                let answers = QUERIES.map(|query| session.query(query));
                assert_eq!(answers, [before, after, selected], "{text} {selection:?}");
                session.agrees();
            }
        }
    }

    /// The case of the issue: "h", the keyboard closed and opened, "el".
    #[test]
    fn a_word_goes_on_after_the_keyboard_was_closed() {
        // Android opens the connection before the field is drawn, or after.
        for before in [true, false] {
            let (mut session, mut reader) = (knowing("", 0..0), Reader::default());
            reader.writes(&mut session, "h");
            session.ask(Request::FinishComposing);
            session.input.focus(Some(KeyboardType::Default));
            if before {
                session.reopen();
                assert_eq!(initial(&session), None, "which field it is, is not known");
                assert_eq!(session.all(), "");
            } else {
                assert!(!session.draw().restart);
                session.reopen();
            }
            reader = Reader::default();
            reader.frame(&mut session);
            assert_eq!(reader.opened, usize::from(before));
            assert_eq!(initial(&session), Some(("h".to_owned(), 1, 1)));
            reader.writes(&mut session, "el");
            assert_eq!(reader.word.as_deref(), Some("hel"));
            assert_eq!(session.field.text(), "hel");
            session.agrees();
            assert_eq!(reader.opened, usize::from(before), "and none after that");
        }
    }

    #[test]
    fn an_empty_field_needs_one_connection() {
        let mut session = knowing("", 0..0);
        session.input.focus(Some(KeyboardType::Default));
        session.reopen();
        assert!(!session.draw().restart);
        assert_eq!(initial(&session), Some((String::new(), 0, 0)));
        session.commit("a");
        session.agrees();
    }

    /// The other cases of the issue: what comes between two letters on the screen.
    #[test]
    fn the_word_around_the_cursor_is_known_after_any_change() {
        type Between = fn(&mut Session);
        let cases: [(&str, Between, char, &str, &str); 6] = [
            (
                "one twoo",
                |session| plain_key(session, KEYCODE_DEL),
                'r',
                "twor",
                "one twor",
            ),
            (
                "he",
                |session| letter_key(session, 'l'),
                'l',
                "hell",
                "hell",
            ),
            (
                "one hel",
                |session| {
                    plain_key(session, KEYCODE_DPAD_LEFT);
                    let _ = session.draw();
                    session.reopen();
                    plain_key(session, KEYCODE_DPAD_LEFT);
                },
                'a',
                "ha",
                "one hael",
            ),
            // A tap.
            (
                "blue hel",
                |session| session.field.selection = 2..2,
                'a',
                "bla",
                "blaue hel",
            ),
            // Home, and back.
            (
                "he",
                |session| {
                    session.input.suspend();
                    session.reopen();
                },
                'l',
                "hel",
                "hel",
            ),
            (
                "he\u{1f511}",
                |session| letter_key(session, 'l'),
                'l',
                "he\u{1f511}ll",
                "he\u{1f511}ll",
            ),
        ];
        for (text, between, letter, word, left) in cases {
            let (mut session, mut reader) = (knowing("", 0..0), Reader::default());
            reader.writes(&mut session, text);
            assert_eq!(session.field.text(), text);
            assert_eq!(reader.opened, 0, "{text}");
            between(&mut session);
            // The input method starts over, whether it is asked to or already has.
            reader.word = None;
            reader.frame(&mut session);
            let start = initial(&session).expect("the text is known");
            assert_eq!(start.0, session.field.text());
            // What was composed is ended by then.
            assert!(!session.draw().restart);
            session.agrees();
            reader.writes(&mut session, &letter.to_string());
            assert_eq!(reader.word.as_deref(), Some(word));
            assert_eq!(session.field.text(), left);
            session.agrees();
        }
    }

    /// The input method has typed nothing: it is told, and keeps its connection.
    #[test]
    fn keys_of_the_devices_own_are_told_and_need_no_other_connection() {
        let mut session = knowing("one ", 4..4);
        for (at, letter) in "two \u{1f511}three".chars().enumerate() {
            letter_key(&mut session, letter);
            assert!(!session.draw().restart, "{at}");
            let end = i32::try_from(session.field.text.len()).unwrap();
            assert_eq!(told(&mut session), Some([end, end]), "{at}");
            session.agrees();
            let _ = session.draw();
            assert_eq!(told(&mut session), None, "once");
        }
        plain_key(&mut session, KEYCODE_DPAD_LEFT);
        assert!(!session.draw().restart);
        let place = i32::try_from(session.field.text.len()).unwrap() - 1;
        assert_eq!(told(&mut session), Some([place, place]));
        assert_eq!(session.query(Query::AfterCursor(9)), "e");
    }

    /// Android passes a place on only if it is another than before.
    #[test]
    fn a_text_changed_behind_the_cursor_needs_another_connection() {
        let mut session = knowing("abc", 1..1);
        plain_key(&mut session, KEYCODE_FORWARD_DEL);
        assert!(session.draw().restart);
        assert_eq!(told(&mut session), None);
        session.reopen();
        assert_eq!(initial(&session), Some(("ac".to_owned(), 1, 1)));
        // Also when it was elsewhere in between, within one frame.
        letter_key(&mut session, 'b');
        plain_key(&mut session, KEYCODE_DPAD_LEFT);
        assert!(session.draw().restart);
        assert_eq!(told(&mut session), None);
        session.reopen();
        assert_eq!(initial(&session), Some(("abc".to_owned(), 1, 1)));
        assert!(!session.draw().restart);
    }

    /// A word that is under way, or only marked, is ended by another connection, and
    /// the input method is told of no place before that.
    #[test]
    fn a_key_in_the_middle_of_a_word_ends_it_first() {
        for marked in [false, true] {
            let mut session = knowing("one he", 6..6);
            session.ask(Request::ComposeRegion { start: 4, end: 6 });
            if !marked {
                session.compose("hel");
            }
            letter_key(&mut session, 'l');
            assert_eq!(told(&mut session), None);
            assert!(session.draw().restart, "marked only: {marked}");
            assert_eq!(told(&mut session), None);
            session.reopen();
            let _ = session.draw();
            assert_eq!(session.field.marked, None, "ended");
            session.agrees();
            let text = if marked { "one hel" } else { "one hell" };
            assert_eq!(session.all(), text);
            // From then on it is told.
            letter_key(&mut session, 'o');
            assert!(!session.draw().restart);
            assert!(told(&mut session).is_some());
        }
    }

    /// The place told is one that no edit of the input method's own still moves.
    #[test]
    fn no_place_is_told_while_an_edit_waits() {
        // The edit waits when the key comes.
        let mut session = knowing("abc", 3..3);
        assert_eq!(session.send(typed("d")), Outcome::Queued);
        letter_key(&mut session, 'x');
        assert_eq!(told(&mut session), None);
        assert!(session.draw().restart);
        assert_eq!(told(&mut session), None);
        assert_eq!(session.field.text(), "abcxd");
        session.reopen();
        assert_eq!(initial(&session), Some(("abcxd".to_owned(), 5, 5)));
        // So it does when Android opens the next connection.
        let mut session = knowing("abc", 3..3);
        let _ = session.send(typed("d"));
        letter_key(&mut session, 'x');
        session.reopen();
        assert_eq!(initial(&session), None, "what it will be is not known");
        assert!(!session.draw().restart, "the edit goes first");
        assert!(session.draw().restart);
        session.reopen();
        assert_eq!(initial(&session), Some(("abcxd".to_owned(), 5, 5)));
        // It comes after the key, and before the input method is told.
        let mut session = knowing("abc", 3..3);
        letter_key(&mut session, 'x');
        assert!(!session.draw().restart);
        assert!(session.input.take_moved());
        let _ = session.send(typed("d"));
        assert_eq!(session.input.placed(), None);
        assert!(session.draw().restart, "but another connection is");
        session.reopen();
        assert_eq!(initial(&session), Some(("abcxd".to_owned(), 5, 5)));
        let _ = session.draw();
        session.agrees();
    }

    #[test]
    fn both_keyboards_by_turns_go_on_with_the_same_word() {
        let (mut session, mut reader) = (knowing("", 0..0), Reader::default());
        for (at, letter) in "qwertyuiop".chars().enumerate() {
            if at % 2 == 0 {
                letter_key(&mut session, letter);
            } else {
                reader.types(&mut session, letter);
            }
            reader.frame(&mut session);
            assert_eq!(session.field.text(), "qwertyuiop"[..=at]);
        }
        assert_eq!(reader.word.as_deref(), Some("qwertyuiop"));
        session.agrees();
        // As without the text: once for every change from the screen to the keys.
        assert_eq!((reader.opened, reader.told), (4, 1));
    }

    #[test]
    fn what_the_app_does_to_the_field_is_in_the_next_connection() {
        // A search that is cleared, and a form that is filled in anew.
        for text in ["", "what the app put there"] {
            for composing in [false, true] {
                let (mut session, mut reader) = (knowing("one ", 4..4), Reader::default());
                reader.writes(&mut session, if composing { "hel" } else { "hel " });
                let end = text.len();
                let after = session.draw_with(|session| {
                    session.field = Field::holding(text, end..end);
                });
                assert!(after.restart);
                assert_eq!(told(&mut session), None);
                for query in QUERIES {
                    let answer = session.input.query(session.connection, query);
                    assert_eq!(answer, None, "the connection has ended");
                }
                session.reopen();
                let end = i32::try_from(end).unwrap();
                assert_eq!(initial(&session), Some((text.to_owned(), end, end)));
                assert!(!session.draw().restart);
                session.commit("x");
                assert_eq!(session.field.text(), format!("{text}x"));
                session.agrees();
            }
        }
        // It is cleared once more before the next connection opens.
        let mut session = knowing("one", 3..3);
        for text in ["two", ""] {
            let _ = session.draw_with(|session| {
                session.field = Field::holding(text, text.len()..text.len());
            });
        }
        session.reopen();
        assert_eq!(initial(&session), Some((String::new(), 0, 0)));
    }

    #[test]
    fn nothing_is_said_of_the_field_before() {
        let mut session = knowing("the text of one", 3..3);
        session.others.push((2, Field::holding("two", 3..3)));
        session.input.focus(Some(KeyboardType::Default));
        session.show(2);
        session.reopen();
        assert_eq!(initial(&session), None);
        for query in QUERIES {
            assert_eq!(session.query(query), "");
        }
        assert!(session.draw().restart);
        session.reopen();
        assert_eq!(initial(&session), Some(("two".to_owned(), 3, 3)));
        // A field shown without a word of it is not asked.
        let asked = session.asked;
        session.show(1);
        let _ = session.draw();
        assert_eq!(session.asked, asked);
        // Nor is anything kept once none has focus.
        session.show(2);
        session.lose_the_field();
        assert_eq!(session.input.text, None);
        assert!(session.input.view.is_empty());
    }

    /// Nothing of what stands in a password field: no character, no length, no place.
    #[test]
    fn a_password_that_is_there_is_never_asked_for() {
        let nothing = |session: &Session| {
            assert_eq!(session.asked, 0, "its text was taken from the field");
            assert_eq!(session.input.text, None);
            assert_eq!(initial(session), None);
        };
        let empty = |session: &Session| {
            for query in QUERIES {
                assert_eq!(session.query(query), "", "{query:?}");
            }
            let around = session.input.surrounding(session.connection, 99, 99);
            let around = around.expect("the connection is open");
            assert_eq!((around.start, around.end, around.offset), (0, 0, 0));
        };
        let field = Field::holding("hunter2", 7..7);
        let mut session = Session::telling(true, KeyboardType::Password, field);
        session.acts = acts;
        nothing(&session);
        empty(&session);
        // Only what this connection typed, and that as stand-ins.
        session.commit("x");
        assert_eq!(session.all(), "\u{2022}");
        nothing(&session);
        // A key of the device's own, after typing and before it.
        for restart in [true, false] {
            letter_key(&mut session, 'y');
            assert_eq!(session.draw().restart, restart);
            assert_eq!(told(&mut session), None);
            assert_eq!(session.input.placed(), None);
            if restart {
                session.reopen();
            }
            nothing(&session);
            empty(&session);
        }
        // The keyboard closed and opened, Home and back, and a change by the app.
        session.input.focus(Some(KeyboardType::Password));
        session.reopen();
        assert!(!session.draw().restart);
        session.input.suspend();
        session.reopen();
        let _ = session.draw();
        let _ = session.draw_with(|session| session.field = Field::holding("other", 5..5));
        session.reopen();
        let _ = session.draw();
        nothing(&session);
        empty(&session);
        // Handed over all the same, it is not kept.
        session.input.learn(1, "hunter2");
        nothing(&session);
        // A field that becomes one while it is open: what was kept goes at once.
        let mut session = knowing("hunter2", 7..7);
        session.asked = 0;
        session.input.focus(Some(KeyboardType::Password));
        nothing(&session);
        session.reopen();
        let _ = session.draw();
        nothing(&session);
        empty(&session);
    }

    /// A letter waits from the connection before when the app changes the text and a key
    /// comes, all in one frame.
    #[test]
    fn a_view_that_counts_on_a_waiting_edit_ends_with_a_key() {
        let mut session = knowing("abcdef", 3..3);
        let _ = session.send(Request::Compose {
            text: "x".to_owned(),
            cursor: 0,
        });
        session.reopen();
        assert_eq!(initial(&session), Some(("abcxdef".to_owned(), 3, 3)));
        session.field = Field::holding("QRST", 2..2);
        session.acts = |field, _| field.selection = 0..field.text.len();
        hand_on(&mut session, device_key(KEYCODE_A, META_CTRL_ON, '\0'));
        let _ = session.send(Request::Commit {
            text: "y".to_owned(),
            cursor: 5,
        });
        assert!(session.draw().restart);
        assert_eq!(session.field.text(), "xy");
        assert_eq!(session.field.selection, 2..2);
        session.reopen();
        let _ = session.draw();
        session.agrees();
    }

    /// As `a_word_is_whole_whatever_went_before`, with the text known.
    #[test]
    fn a_word_is_whole_in_a_field_with_text() {
        for seed in [0x9e37_79b9_7f4a_7c15, 0x2545_f491_4f6c_dd1d] {
            let mut dice = Dice(seed);
            for round in 0..100_000 {
                let mut writer = Writer::telling(true, &mut dice);
                let steps = dice.below(12);
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for _ in 0..steps {
                        writer.does_anything(&mut dice);
                    }
                    writer.writes_a_word(&mut dice);
                }));
                assert!(done.is_ok(), "round {round}:\n{}", writer.log.join("\n"));
            }
        }
    }

    /// The kind that was told last is of another field: the focus came to the password in
    /// a frame in which the app told nothing.
    #[test]
    fn a_password_says_so_itself_whatever_was_told() {
        let password = editor_options(KeyboardType::Password);
        for early in [false, true] {
            let mut session = knowing("a@b.example", 11..11);
            session.others.push((2, Field::holding("hunter2", 7..7)));
            session.passwords = Some(vec![2]);
            session.asked = 0;
            session.input.focus(Some(KeyboardType::EmailAddress));
            if early {
                session.reopen();
            }
            session.show(2);
            // A connection to it as an e-mail address does not stay.
            assert_eq!(session.draw().restart, early);
            assert!(!session.draw().restart, "asked for once");
            let opened = session.input.open().expect("a field has focus");
            session.connection = opened.connection;
            assert_eq!(opened.options, password);
            session.commit("x");
            assert_eq!(session.all(), "\u{2022}");
            letter_key(&mut session, 'y');
            assert!(session.draw().restart);
            session.reopen();
            assert_eq!(session.all(), "");
            assert_eq!(initial(&session), None);
            assert_eq!(session.asked, 0, "its text was taken from the field");
            assert_eq!(session.input.text, None);
        }
        // One that becomes a password with nobody saying a word.
        let mut session = knowing("hunter2", 7..7);
        session.passwords = Some(vec![1]);
        session.asked = 0;
        assert!(session.draw().restart);
        assert_eq!(session.input.text, None);
        assert_eq!(session.all(), "");
        let opened = session.input.open().expect("a field has focus");
        session.connection = opened.connection;
        assert_eq!(opened.options, password);
        assert_eq!((initial(&session), session.asked), (None, 0));
        assert!(!session.draw().restart);
    }

    #[test]
    fn a_field_that_cannot_say_what_it_is_is_not_asked_for_its_text() {
        let field = Field::holding("hunter2", 7..7);
        let mut session = Session::telling(true, KeyboardType::Default, Field::default());
        session.passwords = None;
        session.others.push((2, field));
        session.asked = 0;
        session.go_to(2, KeyboardType::Default);
        session.reopen();
        letter_key(&mut session, 'y');
        assert!(!session.draw().restart);
        assert_eq!((initial(&session), session.asked), (None, 0));
        session.commit("x");
        assert_eq!(session.all(), "x");
    }

    /// The field took less than was typed.
    #[test]
    fn a_field_that_refuses_a_character_is_asked_again() {
        let mut session = knowing("ab", 2..2);
        session.room = 3;
        session.commit("cd");
        assert_eq!(session.field.text(), "abc");
        assert!(session.draw().restart);
        assert!(!session.draw().restart, "asked for once");
        session.reopen();
        assert_eq!(initial(&session), Some(("abc".to_owned(), 3, 3)));
        assert!(!session.draw().restart);
        // In a word: after it.
        let mut session = knowing("ab", 2..2);
        session.room = 3;
        session.compose("cd");
        assert!(!session.draw().restart);
        let _ = session.send(Request::FinishComposing);
        assert!(session.draw().restart);
        session.reopen();
        let _ = session.draw();
        session.agrees();
    }

    /// As `the_view_and_the_field_never_part`, from a text that was there, and with
    /// keys of the device's own in between.
    #[test]
    fn the_view_and_a_field_with_text_never_part() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |below: i32| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            i32::try_from(state % u64::try_from(below).unwrap()).unwrap()
        };
        const TEXTS: [&str; 5] = ["", "a", "bc", "\u{1f511}", "d\u{eb}\u{1f511}f"];
        for _ in 0..400 {
            let at = [0, 1, 3, 4, 7][usize::try_from(next(5)).unwrap()];
            let mut session = knowing("a\u{1f511}b cd", at..at);
            for _ in 0..40 {
                let text = TEXTS[usize::try_from(next(5)).unwrap()].to_owned();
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
                if next(8) == 0 {
                    letter_key(&mut session, 'k');
                    if session.draw().restart {
                        session.reopen();
                        assert!(!session.draw().restart);
                    }
                    let _ = told(&mut session);
                    session.agrees();
                }
            }
        }
    }
}
