//! The focused text field, as the native text input needs to know it, and the rules every edit
//! from that input follows.
//!
//! One hidden `UITextView` per window receives the system keyboard's text and passes it to GPUI.
//! GPUI's input handler does not say which field that is or what it holds, so the app names it with
//! [`set_focused_text_field`] while it renders. [`TextSession`] is the window's side: it holds no
//! UIKit, so its rules are tested on any host (`TextSession`'s tests, and an app's own over real
//! GPUI fields).
//!
//! - A window's focus has a **generation**. It moves whenever the named field, its incarnation or
//!   the input handler's focus changes, and never comes back to an earlier number.
//! - The native view is set up for one generation. Every edit first makes GPUI's focus current
//!   ([`TextTarget::make_current`]), then sets the view up for it if that moved.
//! - An edit is bound to the generation it was made in and is delivered to that field or to none.
//!   What the person types now is made in the field focused now. What continues something the view
//!   was holding (a composition, a replacement, a whole value) is made in the generation the view
//!   was set up for, and so is all that follows from it, until it ends ([`Leftover`]).
//! - While the view is being set up nothing it does is an edit.
//! - A secure field keeps no native text. Which one is secure is the toolkit's to say, in one place
//!   ([`set_secure_text_input_source`]); the app does not name it so.
//! - Text for a secure field is taken only from the form a frame has shown ([`set_text_form`]): what
//!   is typed after a form has ended and before the next display-link frame reaches no field.

use crate::KeyboardType;
use gpui::{FocusId, ModifiersChangedEvent, TextInputStateChange, Window, WindowId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

/// How the system keyboard treats a text field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextFieldTraits {
    pub keyboard: KeyboardType,
    /// Words rather than a literal (an address, a name typed as it is): the system's default
    /// capitalisation, correction and spell checking. Never in a secure field.
    pub prose: bool,
}

/// The text field with focus.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FocusedTextField {
    /// Its element id: two fields of one screen differ by it.
    pub id: String,
    /// Which one of that id: a field removed and made again is another field. The app moves it on
    /// when what holds the field is replaced.
    pub incarnation: u64,
    /// Its accessible name.
    pub label: String,
    pub traits: TextFieldTraits,
}

/// Say how this backend learns that the text input with keyboard focus in a window is a secure text
/// field: the app passes the toolkit's `secure_text_input` before it opens a window (`gpui-ui-kit`'s
/// `input/secure.rs` has the rule). Such a field has secure entry, with no suggestions, corrections
/// or learning, and no text kept in the native view. An app that installs an input handler without
/// having set a source is at fault: it is logged as an error once, and is a debug assertion. Main
/// thread.
pub fn set_secure_text_input_source(source: fn(WindowId) -> bool) {
    SECURE_SOURCE.with(|set| set.set(Some(source)));
}

/// What the source says of `window`. Asked before every edit and after every frame, so there is no
/// copy to go out of date.
fn secure_text_input(window: WindowId) -> bool {
    SECURE_SOURCE
        .with(Cell::get)
        .is_some_and(|secure| secure(window))
}

/// An input handler is being installed, so a source has to have been set.
#[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
pub(crate) fn expect_secure_text_input_source() {
    if SECURE_SOURCE.with(Cell::get).is_none() {
        if !NO_SOURCE_SAID.with(|said| said.replace(true)) {
            log::error!(
                "GPUI iOS: no secure text input source is set (set_secure_text_input_source): every \
                 text field is treated as an ordinary one"
            );
        }
        debug_assert!(false, "no secure text input source is set");
    }
}

/// What the app last said about a window's focused text field.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Named {
    /// Nothing: the app does not use [`set_focused_text_field`]. Its fields are told apart by GPUI's
    /// focus alone.
    #[default]
    Untracked,
    /// No text field has focus.
    None,
    Field(FocusedTextField),
}

#[derive(Default)]
struct WindowFocus {
    generation: u64,
    named: Named,
    /// The focus GPUI's input handler belongs to.
    handler: Option<FocusId>,
    /// The focused field takes text (it is not disabled or read-only).
    accepts_text: bool,
    /// It is a secure one.
    secure: bool,
    /// The app's count of ended forms ([`set_text_form`]).
    form: u64,
}

/// What text made in a window now is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Receiver {
    /// No field, or one that takes no text.
    Nobody,
    Ordinary,
    Secure,
}

