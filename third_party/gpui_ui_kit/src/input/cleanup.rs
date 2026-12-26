use super::EDIT_STATES;
use super::FOCUS_HANDLES;
use super::FOCUS_SUBS;
use super::edit_state::EditState;
use super::secure;
use gpui::ElementId;
use std::cell::RefCell;
use std::rc::Rc;

/// A field's edit state is being removed. The field's entity may still hold it, so a secure
/// text field's text is overwritten now and not when the last holder goes (Photon delta 9).
pub(super) fn discard(state: &Rc<RefCell<EditState>>) {
    if let Ok(mut state) = state.try_borrow_mut() {
        state.discard();
    }
}

/// Clean up thread-local state for an Input element.
///
/// Call this when removing an Input with a dynamic element ID to prevent
/// memory leaks. For static element IDs, cleanup is not necessary.
///
/// # Example
/// ```rust,ignore
/// // When removing a dynamically-created Input
/// cleanup_input_state(&ElementId::Name(format!("input-{}", item_id).into()));
/// ```
pub fn cleanup_input_state(id: &ElementId) {
    FOCUS_HANDLES.with(|handles| {
        handles.borrow_mut().remove(id);
    });
    EDIT_STATES.with(|states| {
        if let Some(state) = states.borrow_mut().remove(id) {
            discard(&state);
        }
    });
    secure::forget(id);
    FOCUS_SUBS.with(|subs| {
        subs.borrow_mut().remove(id);
    });
}

/// Clean up thread-local state for Input elements whose IDs are not in the retained set.
///
/// This is useful for virtualized lists where you want to keep state only for
/// currently visible items. Call this periodically or when the visible set changes.
///
/// # Example
/// ```rust,ignore
/// // Keep only the inputs currently in view
/// let visible_ids: HashSet<ElementId> = visible_items
///     .iter()
///     .map(|item| ElementId::Name(format!("input-{}", item.id).into()))
///     .collect();
/// cleanup_stale_input_states(&visible_ids);
/// ```
pub fn cleanup_stale_input_states<S: std::hash::BuildHasher>(
    retained_ids: &std::collections::HashSet<ElementId, S>,
) {
    FOCUS_HANDLES.with(|handles| {
        handles
            .borrow_mut()
            .retain(|id, _| retained_ids.contains(id));
    });
    EDIT_STATES.with(|states| {
        states.borrow_mut().retain(|id, state| {
            let retained = retained_ids.contains(id);
            if !retained {
                discard(state);
            }
            retained
        });
    });
    secure::forget_all_but(retained_ids);
    FOCUS_SUBS.with(|subs| {
        subs.borrow_mut().retain(|id, _| retained_ids.contains(id));
    });
}

#[cfg(test)]
mod tests {
    use super::super::edit_state::EditState;
    use super::super::{EDIT_STATES, secure};
    use super::{cleanup_input_state, cleanup_stale_input_states};
    use gpui::{ElementId, SharedString, WindowId};
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;

    fn id(name: &'static str) -> ElementId {
        ElementId::Name(SharedString::from(name))
    }

    /// A secure field's state, held by the registry and (as the field's entity would) by the
    /// test, and its text buffer's allocation.
    fn register_secure(
        name: &'static str,
        value: &str,
    ) -> (Rc<RefCell<EditState>>, *const u8, usize) {
        let state = Rc::new(RefCell::new(EditState::begin(value, true)));
        let (start, capacity) = {
            let held = state.borrow();
            (held.text.as_ptr(), held.text.capacity())
        };
        EDIT_STATES.with(|states| states.borrow_mut().insert(id(name), Rc::clone(&state)));
        (state, start, capacity)
    }

    /// Whether every byte of a text buffer that was overwritten, and is still held, is zero.
    fn is_zeroed(state: &Rc<RefCell<EditState>>, start: *const u8, capacity: usize) -> bool {
        let held = state.borrow();
        assert_eq!(
            (held.text.as_ptr(), held.text.capacity()),
            (start, capacity)
        );
        // SAFETY: `held` owns the allocation, and overwriting it initialised every byte.
        unsafe { std::slice::from_raw_parts(start, capacity) }
            .iter()
            .all(|byte| *byte == 0)
    }

    #[test]
    fn removing_a_secure_field_overwrites_its_text() {
        let (state, start, capacity) = register_secure("cleanup-password", "correct horse");
        secure::note_painted(
            WindowId::from(7),
            &id("cleanup-password"),
            true,
            true,
            false,
        );

        cleanup_input_state(&id("cleanup-password"));

        assert!(!state.borrow().editing);
        assert!(state.borrow().text.is_empty());
        assert!(is_zeroed(&state, start, capacity));
        assert!(!secure::secure_text_input(WindowId::from(7)));
    }

    #[test]
    fn removing_stale_fields_overwrites_a_secure_fields_text() {
        let (gone, start, capacity) = register_secure("stale-password", "correct horse");
        let (kept, _, _) = register_secure("kept-password", "battery staple");
        let retained: HashSet<ElementId> = [id("kept-password")].into_iter().collect();

        cleanup_stale_input_states(&retained);

        assert!(!gone.borrow().editing);
        assert!(is_zeroed(&gone, start, capacity));
        assert!(kept.borrow().editing);
        assert_eq!(kept.borrow().text, "battery staple");
        cleanup_input_state(&id("kept-password"));
    }
}
