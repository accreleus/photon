//! Couch mode's on-screen keyboard (`model::couch`): a controller types into a text field with no
//! keyboard on the sofa. GPUI-free; the model opens it on a field and writes every change to that
//! field through the call a keystroke makes, and the view draws [`KeyboardView`].
//!
//! The TV norms (tvOS's and the consoles' grids, the web client having none):
//!
//! - A grid of keys: the digits, three rows of letters with the e-mail and address marks (`@`,
//!   `.`, `-`, `_`, `:` and `/`), then the actions: Shift, the symbol layer, Space, Delete, Close
//!   keyboard (closes it, the text as typed: what Guide and Escape do), Done.
//!   The d-pad or stick walks it and wraps at the edges; A types the key under the cursor.
//! - **B** deletes the last character; with nothing left to delete it closes the keyboard (the
//!   text stays as typed). **X** types a space, **Y** is Done (closes it and submits the field's
//!   form where Return would). **LB** is Shift (one letter, then off), **RB** the symbol layer.
//! - A secure field (a password) shows its text masked, as the field does, and nothing it types is
//!   ever logged or put in the pilot's state but its length.

use zeroize::Zeroizing;

use super::spatial::Direction;

/// What a text field is to the keyboard: its element id, its label, and whether it is secure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub secure: bool,
}

/// One key of the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Shift,
    Symbols,
    Space,
    Delete,
    /// Close the keyboard, the text kept as typed (Guide, Escape).
    Close,
    Done,
}

impl Key {
    /// The key's label as drawn ("Space", "⌫", "Done", the character).
    pub fn label(self, shift: bool, symbols: bool) -> String {
        match self {
            Key::Char(c) if shift && !symbols => c.to_uppercase().collect(),
            Key::Char(c) => c.to_string(),
            Key::Shift => "Shift".to_owned(),
            Key::Symbols if symbols => "ABC".to_owned(),
            Key::Symbols => "#+=".to_owned(),
            Key::Space => "Space".to_owned(),
            Key::Delete => "Delete".to_owned(),
            Key::Close => "Close keyboard".to_owned(),
            Key::Done => "Done".to_owned(),
        }
    }
}

/// The character rows of the two layers, ten keys each.
const LETTERS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl@", "zxcvbnm.-_"];
const SYMBOLS: [&str; 4] = ["1234567890", "!#$%&*+=?/", ":;'\"()[]{}", "~^`|\\<>,_-"];
/// The last row: the actions.
const ACTIONS: [Key; 6] = [
    Key::Shift,
    Key::Symbols,
    Key::Space,
    Key::Delete,
    Key::Close,
    Key::Done,
];
/// Keys per character row.
pub const COLUMNS: usize = 10;
/// Rows, the actions' included.
pub const ROWS: usize = 5;

/// What the controller asked of the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Move(Direction),
    /// A: the key under the cursor.
    Press,
    /// B: delete, or close when there is nothing to delete.
    Back,
    /// X: a space.
    Space,
    /// Y: Done.
    Done,
    /// LB.
    Shift,
    /// RB.
    Symbols,
    /// A character from a hardware keyboard, typed as it is.
    Char(char),
    /// Escape: close, the text as typed.
    Close,
}

/// What an input did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing changed (a move, a layer).
    Moved,
    /// The text changed: write it to the field.
    Typed,
    /// Closed; the text stays as typed.
    Closed,
    /// Done: closed, and the field's form submits where Return would.
    Done,
}

/// The keyboard open on one field. Its `Debug` gives the text's length only.
pub struct Keyboard {
    field: Field,
    /// The text the field held when the keyboard opened (wiped on drop).
    initial: Zeroizing<String>,
    /// Wiped whenever it is replaced or dropped.
    text: Zeroizing<String>,
    row: usize,
    col: usize,
    shift: bool,
    symbols: bool,
}

impl std::fmt::Debug for Keyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keyboard")
            .field("field", &self.field.id)
            .field("length", &self.text.chars().count())
            .field("cursor", &(self.row, self.col))
            .field("shift", &self.shift)
            .field("symbols", &self.symbols)
            .finish()
    }
}

impl Keyboard {
    /// Open on `field` holding `text`, the cursor on the first letter.
    pub fn open(field: Field, text: &str) -> Keyboard {
        Keyboard {
            field,
            initial: Zeroizing::new(text.to_owned()),
            text: Zeroizing::new(text.to_owned()),
            row: 1,
            col: 0,
            shift: false,
            symbols: false,
        }
    }

    pub fn field(&self) -> &Field {
        &self.field
    }

    /// The text the field held when the keyboard opened (never logged).
    pub fn initial(&self) -> &str {
        &self.initial
    }

