//! What Android is told about a text field, and what an input method's edits do
//! to one, as plain data: no Android, no GPUI. The Android-only glue
//! (`android::jni`, `android::window`, `accessibility`, `GpuiActivity.java`)
//! performs what is decided here, so the decisions are tested on any host.
//!
//! An edit goes: `InputConnection` (Java, UI thread) → [`Request`] →
//! [`TextInput`], which keeps the input method's view of the text and queues an
//! [`ImeEvent`] → [`deliver`], on GPUI's thread, before anything else reaches
//! the window → [`field_edits`] → the field. All positions are UTF-16.

use std::cell::Cell;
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
    /// Over the composing text. This is its range and not what the field has
    /// marked: a field marks whole characters as a person sees them, and an
    /// accent composed after a letter would take the letter with it.
    Composing(Near),
    Near(Near),
    /// Over the field's composing text, or over its selection when it has none:
    /// from an input method whose positions no longer hold.
    Loose,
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
/// The view starts empty, whatever the field holds, and follows the input
/// method's own edits. A password field's view is made of stand-ins only.
///
/// Connections are numbered, and an edit is queued with the number of its
/// connection. `F` is GPUI's identity of a field: an edit is delivered to the
/// field its connection was opened for, or not at all.
///
/// The view is only good for as long as nothing else changes the field. When
/// something does, the open connection goes on *blind*, without a view and with
/// no edit by position, until the input method has opened another.
pub struct TextInput<F> {
    keyboard: Option<KeyboardType>,
    opened: i64,
    live: bool,
    blind: bool,
    view: Vec<u16>,
    selection: Range<usize>,
    composing: Option<Range<usize>>,
    /// The field may hold composing text of a view that is gone.
    unfinished: bool,
    queue: VecDeque<(i64, ImeEvent)>,
    /// The field being edited and how it was left, once it has been drawn.
    field: Option<F>,
    state: Option<FieldState>,
    changing: Option<Changing>,
    /// A key was pressed: what follows waits for what the key does to be drawn.
    held: bool,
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
            unfinished: false,
            queue: VecDeque::new(),
            field: None,
            state: None,
            changing: None,
            held: false,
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
        self.accent = 0;
        self.go_blind();
        if keyboard.is_none() {
            self.live = false;
            self.unfinished = false;
            self.queue.clear();
            self.field = None;
            self.state = None;
            self.changing = None;
            self.held = false;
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
        self.unfinished |= self.composing.take().is_some();
    }

    /// Open a connection to the focused field, in place of the one before.
    /// Nothing without a field.
    pub fn open(&mut self) -> Option<Opened> {
        let options = editor_options(self.keyboard?);
        self.clear_view();
        // The same field, for all this knows: what was typed stays typed.
        if std::mem::take(&mut self.unfinished) {
            self.push(ImeEvent::FinishComposing);
        }
        self.opened += 1;
        self.live = true;
        self.blind = false;
        self.restart = false;
        Some(Opened {
            connection: self.opened,
            options,
        })
    }

    fn push(&mut self, event: ImeEvent) {
        self.queue.push_back((self.opened, event));
    }

