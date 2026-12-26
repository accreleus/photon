//! The cursor of a screen reader, and the keys that press a button.
//!
//! TalkBack's cursor takes the app's focus along to what can have it. The two part when the cursor goes on
//! to something that cannot, a heading say, or out of the app, and when Tab or the app moves the focus: the
//! focus stays or goes where it does without a reader, so a text field types on and a dialog keeps its keys.
//! But then the person does not hear the button that has the focus, so the next Return or Space does not
//! press it. It brings the cursor to the button, for the reader to read it out, and the press after that one
//! counts.
//!
//! One case stays open. What has the focus is known from the last frame drawn: when Tab or the app moves it
//! and Return arrives before the next frame, Return presses the button unheard.
//!
//! Standalone, so that its tests run anywhere.

/// `KeyEvent.KEYCODE_*`: the keys that press what has the focus. With Ctrl, Alt or Meta they are taken
/// as well: such a shortcut plays the tile that has the focus, for one.
const PRESSES: [i32; 4] = [
    23,  // DPAD_CENTER
    62,  // SPACE
    66,  // ENTER
    160, // NUMPAD_ENTER
];

/// Where the reader's cursor is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Cursor {
    /// No reader that is known of.
    #[default]
    Off,
    /// Not in the app: not yet, or on the system's own bars, say; or its element is gone.
    Left,
    /// On the element with this id.
    At(u64),
}

#[derive(Debug, Default)]
pub struct ReaderCursor {
    cursor: Cursor,
    /// The key whose press was taken: its repeats and its release go the same way.
    held: Option<i32>,
}

/// What becomes of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyUse {
    /// It goes on to the app.
    App,
    /// It is taken, and the cursor is asked to come to what has the focus.
    CallsReader,
    /// It is taken.
    Nothing,
}

impl ReaderCursor {
    pub fn came_to(&mut self, id: u64) {
        self.cursor = Cursor::At(id);
    }

    /// The reader was turned on, or was on before the app.
    pub fn on(&mut self) {
        if self.cursor == Cursor::Off {
            self.cursor = Cursor::Left;
        }
    }

    /// Android also says this once the reader has been turned off, and then it is nothing new.
    pub fn left(&mut self) {
        if self.cursor != Cursor::Off {
            self.cursor = Cursor::Left;
        }
    }

    /// The reader was turned off.
    pub fn off(&mut self) {
        self.cursor = Cursor::Off;
    }

    /// The window lost the focus, or a keyboard is gone: a release may never come.
    pub fn keys_left(&mut self) {
        self.held = None;
    }

    /// `button`: what has the focus, if it is something to press and no text field.
    pub fn key(&mut self, code: i32, down: bool, repeat: bool, button: Option<u64>) -> KeyUse {
        // Until it is let go it presses nothing, also where a repeat is not marked as one.
        if self.held == Some(code) {
            if !down {
                self.held = None;
            }
            return KeyUse::Nothing;
        }
        let Some(button) = button else {
            return KeyUse::App;
        };
        let heard = matches!(self.cursor, Cursor::Off) || self.cursor == Cursor::At(button);
        if heard || !down || repeat || !PRESSES.contains(&code) {
            return KeyUse::App;
        }
        // Once for each button, whether the cursor comes or not: nobody is locked out.
        self.cursor = Cursor::At(button);
        self.held = Some(code);
        KeyUse::CallsReader
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACE: i32 = 62;
    const RETURN: i32 = 66;
    const TAB: i32 = 61;

    const END: u64 = 1;
    const STATS: u64 = 2;
    const HEADING: u64 = 3;

    /// A key pressed and let go while `button` has the focus.
    fn press(reader: &mut ReaderCursor, code: i32, button: u64) -> KeyUse {
        let down = reader.key(code, true, false, Some(button));
        let up = reader.key(code, false, false, Some(button));
        assert_eq!(down == KeyUse::App, up == KeyUse::App, "one way for both");
        down
    }

    fn at(id: u64) -> ReaderCursor {
        let mut reader = ReaderCursor::default();
        reader.came_to(id);
        reader
    }

    #[test]
    fn a_button_the_reader_has_left_is_pressed_by_the_second_return() {
        for key in PRESSES {
            let mut reader = at(END);
            assert_eq!(press(&mut reader, key, END), KeyUse::App, "heard");
            reader.came_to(HEADING);
            assert_eq!(press(&mut reader, key, END), KeyUse::CallsReader);
            assert_eq!(press(&mut reader, key, END), KeyUse::App);
            reader.left();
            assert_eq!(press(&mut reader, key, END), KeyUse::CallsReader);
            assert_eq!(press(&mut reader, key, END), KeyUse::App);
        }
    }

    #[test]
    fn a_focus_that_moves_without_the_reader_is_heard_first() {
        // Tab, or the app itself, takes the focus from one button to the next.
        let mut reader = at(STATS);
        assert_eq!(press(&mut reader, TAB, STATS), KeyUse::App);
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::CallsReader);
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::App);
        // The cursor has gone on, and the focus has not followed yet.
        reader.came_to(STATS);
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::CallsReader);
    }

    #[test]
    fn a_reader_that_was_not_in_the_app_yet_counts() {
        let mut reader = ReaderCursor::default();
        reader.on();
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::CallsReader);
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::App);
        reader.on();
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::App, "still there");
    }

    #[test]
    fn a_reader_turned_off_takes_no_key() {
        // Android's word that the cursor has left comes before or after.
        for order in [[0, 1], [1, 0]] {
            let mut reader = at(END);
            for step in order {
                match step {
                    0 => reader.left(),
                    _ => reader.off(),
                }
            }
            assert_eq!(press(&mut reader, RETURN, END), KeyUse::App);
        }
    }

    #[test]
    fn a_held_key_does_not_press_by_its_repeats() {
        let mut reader = at(HEADING);
        let end = Some(END);
        assert_eq!(reader.key(RETURN, true, false, end), KeyUse::CallsReader);
        reader.came_to(END);
        assert_eq!(reader.key(RETURN, true, true, end), KeyUse::Nothing);
        let unmarked = reader.key(RETURN, true, false, end);
        assert_eq!(unmarked, KeyUse::Nothing);
        assert_eq!(press(&mut reader, SPACE, END), KeyUse::App);
        // Also when the focus has gone to a field in between.
        assert_eq!(reader.key(RETURN, false, false, None), KeyUse::Nothing);
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::App);
    }

    #[test]
    fn a_release_that_went_elsewhere_takes_no_later_press() {
        let mut reader = at(HEADING);
        let down = reader.key(RETURN, true, false, Some(END));
        assert_eq!(down, KeyUse::CallsReader);
        reader.keys_left();
        assert_eq!(press(&mut reader, RETURN, END), KeyUse::App);
    }

    #[test]
    fn a_text_field_types_on() {
        let mut reader = at(HEADING);
        assert_eq!(reader.key(SPACE, true, false, None), KeyUse::App);
        assert_eq!(reader.key(SPACE, false, false, None), KeyUse::App);
    }

    #[test]
    fn without_a_reader_every_key_is_the_apps() {
        let mut reader = ReaderCursor::default();
        for key in PRESSES.into_iter().chain([TAB]) {
            assert_eq!(press(&mut reader, key, END), KeyUse::App);
        }
    }
}
