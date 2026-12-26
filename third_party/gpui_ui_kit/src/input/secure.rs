//! Secure text fields (Photon delta, `PHOTON.md` item 9): what one guarantees, and how a
//! platform backend learns that the text input with keyboard focus is one.
//!
//! # The contract
//!
//! This comment is the one place the rule is written down, under the name `secure_text_input`.
//! The kit's part holds on every backend. A platform backend's part (3, below) holds where
//! that backend has taken it up, which its own `PHOTON.md` says; for any other it is the rule
//! to follow when it does.
//!
//! A field built with [`Input::password(true)`](super::Input::password) is a **secure text
//! field**.
//!
//! 1. **The field itself** (the kit; holds on every backend, with no wiring):
//!    - it is drawn masked, and its accessibility value is a mask of the same length with the
//!      role `PasswordInput`;
//!    - its input handler answers `text_for_range` with `None` and answers positions (the
//!      selected and marked ranges, the text's length, the bounds of a range, the index at a
//!      point), so the caret, deletion and selection stay consistent;
//!    - its text is never copied, cut or offered as a selection;
//!    - it keeps no edit history, and the kit's edit buffer is overwritten when an edit ends
//!      without being handed to the owner, when the owner replaces the value, when the text
//!      outgrows the buffer and when the field's state is removed. Only that buffer: the value
//!      the owner passes in and is handed back, and clipboard and key-event strings, are not
//!      the kit's to overwrite.
//! 2. **The flag.** [`secure_text_input`]`(window)` is `true` while the text input with keyboard
//!    focus in `window` is a secure text field that accepts input and that a frame still draws.
//!    A backend reads it when GPUI
//!    installs an input handler (`PlatformWindow::set_input_handler`), and treats a window with
//!    no installed handler as not secure whatever the flag says. The installed handler's
//!    `PlatformInputHandler::focus_id` is the field's identity: a different id is a different
//!    field, even when both are secure. [`new_password_input`]`(window)` adds whether that
//!    field takes a password being chosen (`Input::new_password`) and not one there already
//!    is, for a backend whose system tells the two apart.
//! 3. **A backend, while the flag is set**:
//!    - follows the platform's own rules for a password field. Where the platform has a password
//!      control and text has to be typed into one (a web page's `<input type="password">`), that
//!      control is used;
//!    - tells the system the input is a password, by the platform's own means, so nothing typed
//!      is suggested, corrected, learned or recorded;
//!    - offers no input-method composition;
//!    - applies an edit only to the field it was made for: when the focused field changes it
//!      drops the composition and any native text state it holds;
//!    - gives all of that back as soon as the flag clears, the window stops being the key
//!      window, the app stops being active, or the app quits.
//! 4. **Wiring.** A backend cannot name this crate, so it has
//!    `set_secure_text_input_source(fn(gpui::WindowId) -> bool)` (with a second function of
//!    the same type for [`new_password_input`] where it uses it), and the app passes
//!    [`secure_text_input`] before it opens a window. A backend that is asked to install an
//!    input handler with no source set says so (an error on its log or standard error, and a
//!    debug assertion): point 1 still holds then, point 3 does not.