    /// Whether anything is queued.
    pub fn is_waiting(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Whether a text field has focus.
    pub fn has_field(&self) -> bool {
        self.keyboard.is_some()
    }

    /// The edits for `field`, which is as `state` says, oldest first and up to
    /// the first key.
    pub fn take(&mut self, field: F, state: FieldState) -> Vec<ImeEvent> {
        if self.changing.is_some() || self.held {
            return Vec::new();
        }
        if self.field != Some(field) {
            self.queue.clear();
            return Vec::new();
        }
        self.notice(state);
        let mut events = Vec::new();
        while let Some((_, event)) = self.queue.pop_front() {
            let key = match &event {
                ImeEvent::Key(key) => Some(*key),
                _ => None,
            };
            events.push(event);
            if let Some(key) = key {
                self.held = key.down;
                break;
            }
        }
        events
    }

    /// The edits taken last left the field like this.
    pub fn applied(&mut self, state: FieldState) {
        self.state = Some(state);
    }

    /// A frame was drawn, with this field in it. Returns whether the input
    /// method has to open another connection.
    pub fn drawn(&mut self, field: Option<(F, FieldState)>) -> bool {
        self.held = false;
        if let Some((field, state)) = field
            && self.keyboard.is_some()
        {
            if let Some(changing) = self.changing.take() {
                self.changed(changing, self.field == Some(field));
                self.field = Some(field);
                self.state = Some(state);
            } else if self.field == Some(field) {
                self.notice(state);
            }
        }
        std::mem::take(&mut self.restart)
    }

    /// The field given focus was drawn, and is the `same` as before or another.
    fn changed(&mut self, changing: Changing, same: bool) {
        let Changing { drawn, passed } = changing;
        self.queue
            .retain(|(connection, _)| *connection > passed || (same && *connection <= drawn));
        if self.opened == passed && !(same && passed == drawn) {
            // The open connection is to a field that has lost focus.
            self.live = false;
        }
    }

    /// The field is as `state` says. When the input method's edits did not leave
    /// it so, its positions hold no longer.
    fn notice(&mut self, state: FieldState) {
        if self.state.as_ref() == Some(&state) {
            return;
        }
        self.state = Some(state);
        self.queue.retain_mut(|(_, event)| match event {
            ImeEvent::Select(_)
            | ImeEvent::Insert {
                place: Place::Near(_),
                ..
            } => false,
            ImeEvent::Insert {
                place: place @ Place::Composing(_),
                ..
            } => {
                *place = Place::Loose;
                true
            }
            // Measured in a view that is not the field's text.
            ImeEvent::DeleteKey { reach, .. } => {
                *reach = reach.unseen();
                true
            }
            ImeEvent::DeleteAround {
                before,
                kept,
                after,
            } => {
                *before = before.unseen();
                *kept = Kept::Marked;
                *after = after.unseen();
                true
            }
            _ => true,
        });
        if self.live && !self.blind {
            self.go_blind();
            self.restart = true;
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
        if self.composing.take().is_some() || std::mem::take(&mut self.unfinished) {
            self.push(ImeEvent::FinishComposing);
        }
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
            Request::Commit { text, .. } => {
                self.unfinished = false;
                ImeEvent::Insert {
                    place: Place::Loose,
                    text,
                    composing: false,
                }
            }
            Request::Compose { text, .. } => {
                let composing = !text.is_empty();
                self.unfinished = composing;
                ImeEvent::Insert {
                    place: Place::Loose,
                    text,
                    composing,
                }
            }
            Request::FinishComposing => {
                self.unfinished = false;
                ImeEvent::FinishComposing
            }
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
            Request::ComposeRegion { .. } | Request::Replace { .. } | Request::Select { .. } => {
                return;
            }
        };
        self.push(event);
    }

    fn request_seeing(&mut self, request: Request) {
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
                self.composing = (!region.is_empty()).then_some(region);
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
                self.remove(range);
                self.push(ImeEvent::DeleteKey { forward, reach });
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

/// What `event` does to a field whose composing text is `marked` and whose
/// selection is `selection`, one after the other.
pub fn field_edits(
    event: ImeEvent,
    marked: Option<Range<usize>>,
    selection: Option<Range<usize>>,
    text_at: Text,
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
                Place::Composing(near) | Place::Near(near) => Some(near.on(&selection)),
                Place::Loose if marked.is_none() && text.is_empty() => return Vec::new(),
                Place::Loose => marked,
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
        // Not the field's: `deliver` hands it on.
        ImeEvent::Key(_) => Vec::new(),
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

/// A window, to [`deliver`].
pub trait Target {
    type Field: Copy + PartialEq;

    /// Locked for no longer than `f` takes.
    fn input<R>(&mut self, f: impl FnOnce(&mut TextInput<Self::Field>) -> R) -> R;

    /// The field that takes text now, and how it is.
    fn field(&mut self) -> Option<(Self::Field, FieldState)>;

    /// Do to that field what [`field_edits`] says of `event`.
    fn edit(&mut self, event: ImeEvent);

    /// Give the window a key. Called by [`Target::key`] alone.
    fn dispatch(&mut self, key: Key);

    /// Give the window a key, with [`escape_press`] saying what it is.
    fn key(&mut self, key: Key) {
        let _dispatched = Dispatched::begin(key);
        self.dispatch(key);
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

/// Hand on what the input method asked for, in its order. This comes before
/// anything else that reaches the window, so that a key or a tap finds the text
/// that was typed before it.
pub fn deliver(target: &mut impl Target) {
    while target.input(|input| input.is_waiting()) {
        let Some((field, state)) = target.field() else {
            return;
        };
        let events = target.input(|input| input.take(field, state));
        if events.is_empty() {
            return;
        }
        let mut edited = false;
        for event in events {
            if let ImeEvent::Key(key) = event {
                // What the key does to the field is not the input method's.
                record(target, std::mem::take(&mut edited));
                target.key(key);
            } else {
                target.edit(event);
                edited = true;
            }
        }
        record(target, edited);
    }
}

fn record(target: &mut impl Target, edited: bool) {
    if edited && let Some((_, state)) = target.field() {
        target.input(|input| input.applied(state));
    }
}

/// A key from a keyboard of the device's own, after what was typed before it.
pub fn deliver_key(target: &mut impl Target, key: Key) {
    deliver(target);
    let key = key.on_the_keypad();
    let waiting = target.input(|input| input.accent(key.device));
    let types = key.character().is_some();
    let depends = key.down && (types || key.repeat || key.accent != 0 || waiting != 0);
    let in_field = depends && target.field().is_some();
    if !target.input(|input| input.lets_through(key, in_field)) {
        return;
    }
    if !in_field {
        if key.down && !key.is_modifier() {
            // Nothing for an accent to go on, whichever keyboard's it is.
            target.input(|input| input.accent = 0);
        }
        target.key(key);
        return;
    }
    let joined = (waiting != 0 && types).then(|| Joined {
        accent: waiting,
        character: target.join(waiting, key.unicode),
    });
    let Pressed { first, key } = target.input(|input| input.press(key, joined));
    if let Some(character) = first {
        for down in [true, false] {
            target.key(Key {
                device: VIRTUAL_KEYBOARD,
                code: KEYCODE_UNKNOWN,
                down,
                repeat: false,
                meta: 0,
                unicode: u32::from(character),
                accent: 0,
                plain: 0,
            });
        }
    }
    if let Some(key) = key {
        target.key(key);
    }
}

/// What a window does after a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfterFrame {
    /// Have the input method open another connection.
    pub restart: bool,
    /// Draw another frame: edits that waited for this one can go to the field.
    pub again: bool,
}

/// A frame was drawn.
pub fn frame_drawn(target: &mut impl Target) -> AfterFrame {
    if !target.input(|input| input.has_field()) {
        return AfterFrame {
            restart: false,
            again: false,
        };
    }
    let field = target.field();
    let drawn = field.is_some();
    target.input(|input| AfterFrame {
        restart: input.drawn(field),
        again: drawn && input.is_waiting(),
    })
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

        fn receive(&mut self, event: ImeEvent) {
            let text = self.text.clone();
            let mut text_at = |range: Range<usize>| {
                let end = range.end.min(text.len());
                // As GPUI's inputs: a character that is split is given whole.
                let split = (0xdc00..0xe000).contains(text.get(range.start).unwrap_or(&0));
                let start = range.start - usize::from(split && range.start > 0);
                Some(String::from_utf16_lossy(&text[start.min(end)..end]))
            };
            let selection = Some(self.selection.clone());
            for edit in field_edits(event, self.marked.clone(), selection, &mut text_at) {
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
                    }
                }
            }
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
        /// What [`escape_press`] said at each of them.
        escapes: Vec<Option<EscapePress>>,
    }

    impl Target for Session {
        type Field = u32;

        fn input<R>(&mut self, f: impl FnOnce(&mut TextInput<u32>) -> R) -> R {
            f(&mut self.input)
        }

        fn field(&mut self) -> Option<(u32, FieldState)> {
            if self.fieldless {
                return None;
            }
            let text = self.field.text.iter().fold(7u64, |hash, unit| {
                hash.wrapping_mul(0x100_0000_01b3) ^ u64::from(*unit)
            });
            let selection = Some(self.field.selection.clone());
            Some((self.id, FieldState { text, selection }))
        }

        fn edit(&mut self, event: ImeEvent) {
            self.field.receive(event);
        }

        fn dispatch(&mut self, key: Key) {
            if key.down {
                self.escapes.push(escape_press());
                self.keys.push((key.code, self.field.text()));
                // As GPUI does with a character it prefers to the bindings.
                if let Some(character) = key.character().filter(|_| !self.fieldless) {
                    self.field.replace(None, &character.to_string());
                }
            }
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
            let mut session = Session {
                input: TextInput::new(),
                connection: 0,
                field,
                id: 1,
                others: Vec::new(),
                fieldless: false,
                keys: Vec::new(),
                escapes: Vec::new(),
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
            frame_drawn(self)
        }

        /// A request that waits for the next frame.
        fn send(&mut self, request: Request) -> Outcome {
            self.input.request(self.connection, request)
        }

        /// A request, and the frame after it.
        fn ask(&mut self, request: Request) {
            assert_ne!(self.send(request), Outcome::Refused);
            deliver(self);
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
        assert!(!session.input.is_waiting());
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
    fn enter_finds_the_text_typed_before_it_and_not_what_comes_after() {
        let mut session = Session::new();
        let _ = session.send(typed("hunter2"));
        let _ = session.send(Request::Key(ENTER));
        let _ = session.send(typed("x"));
        deliver(&mut session);
        assert_eq!(session.keys, [(66, "hunter2".to_owned())]);
        assert_eq!(
            session.field.text(),
            "hunter2",
            "the key's frame comes first"
        );
        assert!(session.draw().again, "there is more for it");
        deliver(&mut session);
        assert_eq!(session.field.text(), "hunter2x");
        // A key of the device's own.
        let _ = session.send(typed("y"));
        deliver_key(&mut session, ENTER);
        assert_eq!(session.keys[1], (66, "hunter2xy".to_owned()));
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
        deliver_key(&mut session, back);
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
    fn a_change_by_anything_else_starts_a_new_connection() {
        for (change, after) in [
            // The app clears the field, a key deletes, an arrow moves.
            ((|field| *field = Field::default()) as fn(&mut Field), "x"),
            (|field| *field = Field::holding("nigh", 4..4), "nighx"),
            (|field| field.selection = 0..0, "xnight"),
        ] {
            let mut session = Session::new();
            session.commit("night");
            change(&mut session.field);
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
                Request::ComposeRegion { start: 0, end: 5 },
            ] {
                assert_eq!(session.send(request), Outcome::Unchanged);
            }
            session.commit("x");
            assert_eq!(session.field.text(), after);
            session.reopen();
            session.commit("y");
            assert_eq!(session.all(), "y");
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
        session.field = Field::holding("rally", 5..5);
        deliver(&mut session);
        assert_eq!(session.field.text(), "rall", "nothing by position");
        assert!(session.draw().restart);
    }

    #[test]
    fn composing_goes_on_over_such_a_change() {
        let mut session = Session::new();
        session.compose("nig");
        session.field.text.insert(0, u16::from(b'a'));
        session.field.selection = 4..4;
        session.field.marked = Some(1..4);
        assert!(session.draw().restart);
        session.compose("nigh");
        assert_eq!(session.field.text(), "anigh");
        session.compose("");
        assert_eq!(session.field.text(), "a");
        session.compose("");
        assert_eq!(session.field.text(), "a");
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
        session.fieldless = true;
        assert_eq!(hold(&mut session, press(62, 0, ' ')), 1);
        assert_eq!(hold(&mut session, press(29, 0, 'a')), 1);
        assert_eq!(hold(&mut session, ENTER), 1);
        assert_eq!(hold(&mut session, press(20, 0, '\0')), 3);
        // What was typed before a repeat that is dropped is not.
        session.fieldless = false;
        let _ = session.send(typed("x"));
        deliver_key(
            &mut session,
            Key {
                repeat: true,
                ..ENTER
            },
        );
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
        session.fieldless = true;
        let circumflex = on(Layout::German, 68, 0);
        deliver_key(&mut session, circumflex);
        deliver_key(&mut session, on(Layout::German, 33, 0));
        let codes: Vec<i32> = session.keys.iter().map(|key| key.0).collect();
        assert_eq!(codes, [68, 33]);
        assert_eq!(session.input.accent(0), 0);
        // Nor does one wait until there is a field again.
        session.fieldless = false;
        deliver_key(&mut session, circumflex);
        session.fieldless = true;
        deliver_key(&mut session, ENTER);
        session.fieldless = false;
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
        assert_eq!(session.all(), "might ");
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
                        session.field.text.push(u16::from(b' '));
                        assert!(session.draw().restart);
                        session.field.text.pop();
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
}
