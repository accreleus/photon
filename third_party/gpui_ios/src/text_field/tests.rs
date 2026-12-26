//! `TextSession` between a pretend native view and a pretend GPUI window. The view records every
//! text it was ever given to store. The window has GPUI's own delay: focus moves at once, while the
//! field named and the one with the input handler are those of the last draw. Both write what is done
//! to them in one log.

use super::*;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

const ADDRESS: &str = "address";
const PASSWORD: &str = "password";
const CONFIRM: &str = "confirm";
const SEARCH: &str = "search";

type Log = Rc<RefCell<Vec<String>>>;

thread_local! {
    /// The windows whose focused field is secure, as the toolkit says it.
    static SECURE: RefCell<HashSet<WindowId>> = RefCell::default();
    /// The time, as the sessions have it.
    static NOW: Cell<Instant> = Cell::new(Instant::now());
}

fn toolkit_says(window: WindowId, secure: bool) {
    SECURE.with_borrow_mut(|windows| {
        if secure {
            windows.insert(window);
        } else {
            windows.remove(&window);
        }
    });
}

#[derive(Default)]
struct View {
    log: Log,
    text: RefCell<String>,
    /// Some of the text is marked.
    marked: Cell<bool>,
    stored: RefCell<Vec<String>>,
    storage: Cell<Option<TextStorage>>,
    applied: RefCell<Vec<FocusedTextField>>,
}

impl View {
    /// What the native implementation of `insertText:` does.
    fn store(&self, text: &str) {
        self.text.borrow_mut().push_str(text);
        self.stored.borrow_mut().push(text.to_owned());
    }
}

impl NativeText for View {
    fn clear(&self) {
        self.text.borrow_mut().clear();
        self.marked.set(false);
    }
    fn set_storage(&self, storage: TextStorage) {
        self.log.borrow_mut().push(format!("{storage:?}"));
        self.storage.set(Some(storage));
    }
    fn apply(&self, field: &FocusedTextField, secure: bool) {
        let secure = if secure { "secure" } else { "ordinary" };
        self.log
            .borrow_mut()
            .push(format!("{secure} {}", field.label));
        self.applied.borrow_mut().push(field.clone());
    }
    fn has_marked_text(&self) -> bool {
        self.marked.get()
    }
    fn unmark(&self) {
        self.marked.set(false);
    }
}

struct Gpui {
    log: Log,
    window: WindowId,
    focused: Cell<Option<&'static str>>,
    incarnation: Cell<u64>,
    dirty: Cell<bool>,
    /// The field with the input handler: the one drawn last.
    handler: Cell<Option<&'static str>>,
    /// The focused field is disabled.
    disabled: Cell<bool>,
    /// Where the next draw moves the focus.
    moves_to: Cell<Option<&'static str>>,
    /// The app's count of ended forms.
    form: Cell<u64>,
    values: RefCell<BTreeMap<&'static str, String>>,
    /// How much of the end of the value is marked.
    marked: Cell<usize>,
    /// How much of the end of it is selected.
    selected: Cell<usize>,
    /// The keys that came as keys, each with the field and the form it went to.
    pressed: RefCell<Vec<String>>,
    state: Cell<Current>,
}

impl Gpui {
    fn focus(&self, field: Option<&'static str>) {
        self.focused.set(field);
        self.dirty.set(true);
    }

    fn draw(&self) {
        let field = self.focused.get().map(|id| FocusedTextField {
            id: id.to_owned(),
            incarnation: self.incarnation.get(),
            label: id.to_uppercase(),
            traits: TextFieldTraits {
                prose: id == SEARCH,
                ..Default::default()
            },
        });
        name_field(self.window, field);
        note_form(self.window, self.form.get());
        let secure = self
            .focused
            .get()
            .is_some_and(|id| [PASSWORD, CONFIRM].contains(&id));
        toolkit_says(self.window, secure && !self.disabled.get());
        if self.handler.replace(self.focused.get()) != self.focused.get() {
            self.marked.set(0);
        }
        self.dirty.set(false);
        if let Some(next) = self.moves_to.take() {
            self.focus(Some(next));
        }
    }

    /// The form is sent: the app empties its secure fields and draws when it is next asked to.
    fn end_form(&self) {
        self.values
            .borrow_mut()
            .retain(|field, _| ![PASSWORD, CONFIRM].contains(field));
        self.marked.set(0);
        self.form.set(self.form.get() + 1);
        self.dirty.set(true);
    }

    fn value(&self, field: &str) -> String {
        self.values.borrow().get(field).cloned().unwrap_or_default()
    }

    fn edit(&self, edit: impl FnOnce(&mut String)) {
        if let Some(field) = self.handler.get() {
            edit(self.values.borrow_mut().entry(field).or_default());
        }
    }

    /// As the toolkit's field does with no range: in place of the marked text, else of the selection.
    fn replace_marked(&self, text: &str) {
        let (marked, selected) = (self.marked.replace(0), self.selected.replace(0));
        let replaced = if marked > 0 { marked } else { selected };
        self.edit(|value| {
            value.truncate(value.len() - replaced);
            value.push_str(text);
        });
    }
}

impl TextTarget for Gpui {
    fn make_current(&self) -> Current {
        if self.state.get() == Current::Yes && self.dirty.get() {
            self.draw();
        }
        self.state.get()
    }
    fn handler_focus(&self) -> Option<FocusId> {
        None
    }
    fn accepts_text(&self) -> bool {
        self.handler.get().is_some() && !self.disabled.get()
    }
    fn insert(&self, text: &str) {
        self.log.borrow_mut().push(format!("insert {text}"));
        self.replace_marked(text);
    }
    fn replace_all(&self, text: &str) {
        self.marked.set(0);
        self.edit(|value| text.clone_into(value));
    }
    fn mark(&self, text: &str, _selected: Range<usize>) {
        if !mark_edits(text, self.marked.get() > 0) {
            return;
        }
        self.log.borrow_mut().push(format!("mark {text}"));
        self.replace_marked(text);
        self.marked.set(text.len());
    }
    fn unmark(&self) {
        self.marked.set(0);
    }
    fn delete_backward(&self) {
        self.edit(|value| {
            let deleted = value.pop().map_or(0, char::len_utf8);
            self.marked.set(self.marked.get().saturating_sub(deleted));
        });
    }
    fn press(&self, key: TextKey) {
        let field = self.handler.get().unwrap_or("no field");
        self.pressed
            .borrow_mut()
            .push(format!("{key:?} in {field}, form {}", self.form.get()));
    }
}

struct Rig {
    session: TextSession,
    view: View,
    gpui: Gpui,
}

impl Rig {
    /// A window with `field` focused, drawn, and the view set up for it.
    fn on(window: u64, field: &'static str) -> Self {
        let window = WindowId::from(window);
        set_secure_text_input_source(|window| {
            SECURE.with_borrow(|windows| windows.contains(&window))
        });
        let view = View::default();
        let rig = Self {
            session: TextSession {
                clock: || NOW.get(),
                ..TextSession::new(window)
            },
            gpui: Gpui {
                log: Rc::clone(&view.log),
                window,
                focused: Cell::new(Some(field)),
                incarnation: Cell::new(0),
                dirty: Cell::new(true),
                handler: Cell::new(None),
                disabled: Cell::new(false),
                moves_to: Cell::new(None),
                form: Cell::new(0),
                marked: Cell::new(0),
                selected: Cell::new(0),
                pressed: RefCell::default(),
                values: RefCell::default(),
                state: Cell::new(Current::Yes),
            },
            view,
        };
        rig.tick();
        rig
    }

    /// The display link: a frame, then the view follows.
    fn tick(&self) {
        if self.gpui.dirty.get() {
            self.gpui.draw();
        }
        self.session.sync(&self.view, &self.gpui);
    }

    /// The frames after which the rest of a composition is no longer waited for.
    fn wait_is_over(&self) {
        self.frames(u64::from(LEFT_COMPOSITION_FRAMES), 8);
        self.frames(1, LEFT_COMPOSITION_TIME.as_millis() as u64);
    }

    /// `count` frames, `apart` milliseconds from one to the next.
    fn frames(&self, count: u64, apart: u64) {
        for _ in 0..count {
            NOW.set(NOW.get() + Duration::from_millis(apart));
            self.tick();
        }
    }

    fn insert(&self, text: &str) {
        self.session
            .insert(&self.view, &self.gpui, text, || self.view.store(text));
    }

    /// `insertText:`
    fn keyboard(&self, text: &str) {
        self.session
            .insert_typed(&self.view, &self.gpui, text, || self.view.store(text));
    }

    fn pressed(&self) -> Vec<String> {
        self.gpui.pressed.take()
    }

    fn mark(&self, text: &str) {
        self.session.mark(&self.view, &self.gpui, text, 0..0, || {
            self.view.store(text);
            self.view.marked.set(!text.is_empty());
        });
    }

    fn replace_all(&self, text: &str) {
        self.session
            .replace_all(&self.view, &self.gpui, text, || self.view.store(text));
    }

    fn replace_range(&self, text: &str) {
        self.session
            .replace_range(&self.view, &self.gpui, text, || self.view.store(text));
    }

    fn native(&self) -> String {
        self.view.text.borrow().clone()
    }

    fn stored(&self) -> Vec<String> {
        self.view.stored.borrow().clone()
    }
}