impl WindowFocus {
    fn receiver(&self) -> Receiver {
        match self.named {
            Named::None => Receiver::Nobody,
            Named::Field(_) if !self.accepts_text => Receiver::Nobody,
            _ if self.secure => Receiver::Secure,
            _ => Receiver::Ordinary,
        }
    }
}

thread_local! {
    static SECURE_SOURCE: Cell<Option<fn(WindowId) -> bool>> = const { Cell::new(None) };
    static NO_SOURCE_SAID: Cell<bool> = const { Cell::new(false) };
    /// By window id. Main thread, as everything UIKit.
    static FOCUS: RefCell<HashMap<u64, WindowFocus>> = RefCell::default();
    /// One count for all windows, so a generation is never another window's either.
    static GENERATIONS: Cell<u64> = const { Cell::new(0) };
}

fn update(window: WindowId, change: impl FnOnce(&mut WindowFocus) -> bool) {
    FOCUS.with(|windows| {
        let mut windows = windows.borrow_mut();
        let focus = windows.entry(window.as_u64()).or_default();
        if change(focus) {
            focus.generation = GENERATIONS.with(|count| {
                count.set(count.get() + 1);
                count.get()
            });
        }
    });
}

fn read<R>(window: WindowId, read: impl FnOnce(&WindowFocus) -> R) -> R {
    FOCUS.with(|windows| match windows.borrow().get(&window.as_u64()) {
        Some(focus) => read(focus),
        None => read(&WindowFocus::default()),
    })
}

/// Say which text field of `window` has focus, or that none has. Call it on every render: a field
/// left unnamed for one is a field that went away. Main thread. The native text input follows
/// before the next edit, or after the frame, so it is safe to call while rendering.
pub fn set_focused_text_field(window: &Window, field: Option<FocusedTextField>) {
    name_field(window.window_handle().window_id(), field);
}

pub(crate) fn name_field(window: WindowId, field: Option<FocusedTextField>) {
    let named = field.map_or(Named::None, Named::Field);
    update(window, |focus| {
        let changed = focus.named != named;
        focus.named = named;
        changed
    });
}

/// Say which form the secure fields of `window` are in: a count the app moves on when a form with a
/// secure field ends (it was sent, answered or left), the field staying on screen or not. Call it on
/// every render, with [`set_focused_text_field`]. An ordinary field goes on through it.
pub fn set_text_form(window: &Window, form: u64) {
    note_form(window.window_handle().window_id(), form);
}

pub(crate) fn note_form(window: WindowId, form: u64) {
    update(window, |focus| {
        let changed = focus.form != form && focus.secure;
        focus.form = form;
        changed
    });
}

/// What the native view does with text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStorage {
    /// Keep it, as the keyboard's context for corrections and composition.
    Keep,
    /// Keep none.
    Discard,
}

/// The native text view of a window.
pub trait NativeText {
    /// Drop its text and undo history.
    fn clear(&self);
    fn set_storage(&self, storage: TextStorage);
    /// Give it `field`'s traits and accessible name, and secure entry or not. What UIKit does to its
    /// text meanwhile is no edit.
    fn apply(&self, field: &FocusedTextField, secure: bool);
    /// Whether some of its text is marked.
    fn has_marked_text(&self) -> bool;
    /// Its marked text, if there is some, stays as it is. No edit.
    fn unmark(&self);
}

/// A key that UIKit gives as text (`insertText:`), as it does for the on-screen keyboard's, and that
/// GPUI's fields take as a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKey {
    Enter,
    Tab,
}

impl TextKey {
    /// The key that `text` is: only if it is nothing else.
    fn of(text: &str) -> Option<Self> {
        match text {
            "\n" | "\r" | "\r\n" => Some(Self::Enter),
            "\t" => Some(Self::Tab),
            _ => None,
        }
    }
}

/// Whether GPUI's focus is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Current {
    /// GPUI has drawn what was dirty: the field named and the input handler are the focused ones.
    Yes,
    /// GPUI is running (a frame, or an event being handled): it cannot take an edit now.
    Busy,
}

impl Current {
    /// What a window is while GPUI draws a frame in it, or handles an event.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn while_gpui(draws: bool, handles_an_event: bool) -> Self {
        if draws || handles_an_event {
            Self::Busy
        } else {
            Self::Yes
        }
    }
}

