use super::{EditState, INPUT_ENTITIES, Input, InputEntity, secure_text_input};
use gpui::prelude::*;
use gpui::{
    Context, ElementId, EntityInputHandler, FocusHandle, SharedString, TestAppContext, Window, div,
};
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn password_builder_enables_masking() {
    let input = Input::new("password").value("secret").password(true);
    assert!(input.password);
    assert_eq!(input.value, SharedString::from("secret"));
}

#[test]
fn password_mask_cache_keeps_only_character_count() {
    let cache = RefCell::new(None);
    let mask = InputEntity::cached_password_mask(&cache, "sëcrèt");

    assert_eq!(mask, SharedString::from("••••••"));
    assert_eq!(cache.borrow().as_ref().map(|(count, _)| *count), Some(6));
}

#[test]
fn password_input_debug_output_redacts_the_value() {
    let input = Input::new("password")
        .value("not-for-debug-output")
        .password(true);

    let dump = format!("{input:?}");
    assert!(dump.contains("<redacted>"));
    assert!(!dump.contains("not-for-debug-output"));
}

#[test]
fn effective_label_prefers_aria_label_then_label_then_placeholder() {
    let input = Input::new("a").aria_label("aria");
    assert_eq!(input.aria_label, Some(SharedString::from("aria")));
    assert!(input.label.is_none());
    assert!(input.placeholder.is_none());

    let input = Input::new("b").label("label").placeholder("placeholder");
    assert!(input.aria_label.is_none());
    assert_eq!(input.label, Some(SharedString::from("label")));
    assert_eq!(input.placeholder, Some(SharedString::from("placeholder")));

    let input = Input::new("c").placeholder("placeholder");
    assert!(input.aria_label.is_none());
    assert!(input.label.is_none());
    assert_eq!(input.placeholder, Some(SharedString::from("placeholder")));
}

#[test]
fn insert_char_does_not_allocate_string_and_matches_insert_text() {
    let mut state = EditState::new("ab");
    state.clear_selection();
    state.cursor = 1;

    let mut via_char = state.clone();
    via_char.insert_char('X');

    let mut via_text = state.clone();
    via_text.insert_text("X");

    assert_eq!(via_char.text, "aXb");
    assert_eq!(via_text.text, "aXb");
    assert_eq!(via_char.cursor, 2);
    assert_eq!(via_text.cursor, 2);
}

#[test]
fn validator_reports_error_message_for_invalid_value() {
    let input = Input::new("email").validator(|value| {
        if value.contains('@') {
            None
        } else {
            Some(SharedString::from("Enter a valid email address"))
        }
    });

    assert_eq!(input.validate("user@example.com"), None);
    assert_eq!(
        input.validate("not-an-email"),
        Some(SharedString::from("Enter a valid email address"))
    );
}

#[test]
fn effective_error_prefers_explicit_error_over_validator() {
    let without_validator = Input::new("plain");
    assert_eq!(without_validator.validate("anything"), None);
    assert_eq!(without_validator.effective_error(), None);

    let input = Input::new("email")
        .value("not-an-email")
        .error("Server rejected this value")
        .validator(|value| {
            if value.contains('@') {
                None
            } else {
                Some(SharedString::from("Enter a valid email address"))
            }
        });
    // Explicit error wins even though the validator also fails.
    assert_eq!(
        input.effective_error(),
        Some(SharedString::from("Server rejected this value"))
    );

    let validated = Input::new("email")
        .value("not-an-email")
        .validator(|_| Some(SharedString::from("bad")));
    assert_eq!(validated.effective_error(), Some(SharedString::from("bad")));
}

#[test]
fn external_values_update_active_edits_without_erasing_uncommitted_typing() {
    let mut state = EditState::default();
    state.editing = true;
    state.text = "typing".into();
    state.cursor = 6;
    state.sync_external_value("saved", "saved");
    assert_eq!(state.text, "typing");
    state.sync_external_value("saved", "é");
    assert_eq!(state.text, "é");
    assert_eq!(state.cursor, 1);
    state.selection_anchor = Some(0);
    state.sync_external_value("é", "é");
    assert_eq!(state.selection_anchor, Some(0));
}

