//! Tests that need a window: gpui's test platform, so nothing is drawn on a screen.

use super::{Input, secure_text_input};
use gpui::prelude::*;
use gpui::{Context, FocusHandle, TestAppContext, Window, div};

/// A window with one password field.
struct Password {
    focus: FocusHandle,
}

impl gpui::Render for Password {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(
            Input::new("window-test-password")
                .focus_handle(self.focus.clone())
                .value("correct horse")
                .password(true),
        )
    }
}

/// A window that stops being the active one keeps its focused field, so the flag stands for
/// when it is active again: nothing has to be drawn first.
#[gpui::test]
fn a_window_that_is_only_deactivated_keeps_the_flag(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| Password {
        focus: cx.focus_handle(),
    });
    let window_id = cx.update(|window, _| window.window_handle().window_id());
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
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