#[test]
fn text_typed_before_any_draw_goes_to_the_field_focused_now_and_is_not_stored() {
    let rig = Rig::on(1, ADDRESS);
    rig.gpui.focus(Some(PASSWORD));
    rig.insert("p");
    assert_eq!(rig.gpui.value(PASSWORD), "p");
    assert_eq!(rig.gpui.value(ADDRESS), "");
    assert_eq!(rig.stored(), [""; 0]);

    // And the other way round.
    rig.gpui.focus(Some(ADDRESS));
    rig.insert("a");
    assert_eq!(rig.gpui.value(PASSWORD), "p");
    assert_eq!(rig.gpui.value(ADDRESS), "a");
    assert_eq!(rig.native(), "a");
}

#[test]
fn text_typed_after_a_draw_outside_the_frame_is_not_stored_either() {
    let rig = Rig::on(2, ADDRESS);
    rig.insert("a");
    rig.gpui.focus(Some(PASSWORD));
    // A key event draws; the display link has not run.
    rig.gpui.draw();
    rig.insert("p");
    assert_eq!(rig.gpui.value(PASSWORD), "p");
    assert_eq!(rig.stored(), ["a"]);
    assert_eq!(rig.native(), "");
    assert_eq!(rig.view.storage.get(), Some(TextStorage::Discard));
}

#[test]
fn a_secure_field_gets_every_edit_and_the_view_none() {
    let rig = Rig::on(3, PASSWORD);
    rig.insert("ab");
    rig.insert("c");
    rig.replace_range("d");
    assert_eq!(rig.gpui.value(PASSWORD), "abcd");
    rig.session
        .delete_backward(&rig.view, &rig.gpui, || rig.view.store("deleted"));
    assert_eq!(rig.gpui.value(PASSWORD), "abc");
    assert_eq!(rig.stored(), [""; 0]);
}

const ACCENT: &str = "\u{b4}";
const LETTER: &str = "\u{e9}";

/// A dead key and its letter, as a keyboard may send them.
fn accented(rig: &Rig) {
    rig.mark(ACCENT);
    rig.tick();
    rig.insert(LETTER);
}

fn holds_marked_text(rig: &Rig) -> bool {
    matches!(*rig.session.secure_marks.borrow(), SecureMarks::Own(_))
}

/// "ab" typed in the password field, and an accent begun after it.
fn composing_in_a_secure_field(window: u64) -> Rig {
    let rig = Rig::on(window, PASSWORD);
    rig.insert("ab");
    rig.view.log.borrow_mut().clear();
    rig.mark(ACCENT);
    rig.tick();
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
    assert!(holds_marked_text(&rig));
    rig
}

#[test]
fn a_secure_field_takes_the_text_that_commits_its_composition() {
    let rig = composing_in_a_secure_field(90);
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}");
    assert!(!holds_marked_text(&rig));
    accented(&rig);
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}\u{e9}");
    // GPUI was never given any of it as marked text, nor the view.
    let marks = |entry: &String| entry.starts_with("mark");
    assert!(!rig.view.log.borrow().iter().any(marks));
    assert_eq!(rig.stored(), [""; 0]);
}

#[test]
fn a_secure_field_is_given_its_marked_text_once_when_it_is_unmarked() {
    let rig = composing_in_a_secure_field(91);
    // The last of it is what stays.
    rig.mark(LETTER);
    let unmark = || {
        rig.session
            .unmark(&rig.view, &rig.gpui, || panic!("native"))
    };
    unmark();
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}");
    assert!(!holds_marked_text(&rig));
    unmark();
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}");
    rig.insert("c");
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}c");
}

#[test]
fn a_backspace_takes_a_secure_fields_composition_back_and_nothing_else() {
    let rig = composing_in_a_secure_field(92);
    let backspace = || rig.session.delete_backward(&rig.view, &rig.gpui, || {});
    backspace();
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
    assert!(!holds_marked_text(&rig));
    backspace();
    assert_eq!(rig.gpui.value(PASSWORD), "a");
}

/// Other input ends the composition and goes through.
#[test]
fn a_paste_a_key_and_a_replacement_end_a_secure_fields_composition() {
    let inputs: [(fn(&Rig), &str); 4] = [
        (
            |rig| {
                let into = rig.session.pastes_into().expect("a secure field");
                rig.session.paste(&rig.view, &rig.gpui, into, "c");
            },
            "abc",
        ),
        (|rig| assert!(rig.session.takes_key(None)), "ab"),
        (|rig| rig.replace_range("c"), "abc"),
        (|rig| rig.replace_all("c"), "c"),
    ];
    for (window, (input, expected)) in (93..).zip(inputs) {
        let rig = composing_in_a_secure_field(window);
        input(&rig);
        assert!(!holds_marked_text(&rig), "window {window}");
        rig.session.unmark(&rig.view, &rig.gpui, || {});
        assert_eq!(rig.gpui.value(PASSWORD), expected, "window {window}");
    }
}

/// Marked as nothing, or left with its field, its form or the app: none of it is inserted.
#[test]
fn a_secure_fields_composition_that_is_given_up_leaves_nothing() {
    let given_up: [fn(&Rig); 4] = [
        |rig| rig.mark(""),
        |rig| rig.gpui.focus(Some(SEARCH)),
        |rig| rig.gpui.end_form(),
        |rig| rig.session.suspend(&rig.view),
    ];
    for (window, give_up) in (100..).zip(given_up) {
        let rig = composing_in_a_secure_field(window);
        give_up(&rig);
        rig.tick();
        assert!(!holds_marked_text(&rig), "window {window}");
        rig.session.unmark(&rig.view, &rig.gpui, || {});
        for value in rig.gpui.values.borrow().values() {
            assert!(!value.contains(ACCENT), "window {window}");
        }
    }
}

/// The password field has focus, from the search field in the middle of a composition; `set_up`: with
/// a frame since.
fn focused_from_a_composition(window: u64, set_up: bool) -> Rig {
    let rig = Rig::on(window, PASSWORD);
    rig.insert("ab");
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.mark("ni");
    rig.gpui.focus(Some(PASSWORD));
    if set_up {
        rig.tick();
    }
    rig
}

#[test]
fn a_composition_left_for_a_secure_field_is_dropped_to_its_end() {
    // Unmarked, or marked as nothing, it can still be committed.
    let ends: [fn(&Rig); 3] = [
        |rig| rig.insert("ni hao"),
        |rig| {
            rig.session
                .unmark(&rig.view, &rig.gpui, || panic!("native"));
            rig.insert("ni hao");
        },
        |rig| {
            rig.mark("");
            rig.insert("ni hao");
        },
    ];
    for (window, (set_up, end)) in (110..).zip(
        [false, true]
            .into_iter()
            .flat_map(|set_up| ends.map(|end| (set_up, end))),
    ) {
        let rig = focused_from_a_composition(window, set_up);
        rig.mark("ni h");
        rig.tick();
        // These are dropped with it, and do not end it.
        rig.replace_range("ni hao");
        rig.tick();
        rig.replace_all("ni hao");
        end(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "ab", "window {window}");
        assert_eq!(rig.stored(), ["ni"]);
        // Its end is not the end of the wait.
        rig.replace_range("ni hao");
        accented(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "ab", "window {window}");
        rig.wait_is_over();
        accented(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}", "window {window}");
    }
}

#[test]
fn a_replacement_alone_does_not_end_the_wait_for_a_composition_that_was_left() {
    let rig = focused_from_a_composition(120, true);
    rig.replace_range("ni hao");
    rig.replace_all("ni hao");
    rig.mark("ni h");
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
}

/// A Backspace, a paste into a secure field and a hardware key that types: the name, the input, and what
/// it makes of "ab" (GPUI gets the key's own character, not the session).
const OTHER_INPUTS: [(&str, fn(&Rig), &str); 3] = [
    (
        "Backspace",
        |rig| rig.session.delete_backward(&rig.view, &rig.gpui, || {}),
        "a",
    ),
    (
        "paste",
        |rig| {
            let into = rig.session.pastes_into().expect("a secure field");
            rig.session.paste(&rig.view, &rig.gpui, into, "c");
        },
        "abc",
    ),
    ("key", |rig| assert!(rig.session.takes_key(None)), "ab"),
];

/// They go through, some of the composition having come or not, and what still comes of it is dropped.
#[test]
fn other_input_goes_through_and_does_not_end_the_wait_for_a_composition_that_was_left() {
    let mut window = 300;
    for (secure, to) in [(false, PASSWORD), (true, CONFIRM), (true, SEARCH)] {
        for (name, input, expected) in OTHER_INPUTS {
            if to == SEARCH && name == "paste" {
                continue; // The view's own.
            }
            for come in [false, true] {
                window += 1;
                let rig = if secure {
                    composing_in_a_secure_field(window)
                } else {
                    focused_from_a_composition(window, true)
                };
                rig.gpui.values.borrow_mut().insert(to, "ab".to_owned());
                rig.gpui.focus(Some(to));
                rig.tick();
                if come {
                    rig.mark("ni h");
                }
                input(&rig);
                let what = format!("{name}, to {to}, secure: {secure}, come: {come}");
                assert_eq!(rig.gpui.value(to), expected, "{what}");
                rig.mark("ni ha");
                rig.insert("ni hao");
                assert_eq!(rig.gpui.value(to), expected, "{what}");
                rig.wait_is_over();
                rig.insert("p");
                assert_eq!(rig.gpui.value(to), format!("{expected}p"), "{what}");
            }
        }
    }
}

/// The text that commits it can come with no mark before it.
#[test]
fn other_input_does_not_let_the_text_through_that_commits_a_composition_that_was_left() {
    for (window, (name, input, expected)) in (320..).zip(OTHER_INPUTS) {
        let rig = focused_from_a_composition(window, true);
        input(&rig);
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(PASSWORD), expected, "{name}");
    }
}