/// An open edit of `text` with the caret after `cursor` characters, ordinary or secure.
fn edit_of(text: &str, cursor: usize, secure: bool) -> EditState {
    let mut state = EditState::begin(text, secure);
    state.clear_selection();
    state.cursor = cursor;
    state
}

#[test]
fn a_caret_at_the_end_stays_at_the_end_of_an_external_value() {
    // (the text, the owner's new value, the caret in it). Every wrong one is reported.
    let mut wrong = Vec::new();
    for (text, value, end) in [
        ("", "Old", 3),
        ("ab", "abcd", 4),
        ("abcd", "ab", 2),
        ("abcd", "", 0),
        // Counted in characters, not in bytes.
        ("é", "\u{1F600}né", 3),
    ] {
        for secure in [false, true] {
            let mut state = edit_of(text, text.chars().count(), secure);
            state.sync_external_value(text, value);
            assert_eq!(state.text, value);
            if state.cursor != end {
                wrong.push((text, value, secure, state.cursor));
            }
        }
    }
    assert!(wrong.is_empty(), "(text, value, secure, caret): {wrong:?}");
}

#[test]
fn a_caret_at_the_end_stays_there_while_the_owner_is_late() {
    // The owner gives back "a" when "ab" is typed already, and "ab" after it.
    let mut state = edit_of("ab", 2, false);
    state.sync_external_value("", "a");
    assert_eq!((state.text.as_str(), state.cursor), ("a", 1));
    state.sync_external_value("a", "ab");
    assert_eq!((state.text.as_str(), state.cursor), ("ab", 2));
}

#[test]
fn a_caret_in_the_middle_keeps_its_place_in_an_external_value() {
    let mut wrong = Vec::new();
    for (value, cursor) in [("wxyz", 2), ("w", 1), ("", 0)] {
        for secure in [false, true] {
            let mut state = edit_of("abcd", 2, secure);
            state.sync_external_value("abcd", value);
            if state.cursor != cursor {
                wrong.push((value, secure, state.cursor));
            }
        }
    }
    assert!(wrong.is_empty(), "(value, secure, caret): {wrong:?}");
    let mut state = edit_of("abcd", 0, false);
    state.sync_external_value("abcd", "wxyz");
    assert_eq!(state.cursor, 0, "the start of a text is not its end");
}

#[test]
fn an_external_value_ends_a_drag_and_an_echo_does_not() {
    let mut state = edit_of("abcd", 4, false);
    state.start_selection(4);
    state.update_selection(2);
    state.sync_external_value("abc", "abcd");
    assert!(state.is_dragging, "the owner gives back the same text");
    assert_eq!((state.selection_anchor, state.cursor), (Some(4), 2));
    state.sync_external_value("abcd", "wxyz");
    assert!(!state.is_dragging);
    assert_eq!((state.selection_anchor, state.cursor), (None, 2));
}