    /// The text as typed (for the field; never logged).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The key under the cursor.
    pub fn key(&self) -> Key {
        key_at(self.row, self.col, self.symbols)
    }

    /// The cursor: row and column (the actions' row has six).
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn input(&mut self, input: Input) -> Outcome {
        match input {
            Input::Move(direction) => {
                self.step(direction);
                Outcome::Moved
            }
            Input::Press => self.press(self.key()),
            Input::Back => {
                if self.text.pop().is_some() {
                    Outcome::Typed
                } else {
                    Outcome::Closed
                }
            }
            Input::Space => self.press(Key::Space),
            Input::Done => Outcome::Done,
            Input::Shift => self.press(Key::Shift),
            Input::Symbols => self.press(Key::Symbols),
            Input::Char(c) if !c.is_control() => {
                self.text.push(c);
                Outcome::Typed
            }
            Input::Char(_) => Outcome::Moved,
            Input::Close => Outcome::Closed,
        }
    }

    fn press(&mut self, key: Key) -> Outcome {
        match key {
            Key::Char(c) => {
                let typed: String = if self.shift && !self.symbols {
                    c.to_uppercase().collect()
                } else {
                    c.to_string()
                };
                self.text.push_str(&typed);
                // Shift holds for one letter.
                self.shift = false;
                Outcome::Typed
            }
            Key::Space => {
                self.text.push(' ');
                Outcome::Typed
            }
            Key::Delete => {
                self.text.pop();
                Outcome::Typed
            }
            Key::Shift => {
                self.shift = !self.shift;
                Outcome::Moved
            }
            Key::Symbols => {
                self.symbols = !self.symbols;
                Outcome::Moved
            }
            Key::Close => Outcome::Closed,
            Key::Done => Outcome::Done,
        }
    }

    /// Move the cursor one key, wrapping at the edges. Between a character row (ten keys) and the
    /// actions' row (five) the column keeps its place across the width.
    fn step(&mut self, direction: Direction) {
        let width = |row: usize| {
            if row == ROWS - 1 {
                ACTIONS.len()
            } else {
                COLUMNS
            }
        };
        match direction {
            Direction::Left => self.col = (self.col + width(self.row) - 1) % width(self.row),
            Direction::Right => self.col = (self.col + 1) % width(self.row),
            Direction::Up | Direction::Down => {
                let to = if direction == Direction::Up {
                    (self.row + ROWS - 1) % ROWS
                } else {
                    (self.row + 1) % ROWS
                };
                self.col = (self.col * width(to) + width(to) / 2) / width(self.row);
                self.col = self.col.min(width(to) - 1);
                self.row = to;
            }
        }
    }

    /// What the view draws.
    pub fn view(&self) -> KeyboardView {
        let rows = (0..ROWS)
            .map(|row| {
                let count = if row == ROWS - 1 {
                    ACTIONS.len()
                } else {
                    COLUMNS
                };
                (0..count)
                    .map(|col| {
                        let key = key_at(row, col, self.symbols);
                        KeyCap {
                            label: key.label(self.shift, self.symbols),
                            wide: matches!(key, Key::Space),
                            on: (key == Key::Shift && self.shift)
                                || (key == Key::Symbols && self.symbols),
                            cursor: (row, col) == (self.row, self.col),
                        }
                    })
                    .collect()
            })
            .collect();
        KeyboardView {
            field: self.field.id.clone(),
            label: self.field.label.clone(),
            shown: if self.field.secure {
                "•".repeat(self.text.chars().count())
            } else {
                self.text.to_string()
            },
            length: self.text.chars().count(),
            secure: self.field.secure,
            rows,
        }
    }
}

fn key_at(row: usize, col: usize, symbols: bool) -> Key {
    if row == ROWS - 1 {
        return ACTIONS[col.min(ACTIONS.len() - 1)];
    }
    let layer = if symbols { SYMBOLS } else { LETTERS };
    layer[row].chars().nth(col).map_or(Key::Space, Key::Char)
}

/// One key as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct KeyCap {
    pub label: String,
    /// Space takes the room of several keys.
    pub wide: bool,
    /// Shift or the symbol layer, while on.
    pub on: bool,
    /// The key A types (the ring).
    pub cursor: bool,
}

/// The keyboard as the view draws it and the pilot reports it: the field, its text (masked for a
/// secure field; the pilot gets the length only), and the grid.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct KeyboardView {
    pub field: String,
    pub label: String,
    #[cfg_attr(feature = "automation", serde(skip))]
    pub shown: String,
    pub length: usize,
    pub secure: bool,
    pub rows: Vec<Vec<KeyCap>>,
}