/// Whether the focused field takes text once GPUI has said `change`; `before`: whether it did.
#[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
pub(crate) fn takes_text_after(change: TextInputStateChange, before: bool) -> bool {
    match change {
        TextInputStateChange::FocusGained => true,
        TextInputStateChange::FocusLost => false,
        TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => before,
    }
}

/// GPUI's side of a window: its focused text field.
pub trait TextTarget {
    /// Draw if dirty, so that the focused field is the named one and has the input handler.
    fn make_current(&self) -> Current;
    /// The focus GPUI's input handler belongs to, if there is one.
    fn handler_focus(&self) -> Option<FocusId>;
    /// Whether there is one, of a field that takes text.
    fn accepts_text(&self) -> bool;
    /// Type `text` in place of the marked text if there is some, and otherwise of the selection.
    fn insert(&self, text: &str);
    /// Replace the whole value with `text`, which may be empty.
    fn replace_all(&self, text: &str);
    /// Mark `text`, in the same place. `selected` (UTF-16) is counted from its start. Empty: the
    /// marked text goes, and with none nothing is edited (`mark_edits`).
    fn mark(&self, text: &str, selected: Range<usize>);
    /// The marked text, if there is some, stays as it is.
    fn unmark(&self);
    /// Delete the selection or the character before the caret. In marked text, what is left of it
    /// stays marked.
    fn delete_backward(&self);
    /// `key` goes down, as on a hardware keyboard.
    fn press(&self, key: TextKey);
}

/// Whether marking `text` is an edit of a field that has marked text or not. An empty text only takes
/// marked text out: with none it would take the place of the selection.
#[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
pub(crate) fn mark_edits(text: &str, has_marked_text: bool) -> bool {
    !text.is_empty() || has_marked_text
}

/// Marked text and the caret in it (UTF-16) after a Backspace; `None` with the caret at its start,
/// where the Backspace is no edit of it. A field ends its composition with every edit that is not
/// its platform's, a Backspace key too, and the keyboard goes on with what is left.
#[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
pub(crate) fn backspace_in_marked(marked: &str, caret: usize) -> Option<(String, usize)> {
    let mut start = 0;
    for (byte, character) in marked.char_indices() {
        let end = start + character.len_utf16();
        if (start + 1..=end).contains(&caret) {
            let mut left = marked.to_owned();
            left.remove(byte);
            return Some((left, start));
        }
        start = end;
    }
    None
}

/// The one event that has GPUI draw first if it is dirty and changes nothing. It never has modifiers:
/// GPUI takes one that appears here and goes again for a press of that key alone.
#[doc(hidden)]
pub fn draw_if_dirty_event() -> ModifiersChangedEvent {
    ModifiersChangedEvent::default()
}

/// What an edit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Typed text, or the text that commits a composition.
    Typed,
    /// A key that UIKit gives as text ([`TextKey`]).
    Key,
    Backspace,
    Paste,
    /// Marked text: a composition, begun or going on.
    Mark,
    /// The end of one: it is kept as it is, or nothing of it is left.
    Unmark,
    /// Of the text the native view holds.
    Document,
}

/// What has come of an input that no field takes. Of one whose field lost focus the keyboard can have
/// its own copy, and go on with it until the frame that follows has the view set up for the next field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leftover {
    None,
    /// An edit of the text the view held: more may follow, until something is typed.
    Document,
    /// Of a composition: what is typed next ends it, and is part of it.
    Composition,
}

/// How long what is left of another field's composition is dropped for after the view was set up: for
/// this many display-link frames and for [`LEFT_COMPOSITION_TIME`], whichever is longer. UIKit hands it
/// over as it reloads the keyboard, in the turns of the run loop that follow. That these are long
/// enough is an assumption: nobody has measured it.
///
/// `insertText:` with nothing marked before it is dropped for the frames alone: it may as well be a
/// letter that the person types. Text marked in the secure field that was left counts as marked
/// before.
///
/// What it costs, and in a password only a missing dot shows it: a letter typed on the on-screen
/// keyboard within these frames is lost, and after marked text the first one within the time. A
/// replacement or a whole value that the system sets within the time is lost too, and maybe what is
/// pasted into an ordinary field. A hardware key that types, a Backspace and a paste into a secure
/// field go through, and the wait goes on.
const LEFT_COMPOSITION_FRAMES: u8 = 6;
const LEFT_COMPOSITION_TIME: Duration = Duration::from_millis(250);