#[test]
fn ime_composition_sequence_retains_marked_range_until_commit() {
    // Simulates the EntityInputHandler composition flow with the same
    // associated functions the handler calls: replace_and_mark (twice,
    // as the IME refines), then a plain replace as the commit.
    let mut state = EditState::new("");
    state.clear_selection();
    state.cursor = 0;

    // First composition update: insert "n" and mark it.
    InputEntity::replace_char_range(&mut state, 0..0, "n");
    state.set_marked_range(Some((0, state.cursor)));
    assert_eq!(state.marked_range, Some((0, 1)));
    assert_eq!(
        InputEntity::char_to_utf16(&state.text, 0)..InputEntity::char_to_utf16(&state.text, 1),
        0..1
    );

    // Refinement: the platform replaces the marked UTF-16 range.
    let (marked_start, marked_end) = state.marked_range.unwrap();
    let utf16_range = InputEntity::char_to_utf16(&state.text, marked_start)
        ..InputEntity::char_to_utf16(&state.text, marked_end);
    let char_range = InputEntity::utf16_to_char(&state.text, utf16_range.start)
        ..InputEntity::utf16_to_char(&state.text, utf16_range.end);
    InputEntity::replace_char_range(&mut state, char_range, "に");
    let end = state.cursor;
    state.set_marked_range(Some((end - 1, end)));
    assert_eq!(state.text, "に");
    assert_eq!(state.marked_range, Some((0, 1)));

    // Commit: a plain replace clears the mark (handler does this first).
    state.set_marked_range(None);
    InputEntity::replace_char_range(&mut state, 0..1, "日");
    assert_eq!(state.text, "日");
    assert_eq!(state.marked_range, None);
}

/// A platform replaces a whole value with a range that ends past any text.
#[test]
fn a_range_past_the_end_covers_the_whole_text() {
    for text in ["", "abc", "s\u{eb}cr\u{1f600}t"] {
        for secure in [false, true] {
            let mut state = EditState::begin(text, secure);
            InputEntity::replace_platform_text(&mut state, Some(0..usize::MAX), "new");
            assert_eq!(state.text, "new");
        }
    }
}

#[test]
fn utf16_positions_snap_into_graphemes_for_cursor_placement() {
    // "é" as e + combining acute: UTF-16 index 1 sits mid-cluster.
    let mut state = EditState::new("e\u{301}x");
    let char_pos = InputEntity::utf16_to_char(&state.text, 1);
    assert_eq!(char_pos, 1);
    assert_eq!(state.snap_to_grapheme(char_pos), 0);
    state.start_selection(char_pos);
    assert_eq!(state.cursor, 0, "cursor must not rest inside a cluster");
}

#[test]
fn an_ordinary_field_gives_the_platform_its_text() {
    let state = EditState::begin("héllo wörld", false);
    let mut adjusted = None;

    let text = InputEntity::text_for_platform(&state, false, 1..5, &mut adjusted);

    assert_eq!(text.as_deref(), Some("éllo"));
    assert_eq!(adjusted, Some(1..5));
}

#[test]
fn a_secure_field_gives_the_platform_no_characters() {
    let state = EditState::begin("correct horse", true);
    let length = state.text.encode_utf16().count();

    // Whatever is asked for: all of it, a part, the character at the caret, nothing.
    for range in [0..length, 3..8, length - 1..length, 0..0, 0..usize::MAX] {
        let mut adjusted = None;
        let text = InputEntity::text_for_platform(&state, true, range, &mut adjusted);
        assert_eq!(text, None);
        assert_eq!(adjusted, None);
    }
}

#[test]
fn a_secure_field_still_reports_positions() {
    // The selection the platform is told is a pair of offsets, the same for a secure field.
    let mut state = EditState::begin("correct horse", true);
    state.clear_selection();
    state.cursor = 7;
    assert_eq!(InputEntity::current_selected_char_range(&state), 7..7);
    state.select_all();
    assert_eq!(InputEntity::current_selected_char_range(&state), 0..13);
}

#[test]
fn only_an_enabled_writable_password_field_accepts_secure_input() {
    let password = || Input::new("password").password(true);
    assert!(password().accepts_secure_input());
    assert!(!Input::new("email").accepts_secure_input());
    assert!(!password().disabled(true).accepts_secure_input());
    assert!(!password().readonly(true).accepts_secure_input());
}

#[test]
fn a_secure_fields_accessibility_value_is_a_mask_of_the_same_length() {
    let mask = RefCell::new(None);
    let secure = Input::new("password").value("sëcret").password(true);
    let value = InputEntity::accessibility_value(&secure, &mask);
    assert_eq!(value, SharedString::from("••••••"));
    assert!(!value.chars().any(|c| "sëcret".contains(c)));

    let ordinary = Input::new("email").value("me@example.org");
    assert_eq!(
        InputEntity::accessibility_value(&ordinary, &mask),
        SharedString::from("me@example.org")
    );
}