/// A key has ended the composition in its own field, and focus moves after one of them.
#[test]
fn other_input_does_not_end_the_wait_for_a_composition_that_a_key_ended() {
    for (window, (name, input, expected)) in (323..).zip(OTHER_INPUTS) {
        let rig = composing_in_a_secure_field(window);
        rig.session.end_held_mark();
        input(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), expected, "{name}");
        rig.gpui.focus(Some(SEARCH));
        rig.tick();
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(SEARCH), "", "{name}");
    }
}

/// The Backspace that finds the focus moved was for the field before.
#[test]
fn a_backspace_that_finds_a_composition_left_edits_nothing_and_does_not_end_the_wait() {
    for (window, secure, to) in [
        (327, false, PASSWORD),
        (328, true, CONFIRM),
        (329, true, SEARCH),
    ] {
        let rig = if secure {
            composing_in_a_secure_field(window)
        } else {
            focused_from_a_composition(window, false)
        };
        rig.gpui.values.borrow_mut().insert(to, "ab".to_owned());
        rig.gpui.focus(Some(to));
        rig.session.delete_backward(&rig.view, &rig.gpui, || {});
        rig.mark("ni ha");
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(to), "ab", "to {to}, secure: {secure}");
    }
}

/// A paste or a replacement in the middle of a secure field's composition ends that, and so does a
/// key, which a replacement follows. The keyboard may still go on with it as focus moves.
#[test]
fn a_composition_that_a_paste_or_a_replacement_ended_reaches_no_other_field() {
    let ends: [(fn(&Rig), &str); 4] = [
        (OTHER_INPUTS[1].1, "abc"),
        (|rig| rig.replace_range("c"), "abc"),
        (|rig| rig.replace_all("c"), "c"),
        (
            |rig| {
                rig.session.end_held_mark();
                rig.replace_range("c");
            },
            "abc",
        ),
    ];
    for (window, (end, expected)) in (330..).zip(ends) {
        let rig = composing_in_a_secure_field(window);
        end(&rig);
        assert!(!holds_marked_text(&rig), "window {window}");
        assert_eq!(rig.gpui.value(PASSWORD), expected);
        rig.gpui.focus(Some(SEARCH));
        rig.tick();
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(SEARCH), "", "window {window}");
        assert_eq!(rig.gpui.value(PASSWORD), expected);
    }
}

/// From an ordinary field to another, before the frame that follows: it was for the field before.
#[test]
fn a_backspace_before_the_next_frame_does_not_end_a_composition_that_was_left() {
    let rig = Rig::on(326, ADDRESS);
    rig.gpui.values.borrow_mut().insert(SEARCH, "ab".to_owned());
    rig.mark("ni");
    rig.gpui.focus(Some(SEARCH));
    for _ in 0..2 {
        rig.session.delete_backward(&rig.view, &rig.gpui, || {});
    }
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(SEARCH), "ab");
    rig.tick();
    rig.insert("p");
    assert_eq!(rig.gpui.value(SEARCH), "abp");
}

/// Frames, the milliseconds from one to the next, and whether a wait is over after them: at 60 Hz, at
/// 120 Hz, and with frames that take long.
const WAITS: [(u64, u64, bool); 7] = [
    (0, 0, false),
    (6, 16, false),
    (7, 16, true),
    (12, 8, false),
    (13, 8, true),
    (5, 100, false),
    (6, 100, true),
];

/// A late mark that nothing commits: the key that is typed once the wait is over is the person's.
#[test]
fn a_late_mark_costs_no_key_once_the_wait_is_over() {
    for (window, (frames, apart, over)) in (130..).zip(WAITS) {
        let rig = focused_from_a_composition(window, true);
        rig.mark("ni h");
        rig.frames(frames, apart);
        rig.insert("p");
        let expected = if over { "abp" } else { "ab" };
        let value = rig.gpui.value(PASSWORD);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
    }
}

/// Nothing late at all: a composition that is begun then is this field's.
#[test]
fn the_first_composition_arrives_once_the_wait_for_another_is_over() {
    for (window, (frames, apart, over)) in (140..).zip(WAITS) {
        let rig = focused_from_a_composition(window, true);
        rig.frames(frames, apart);
        rig.mark(ACCENT);
        rig.insert(LETTER);
        let expected = if over { "ab\u{e9}" } else { "ab" };
        let value = rig.gpui.value(PASSWORD);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
    }
}

/// A replaced range and a whole value are dropped until then.
#[test]
fn a_replacement_arrives_once_the_wait_for_a_composition_is_over() {
    for (window, (frames, apart, over)) in (190..).zip(WAITS) {
        let rig = focused_from_a_composition(window, true);
        rig.frames(frames, apart);
        rig.replace_range("c");
        let expected = if over { "abc" } else { "ab" };
        let value = rig.gpui.value(PASSWORD);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
        rig.replace_all("d");
        let expected = if over { "d" } else { "ab" };
        let value = rig.gpui.value(PASSWORD);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
    }
}

/// Whatever is inserted meanwhile: a letter that the person types, or the text that commits the
/// composition, with some of it marked in the new field or none. One does not let the next through.
#[test]
fn text_inserted_while_a_composition_is_awaited_is_dropped() {
    for (window, (marks, (frames, apart, over))) in (350..).zip(
        [false, true]
            .into_iter()
            .flat_map(|marks| WAITS.map(|wait| (marks, wait))),
    ) {
        let rig = focused_from_a_composition(window, true);
        if marks {
            rig.mark("ni h");
        }
        rig.frames(frames, apart);
        rig.insert("p");
        rig.insert("q");
        let expected = if over { "abpq" } else { "ab" };
        let value = rig.gpui.value(PASSWORD);
        assert_eq!(value, expected, "{marks}, {frames} frames, {apart} ms");
    }
    // By the edit that finds focus moved, too.
    let rig = focused_from_a_composition(364, false);
    rig.insert("ni hao");
    rig.insert("ma");
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
    rig.wait_is_over();
    rig.insert("p");
    assert_eq!(rig.gpui.value(PASSWORD), "abp");
}

#[test]
fn an_unmark_does_not_end_the_wait_for_a_composition_that_was_left() {
    for (window, set_up) in [(207, false), (208, true)] {
        let rig = focused_from_a_composition(window, set_up);
        rig.session
            .unmark(&rig.view, &rig.gpui, || panic!("native"));
        rig.insert("ni hao");
        rig.replace_range("ni hao");
        accented(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "ab", "set up: {set_up}");
    }
}

/// An ordinary field's composition that a Backspace, a replacement or a new value ended, as the view
/// has it, is not one that focus leaves.
#[test]
fn a_composition_that_the_view_has_ended_is_not_awaited() {
    let edits: [fn(&Rig, bool); 3] = [
        |rig, marked| {
            rig.session.delete_backward(&rig.view, &rig.gpui, || {
                rig.view.marked.set(marked);
            });
        },
        |rig, marked| {
            rig.session.replace_range(&rig.view, &rig.gpui, "n", || {
                rig.view.marked.set(marked);
            });
        },
        |rig, marked| {
            rig.session.replace_all(&rig.view, &rig.gpui, "n", || {
                rig.view.marked.set(marked);
            });
        },
    ];
    for (window, (marked, edit)) in (210..).zip(
        [false, true]
            .into_iter()
            .flat_map(|marked| edits.map(|edit| (marked, edit))),
    ) {
        let rig = Rig::on(window, SEARCH);
        rig.mark("n");
        edit(&rig, marked);
        rig.gpui.focus(Some(PASSWORD));
        rig.tick();
        rig.insert("p");
        let expected = if marked { "" } else { "p" };
        assert_eq!(rig.gpui.value(PASSWORD), expected, "window {window}");
    }
}

/// The view has no marked text any more, GPUI's field still has: what gives the composition up, or the
/// frame after the app was away, reaches the field.
#[test]
fn a_composition_that_the_view_has_ended_still_ends_in_the_field() {
    let edits: [(fn(&Rig), &str); 3] = [
        (
            |rig| {
                rig.session
                    .delete_backward(&rig.view, &rig.gpui, || rig.view.marked.set(false));
            },
            "n",
        ),
        (
            |rig| {
                rig.session
                    .replace_range(&rig.view, &rig.gpui, "", || rig.view.marked.set(false));
            },
            "ni",
        ),
        (
            |rig| {
                rig.session
                    .replace_all(&rig.view, &rig.gpui, "", || rig.view.marked.set(false));
            },
            "ni",
        ),
    ];
    for (window, (edit, left)) in (230..).zip(edits) {
        let rig = Rig::on(window, SEARCH);
        rig.insert("a");
        rig.mark("ni");
        edit(&rig);
        assert_eq!(rig.gpui.value(SEARCH), format!("a{left}"));
        rig.mark("");
        assert_eq!(rig.gpui.value(SEARCH), "a", "window {window}");

        rig.mark("ni");
        edit(&rig);
        rig.session.suspend(&rig.view);
        rig.tick();
        assert_eq!(rig.gpui.marked.get(), 0, "window {window}");
        assert_eq!(rig.gpui.value(SEARCH), format!("a{left}"));
    }
}