/// Marked text in a secure field: GPUI's field and the native view are given none.
#[derive(Default)]
enum SecureMarks {
    #[default]
    None,
    /// A composition begun in this field, as last marked. It is wiped when the composition ends.
    Own(String),
    /// A key, a paste or a replacement has ended it, and the keyboard may still go on with it.
    Ended(Wait),
    /// Focus came from a field in the middle of a composition, which may still go on.
    Left(Left),
}

/// The wait for the rest of a composition that was left.
struct Left {
    /// Some of it was marked in a secure field, or has come here: the text that commits it is of it.
    marked: bool,
    /// It was begun in a secure field: an ordinary one waits for the rest of it too.
    of_secure: bool,
    wait: Wait,
}

/// How long a composition may still go on ([`LEFT_COMPOSITION_FRAMES`]).
struct Wait {
    /// How many frames are still to follow.
    frames: u8,
    since: Instant,
}

impl Wait {
    /// Whether it is over with this frame.
    fn is_over(&mut self, now: Instant) -> bool {
        self.frames = self.frames.saturating_sub(1);
        self.frames == 0 && now.saturating_duration_since(self.since) >= LEFT_COMPOSITION_TIME
    }
}

impl Drop for SecureMarks {
    fn drop(&mut self) {
        if let Self::Own(text) = self {
            wipe(text);
        }
    }
}

/// Overwrite `text` and leave it empty.
fn wipe(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    bytes.fill(0);
    // Read, so that writing them is not left out.
    std::hint::black_box(&bytes);
}

/// An edit that may go ahead, and the generation it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Edit {
    generation: u64,
    storage: TextStorage,
}

/// A window's native text input: what it is set up for, and every edit from it.
///
/// `native` is the view's own implementation of the method called, which stores the text. It runs
/// only for a field that keeps native text.
pub struct TextSession {
    window: WindowId,
    /// The generation the view is set up for; none until the first and after [`Self::suspend`].
    applied: Cell<Option<u64>>,
    /// The field whose traits the view has, and whether it has secure entry.
    traits: RefCell<Option<(FocusedTextField, bool)>>,
    /// An ordinary field is in the middle of a composition, as the view has it: one to wait for if
    /// focus moves.
    composing: Cell<bool>,
    leftover: Cell<Leftover>,
    secure_marks: RefCell<SecureMarks>,
    clock: fn() -> Instant,
    /// The view is being set up: what it does meanwhile is no edit.
    setting_up: Cell<bool>,
    /// The form ([`set_text_form`]) the last display-link frame showed.
    shown_form: Cell<u64>,
    /// The generation it showed.
    shown: Cell<Option<u64>>,
    /// No frame has followed [`Self::suspend`]: there is no field to edit.
    suspended: Cell<bool>,
}

impl TextSession {
    pub fn new(window: WindowId) -> Self {
        Self {
            window,
            applied: Cell::new(None),
            traits: RefCell::new(None),
            composing: Cell::new(false),
            leftover: Cell::new(Leftover::None),
            secure_marks: RefCell::default(),
            clock: Instant::now,
            setting_up: Cell::new(false),
            shown_form: Cell::new(0),
            shown: Cell::new(None),
            suspended: Cell::new(false),
        }
    }

    fn generation(&self) -> u64 {
        read(self.window, |focus| focus.generation)
    }

