//! A text field that closes ends its edit (Photon delta 6).
//!
//! A field's edit is kept by element id, so that it outlives the frames it is drawn in. It
//! must not outlive the field: a field that is no longer drawn has closed, and the field that
//! is drawn next under the same id is another one, which starts from its owner's value.
//!
//! - A secure field's edit ends as soon as no frame draws the field any more (its entity is
//!   dropped), with or without focus, in an active window or not. From then on it is not the
//!   window's secure text input either (`secure::forget_dropped`).
//! - Any field's edit ends when focus leaves it, whether or not it is still drawn. A field
//!   that is still drawn commits as before; one that is gone has nobody to commit to.
//! - A field that comes back (a new entity under the same id) continues an edit only if it is
//!   an ordinary field that kept focus all the while and whose owner still gives the value it
//!   gave when the field was last drawn: that is a field scrolled out of a list and back in.
//!   In every other case the edit ended with the field that went away. The place of the caret that
//!   is kept when a window is left (Photon delta 18) goes by the same rule.
//!
//! - An owner may end a field's edit itself ([`close_input_edit`]).
//!
//! Ending an edit here overwrites its text and its history ([`EditState::close`]).

use super::edit_state::EditState;
use super::{EDIT_STATES, INPUT_ENTITIES, InputEntity};
use gpui::{ElementId, Entity, WeakEntity};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};

/// What is remembered of a field between two frames that draw it. No text.
struct Shown {
    /// The entity that drew it last: while it lives, a frame still draws the field.
    entity: WeakEntity<InputEntity>,
    secure: bool,
    /// A fingerprint of the owner's value when the field was last drawn (an ordinary field's
    /// only): whether the owner changed it while the field was away.
    owner_value: u64,
}

/// More fields than this at once are not expected; past it, the notes of fields that are no
/// longer drawn are dropped, which only means that such a field starts from its owner's value
/// when it comes back.
const MAX_SHOWN: usize = 4096;

thread_local! {
    static SHOWN: RefCell<HashMap<ElementId, Shown>> = RefCell::new(HashMap::new());
}

fn fingerprint(value: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Whether an edit that was left open when its field went away continues in the field that is
/// drawn now under the same id.
fn continues(secure: bool, focused: bool, owner_value_unchanged: bool) -> bool {
    !secure && focused && owner_value_unchanged
}

/// The field `id` is being drawn by `entity`, with `value` from its owner. `focused`: its
/// focus handle has keyboard focus. If no frame drew the field just before (the entity that
/// drew it last is gone), an edit left open under its id ends, unless it [`continues`].
pub(super) fn note_drawn(
    id: &ElementId,
    entity: &Entity<InputEntity>,
    state: &RefCell<EditState>,
    secure: bool,
    value: &str,
    focused: bool,
) {
    let shown = Shown {
        entity: entity.downgrade(),
        secure,
        owner_value: if secure { 0 } else { fingerprint(value) },
    };
    let owner_value = shown.owner_value;
    let previous = SHOWN.with(|all| {
        let mut all = all.borrow_mut();
        if all.len() >= MAX_SHOWN && !all.contains_key(id) {
            all.retain(|_, shown| shown.entity.upgrade().is_some());
        }
        all.insert(id.clone(), shown)
    });
    // Drawn in the frame before, by this entity or by another one that still lives: the same
    // field, redrawn.
    if previous
        .as_ref()
        .is_some_and(|previous| previous.entity.upgrade().is_some())
    {
        return;
    }
    let Ok(mut state) = state.try_borrow_mut() else {
        return;
    };
    if state.editing || state.has_rest() {
        let unchanged = previous
            .is_some_and(|previous| !previous.secure && previous.owner_value == owner_value);
        if !continues(secure, focused, unchanged) {
            state.close();
        }
    }
}

/// The entity that draws the field `id` now, if a frame still does.
fn drawing(id: &ElementId) -> Option<Entity<InputEntity>> {
    let noted = SHOWN.with(|all| {
        all.borrow()
            .get(id)
            .and_then(|shown| shown.entity.upgrade())
    });
    noted.or_else(|| {
        INPUT_ENTITIES.with(|entities| entities.borrow().get(id).and_then(WeakEntity::upgrade))
    })
}

/// Focus left the field `id`. Returns the entity that draws it, to commit its edit as before;
/// when the field is gone, its edit ends here. `still_focused`: the window's focus is still
/// the field's handle (nothing else took it: the field only left the frame).
pub(super) fn focus_left(id: &ElementId, still_focused: bool) -> Option<Entity<InputEntity>> {
    let entity = drawing(id);
    if entity.is_none() {
        let secure = SHOWN.with(|all| all.borrow().get(id).is_none_or(|shown| shown.secure));
        if secure || !still_focused {
            close(id);
        }
    }
    entity
}

/// End the edit kept for the field `id`, as when the field closes, for an owner whose form has
/// ended while the field stays on screen: an owner that took the field's value and gave none
/// back before the next frame has not been seen to change it, so it says so here. The field
/// starts from its owner's value at the next input.
pub fn close_input_edit(id: &ElementId) {
    close(id);
}

/// End the edit kept for `id`, if there is one.
fn close(id: &ElementId) {
    let state = EDIT_STATES.with(|states| states.borrow().get(id).cloned());
    if let Some(state) = state
        && let Ok(mut state) = state.try_borrow_mut()
    {
        state.close();
    }
}

impl Drop for InputEntity {
    /// No frame draws the field with this entity any more. A secure field's edit ends with
    /// it, unless another entity draws the field now (the same field, still on screen).
    fn drop(&mut self) {
        if !self.props.password {
            return;
        }
        let drawn_by_another = SHOWN
            .try_with(|all| {
                all.borrow()
                    .get(&self.props.id)
                    .is_some_and(|shown| shown.entity.upgrade().is_some())
            })
            .unwrap_or(false);
        if drawn_by_another {
            return;
        }
        // It is not the window's secure text input any more either, wherever focus is.
        super::secure::forget_dropped(&self.props.id);
        if let Ok(mut state) = self.edit_state.try_borrow_mut() {
            state.close();
        }
    }
}

#[cfg(test)]
#[path = "close_tests.rs"]
mod tests;