/// A Backspace down to nothing, or a hardware key, has ended the marked text of GPUI's field: marking
/// nothing then leaves what the person has selected.
#[test]
fn an_empty_mark_leaves_the_selection_of_a_field_with_nothing_marked() {
    let ends: [(fn(&Rig), &str); 2] = [
        (
            |rig| rig.session.delete_backward(&rig.view, &rig.gpui, || {}),
            "one ",
        ),
        (
            |rig| {
                assert!(rig.session.takes_key(None));
                rig.gpui.marked.set(0);
            },
            "one n",
        ),
    ];
    for (window, (end, value)) in (240..).zip(ends) {
        let rig = Rig::on(window, SEARCH);
        rig.insert("one ");
        rig.mark("n");
        end(&rig);
        rig.gpui.selected.set(2);
        rig.mark("");
        assert_eq!(rig.gpui.value(SEARCH), value, "window {window}");
        // What is marked next takes the place of the selection.
        rig.mark("x");
        let replaced = format!("{}x", &value[..value.len() - 2]);
        assert_eq!(rig.gpui.value(SEARCH), replaced, "window {window}");
    }
}

/// A key has ended a secure field's composition: focus that moves later does not leave one.
#[test]
fn a_composition_that_a_key_ended_is_awaited_for_the_same_time() {
    for (window, (frames, apart, over)) in (220..).zip(WAITS) {
        let rig = composing_in_a_secure_field(window);
        rig.session.end_held_mark();
        rig.frames(frames, apart);
        rig.gpui.focus(Some(CONFIRM));
        rig.tick();
        rig.insert("p");
        let expected = if over { "p" } else { "" };
        let value = rig.gpui.value(CONFIRM);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
    }
}

/// A secure field's own composition, left with its form, or for a secure or an ordinary field: the
/// text that commits it is dropped, with a mark before it or none, and ends the wait.
#[test]
fn a_composition_left_in_a_secure_field_reaches_no_field() {
    let left: [(&'static str, fn(&Rig)); 3] = [
        (PASSWORD, |rig| rig.gpui.end_form()),
        (CONFIRM, |rig| rig.gpui.focus(Some(CONFIRM))),
        (SEARCH, |rig| rig.gpui.focus(Some(SEARCH))),
    ];
    for (window, (more, (next, leave))) in (170..).zip(
        [false, true]
            .into_iter()
            .flat_map(|more| left.map(|left| (more, left))),
    ) {
        let rig = composing_in_a_secure_field(window);
        leave(&rig);
        rig.tick();
        let before = rig.gpui.value(next);
        if more {
            rig.mark(LETTER);
            rig.tick();
            rig.replace_range(LETTER);
            rig.session
                .unmark(&rig.view, &rig.gpui, || panic!("native"));
        }
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(next), before, "{next}, more: {more}");
        assert_eq!(rig.stored(), [""; 0], "{next}, more: {more}");
        rig.wait_is_over();
        rig.insert("p");
        assert_eq!(rig.gpui.value(next), before + "p", "{next}, more: {more}");
    }
}

/// The text that commits it may come after the first frames, with no mark before it: it is dropped
/// until the wait is over, and what is typed after it is not.
#[test]
fn a_late_commit_of_a_secure_fields_composition_reaches_no_field() {
    for (window, next) in [(250, CONFIRM), (251, SEARCH)] {
        let rig = composing_in_a_secure_field(window);
        rig.gpui.focus(Some(next));
        rig.tick();
        rig.frames(u64::from(LEFT_COMPOSITION_FRAMES), 8);
        rig.insert(LETTER);
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(next), "", "{next}");
        rig.wait_is_over();
        rig.insert("p");
        assert_eq!(rig.gpui.value(next), "p", "{next}");
    }
}

/// An arrow or the Tab key, say.
#[test]
fn a_key_that_types_nothing_ends_a_secure_fields_composition_too() {
    let rig = composing_in_a_secure_field(180);
    rig.session.end_held_mark();
    assert!(!holds_marked_text(&rig));
    rig.session.delete_backward(&rig.view, &rig.gpui, || {});
    assert_eq!(rig.gpui.value(PASSWORD), "a");

    let rig = composing_in_a_secure_field(181);
    rig.session.end_held_mark();
    rig.session.unmark(&rig.view, &rig.gpui, || {});
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
    accented(&rig);
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}");

    // One that moves focus: what the keyboard still has of the composition is dropped.
    let rig = composing_in_a_secure_field(182);
    rig.session.end_held_mark();
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(SEARCH), "");
    rig.wait_is_over();
    rig.insert("p");
    assert_eq!(rig.gpui.value(SEARCH), "p");
}

/// On to a third field in the same frame: it is still the first one's.
#[test]
fn a_composition_left_twice_reaches_neither_field() {
    for (window, next) in [(150, ADDRESS), (151, CONFIRM)] {
        let rig = focused_from_a_composition(window, false);
        rig.mark("ni h");
        rig.gpui.focus(Some(next));
        rig.mark("ni ha");
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(PASSWORD), "ab");
        assert_eq!(rig.gpui.value(next), "", "{next}");
        rig.wait_is_over();
        rig.insert("n");
        assert_eq!(rig.gpui.value(next), "n");
    }
}

/// The same with nothing of it marked since, and a frame before the second move or none.
#[test]
fn a_composition_left_twice_with_nothing_marked_since_reaches_neither_field() {
    for (window, (set_up, next)) in (340..).zip([
        (false, ADDRESS),
        (true, ADDRESS),
        (false, CONFIRM),
        (true, CONFIRM),
    ]) {
        let rig = focused_from_a_composition(window, set_up);
        rig.gpui.values.borrow_mut().insert(next, "x".to_owned());
        rig.gpui.focus(Some(next));
        rig.session.delete_backward(&rig.view, &rig.gpui, || {});
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(next), "x", "{next}, set up: {set_up}");
        rig.wait_is_over();
        rig.insert("n");
        assert_eq!(rig.gpui.value(next), "xn", "{next}, set up: {set_up}");
    }
}

/// On to a third field, the rest of it is waited for as long: from one secure field by another to an
/// ordinary one, and from an ordinary field by another, with no frame there, to a secure one.
#[test]
fn a_composition_left_twice_is_awaited_for_the_same_time() {
    let rig = composing_in_a_secure_field(348);
    rig.gpui.focus(Some(CONFIRM));
    rig.tick();
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(SEARCH), "");

    let rig = Rig::on(349, ADDRESS);
    rig.mark("ni");
    rig.gpui.focus(Some(SEARCH));
    rig.mark("ni h");
    rig.gpui.focus(Some(PASSWORD));
    rig.insert("ni hao");
    rig.tick();
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    assert_eq!(rig.gpui.value(SEARCH), "");
}

/// By way of other fields, or of none, with a frame in each: a secure field at the end of the way takes
/// nothing of a composition begun in an ordinary one, whatever was on the way.
#[test]
fn a_composition_left_for_other_fields_reaches_no_secure_one() {
    let ways: [&[Option<&'static str>]; 4] = [
        &[None],
        &[Some(ADDRESS)],
        &[Some(PASSWORD), Some(ADDRESS)],
        &[None, Some(ADDRESS), None],
    ];
    for (window, (way, set_up)) in (380..).zip(
        [false, true]
            .into_iter()
            .flat_map(|set_up| ways.map(|way| (way, set_up))),
    ) {
        let rig = Rig::on(window, SEARCH);
        rig.mark("ni");
        for field in way {
            rig.gpui.focus(*field);
            rig.tick();
        }
        rig.gpui.focus(Some(CONFIRM));
        if set_up {
            rig.tick();
        }
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(CONFIRM), "", "{way:?}, set up: {set_up}");
        rig.tick();
        rig.wait_is_over();
        rig.insert("p");
        assert_eq!(rig.gpui.value(CONFIRM), "p", "{way:?}, set up: {set_up}");
    }
}

/// An ordinary field waits until a frame has shown it, if the composition was begun in an ordinary one:
/// after that it takes what is typed, and a secure field that follows still waits.
#[test]
fn an_ordinary_field_takes_text_while_the_wait_goes_on() {
    let rig = Rig::on(370, SEARCH);
    rig.mark("ni");
    rig.gpui.focus(Some(ADDRESS));
    rig.insert("a");
    assert_eq!(rig.gpui.value(ADDRESS), "");
    rig.tick();
    rig.insert("b");
    rig.mark("c");
    rig.insert("d");
    rig.keyboard("\n");
    assert_eq!(rig.gpui.value(ADDRESS), "bd");
    assert_eq!(rig.pressed().len(), 1);
    rig.gpui.focus(Some(PASSWORD));
    rig.tick();
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "");
}

/// That is for a way from one ordinary field to another alone. From a password field to an ordinary one
/// or to another password field, the whole wait holds (`WAITS`: to just before its end, and after it).
/// From an ordinary field to a password field it is
/// `text_inserted_while_a_composition_is_awaited_is_dropped`.
#[test]
fn the_whole_wait_holds_from_a_password_field_to_any() {
    for (window, (to, (frames, apart, over))) in (390..).zip(
        [SEARCH, CONFIRM]
            .into_iter()
            .flat_map(|to| WAITS.map(|wait| (to, wait))),
    ) {
        let rig = composing_in_a_secure_field(window);
        rig.gpui.focus(Some(to));
        rig.tick();
        rig.frames(frames, apart);
        rig.insert("p");
        let expected = if over { "p" } else { "" };
        let value = rig.gpui.value(to);
        assert_eq!(value, expected, "{to}, {frames} frames, {apart} ms");
    }
}