    /// The generation an event made now belongs to, to compare when it is delivered later.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn stamp(&self) -> u64 {
        self.generation()
    }

    fn receiver(&self) -> Receiver {
        read(self.window, WindowFocus::receiver)
    }

    /// Whether the focused field is a secure one whose form no frame has shown: what is typed now was
    /// typed for the form that has ended. An edit has GPUI draw first, and that draw is not such a
    /// frame.
    fn form_not_shown(&self) -> bool {
        secure_text_input(self.window)
            && read(self.window, |focus| focus.form) != self.shown_form.get()
    }

    /// Whether a frame has shown the focused field, in the form there is now: a key that can send the
    /// form is for these. An ordinary field's text goes on through a form's end, such a key does not.
    fn is_shown(&self) -> bool {
        self.shown.get() == Some(self.generation())
            && read(self.window, |focus| focus.form) == self.shown_form.get()
    }

    /// Whether that still holds after one more draw: the one an edit makes can itself move the focus or
    /// end the form, and the key would go where the next one has them.
    fn is_settled(&self, target: &dyn TextTarget) -> bool {
        let current = target.make_current();
        self.note_focus(target);
        current == Current::Yes && self.is_shown()
    }

    /// Set the view up for the focus as it is now: emptied, with that field's keyboard and name,
    /// and storing what it allows. Whether it was set up for another.
    fn catch_up(&self, view: &dyn NativeText) -> bool {
        let generation = self.generation();
        if self.applied.get() == Some(generation) {
            return false;
        }
        self.applied.set(Some(generation));
        self.leave_composition();
        self.setting_up.set(true);
        view.clear();
        if let Some((field, secure)) = self.field_to_apply() {
            // UIKit may end an input of its own here, or set the view's text again.
            view.apply(&field, secure);
            view.clear();
        }
        view.set_storage(match self.receiver() {
            Receiver::Ordinary => TextStorage::Keep,
            Receiver::Secure | Receiver::Nobody => TextStorage::Discard,
        });
        self.setting_up.set(false);
        true
    }

    /// A composition, if there is one, is of a field the view is no longer set up for. A secure field
    /// that has focus now waits for what is left of it, and so does any field if it was begun in a
    /// secure one.
    fn leave_composition(&self) {
        let composing = self.composing.replace(false);
        let (left, marked, of_secure) = match &*self.secure_marks.borrow() {
            SecureMarks::None => (composing, false, false),
            SecureMarks::Own(_) | SecureMarks::Ended(_) => (true, true, true),
            SecureMarks::Left(left) => (true, left.marked, left.of_secure),
        };
        let marked = marked || self.leftover.get() == Leftover::Composition;
        let waits = (left || marked) && (of_secure || self.receiver() == Receiver::Secure);
        self.secure_marks.replace(if waits {
            self.left(marked, of_secure)
        } else {
            SecureMarks::None
        });
        if waits {
            self.leftover.set(Leftover::None);
        } else if marked {
            self.leftover.set(Leftover::Composition);
        }
    }

    fn left(&self, marked: bool, of_secure: bool) -> SecureMarks {
        SecureMarks::Left(Left {
            marked,
            of_secure,
            wait: self.wait(),
        })
    }

    fn wait(&self) -> Wait {
        Wait {
            frames: LEFT_COMPOSITION_FRAMES,
            since: (self.clock)(),
        }
    }

    /// A frame has followed the one that set the view up.
    fn count_frame(&self) {
        let mut marks = self.secure_marks.borrow_mut();
        let (SecureMarks::Left(Left { wait, .. }) | SecureMarks::Ended(wait)) = &mut *marks else {
            return;
        };
        if wait.is_over((self.clock)()) {
            *marks = SecureMarks::None;
        }
    }

    /// The focused field and whether it is secure, if the view has other traits or another name.
    fn field_to_apply(&self) -> Option<(FocusedTextField, bool)> {
        let mut last = self.traits.borrow_mut();
        let (field, secure) = read(self.window, |focus| {
            let secure = match focus.receiver() {
                // The traits stay: the keyboard is about to go, not to change, or the field takes no
                // text for the moment.
                Receiver::Nobody => return None,
                receiver => receiver == Receiver::Secure,
            };
            match &focus.named {
                Named::Field(field) => Some((field.clone(), secure)),
                // The host sets the keyboard of an app that names no field, all but secure entry.
                _ if secure || last.is_some() => Some((FocusedTextField::default(), secure)),
                _ => None,
            }
        })?;
        if last.as_ref().is_some_and(|(applied, was_secure)| {
            *was_secure == secure && applied.traits == field.traits && applied.label == field.label
        }) {
            return None;
        }
        *last = Some((field.clone(), secure));
        Some((field, secure))
    }

    /// Whether the view is set up for the focus as it is now. Between a draw and the next frame or
    /// edit it may not be, and what it holds is another field's.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn is_current(&self) -> bool {
        self.applied.get() == Some(self.generation())
            && secure_text_input(self.window) == read(self.window, |focus| focus.secure)
    }

    /// GPUI has drawn: note its input handler, and what the toolkit says of the field it is for.
    fn note_focus(&self, target: &dyn TextTarget) {
        let handler = target.handler_focus();
        let accepts_text = target.accepts_text();
        let secure = secure_text_input(self.window);
        update(self.window, |focus| {
            let changed = (focus.handler, focus.accepts_text, focus.secure)
                != (handler, accepts_text, secure);
            focus.handler = handler;
            focus.accepts_text = accepts_text;
            focus.secure = secure;
            changed
        });
    }

    /// After a display-link frame: the view follows the focused field, and the person sees its form.
    pub fn sync(&self, view: &dyn NativeText, target: &dyn TextTarget) {
        if self.suspended.get() {
            target.unmark();
        }
        self.note_focus(target);
        if !self.catch_up(view) {
            self.count_frame();
        }
        self.leftover.set(Leftover::None);
        self.shown_form.set(read(self.window, |focus| focus.form));
        self.shown.set(Some(self.generation()));
        self.suspended.set(false);
    }

    /// The window can no longer say what is focused (it is going, or the app left the foreground):
    /// the view keeps nothing, and no edit is taken, until the next frame. That one also ends a
    /// composition that was going on: GPUI may be running now.
    pub fn suspend(&self, view: &dyn NativeText) {
        view.clear();
        view.set_storage(TextStorage::Discard);
        self.applied.set(None);
        self.traits.borrow_mut().take();
        self.composing.set(false);
        self.secure_marks.take();
        self.suspended.set(true);
    }

    /// Forget the window.
    pub fn close(&self, view: &dyn NativeText) {
        self.suspend(view);
        FOCUS.with(|windows| windows.borrow_mut().remove(&self.window.as_u64()));
    }

    /// Start an edit: make the focus current, set the view up for it, and bind the edit to its
    /// field. `None` drops it.
    fn begin(&self, kind: Kind, view: &dyn NativeText, target: &dyn TextTarget) -> Option<Edit> {
        if self.setting_up.get() || self.suspended.get() {
            return None;
        }
        match target.make_current() {
            Current::Yes => {}
            Current::Busy => return None,
        }
        self.note_focus(target);
        let composing = self.composing.get()
            || matches!(
                *self.secure_marks.borrow(),
                SecureMarks::Own(_) | SecureMarks::Ended(_)
            );
        let moved = self.catch_up(view);
        let left_now = moved && composing;
        let waits = matches!(*self.secure_marks.borrow(), SecureMarks::Left(_));
        let taken = if waits || self.receiver() == Receiver::Secure {
            self.secure_takes(kind, moved, left_now)
        } else {
            !self.is_leftover(kind, moved, left_now)
        };
        if !taken || self.form_not_shown() {
            return None;
        }
        Some(Edit {
            generation: self.generation(),
            storage: match self.receiver() {
                Receiver::Nobody => return None,
                Receiver::Ordinary => TextStorage::Keep,
                Receiver::Secure => TextStorage::Discard,
            },
        })
    }

    /// Whether an edit belongs to an input whose field has lost focus, from under a composition just now
    /// (`left_now`) or earlier in this frame.
    fn is_leftover(&self, kind: Kind, moved: bool, left_now: bool) -> bool {
        let leftover = self.leftover.get();
        let of_composition = left_now || leftover == Leftover::Composition;
        let (dropped, next) = match kind {
            Kind::Typed => (of_composition, Leftover::None),
            Kind::Unmark => (moved || leftover != Leftover::None, Leftover::None),
            // None of these is its end, so that is still waited for.
            _ if of_composition => (true, Leftover::Composition),
            Kind::Key | Kind::Backspace | Kind::Paste => (false, leftover),
            Kind::Mark => (false, Leftover::None),
            Kind::Document if moved => (true, Leftover::Document),
            Kind::Document => (leftover == Leftover::Document, leftover),
        };
        self.leftover.set(next);
        dropped
    }

    /// Whether a secure field takes an edit, or any field that waits. A composition begun in it ends with
    /// every edit but its own: the text that commits it is taken, and a Backspace takes it back. One
    /// that another field was left in the middle of (`left_now`, by this edit) is dropped until the wait
    /// is over, its end included. Text inserted with none of it marked here may be the rest of it, or a
    /// letter: it is dropped for the first frames of the wait only. A Backspace and a paste go through,
    /// and it is waited for as before.
    fn secure_takes(&self, kind: Kind, moved: bool, left_now: bool) -> bool {
        let mut marks = self.secure_marks.borrow_mut();
        let (taken, next) = match (&mut *marks, kind) {
            (SecureMarks::None, Kind::Mark) if self.form_not_shown() => {
                (false, Some(self.left(true, true)))
            }
            (SecureMarks::None, kind) => (!self.is_leftover(kind, moved, false), None),
            // `mark`, `unmark` and `press` go on with it.
            (SecureMarks::Own(_), Kind::Mark | Kind::Unmark | Kind::Key) => (true, None),
            // The keyboard did not make these, and may still go on with it.
            (SecureMarks::Own(_), Kind::Paste | Kind::Document) => {
                (true, Some(SecureMarks::Ended(self.wait())))
            }
            (SecureMarks::Own(_), kind) => (kind != Kind::Backspace, Some(SecureMarks::None)),
            // A key is never the text that commits a composition, so that one is still waited for. It
            // can be the key that confirms it, and is dropped: no form goes without that text.
            (SecureMarks::Ended(_) | SecureMarks::Left(_), Kind::Key) => (false, None),
            // These are no part of it, and it may still come.
            (SecureMarks::Ended(_), Kind::Backspace | Kind::Paste | Kind::Document) => (true, None),
            (SecureMarks::Left(_), Kind::Backspace | Kind::Paste) => (!left_now, None),
            (SecureMarks::Ended(_), _) => (true, Some(SecureMarks::None)),
            (SecureMarks::Left(left), Kind::Typed) if left.marked => {
                left.marked = false;
                (false, None)
            }
            (SecureMarks::Left(left), Kind::Typed) if left.wait.frames > 0 => (false, None),
            (SecureMarks::Left(left), Kind::Mark) => {
                left.marked = true;
                (false, None)
            }
            (SecureMarks::Left(_), Kind::Unmark | Kind::Document) => (false, None),
            (SecureMarks::Left(_), Kind::Typed) => (true, Some(SecureMarks::None)),
        };
        if let Some(next) = next {
            *marks = next;
        }
        taken
    }

    /// The view has made an edit that may have ended an ordinary field's composition.
    fn still_composing(&self, view: &dyn NativeText) {
        if self.composing.get() {
            self.composing.set(view.has_marked_text());
        }
    }

    /// Run the view's own part of `edit`, then GPUI's if the focus is still the edit's.
    fn finish(&self, edit: Edit, native: impl FnOnce(), deliver: impl FnOnce()) {
        if edit.storage == TextStorage::Keep {
            native();
        }
        if self.generation() == edit.generation {
            deliver();
        }
    }

    /// `insertText:`. A line break or a tab alone is taken for the Return or the Tab key: the on-screen
    /// keyboard's come so. Who called it is not known here.
    pub fn insert_typed(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        text: &str,
        native: impl FnOnce(),
    ) {
        match TextKey::of(text) {
            Some(key) => self.press(view, target, key),
            None => self.insert(view, target, text, native),
        }
    }

    /// A key that UIKit gives as text. In a composition it ends that, as the keyboard's own Return does:
    /// the text stays, and the key goes no further. No frame has shown the field, or the form it is in:
    /// it was pressed for another, and is dropped. The view stores nothing.
    fn press(&self, view: &dyn NativeText, target: &dyn TextTarget, key: TextKey) {
        if self.begin(Kind::Key, view, target).is_none() {
            return;
        }
        if self.composing.replace(false) {
            view.unmark();
            target.unmark();
        } else if let SecureMarks::Own(text) = &self.secure_marks.take() {
            target.insert(text);
        } else if self.is_settled(target) {
            target.press(key);
        }
    }

    /// Text put in place of the marked text or the selection.
    pub fn insert(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        text: &str,
        native: impl FnOnce(),
    ) {
        if let Some(edit) = self.begin(Kind::Typed, view, target) {
            self.composing.set(false);
            self.finish(edit, native, || target.insert(text));
        }
    }

    /// The secure field that `paste:` may go to, in the form the person sees, for [`Self::paste`]:
    /// taken when the person asks for it, before the text is read. An ordinary field's paste is the
    /// view's own affair.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn pastes_into(&self) -> Option<u64> {
        let into = self.applied.get()?;
        let secure = self.is_current() && self.receiver() == Receiver::Secure;
        (secure && !self.form_not_shown()).then_some(into)
    }

    /// `paste:` in the secure field `into`: typed text, less its line breaks (the field is one line).
    /// Nothing if another field, or none, has focus by now, or its form has ended.
    pub fn paste(&self, view: &dyn NativeText, target: &dyn TextTarget, into: u64, text: &str) {
        let Some(edit) = self.begin(Kind::Paste, view, target) else {
            return;
        };
        if edit.storage != TextStorage::Discard || edit.generation != into {
            return;
        }
        let text = text.replace(['\n', '\r'], "");
        if !text.is_empty() {
            self.composing.set(false);
            self.finish(edit, || {}, || target.insert(&text));
        }
    }

    /// `deleteBackward`
    pub fn delete_backward(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        native: impl FnOnce(),
    ) {
        if let Some(edit) = self.begin(Kind::Backspace, view, target) {
            let native = || {
                native();
                self.still_composing(view);
            };
            self.finish(edit, native, || target.delete_backward());
        }
    }

    /// `setMarkedText:selectedRange:`. An empty text takes the composition out; with none there is
    /// nothing to take out, and the field's selection stays: the field itself is asked. In a secure
    /// field the session holds the marked text, and nothing else does.
    pub fn mark(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        text: &str,
        selected: Range<usize>,
        native: impl FnOnce(),
    ) {
        let begun = !text.is_empty();
        let kind = if begun { Kind::Mark } else { Kind::Unmark };
        if let Some(edit) = self.begin(kind, view, target) {
            if edit.storage == TextStorage::Discard {
                self.secure_marks.replace(if begun {
                    SecureMarks::Own(text.to_owned())
                } else {
                    SecureMarks::None
                });
                return;
            }
            self.composing.set(begun);
            self.finish(edit, native, || target.mark(text, selected));
        }
    }

    /// `unmarkText`: the marked text stays, as it is. A secure field is given it now.
    pub fn unmark(&self, view: &dyn NativeText, target: &dyn TextTarget, native: impl FnOnce()) {
        if let Some(edit) = self.begin(Kind::Unmark, view, target) {
            self.composing.set(false);
            let marks = self.secure_marks.take();
            self.finish(edit, native, || match &marks {
                SecureMarks::Own(text) => target.insert(text),
                _ => target.unmark(),
            });
        }
    }

    /// `replaceRange:withText:` and its like. An ordinary field's is the view's own affair (the
    /// range is one of its text). A secure field's view is empty, so there it is an insertion.
    pub fn replace_range(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        text: &str,
        native: impl FnOnce(),
    ) {
        if let Some(edit) = self.begin(Kind::Document, view, target) {
            let native = || {
                native();
                self.still_composing(view);
            };
            self.finish(edit, native, || {
                if edit.storage == TextStorage::Discard {
                    target.insert(text);
                }
            });
        }
    }

    /// `setText:` and its like: the whole value, empty included.
    pub fn replace_all(
        &self,
        view: &dyn NativeText,
        target: &dyn TextTarget,
        text: &str,
        native: impl FnOnce(),
    ) {
        if let Some(edit) = self.begin(Kind::Document, view, target) {
            let native = || {
                native();
                self.still_composing(view);
            };
            self.finish(edit, native, || {
                if edit.storage == TextStorage::Discard {
                    target.replace_all(text);
                }
            });
        }
    }

    /// GPUI has drawn: whether a hardware key that types may go on to it. `stamp`: the generation
    /// the key was pressed in, for one that had to wait, which goes to the field of then or to none.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn takes_key(&self, stamp: Option<u64>) -> bool {
        let takes = stamp.is_none_or(|stamp| self.generation() == stamp) && !self.form_not_shown();
        if takes {
            // Typed, and no part of a composition: one that was left is waited for as before.
            self.end_held_mark();
        }
        takes
    }

    /// A hardware key goes down, one that types or not: nothing is held any more. If the key moves
    /// focus, the composition is one that was left.
    #[cfg_attr(not(any(target_os = "ios", target_os = "tvos")), allow(dead_code))]
    pub(crate) fn end_held_mark(&self) {
        let holds = matches!(*self.secure_marks.borrow(), SecureMarks::Own(_));
        if holds {
            self.secure_marks.replace(SecureMarks::Ended(self.wait()));
        }
    }
}

#[cfg(test)]
mod tests;