use gpui::{ElementId, WindowId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;

thread_local! {
    /// The secure text field painted with keyboard focus, by window, and whether it takes a
    /// new password.
    static SECURE_FOCUS: RefCell<HashMap<WindowId, (ElementId, bool)>> =
        RefCell::new(HashMap::new());
}

/// Whether the text input with keyboard focus in `window` is a secure text field that accepts
/// input. The module documentation is the contract; a platform backend takes this function as
/// its `set_secure_text_input_source`.
pub fn secure_text_input(window: WindowId) -> bool {
    SECURE_FOCUS.with(|focus| focus.borrow().contains_key(&window))
}

/// Whether the secure text field with keyboard focus in `window` takes a password being chosen
/// (a new one, or its confirmation) and not one there already is. `false` when no secure text
/// field has focus there. A backend takes this function with [`secure_text_input`] where its
/// system tells the two apart.
pub fn new_password_input(window: WindowId) -> bool {
    SECURE_FOCUS.with(|focus| focus.borrow().get(&window).is_some_and(|(_, new)| *new))
}

/// A field was painted: `focused` in `window` or not, a secure field that accepts input or not
/// (and then for a `new_password` or not).
pub(super) fn note_painted(
    window: WindowId,
    id: &ElementId,
    focused: bool,
    secure: bool,
    new_password: bool,
) {
    SECURE_FOCUS.with(|focus| {
        let mut focus = focus.borrow_mut();
        let is_it = |focus: &HashMap<WindowId, (ElementId, bool)>| {
            focus.get(&window).is_some_and(|(focused, _)| focused == id)
        };
        if focused && secure {
            if focus.get(&window) != Some(&(id.clone(), new_password)) {
                focus.insert(window, (id.clone(), new_password));
            }
        } else if focused || is_it(&focus) {
            focus.remove(&window);
        }
    });
}

/// Keyboard focus left the field `id` in `window` (it may no longer be drawn at all).
pub(super) fn note_focus_out(window: WindowId, id: &ElementId) {
    SECURE_FOCUS.with(|focus| {
        let mut focus = focus.borrow_mut();
        if focus.get(&window).is_some_and(|(focused, _)| focused == id) {
            focus.remove(&window);
        }
    });
}

/// The field `id` was removed.
pub(super) fn forget(id: &ElementId) {
    SECURE_FOCUS.with(|focus| focus.borrow_mut().retain(|_, (focused, _)| focused != id));
}

/// No frame draws the field `id` any more (its last entity is dropped): it is not the text
/// input with keyboard focus, wherever the window's focus is. Called from a `Drop`, so it
/// does nothing where the thread's own state is already gone or in use.
pub(super) fn forget_dropped(id: &ElementId) {
    let _ = SECURE_FOCUS.try_with(|focus| {
        if let Ok(mut focus) = focus.try_borrow_mut() {
            focus.retain(|_, (focused, _)| focused != id);
        }
    });
}

/// Every field but those in `retained` was removed.
pub(super) fn forget_all_but<S: std::hash::BuildHasher>(retained: &HashSet<ElementId, S>) {
    SECURE_FOCUS.with(|focus| {
        focus
            .borrow_mut()
            .retain(|_, (focused, _)| retained.contains(focused));
    });
}

/// Every field was removed.
pub(super) fn forget_all() {
    SECURE_FOCUS.with(|focus| focus.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::{
        forget, forget_all, forget_all_but, forget_dropped, new_password_input, note_focus_out,
        note_painted, secure_text_input,
    };
    use gpui::{ElementId, SharedString, WindowId};
    use std::collections::HashSet;

    fn id(name: &'static str) -> ElementId {
        ElementId::Name(SharedString::from(name))
    }

    #[test]
    fn the_flag_is_set_only_while_a_secure_field_has_focus() {
        forget_all();
        let window = WindowId::from(1);
        assert!(!secure_text_input(window));

        note_painted(window, &id("password"), true, true, false);
        assert!(secure_text_input(window));

        // Drawn again without focus: the flag clears.
        note_painted(window, &id("password"), false, true, false);
        assert!(!secure_text_input(window));
    }

    #[test]
    fn an_ordinary_field_taking_focus_clears_the_flag() {
        forget_all();
        let window = WindowId::from(1);
        note_painted(window, &id("password"), true, true, false);
        note_painted(window, &id("email"), true, false, false);
        assert!(!secure_text_input(window));
    }

    #[test]
    fn an_unfocused_field_does_not_clear_another_fields_flag() {
        forget_all();
        let window = WindowId::from(1);
        note_painted(window, &id("password"), true, true, false);
        note_painted(window, &id("email"), false, false, false);
        note_painted(window, &id("confirm"), false, true, false);
        assert!(secure_text_input(window));
    }

    #[test]
    fn a_secure_field_that_stops_accepting_input_clears_the_flag() {
        forget_all();
        let window = WindowId::from(1);
        note_painted(window, &id("password"), true, true, false);
        // Still focused, now disabled or read-only (`secure` is false for those).
        note_painted(window, &id("password"), true, false, false);
        assert!(!secure_text_input(window));
    }

    #[test]
    fn the_flag_is_per_window() {
        forget_all();
        let (one, two) = (WindowId::from(1), WindowId::from(2));
        note_painted(one, &id("password"), true, true, false);
        assert!(secure_text_input(one));
        assert!(!secure_text_input(two));
        note_painted(two, &id("email"), true, false, false);
        assert!(secure_text_input(one));
    }

    #[test]
    fn focus_leaving_a_field_that_is_no_longer_drawn_clears_the_flag() {
        forget_all();
        let window = WindowId::from(1);
        note_painted(window, &id("password"), true, true, false);
        // Another field's focus-out does nothing.
        note_focus_out(window, &id("email"));
        assert!(secure_text_input(window));
        note_focus_out(window, &id("password"));
        assert!(!secure_text_input(window));
    }

    #[test]
    fn removing_a_field_clears_the_flag() {
        forget_all();
        let (one, two) = (WindowId::from(1), WindowId::from(2));
        note_painted(one, &id("password"), true, true, false);
        note_painted(two, &id("confirm"), true, true, false);

        forget(&id("password"));
        assert!(!secure_text_input(one));
        assert!(secure_text_input(two));

        note_painted(one, &id("password"), true, true, false);
        let retained: HashSet<ElementId> = [id("password")].into_iter().collect();
        forget_all_but(&retained);
        assert!(secure_text_input(one));
        assert!(!secure_text_input(two));

        forget_all();
        assert!(!secure_text_input(one));

        // A field that no frame draws any more, with the window's focus still on it.
        note_painted(one, &id("password"), true, true, false);
        note_painted(two, &id("confirm"), true, true, false);
        forget_dropped(&id("password"));
        assert!(!secure_text_input(one));
        assert!(secure_text_input(two));
    }

    #[test]
    fn a_new_password_field_says_so_and_only_while_it_has_focus() {
        forget_all();
        let window = WindowId::from(1);
        assert!(!new_password_input(window));

        note_painted(window, &id("current"), true, true, false);
        assert!(secure_text_input(window));
        assert!(!new_password_input(window));

        note_painted(window, &id("new"), true, true, true);
        assert!(new_password_input(window));

        // The same field, no longer for a new password.
        note_painted(window, &id("new"), true, true, false);
        assert!(!new_password_input(window));

        note_painted(window, &id("new"), true, true, true);
        note_painted(window, &id("email"), true, false, false);
        assert!(!new_password_input(window));
    }
}