/// An ordinary field that takes text again turns into a password field: it is treated as one that focus
/// has just come to, and the whole wait holds from then on.
#[test]
fn the_whole_wait_holds_in_a_field_that_turns_into_a_password_field() {
    // Left for an ordinary field, which takes text again: the wait goes on.
    let turned = |window| {
        let rig = Rig::on(window, SEARCH);
        rig.mark("ni");
        rig.gpui.focus(Some(ADDRESS));
        rig.tick();
        rig.insert("a");
        assert_eq!(rig.gpui.value(ADDRESS), "a", "still an ordinary one");
        rig.frames(3, 8);
        toolkit_says(WindowId::from(window), true);
        rig
    };
    for (window, (frames, apart, over)) in (404..).zip(WAITS) {
        let rig = turned(window);
        rig.tick();
        rig.frames(frames, apart);
        rig.insert("p");
        let expected = if over { "ap" } else { "a" };
        let value = rig.gpui.value(ADDRESS);
        assert_eq!(value, expected, "{frames} frames, {apart} ms");
    }
    // Before a frame has shown it as one, too.
    let rig = turned(411);
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(ADDRESS), "a");
}

/// Focus moves on just before the wait is over: it starts again.
#[test]
fn the_wait_starts_again_with_every_move_of_the_focus() {
    let rig = composing_in_a_secure_field(371);
    rig.gpui.focus(Some(CONFIRM));
    rig.tick();
    rig.frames(u64::from(LEFT_COMPOSITION_FRAMES) - 1, 100);
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.frames(2, 8);
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(SEARCH), "");
    rig.wait_is_over();
    rig.insert("p");
    assert_eq!(rig.gpui.value(SEARCH), "p");
}

/// Marked in a secure field whose form has ended, it was begun in a secure field.
#[test]
fn a_composition_of_an_ended_form_reaches_no_ordinary_field() {
    let rig = Rig::on(372, PASSWORD);
    rig.gpui.end_form();
    rig.mark(ACCENT);
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(SEARCH), "");
}

/// The app goes to the background in the middle of a composition, or while the rest of one is waited
/// for, and comes back with another field focused: the wait starts with the first frame.
#[test]
fn a_composition_is_awaited_after_the_background_too() {
    let ways: [(&'static str, Option<&'static str>, &'static str); 4] = [
        (SEARCH, None, PASSWORD),
        (PASSWORD, None, SEARCH),
        (PASSWORD, None, PASSWORD),
        (PASSWORD, Some(CONFIRM), SEARCH),
    ];
    for (window, (from, by, to)) in (373..).zip(ways) {
        let rig = Rig::on(window, from);
        rig.mark("ni");
        if by.is_some() {
            rig.gpui.focus(by);
            rig.tick();
        }
        rig.session.suspend(&rig.view);
        assert!(!holds_marked_text(&rig), "wiped at once, not with a frame");
        rig.gpui.focus(Some(to));
        NOW.set(NOW.get() + Duration::from_secs(5));
        rig.tick();
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(to), "", "{from} to {to}");
        rig.wait_is_over();
        rig.insert("p");
        assert_eq!(rig.gpui.value(to), "p", "{from} to {to}");
    }
}

/// A key has ended an accent in the password field, and none of the keyboard's own edits that follow
/// there ends the wait for it: focus moves, and a late one reaches no field.
#[test]
fn the_end_of_a_composition_that_a_key_ended_does_not_end_the_wait() {
    let ends: [(fn(&Rig), &str); 3] = [
        (|rig| rig.mark(""), "ab"),
        (|rig| rig.session.unmark(&rig.view, &rig.gpui, || {}), "ab"),
        (|rig| rig.insert(LETTER), "ab\u{e9}"),
    ];
    for (window, (end, expected)) in (344..).zip(ends) {
        let rig = composing_in_a_secure_field(window);
        rig.session.end_held_mark();
        end(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), expected);
        rig.gpui.focus(Some(SEARCH));
        rig.tick();
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(SEARCH), "", "window {window}");
    }
}

/// The two kinds of field.
const FIELDS: [&str; 2] = [SEARCH, PASSWORD];

#[test]
fn return_and_tab_alone_are_keys_in_every_field() {
    for (window, field) in (260..).zip(FIELDS) {
        let rig = Rig::on(window, field);
        rig.keyboard("ab");
        let stored = rig.stored();
        for (text, key) in [
            ("\n", "Enter"),
            ("\r", "Enter"),
            ("\r\n", "Enter"),
            ("\t", "Tab"),
        ] {
            rig.keyboard(text);
            assert_eq!(rig.pressed(), [format!("{key} in {field}, form 0")]);
        }
        assert_eq!(rig.gpui.value(field), "ab");
        assert_eq!(rig.stored(), stored, "{field}: the view stores neither");
    }
}

/// Among other characters they are text, and so are they where no keyboard typed them.
#[test]
fn a_line_break_in_a_text_is_no_key() {
    for (window, field) in (262..).zip(FIELDS) {
        let rig = Rig::on(window, field);
        for text in ["a\nb", "\n\n", "c\t"] {
            rig.keyboard(text);
        }
        rig.insert("\n");
        assert_eq!(rig.gpui.value(field), "a\nb\n\nc\t\n");
        assert_eq!(rig.pressed(), [""; 0]);
    }
}

/// The key that confirms a composition does no more. The next one is a key.
#[test]
fn return_in_a_composition_ends_it_and_sends_nothing() {
    for (window, (field, key)) in (264..).zip([
        (SEARCH, "\n"),
        (SEARCH, "\t"),
        (PASSWORD, "\n"),
        (PASSWORD, "\t"),
    ]) {
        let rig = Rig::on(window, field);
        rig.mark("n");
        rig.mark("ni");
        rig.tick();
        rig.keyboard(key);
        assert_eq!(rig.pressed(), [""; 0], "{field}");
        assert_eq!(rig.gpui.value(field), "ni", "{field}: the text stays");
        assert_eq!(rig.gpui.marked.get(), 0, "{field}");
        assert!(!rig.view.marked.get(), "{field}: nor in the view");
        assert!(!holds_marked_text(&rig));
        // Nothing of it is left to wait for, or to insert.
        rig.session.unmark(&rig.view, &rig.gpui, || {});
        rig.keyboard("a");
        assert_eq!(rig.gpui.value(field), "nia", "{field}");
        rig.keyboard(key);
        assert_eq!(rig.pressed().len(), 1, "{field}");
    }
}

/// From the end of a form until a frame has shown the next one, in an ordinary field too.
#[test]
fn return_for_a_form_that_has_ended_does_not_send_the_next() {
    for (window, field) in (270..).zip(FIELDS) {
        let rig = Rig::on(window, field);
        rig.gpui.end_form();
        rig.keyboard("\n");
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [""; 0], "{field}");
        rig.tick();
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [format!("Enter in {field}, form 1")]);
    }
}

/// Until a frame has shown the field that has the focus now, whether a composition was left or not.
#[test]
fn return_for_a_field_that_was_left_is_no_key_of_the_next() {
    let limit = u64::from(LEFT_COMPOSITION_FRAMES);
    for (window, (from, to)) in (272..).zip([
        (ADDRESS, SEARCH),
        (ADDRESS, PASSWORD),
        (PASSWORD, ADDRESS),
        (PASSWORD, CONFIRM),
    ]) {
        let rig = Rig::on(window, from);
        rig.gpui.focus(Some(to));
        rig.keyboard("\n");
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [""; 0], "{from}, {to}");
        rig.tick();
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [format!("Enter in {to}, form 0")]);
    }
    // A composition was left for a secure field, or in one: dropped as typed text is.
    for (window, own) in [(276, false), (277, true)] {
        let rig = if own {
            let rig = composing_in_a_secure_field(window);
            rig.gpui.focus(Some(CONFIRM));
            rig.tick();
            rig
        } else {
            focused_from_a_composition(window, true)
        };
        rig.keyboard("\n");
        rig.frames(limit, 8);
        rig.keyboard("\n");
        rig.frames(6, 8);
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [""; 0], "own: {own}");
        rig.frames(2, 8);
        rig.keyboard("\n");
        assert_eq!(rig.pressed().len(), 1, "own: {own}");
    }
}

/// A key comes while a composition that was left is waited for. It is not the text of it: that is
/// waited for as before, and dropped.
#[test]
fn return_does_not_end_the_wait_for_a_composition_that_was_left() {
    let limit = u64::from(LEFT_COMPOSITION_FRAMES);
    // From a secure field to an ordinary one and to a secure one, with some of it marked.
    for (window, to) in [(284, SEARCH), (285, CONFIRM)] {
        let rig = composing_in_a_secure_field(window);
        rig.gpui.focus(Some(to));
        rig.tick();
        rig.frames(limit + 1, 8);
        rig.keyboard("\n");
        rig.insert(LETTER);
        assert_eq!(rig.gpui.value(to), "", "{to}");
        assert_eq!(rig.stored(), [""; 0], "{to}");
        assert_eq!(rig.pressed(), [""; 0], "{to}");
    }
    // From an ordinary field to a secure one.
    let rig = focused_from_a_composition(286, true);
    rig.mark("ni h");
    rig.frames(limit + 1, 8);
    rig.keyboard("\n");
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "ab");
    // From an ordinary field to another, before the frame that follows. `begun`: the key finds it.
    for (window, begun) in [(287, false), (288, true)] {
        let rig = Rig::on(window, ADDRESS);
        rig.mark("ni");
        rig.gpui.focus(Some(SEARCH));
        if !begun {
            rig.mark("ni h");
        }
        rig.keyboard("\n");
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(SEARCH), "", "begun: {begun}");
        assert_eq!(rig.pressed(), [""; 0], "begun: {begun}");
    }
    // A key ended it in its own field, and focus moves only then.
    let rig = composing_in_a_secure_field(289);
    rig.session.end_held_mark();
    rig.keyboard("\n");
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(SEARCH), "");
}

