//! Tests that need a window: gpui's test platform, so nothing is drawn on a screen.

use super::{EDIT_STATES, INPUT_ENTITIES, Input, InputEntity, secure_text_input};
use gpui::prelude::*;
use gpui::{
    Context, ElementId, EntityInputHandler, FocusHandle, SharedString, TestAppContext,
    VisualTestContext, Window, div,
};

const PASSWORD: &str = "window-test-password";

/// A window with one password field, which hands its text to nobody.
struct Password {
    focus: FocusHandle,
}

impl gpui::Render for Password {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(
            Input::new(PASSWORD)
                .focus_handle(self.focus.clone())
                .value("correct horse")
                .password(true),
        )
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// An active window whose password field has focus and has been drawn.
fn focused_password(cx: &mut TestAppContext) -> &mut VisualTestContext {
    let (view, cx) = cx.add_window_view(|_, cx| Password {
        focus: cx.focus_handle(),
    });
    cx.update(|window, cx| {
        // Only an active window tells a field that focus left it.
        window.activate_window();
        view.read(cx).focus.clone().focus(window, cx);
    });
    draw(cx);
    cx
}

/// Call the drawn password field's input handler, as a platform's text input does.
fn handler<R>(
    cx: &mut VisualTestContext,
    call: impl FnOnce(&mut InputEntity, &mut Window, &mut Context<InputEntity>) -> R,
) -> R {
    let entity = INPUT_ENTITIES
        .with(|entities| {
            entities
                .borrow()
                .get(&ElementId::Name(SharedString::from(PASSWORD)))
                .and_then(gpui::WeakEntity::upgrade)
        })
        .expect("the field is drawn");
    cx.update(|window, cx| entity.update(cx, |input, cx| call(input, window, cx)))
}

/// What the field's edit holds: the test's own look at it, which no platform has.
fn edit_text(cx: &mut VisualTestContext) -> String {
    handler(cx, |input, _, _| input.edit_state.borrow().text.clone())
}

fn selection(cx: &mut VisualTestContext) -> std::ops::Range<usize> {
    handler(cx, |input, window, cx| {
        EntityInputHandler::selected_text_range(input, false, window, cx)
            .expect("an enabled field has a selection")
            .range
    })
}

#[gpui::test]
fn the_handler_replaces_the_range_the_platform_gives(cx: &mut TestAppContext) {
    let cx = focused_password(cx);
    handler(cx, |input, window, cx| {
        EntityInputHandler::replace_text_in_range(input, Some(0..7), "wrong", window, cx);
    });
    assert_eq!(edit_text(cx), "wrong horse");
    assert_eq!(selection(cx), 5..5);

    // Marking text in a range replaces that range too.
    handler(cx, |input, window, cx| {
        EntityInputHandler::replace_and_mark_text_in_range(
            input,
            Some(6..11),
            "ho",
            None,
            window,
            cx,
        );
    });
    assert_eq!(edit_text(cx), "wrong ho");
    assert_eq!(
        handler(cx, |input, window, cx| {
            EntityInputHandler::marked_text_range(input, window, cx)
        }),
        Some(6..8)
    );
}

#[gpui::test]
fn the_handler_moves_the_selection_where_the_platform_sets_it(cx: &mut TestAppContext) {
    let cx = focused_password(cx);
    assert_eq!(selection(cx), 13..13);
    handler(cx, |input, window, cx| {
        EntityInputHandler::set_selected_text_range(input, 3..3, window, cx);
    });
    assert_eq!(selection(cx), 3..3);
    // What is typed next goes there.
    handler(cx, |input, window, cx| {
        EntityInputHandler::replace_text_in_range(input, None, "X", window, cx);
    });
    assert_eq!(edit_text(cx), "corXrect horse");

    handler(cx, |input, window, cx| {
        EntityInputHandler::set_selected_text_range(input, 0..4, window, cx);
    });
    assert_eq!(selection(cx), 0..4);
}

#[gpui::test]
fn the_handler_places_the_selection_inside_the_marked_text(cx: &mut TestAppContext) {
    let cx = focused_password(cx);
    handler(cx, |input, window, cx| {
        EntityInputHandler::replace_and_mark_text_in_range(
            input,
            None,
            "かんじ",
            Some(1..3),
            window,
            cx,
        );
    });
    assert_eq!(edit_text(cx), "correct horseかんじ");
    assert_eq!(
        handler(cx, |input, window, cx| {
            EntityInputHandler::marked_text_range(input, window, cx)
        }),
        Some(13..16)
    );
    assert_eq!(
        selection(cx),
        14..16,
        "counted from the marked text's start"
    );
}

/// A secure field that hands its text to nobody when the edit ends overwrites it: the buffer
/// is back in the field's state, empty, and every byte of it is zero.
#[gpui::test]
fn an_edit_nobody_takes_is_overwritten_when_it_ends(cx: &mut TestAppContext) {
    let cx = focused_password(cx);
    handler(cx, |input, window, cx| {
        EntityInputHandler::replace_text_in_range(input, None, "!", window, cx);
    });
    assert_eq!(edit_text(cx), "correct horse!");

    cx.update(|window, cx| window.blur(cx));
    draw(cx);

    let state = EDIT_STATES
        .with(|states| {
            states
                .borrow()
                .get(&ElementId::Name(SharedString::from(PASSWORD)))
                .cloned()
        })
        .expect("the field has a state");
    let state = state.borrow();
    assert!(!state.editing, "the edit ended");
    assert!(state.text.is_empty());
    assert!(state.text.capacity() >= "correct horse!".len());
    // SAFETY: the state owns the allocation, and `wipe` wrote every byte of it.
    let buffer = unsafe { std::slice::from_raw_parts(state.text.as_ptr(), state.text.capacity()) };
    assert!(buffer.iter().all(|byte| *byte == 0));
}

/// A window that stops being the active one keeps its focused field, so the flag stands for
/// when it is active again: nothing has to be drawn first.
#[gpui::test]
fn a_window_that_is_only_deactivated_keeps_the_flag(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| Password {
        focus: cx.focus_handle(),
    });
    let window_id = cx.update(|window, _| window.window_handle().window_id());
    cx.update(|window, cx| {
        window.activate_window();
        view.read(cx).focus.clone().focus(window, cx);
    });
    draw(cx);
    assert!(cx.update(|window, _| window.is_window_active()));
    assert!(secure_text_input(window_id));

    cx.deactivate_window();
    draw(cx);
    assert!(
        !cx.update(|window, _| window.is_window_active()),
        "the window is no longer the active one"
    );
    assert!(
        cx.update(|window, cx| view.read(cx).focus.is_focused(window)),
        "the field keeps focus"
    );
    assert!(secure_text_input(window_id));
}
