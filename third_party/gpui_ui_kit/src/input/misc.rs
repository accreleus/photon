use super::EDIT_STATES;
use super::FOCUS_HANDLES;
use gpui::Keystroke;

const MAX_THREAD_LOCAL_INPUT_STATES: usize = 1000;

/// Evict oldest entries if thread-local storage exceeds maximum size.
/// This prevents unbounded memory growth when cleanup functions are not called.
/// Returns the number of entries evicted from each map.
fn trim_thread_local_storage() -> (usize, usize) {
    let mut focus_evicted = 0;
    let mut edit_evicted = 0;

    FOCUS_HANDLES.with(|handles| {
        let mut handles = handles.borrow_mut();
        while handles.len() > MAX_THREAD_LOCAL_INPUT_STATES {
            if let Some(key) = handles.keys().next().cloned() {
                handles.remove(&key);
                focus_evicted += 1;
            }
        }
    });

    EDIT_STATES.with(|states| {
        let mut states = states.borrow_mut();
        while states.len() > MAX_THREAD_LOCAL_INPUT_STATES {
            if let Some(key) = states.keys().next().cloned() {
                if let Some(state) = states.remove(&key) {
                    super::cleanup::discard(&state);
                }
                edit_evicted += 1;
            }
        }
    });

    (focus_evicted, edit_evicted)
}

/// Convert a keystroke to an insertable character, explicitly handling the
/// space key so it works even when GPUI reports `key_char == None`.
pub(super) fn keystroke_to_char(keystroke: &Keystroke) -> Option<char> {
    if keystroke.key == "space" || keystroke.key == " " {
        Some(' ')
    } else {
        keystroke.key_char.as_ref().and_then(|s| s.chars().next())
    }
}

/// Returns true if any `Input` component is currently in editing mode.
/// Useful for parent views that need to suppress keybindings during text entry.
pub fn is_input_editing() -> bool {
    EDIT_STATES.with(|states| states.borrow().values().any(|state| state.borrow().editing))
}

/// Get the current count of stored input states.
///
/// Useful for debugging memory leaks. If this number grows beyond
/// `MAX_THREAD_LOCAL_INPUT_STATES`, older entries will be automatically evicted.
///
/// # Returns
/// A tuple of (`focus_handle_count`, `edit_state_count`)
pub fn input_state_count() -> (usize, usize) {
    let _ = trim_thread_local_storage();
    let focus_count = FOCUS_HANDLES.with(|handles| handles.borrow().len());
    let edit_count = EDIT_STATES.with(|states| states.borrow().len());
    (focus_count, edit_count)
}

/// Clear all input states.
///
/// This removes all thread-local state for all Input components.
/// Use with caution - this will reset all input editing state.
pub fn clear_all_input_states() {
    FOCUS_HANDLES.with(|handles| {
        handles.borrow_mut().clear();
    });
    EDIT_STATES.with(|states| {
        for (_, state) in states.borrow_mut().drain() {
            super::cleanup::discard(&state);
        }
    });
    super::secure::forget_all();
}

#[cfg(test)]
mod tests {
    use super::{
        EDIT_STATES, clear_all_input_states, input_state_count, is_input_editing, keystroke_to_char,
    };
    use gpui::{ElementId, Keystroke, Modifiers, SharedString};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn test_keystroke_to_char_space() {
        let ks = Keystroke {
            key: "space".into(),
            key_char: None,
            modifiers: Modifiers::default(),
        };
        assert_eq!(keystroke_to_char(&ks), Some(' '));
    }

    #[test]
    fn keystroke_to_char_regular_key() {
        let ks = Keystroke {
            key: "a".into(),
            key_char: Some("a".into()),
            modifiers: Modifiers::default(),
        };
        assert_eq!(keystroke_to_char(&ks), Some('a'));
    }

    #[test]
    fn is_input_editing_reflects_state() {
        clear_all_input_states();
        assert!(!is_input_editing());

        EDIT_STATES.with(|states| {
            let mut states = states.borrow_mut();
            states.insert(
                ElementId::Name(SharedString::from("test-edit")),
                Rc::new(RefCell::new(super::super::EditState::new("x"))),
            );
        });
        assert!(is_input_editing());
        clear_all_input_states();
    }

    #[test]
    fn input_state_count_counts_both_maps() {
        clear_all_input_states();
        assert_eq!(input_state_count(), (0, 0));
        // One field's edit state, and no focus handle: the second number alone counts it.
        EDIT_STATES.with(|states| {
            states.borrow_mut().insert(
                ElementId::Name(SharedString::from("test-count")),
                Rc::new(RefCell::new(super::super::EditState::new("x"))),
            );
        });
        assert_eq!(input_state_count(), (0, 1));
        clear_all_input_states();
        assert_eq!(input_state_count(), (0, 0));
    }
}