/// Nor does it end the wait for more edits of the text that a field before held, or a Backspace.
#[test]
fn return_and_backspace_do_not_end_the_wait_for_edits_of_a_field_that_was_left() {
    let inputs: [fn(&Rig); 2] = [
        |rig| rig.keyboard("\n"),
        |rig| rig.session.delete_backward(&rig.view, &rig.gpui, || {}),
    ];
    for (window, input) in (290..).zip(inputs) {
        let rig = Rig::on(window, ADDRESS);
        rig.gpui.focus(Some(SEARCH));
        rig.replace_range("one");
        input(&rig);
        rig.replace_range("two");
        assert_eq!(rig.stored(), [""; 0], "window {window}");
        assert_eq!(rig.pressed(), [""; 0], "window {window}");
        rig.tick();
        rig.replace_range("three");
        assert_eq!(rig.stored(), ["three"], "window {window}");
    }
}

/// The draw that the key itself makes moves the focus: it was pressed for the field before.
#[test]
fn return_is_no_key_of_a_field_that_its_own_draw_moves_to() {
    for (window, (from, to)) in (280..).zip([(ADDRESS, SEARCH), (ADDRESS, PASSWORD)]) {
        let rig = Rig::on(window, from);
        rig.gpui.dirty.set(true);
        rig.gpui.moves_to.set(Some(to));
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [""; 0], "{to}");
        rig.tick();
        rig.keyboard("\n");
        assert_eq!(rig.pressed(), [format!("Enter in {to}, form 0")]);
    }
}

/// A hardware key ended a secure field's composition, and the on-screen keyboard still confirms it: the
/// form does not go without that text.
#[test]
fn return_that_confirms_what_a_key_has_ended_sends_nothing() {
    let rig = composing_in_a_secure_field(282);
    rig.session.end_held_mark();
    rig.keyboard("\n");
    assert_eq!(rig.pressed(), [""; 0]);
    rig.insert(LETTER);
    assert_eq!(rig.gpui.value(PASSWORD), "ab\u{e9}", "it is still taken");
    rig.keyboard("\n");
    assert_eq!(rig.pressed(), [""; 0], "it may still go on");
    // Once it can no longer go on, the first one is a key.
    let rig = composing_in_a_secure_field(283);
    rig.session.end_held_mark();
    rig.wait_is_over();
    rig.keyboard("\n");
    assert_eq!(rig.pressed().len(), 1);
}

#[test]
fn return_reaches_nobody_with_no_field_or_no_frame() {
    let rig = Rig::on(278, PASSWORD);
    rig.session.suspend(&rig.view);
    rig.keyboard("\n");
    rig.tick();
    rig.gpui.focus(None);
    rig.tick();
    rig.keyboard("\n");
    assert_eq!(rig.pressed(), [""; 0]);
}

#[test]
fn wiped_text_is_empty() {
    let mut text = LETTER.to_owned();
    wipe(&mut text);
    assert_eq!(text, "");
}

#[test]
fn a_whole_value_replaces_what_a_secure_field_holds() {
    let rig = Rig::on(4, PASSWORD);
    rig.insert("abc");
    rig.replace_all("filled value");
    assert_eq!(rig.gpui.value(PASSWORD), "filled value");
    rig.replace_all("");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    assert_eq!(rig.stored(), [""; 0]);
}

#[test]
fn an_edit_of_a_field_that_lost_focus_reaches_no_field() {
    // Each continues something the view was holding for the address field.
    let continues: [fn(&Rig); 5] = [
        |rig| rig.mark("nih"),
        |rig| rig.insert("ni hao"),
        |rig| rig.replace_range("address"),
        |rig| rig.replace_all("address"),
        |rig| {
            rig.session
                .delete_backward(&rig.view, &rig.gpui, || rig.view.store("deleted"));
        },
    ];
    for (window, edit) in (10..).zip(continues) {
        let rig = Rig::on(window, ADDRESS);
        rig.mark("ni");
        rig.gpui.focus(Some(PASSWORD));
        edit(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "");
        assert_eq!(rig.gpui.value(ADDRESS), "ni");
        assert_eq!(rig.stored(), ["ni"]);
        assert_eq!(rig.native(), "");
    }
}

/// The keyboard may have its own copy of a composition: none of it reaches the next field.
#[test]
fn a_composition_whose_field_lost_focus_is_dropped_to_its_end() {
    let ends: [fn(&Rig); 3] = [
        |rig| rig.insert("ni hao"),
        |rig| {
            rig.session
                .unmark(&rig.view, &rig.gpui, || panic!("native"))
        },
        |rig| rig.mark(""),
    ];
    for (window, end) in [40, 41, 347].into_iter().zip(ends) {
        let rig = Rig::on(window, ADDRESS);
        rig.mark("ni");
        rig.gpui.focus(Some(SEARCH));
        rig.mark("ni h");
        rig.mark("ni ha");
        rig.replace_range("ni hao");
        rig.mark("ni hao");
        end(&rig);
        assert_eq!(rig.gpui.value(SEARCH), "");
        assert_eq!(rig.gpui.value(ADDRESS), "ni");
        assert_eq!(rig.stored(), ["ni"]);
        // That is not the end of the wait. After the next frame all of it is the new field's.
        rig.insert("ni hao");
        assert_eq!(rig.gpui.value(SEARCH), "");
        rig.tick();
        rig.insert("a");
        rig.mark("b");
        assert_eq!(rig.gpui.value(SEARCH), "ab");
    }
}

/// The frame that follows has the view set up for the new field, which ends the keyboard's
/// composition: what comes next is new, whatever it is.
#[test]
fn the_first_input_after_a_composition_was_left_arrives_whole() {
    let inputs: [(&'static str, fn(&Rig)); 2] = [
        (ADDRESS, |rig| {
            rig.mark("n");
            rig.mark("ni");
            rig.insert("you");
        }),
        (ADDRESS, |rig| rig.insert("you")),
    ];
    // Whether an edit of the old composition still came before the frame.
    for (window, (more, (next, input))) in (42..).zip(
        [false, true]
            .into_iter()
            .flat_map(|more| inputs.map(|input| (more, input))),
    ) {
        let rig = Rig::on(window, SEARCH);
        rig.mark("ni");
        rig.gpui.focus(Some(next));
        if more {
            rig.mark("ni h");
        }
        rig.tick();
        input(&rig);
        assert_eq!(rig.gpui.value(next), "you", "{next}, more: {more}");
        assert_eq!(rig.gpui.value(SEARCH), "ni");
    }
}

/// The same where no field has focus in between.
#[test]
fn a_composition_after_one_was_left_for_no_field_arrives_whole() {
    let rig = Rig::on(50, SEARCH);
    rig.mark("ni");
    rig.gpui.focus(None);
    rig.tick();
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    rig.gpui.marked.set(0);
    rig.mark("h");
    rig.mark("hao");
    assert_eq!(rig.gpui.value(SEARCH), "nihao");
}

/// A composition that has ended is not one that focus leaves: the next key is the new field's.
#[test]
fn a_key_after_an_ended_composition_goes_to_the_new_field() {
    let ends: [fn(&Rig); 2] = [
        |rig| rig.insert("you"),
        |rig| rig.session.unmark(&rig.view, &rig.gpui, || {}),
    ];
    for (window, end) in (56..).zip(ends) {
        let rig = Rig::on(window, SEARCH);
        rig.mark("ni");
        end(&rig);
        rig.gpui.focus(Some(ADDRESS));
        rig.insert("a");
        assert_eq!(rig.gpui.value(ADDRESS), "a");
    }
}

#[test]
fn edits_of_text_the_view_held_stay_dropped_until_something_is_typed() {
    let rig = Rig::on(51, SEARCH);
    rig.insert("one");
    rig.gpui.focus(Some(PASSWORD));
    rig.replace_range("ones");
    rig.replace_range("ones");
    rig.replace_all("ones");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    rig.insert("p");
    rig.replace_range("q");
    assert_eq!(rig.gpui.value(PASSWORD), "pq");
}

#[test]
fn the_view_has_the_fields_keyboard_and_storage_before_its_first_edit() {
    let rig = Rig::on(52, ADDRESS);
    rig.view.log.borrow_mut().clear();
    rig.gpui.focus(Some(PASSWORD));
    rig.insert("p");
    rig.gpui.focus(Some(SEARCH));
    rig.insert("s");
    assert_eq!(
        *rig.view.log.borrow(),
        [
            "secure PASSWORD",
            "Discard",
            "insert p",
            "ordinary SEARCH",
            "Keep",
            "insert s"
        ]
    );
}

/// UIKit sets a view's text again, or ends the keyboard's input, as the view's traits change.
#[test]
fn what_the_view_does_while_it_is_set_up_is_no_edit() {
    /// Its own text, set to nothing and then written, as it is given its traits.
    struct Echo<'a>(&'a Rig, Cell<usize>);
    impl NativeText for Echo<'_> {
        fn clear(&self) {
            self.0.view.clear();
            self.write();
        }
        fn set_storage(&self, storage: TextStorage) {
            self.0.view.set_storage(storage);
        }
        fn apply(&self, _: &FocusedTextField, _: bool) {
            self.write();
        }
        fn has_marked_text(&self) -> bool {
            self.0.view.has_marked_text()
        }
        fn unmark(&self) {
            self.0.view.unmark();
        }
    }
    impl Echo<'_> {
        fn write(&self) {
            self.1.set(self.1.get() + 1);
            let (rig, native) = (self.0, || panic!("native"));
            rig.session.replace_all(self, &rig.gpui, "", native);
            rig.session.insert(self, &rig.gpui, "x", native);
            rig.session.mark(self, &rig.gpui, "x", 0..0, native);
            rig.session.unmark(self, &rig.gpui, native);
        }
    }
    let rig = Rig::on(53, PASSWORD);
    rig.insert("abc");
    rig.gpui.focus(Some(ADDRESS));
    rig.tick();
    rig.gpui.focus(Some(PASSWORD));
    rig.gpui.draw();
    let echo = Echo(&rig, Cell::new(0));
    rig.session.sync(&echo, &rig.gpui);
    assert_eq!(echo.1.get(), 3);
    assert_eq!(rig.gpui.value(PASSWORD), "abc");
    rig.insert("d");
    assert_eq!(rig.gpui.value(PASSWORD), "abcd");
}