/// What a key press types into the keyboard's field. `key_char`: the character the press
/// carries, which is what is typed when there is one.
///
/// A dead key carries none (´ ` ^ ¨ ~ on many layouts: it types nothing by itself and changes
/// the next key), and here no text input has the focus to combine it with a letter. Where the
/// platform names such a key by its mark (`named_by_its_mark`: the Mac does), the mark is
/// typed: the key's name, when that is one single character and no modifier that makes a
/// shortcut of the key is held (`shortcut_modifier`: Option, Function, Control or Command).
///
/// Elsewhere a key without a character types nothing, as before. Its name says something
/// else there: Linux names a dead key by the US key at its place and combines the letter
/// itself, and the browser gives some letters a name and no character.
pub fn typed_by<'a>(
    key: &'a str,
    key_char: Option<&'a str>,
    shortcut_modifier: bool,
    named_by_its_mark: bool,
) -> Option<&'a str> {
    key_char.or_else(|| {
        (named_by_its_mark && !shortcut_modifier && key.chars().count() == 1).then_some(key)
    })
}

/// The view's keys while the keyboard is open, as its inputs.
pub fn key_input(key: &str, typed: Option<&str>) -> Option<Input> {
    Some(match key {
        "up" => Input::Move(Direction::Up),
        "down" => Input::Move(Direction::Down),
        "left" => Input::Move(Direction::Left),
        "right" => Input::Move(Direction::Right),
        "enter" => Input::Press,
        "escape" => Input::Close,
        "backspace" => Input::Back,
        "tab" => Input::Done,
        _ => {
            let mut chars = typed?.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Input::Char(c)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(secure: bool) -> Field {
        Field {
            id: "sign-in.email".into(),
            label: "Email".into(),
            secure,
        }
    }

    fn type_word(keyboard: &mut Keyboard, word: &str) {
        for target in word.chars() {
            // Walk to the key: find it in the letters layer.
            let (row, col) = LETTERS
                .iter()
                .enumerate()
                .find_map(|(row, keys)| keys.chars().position(|c| c == target).map(|c| (row, c)))
                .expect("a letter key");
            while keyboard.cursor().0 != row {
                keyboard.input(Input::Move(Direction::Down));
            }
            while keyboard.cursor().1 != col {
                keyboard.input(Input::Move(Direction::Right));
            }
            assert_eq!(keyboard.input(Input::Press), Outcome::Typed);
        }
    }

    #[test]
    fn a_types_the_key_under_the_cursor_and_the_cursor_wraps() {
        let mut keyboard = Keyboard::open(field(false), "");
        assert_eq!(keyboard.key(), Key::Char('q'));
        keyboard.input(Input::Move(Direction::Left));
        assert_eq!(keyboard.key(), Key::Char('p'), "wraps left");
        keyboard.input(Input::Move(Direction::Right));
        assert_eq!(keyboard.key(), Key::Char('q'), "wraps right");
        keyboard.input(Input::Move(Direction::Up));
        keyboard.input(Input::Move(Direction::Up));
        assert_eq!(keyboard.cursor().0, ROWS - 1, "wraps up to the actions");
        type_word(&mut keyboard, "rally");
        assert_eq!(keyboard.text(), "rally");
    }

    #[test]
    fn between_the_letters_and_the_actions_the_column_keeps_its_place() {
        let mut keyboard = Keyboard::open(field(false), "");
        // From the right edge of the last letter row down to Done.
        for _ in 0..2 {
            keyboard.input(Input::Move(Direction::Down));
        }
        for _ in 0..9 {
            keyboard.input(Input::Move(Direction::Right));
        }
        keyboard.input(Input::Move(Direction::Down));
        assert_eq!(keyboard.key(), Key::Done);
        // And back up to the right edge.
        keyboard.input(Input::Move(Direction::Up));
        assert_eq!(keyboard.cursor(), (3, 9));
        // Space, in the middle, comes up in the middle.
        keyboard.input(Input::Move(Direction::Down));
        for _ in 0..3 {
            keyboard.input(Input::Move(Direction::Left));
        }
        assert_eq!(keyboard.key(), Key::Space);
        keyboard.input(Input::Move(Direction::Up));
        assert_eq!(keyboard.cursor(), (3, 4));
    }

    #[test]
    fn b_deletes_then_closes_x_spaces_y_is_done() {
        let mut keyboard = Keyboard::open(field(false), "ab");
        assert_eq!(keyboard.input(Input::Space), Outcome::Typed);
        assert_eq!(keyboard.text(), "ab ");
        assert_eq!(keyboard.input(Input::Back), Outcome::Typed);
        assert_eq!(keyboard.input(Input::Back), Outcome::Typed);
        assert_eq!(keyboard.input(Input::Back), Outcome::Typed);
        assert_eq!(keyboard.text(), "");
        assert_eq!(keyboard.input(Input::Back), Outcome::Closed);
        assert_eq!(keyboard.input(Input::Done), Outcome::Done);
        assert_eq!(keyboard.input(Input::Close), Outcome::Closed);
    }

    #[test]
    fn a_dead_key_is_typed_as_its_mark_where_the_platform_names_it_so() {
        // A dead key from a Mac's keyboard: no character, and its mark as its name.
        for mark in ["^", "\u{b4}", "`", "~", "'"] {
            let typed = typed_by(mark, None, false, true);
            assert_eq!(typed, Some(mark));
            assert_eq!(
                key_input(mark, typed),
                Some(Input::Char(mark.chars().next().expect("a mark")))
            );
        }
        // With a modifier that makes a shortcut of it, nothing.
        assert_eq!(typed_by("^", None, true, true), None);
        assert_eq!(key_input("e", typed_by("e", None, true, true)), None);
        // A key with a longer name types nothing.
        for key in ["tab", "f1", "home", "escape"] {
            assert_eq!(typed_by(key, None, false, true), None, "{key}");
            assert!(
                !matches!(
                    key_input(key, typed_by(key, None, false, true)),
                    Some(Input::Char(_))
                ),
                "{key}"
            );
        }
    }

    #[test]
    fn a_key_without_a_character_types_nothing_where_its_name_is_not_its_mark() {
        // Linux: the French circumflex is named "[", the US key at its place, and the letter
        // after it arrives combined. The browser: "Ö" has the name "ö" and no character.
        for name in ["[", "`", "'", "\u{f6}", "^"] {
            assert_eq!(typed_by(name, None, false, false), None, "{name}");
            assert_eq!(key_input(name, typed_by(name, None, false, false)), None);
        }
    }

    #[test]
    fn a_character_the_key_carries_is_typed_on_every_platform() {
        for named_by_its_mark in [true, false] {
            assert_eq!(
                typed_by("e", Some("\u{ea}"), false, named_by_its_mark),
                Some("\u{ea}")
            );
            assert_eq!(
                typed_by("a", Some("\u{e5}"), true, named_by_its_mark),
                Some("\u{e5}")
            );
            assert_eq!(
                key_input("a", typed_by("a", Some("a"), false, named_by_its_mark)),
                Some(Input::Char('a'))
            );
        }
    }

    /// Council round 3: the keyboard has a key that closes it (what Guide and Escape do), next to
    /// Done, and it keeps the text as typed without submitting it.
    #[test]
    fn the_close_key_closes_and_keeps_the_text() {
        let mut keyboard = Keyboard::open(field(false), "");
        type_word(&mut keyboard, "ral");
        // From Done, one key left.
        while keyboard.cursor().0 != ROWS - 1 {
            keyboard.input(Input::Move(Direction::Down));
        }
        while keyboard.key() != Key::Done {
            keyboard.input(Input::Move(Direction::Right));
        }
        keyboard.input(Input::Move(Direction::Left));
        assert_eq!(keyboard.key(), Key::Close);
        assert_eq!(keyboard.view().rows[ROWS - 1][4].label, "Close keyboard");
        assert_eq!(keyboard.input(Input::Press), Outcome::Closed);
        assert_eq!(keyboard.text(), "ral", "the text stays as typed");
    }

    #[test]
    fn shift_holds_for_one_letter_and_symbols_swap_the_layer() {
        let mut keyboard = Keyboard::open(field(false), "");
        keyboard.input(Input::Shift);
        assert_eq!(keyboard.view().rows[1][0].label, "Q");
        keyboard.input(Input::Press);
        keyboard.input(Input::Press);
        assert_eq!(keyboard.text(), "Qq");
        keyboard.input(Input::Symbols);
        assert_eq!(keyboard.key(), Key::Char('!'));
        assert!(keyboard.view().rows[ROWS - 1][1].on);
        keyboard.input(Input::Press);
        assert_eq!(keyboard.text(), "Qq!");
        keyboard.input(Input::Char('7'));
        assert_eq!(keyboard.text(), "Qq!7");
    }

    #[test]
    fn a_secure_field_is_drawn_masked_and_reported_by_length() {
        let mut keyboard = Keyboard::open(field(true), "");
        type_word(&mut keyboard, "secret");
        let view = keyboard.view();
        assert_eq!(view.shown, "••••••");
        assert_eq!(view.length, 6);
        assert!(!format!("{view:?}").contains("secret"));
        assert!(!format!("{keyboard:?}").contains("secret"));
    }
}