/// A form drawn in a test window: a password field and an ordinary one, each with its own
/// focus handle, and what the owner was last told the password is.
struct Form {
    password: FocusHandle,
    email: FocusHandle,
    typed: Rc<RefCell<String>>,
}

const FORM_PASSWORD: &str = "form-test-password";
const FORM_EMAIL: &str = "form-test-email";

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let typed = Rc::clone(&self.typed);
        div()
            .child(
                Input::new(FORM_PASSWORD)
                    .focus_handle(self.password.clone())
                    .value("correct horse")
                    .password(true)
                    .on_text_change(move |text, _, _| *typed.borrow_mut() = text.to_owned()),
            )
            .child(
                Input::new(FORM_EMAIL)
                    .focus_handle(self.email.clone())
                    .value("me@example.org"),
            )
    }
}

/// What the drawn field `id`'s own input handler answers for the first `units` UTF-16 units,
/// asked as a platform does: the selection first, then the text.
fn handler_text(
    cx: &mut gpui::VisualTestContext,
    id: &'static str,
    units: usize,
) -> Option<String> {
    let entity = INPUT_ENTITIES
        .with(|entities| {
            entities
                .borrow()
                .get(&ElementId::Name(SharedString::from(id)))
                .and_then(gpui::WeakEntity::upgrade)
        })
        .expect("the field is drawn");
    cx.update(|window, cx| {
        entity.update(cx, |input, cx| {
            EntityInputHandler::selected_text_range(input, false, window, cx)
                .expect("an enabled field has a selection");
            let mut adjusted = None;
            EntityInputHandler::text_for_range(input, 0..units, &mut adjusted, window, cx)
        })
    })
}

/// The whole path in a window: drawing a focused password field sets the flag a backend
/// reads and installs a handler that answers positions and still takes what is typed; an
/// ordinary field clears the flag and gives its text.
#[gpui::test]
fn a_focused_password_field_is_a_secure_text_input_in_its_window(cx: &mut TestAppContext) {
    let typed = Rc::new(RefCell::new(String::new()));
    let (form, cx) = cx.add_window_view(|_, cx| Form {
        password: cx.focus_handle(),
        email: cx.focus_handle(),
        typed: Rc::clone(&typed),
    });
    let window_id = cx.update(|window, _| window.window_handle().window_id());
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
    draw(cx);
    assert!(!secure_text_input(window_id), "nothing has focus yet");

    cx.update(|window, cx| form.read(cx).password.clone().focus(window, cx));
    draw(cx);
    assert!(secure_text_input(window_id));
    assert_eq!(handler_text(cx, FORM_PASSWORD, 7), None);
    // The handler the window installed is the password field's, and it takes text.
    cx.simulate_input("!");
    assert_eq!(*typed.borrow(), "correct horse!");
    assert_eq!(handler_text(cx, FORM_PASSWORD, 7), None);

    cx.update(|window, cx| form.read(cx).email.clone().focus(window, cx));
    draw(cx);
    assert!(!secure_text_input(window_id));
    assert_eq!(handler_text(cx, FORM_EMAIL, 7).as_deref(), Some("me@exam"));
}

#[test]
fn a_secure_field_still_reports_its_length() {
    // Counted in UTF-16 units, as a platform counts positions; no character is given.
    let state = EditState::begin("a😀b", true);
    assert_eq!(InputEntity::length_utf16(&state), 4);
    assert_eq!(InputEntity::length_utf16(&EditState::begin("", true)), 0);
}

#[test]
fn new_password_is_said_only_by_the_builder() {
    assert!(!Input::new("password").password(true).new_password);
    assert!(
        Input::new("password")
            .password(true)
            .new_password(true)
            .new_password
    );
}