/// A field that takes focus away as the view stores its text (a one-character code, say).
#[test]
fn an_edit_during_which_focus_moves_reaches_no_field() {
    let rig = Rig::on(54, SEARCH);
    rig.session.insert(&rig.view, &rig.gpui, "one", || {
        rig.gpui.focus(Some(PASSWORD));
        rig.gpui.draw();
    });
    assert_eq!(rig.gpui.value(SEARCH), "");
    assert_eq!(rig.gpui.value(PASSWORD), "");
}

/// The input handler's focus alone tells the fields of an app that names none apart, both for an
/// edit and after a frame.
#[test]
fn the_input_handlers_focus_is_read_before_an_edit_and_after_a_frame() {
    #[derive(Default)]
    struct Unnamed(Cell<Option<FocusId>>);
    impl TextTarget for Unnamed {
        fn make_current(&self) -> Current {
            Current::Yes
        }
        fn handler_focus(&self) -> Option<FocusId> {
            self.0.get()
        }
        fn accepts_text(&self) -> bool {
            true
        }
        fn insert(&self, _: &str) {}
        fn replace_all(&self, _: &str) {}
        fn mark(&self, _: &str, _: Range<usize>) {}
        fn unmark(&self) {}
        fn delete_backward(&self) {}
        fn press(&self, _: TextKey) {}
    }
    let (session, view, gpui) = (
        TextSession::new(WindowId::from(55)),
        View::default(),
        Unnamed::default(),
    );
    let insert = |text: &str| session.insert(&view, &gpui, text, || view.store(text));
    session.sync(&view, &gpui);
    insert("one");
    assert_eq!(*view.text.borrow(), "one");
    gpui.0.set(Some(FocusId::default()));
    insert("two");
    assert_eq!(*view.text.borrow(), "two");
    gpui.0.set(None);
    session.sync(&view, &gpui);
    assert_eq!(*view.text.borrow(), "");
}

#[test]
fn an_event_kept_for_later_is_current_only_while_its_field_has_focus() {
    let rig = Rig::on(20, ADDRESS);
    let stamp = rig.session.stamp();
    rig.tick();
    assert!(rig.session.takes_key(Some(stamp)));
    rig.gpui.focus(Some(PASSWORD));
    rig.gpui.draw();
    assert!(!rig.session.takes_key(Some(stamp)));
    // Not again when the first field is back.
    rig.gpui.focus(Some(ADDRESS));
    rig.gpui.draw();
    assert!(!rig.session.takes_key(Some(stamp)));
}

#[test]
fn an_ordinary_field_starts_empty_and_keeps_its_own_text() {
    let rig = Rig::on(21, ADDRESS);
    rig.insert("one");
    assert_eq!(rig.native(), "one");
    rig.gpui.focus(Some(SEARCH));
    rig.tick();
    assert_eq!(rig.native(), "");
    rig.insert("two");
    assert_eq!(rig.native(), "two");
    // Its corrections are the view's own.
    rig.replace_range("three");
    assert_eq!(rig.gpui.value(SEARCH), "two");
}

#[test]
fn a_field_made_again_is_another_field() {
    // Gone for one draw, with no display-link frame between.
    let rig = Rig::on(22, SEARCH);
    rig.insert("one");
    rig.gpui.focus(None);
    rig.gpui.draw();
    rig.gpui.focus(Some(SEARCH));
    rig.gpui.draw();
    rig.tick();
    assert_eq!(rig.native(), "");

    // Replaced within one draw: the app says so.
    rig.insert("two");
    rig.gpui.incarnation.set(1);
    rig.gpui.draw();
    rig.tick();
    assert_eq!(rig.native(), "");
}

#[test]
fn each_window_has_its_own_focus() {
    let (first, second) = (Rig::on(23, SEARCH), Rig::on(24, PASSWORD));
    first.insert("one");
    second.insert("p");
    second.gpui.focus(None);
    second.tick();
    first.tick();
    first.insert("two");
    assert_eq!(first.native(), "onetwo");
    assert_eq!(first.gpui.value(SEARCH), "onetwo");
    assert_eq!(second.stored(), [""; 0]);
}

#[test]
fn a_suspended_view_keeps_nothing_until_it_is_set_up_again() {
    let rig = Rig::on(25, SEARCH);
    rig.insert("one");
    rig.session.suspend(&rig.view);
    // What still comes from the keyboard is no reason to set it up.
    rig.insert("x");
    rig.mark("x");
    rig.replace_all("x");
    assert_eq!(rig.gpui.value(SEARCH), "one");
    assert_eq!(rig.native(), "");
    assert_eq!(rig.view.storage.get(), Some(TextStorage::Discard));
    // The next frame gives it the field's storage and traits again.
    let applied = rig.view.applied.borrow().len();
    rig.tick();
    assert_eq!(rig.view.storage.get(), Some(TextStorage::Keep));
    assert_eq!(rig.view.applied.borrow().len(), applied + 1);
    rig.insert("two");
    assert_eq!(rig.gpui.value(SEARCH), "onetwo");
}

/// Suspended in the middle of a composition: the frame that follows ends it, as it stands.
#[test]
fn a_composition_does_not_outlast_a_suspended_view() {
    let rig = Rig::on(98, SEARCH);
    rig.mark("ni");
    rig.session.suspend(&rig.view);
    assert_eq!(rig.gpui.marked.get(), 2, "GPUI may be running");
    rig.tick();
    assert_eq!(rig.gpui.marked.get(), 0);
    rig.mark("h");
    rig.insert("hao");
    assert_eq!(rig.gpui.value(SEARCH), "nihao");
}

#[test]
fn an_edit_made_while_gpui_runs_is_dropped() {
    let rig = Rig::on(27, SEARCH);
    rig.gpui.state.set(Current::Busy);
    rig.insert("one");
    assert_eq!(rig.gpui.value(SEARCH), "");
    assert_eq!(rig.stored(), [""; 0]);
    for (draws, handles_an_event) in [(true, false), (false, true), (true, true)] {
        assert_eq!(Current::while_gpui(draws, handles_an_event), Current::Busy);
    }
    assert_eq!(Current::while_gpui(false, false), Current::Yes);
}

/// GPUI says when a field that takes text has focus and when none has, a disabled one being none.
#[test]
fn a_field_takes_text_from_focus_gained_to_focus_lost() {
    use TextInputStateChange::{ContentChanged, FocusGained, FocusLost, SelectionChanged};
    let mut takes = false;
    for (change, expected) in [
        (SelectionChanged, false),
        (FocusGained, true),
        (ContentChanged, true),
        (SelectionChanged, true),
        (FocusLost, false),
        (ContentChanged, false),
        (FocusGained, true),
    ] {
        takes = takes_text_after(change, takes);
        assert_eq!(takes, expected, "{change:?}");
    }
}

/// Between a draw and the frame that follows, what the view holds is another field's.
#[test]
fn the_view_is_current_only_for_the_field_it_is_set_up_for() {
    let rig = Rig::on(86, SEARCH);
    assert!(rig.session.is_current());
    rig.gpui.focus(Some(PASSWORD));
    rig.gpui.draw();
    assert!(!rig.session.is_current());
    assert_eq!(rig.session.pastes_into(), None);
    rig.tick();
    assert!(rig.session.is_current());
    assert!(rig.session.pastes_into().is_some());
    rig.gpui.focus(Some(ADDRESS));
    rig.gpui.draw();
    assert_eq!(rig.session.pastes_into(), None);
    rig.gpui.focus(Some(PASSWORD));
    rig.tick();
    toolkit_says(WindowId::from(86), false);
    assert!(!rig.session.is_current(), "the toolkit's word has changed");
    rig.tick();
    rig.session.suspend(&rig.view);
    assert!(!rig.session.is_current());
}

#[test]
fn with_no_field_focused_nothing_is_stored_and_no_value_is_written() {
    let rig = Rig::on(28, PASSWORD);
    rig.gpui.focus(None);
    rig.tick();
    rig.insert("a");
    rig.replace_all("b");
    rig.replace_range("c");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    assert_eq!(rig.stored(), [""; 0]);
}

#[test]
fn a_closed_window_leaves_nothing_behind() {
    let known = || {
        let window = WindowId::from(29).as_u64();
        FOCUS.with(|windows| windows.borrow().contains_key(&window))
    };
    let rig = Rig::on(29, SEARCH);
    rig.insert("one");
    assert!(known());
    rig.session.close(&rig.view);
    assert_eq!(rig.native(), "");
    assert_eq!(rig.view.storage.get(), Some(TextStorage::Discard));
    assert!(!known());
}

/// An app that names no field: they are told apart by GPUI's focus, and secure by the toolkit's word.
#[test]
fn an_app_that_names_no_field_still_has_secure_ones() {
    let rig = Rig::on(30, SEARCH);
    let window = WindowId::from(31);
    let session = TextSession::new(window);
    let view = View::default();
    let insert = |text: &str| {
        session.insert(&view, &rig.gpui, text, || view.store(text));
    };
    session.sync(&view, &rig.gpui);
    insert("one");
    assert_eq!(*view.text.borrow(), "one");
    assert!(view.applied.borrow().is_empty(), "the host's keyboard");

    toolkit_says(window, true);
    insert("p");
    assert_eq!(view.stored.borrow().as_slice(), ["one"]);
    assert_eq!(*view.text.borrow(), "");
    assert_eq!(view.storage.get(), Some(TextStorage::Discard));

    toolkit_says(window, false);
    session.sync(&view, &rig.gpui);
    assert_eq!(view.storage.get(), Some(TextStorage::Keep));
    let entries: Vec<_> = view
        .log
        .borrow()
        .iter()
        .filter(|entry| entry.contains("ary") || entry.contains("secure"))
        .cloned()
        .collect();
    assert_eq!(entries, ["secure ", "ordinary "]);
}

/// The toolkit alone says that a field is secure, also of one that stays where it is.
#[test]
fn a_field_is_secure_while_the_toolkit_says_so() {
    let rig = Rig::on(60, SEARCH);
    rig.insert("one");
    toolkit_says(WindowId::from(60), true);
    rig.insert("two");
    assert_eq!(rig.gpui.value(SEARCH), "onetwo");
    assert_eq!(rig.stored(), ["one"]);
    assert_eq!(rig.native(), "");
    toolkit_says(WindowId::from(60), false);
    rig.tick();
    rig.insert("three");
    assert_eq!(rig.native(), "three");
}

/// Disabled while its form is sent, say: it keeps its keyboard, and what is typed goes nowhere.
#[test]
fn a_field_that_takes_no_text_gets_none() {
    for (window, field) in [(61, PASSWORD), (62, SEARCH)] {
        let rig = Rig::on(window, field);
        rig.insert("a");
        let applied = rig.view.applied.borrow().len();
        rig.gpui.disabled.set(true);
        rig.gpui.dirty.set(true);
        rig.insert("b");
        rig.mark("c");
        rig.mark("");
        rig.replace_all("d");
        rig.tick();
        rig.insert("e");
        assert_eq!(rig.gpui.value(field), "a");
        assert_eq!(rig.native(), "");
        assert_eq!(rig.view.storage.get(), Some(TextStorage::Discard));
        assert_eq!(
            rig.view.applied.borrow().len(),
            applied,
            "the same keyboard"
        );

        rig.gpui.disabled.set(false);
        rig.gpui.dirty.set(true);
        rig.insert("f");
        assert_eq!(rig.gpui.value(field), "af");
    }
}

/// An edit has GPUI draw the form that follows, which is not a frame the person has seen: until the
/// display link's, nothing that is typed reaches a secure field.
#[test]
fn text_between_the_end_of_a_form_and_the_next_frame_reaches_no_field() {
    // Whether it marks text: the rest of that composition is then waited for.
    let edits: [(fn(&Rig), bool); 5] = [
        (|rig| rig.insert("x"), false),
        (|rig| rig.mark("x"), true),
        (|rig| rig.replace_range("x"), false),
        (|rig| rig.replace_all("x"), false),
        (
            |rig| {
                rig.mark("x");
                rig.mark("xy");
                rig.session
                    .unmark(&rig.view, &rig.gpui, || panic!("native"));
            },
            true,
        ),
    ];
    for (window, (edit, marks)) in (70..).zip(edits) {
        let rig = Rig::on(window, PASSWORD);
        rig.insert("sent");
        rig.gpui.end_form();
        edit(&rig);
        assert_eq!(rig.gpui.value(PASSWORD), "");
        // GPUI has drawn by now, for the edit; the display link has not run.
        rig.insert("y");
        assert_eq!(rig.gpui.value(PASSWORD), "");
        assert!(!rig.session.takes_key(None), "nor does a hardware key");

        rig.tick();
        assert!(rig.session.takes_key(None));
        if marks {
            rig.wait_is_over();
        }
        rig.insert("n");
        rig.insert("ew");
        assert_eq!(rig.gpui.value(PASSWORD), "new");
        assert_eq!(rig.stored(), [""; 0]);
    }
}

/// The same where another of the form's fields has taken focus meanwhile.
#[test]
fn text_for_another_secure_field_waits_for_the_new_forms_frame_too() {
    let rig = Rig::on(80, PASSWORD);
    rig.insert("sent");
    rig.gpui.end_form();
    rig.gpui.focus(Some(CONFIRM));
    rig.insert("x");
    assert_eq!(rig.gpui.value(CONFIRM), "");
    rig.tick();
    rig.insert("y");
    assert_eq!(rig.gpui.value(CONFIRM), "y");
}

#[test]
fn a_composition_of_an_ended_form_is_dropped_to_its_end() {
    let rig = Rig::on(81, PASSWORD);
    rig.gpui.end_form();
    rig.mark("n");
    rig.mark("ni");
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    rig.mark("n");
    rig.tick();
    rig.insert("ni hao");
    assert_eq!(rig.gpui.value(PASSWORD), "");
    rig.wait_is_over();
    rig.insert("p");
    assert_eq!(rig.gpui.value(PASSWORD), "p");
}

#[test]
fn a_paste_goes_to_the_secure_field_it_was_asked_for_in() {
    let asked = |rig: &Rig| rig.session.pastes_into();
    let paste = |rig: &Rig, into: Option<u64>, text: &str| {
        let into = into.expect("a secure field has focus");
        rig.session.paste(&rig.view, &rig.gpui, into, text);
    };
    let rig = Rig::on(85, PASSWORD);
    rig.insert("a");
    paste(&rig, asked(&rig), "bc\r\n");
    assert_eq!(rig.gpui.value(PASSWORD), "abc", "with no line break");
    paste(&rig, asked(&rig), "\n");
    assert_eq!(rig.gpui.value(PASSWORD), "abc");
    assert_eq!(rig.stored(), [""; 0]);

    // The form ends before the text comes: not into the next one, seen or not.
    for seen in [false, true] {
        let into = asked(&rig);
        rig.gpui.end_form();
        if seen {
            rig.tick();
        }
        paste(&rig, into, "x");
        assert_eq!(rig.gpui.value(PASSWORD), "", "seen: {seen}");
        assert_eq!(asked(&rig).is_some(), seen);
        rig.tick();
    }
    paste(&rig, asked(&rig), "new");
    assert_eq!(rig.gpui.value(PASSWORD), "new");

    // Focus moves before the text comes, a frame drawn since or not: to neither field.
    for (next, drawn) in [
        (CONFIRM, false),
        (CONFIRM, true),
        (SEARCH, false),
        (SEARCH, true),
    ] {
        rig.gpui.focus(Some(PASSWORD));
        rig.tick();
        let into = asked(&rig);
        rig.gpui.focus(Some(next));
        if drawn {
            rig.tick();
        }
        paste(&rig, into, "x");
        assert_eq!(rig.gpui.value(PASSWORD), "new");
        assert_eq!(rig.gpui.value(next), "", "{next}, drawn: {drawn}");
    }

    // An ordinary field's paste is the view's own, and no field has none.
    for field in [Some(SEARCH), None] {
        rig.gpui.focus(field);
        rig.tick();
        assert_eq!(asked(&rig), None, "{field:?}");
    }
}

/// A form's end is a secure field's affair: an ordinary field goes on.
#[test]
fn an_ordinary_field_goes_on_through_a_forms_end() {
    let rig = Rig::on(82, SEARCH);
    rig.insert("one ");
    rig.mark("ni");
    rig.gpui.end_form();
    rig.gpui.marked.set(2);
    rig.mark("ni hao");
    assert!(rig.session.takes_key(None));
    assert_eq!(rig.gpui.value(SEARCH), "one ni hao");
}

/// A key that had to wait behind the one that sent the form belongs to that form.
#[test]
fn a_key_kept_for_later_is_not_for_the_next_form() {
    let rig = Rig::on(83, PASSWORD);
    let stamp = rig.session.stamp();
    rig.gpui.end_form();
    rig.gpui.draw();
    assert!(!rig.session.takes_key(Some(stamp)));
    rig.tick();
    assert!(!rig.session.takes_key(Some(stamp)), "nor after the frame");
}

/// Marking nothing takes a composition out; with none it changes nothing, a selection included.
#[test]
fn an_empty_mark_ends_a_composition_and_edits_nothing_else() {
    let rig = Rig::on(84, SEARCH);
    rig.insert("one ");
    rig.mark("ni");
    rig.mark("");
    assert_eq!(rig.gpui.value(SEARCH), "one ");
    rig.view.log.borrow_mut().clear();
    rig.mark("");
    assert_eq!(*rig.view.log.borrow(), [""; 0]);

    // The keyboard gives up a composition whose field has lost focus: what is typed after the first
    // frames is new.
    rig.mark("ni");
    rig.gpui.focus(Some(PASSWORD));
    rig.tick();
    rig.mark("");
    rig.wait_is_over();
    rig.insert("p");
    assert_eq!(rig.gpui.value(PASSWORD), "p");
}

#[test]
fn a_backspace_in_marked_text_deletes_the_character_before_the_caret() {
    let left = |marked, caret| backspace_in_marked(marked, caret);
    assert_eq!(left("nih", 3), Some(("ni".into(), 2)));
    assert_eq!(left("nih", 1), Some(("ih".into(), 0)));
    assert_eq!(left("n", 1), Some((String::new(), 0)));
    assert_eq!(left("a\u{1f600}b", 3), Some(("ab".into(), 1)));
    // The caret inside a character: that character.
    assert_eq!(left("a\u{1f600}b", 2), Some(("ab".into(), 1)));
    // Before the marked text, or past it: no edit of it.
    assert_eq!(left("nih", 0), None);
    assert_eq!(left("nih", 4), None);
}
