//! Couch mode's on-screen keyboard (`model::keyboard`), drawn over whatever screen holds its
//! field: a child module of `screens`. A panel at the window's foot on the elevated surface: the
//! field's label and its text (masked for a password, as the field is), the grid of keys with the
//! beam's ring on the key A types, and a line naming the controller's buttons. Modal: its own key
//! context takes the arrows, Return, Escape, Delete and Tab, and a typed character goes in as it
//! is; nothing behind it takes a key.

use crate::theme::Elevation as _;
use gpui::{div, prelude::*, AnyElement, App, FontWeight, KeyDownEvent};

use super::{
    ring_shown, KeyboardClose, KeyboardDelete, KeyboardDone, KeyboardDown, KeyboardLeft,
    KeyboardPress, KeyboardRight, KeyboardUp, Ui, KEYBOARD_CONTEXT,
};
use crate::elements;
use crate::model::keyboard::{key_input, typed_by, Input, KeyCap, KeyboardView};
use crate::model::spatial::Direction;
use crate::theme::{self, color, len, text_len, tokens};

/// The buttons' meaning, under the grid.
const HINT: &str = "A types · B deletes · X space · Y done · Guide closes · LB shift · RB symbols";

/// On an Apple TV: UIKit turns a controller's A and B into the remote's Select and Menu, and the
/// Guide button belongs to tvOS, so B closes the keyboard as Menu does (Delete is a key on the
/// grid).
const HINT_TV: &str =
    "Select or A types · Menu or B closes · X space · Y done · LB shift · RB symbols";

/// The keyboard over the screen.
pub(super) fn keyboard(view: &KeyboardView, ui: &Ui, _cx: &mut App) -> AnyElement {
    let send = |input: Input| {
        let keyboard = std::rc::Rc::clone(&ui.actions.keyboard);
        move |window: &mut gpui::Window, cx: &mut App| keyboard(input, window, cx)
    };
    let (up, down, left, right) = (
        send(Input::Move(Direction::Up)),
        send(Input::Move(Direction::Down)),
        send(Input::Move(Direction::Left)),
        send(Input::Move(Direction::Right)),
    );
    let (press, close, delete, done) = (
        send(Input::Press),
        send(Input::Close),
        send(Input::Back),
        send(Input::Done),
    );
    let typed = std::rc::Rc::clone(&ui.actions.keyboard);
    let text = if view.shown.is_empty() {
        div().text_color(color(tokens::TEXT_3)).child("Empty")
    } else {
        div()
            .text_color(color(tokens::TEXT))
            .child(view.shown.clone())
    };
    let mut grid = div().flex().flex_col().gap(len(tokens::S2));
    for (r, row) in view.rows.iter().enumerate() {
        let mut line = div().flex().gap(len(tokens::S2)).justify_center();
        for (c, cap) in row.iter().enumerate() {
            line = line.child(key(cap, (r, c), ui));
        }
        grid = grid.child(line);
    }
    div()
        .id("osk")
        .absolute()
        .inset_0()
        // Modal, as its keys are: a mouse in Couch mode presses nothing on the screen behind it.
        .block_mouse_except_scroll()
        .flex()
        .flex_col()
        .justify_end()
        .items_center()
        // `s6` up, or on a TV the overscan margin (`s6` left the keys' last row inside it).
        .pb(super::edge_room(ui, tokens::S6).1 + ui.chrome.safe_area.bottom)
        .bg(theme::clear(tokens::SURF_CANVAS))
        .track_focus(&ui.focus.dialog)
        .key_context(KEYBOARD_CONTEXT)
        .on_action(move |_: &KeyboardUp, window, cx| up(window, cx))
        .on_action(move |_: &KeyboardDown, window, cx| down(window, cx))
        .on_action(move |_: &KeyboardLeft, window, cx| left(window, cx))
        .on_action(move |_: &KeyboardRight, window, cx| right(window, cx))
        .on_action(move |_: &KeyboardPress, window, cx| press(window, cx))
        .on_action(move |_: &KeyboardClose, window, cx| close(window, cx))
        .on_action(move |_: &KeyboardDelete, window, cx| delete(window, cx))
        .on_action(move |_: &KeyboardDone, window, cx| done(window, cx))
        // A character from a hardware keyboard goes in as it is, and on a Mac a dead key as
        // its mark (`typed_by`).
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let stroke = &event.keystroke;
            if stroke.modifiers.platform || stroke.modifiers.control {
                return;
            }
            let typed_char = typed_by(
                &stroke.key,
                stroke.key_char.as_deref(),
                stroke.modifiers.alt || stroke.modifiers.function,
                crate::platform::dead_key_named_by_its_mark(),
            );
            if let Some(input @ Input::Char(_)) = key_input(&stroke.key, typed_char) {
                typed(input, window, cx);
                cx.stop_propagation();
            }
        })
        .child(
            div()
                .id("osk.panel")
                .role(gpui::Role::Group)
                .aria_label(format!("On-screen keyboard for {}", view.label))
                .flex()
                .flex_col()
                .gap(len(tokens::S4))
                .p(len(tokens::S5))
                .rounded(len(tokens::R_FEATURE))
                .border_1()
                .border_color(color(tokens::LINE_2))
                .bg(color(tokens::SURF_RAISED))
                .elevation_lg()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(len(tokens::S1))
                        .child(theme::kicker(view.label.clone()))
                        .child(
                            div()
                                .id("osk.text")
                                .role(gpui::Role::Status)
                                .aria_label(text_label(view, cfg!(target_family = "wasm")))
                                .px(len(tokens::S3))
                                .py(len(tokens::S2))
                                .rounded(len(tokens::R_CONTROL))
                                .bg(color(tokens::SURF_CONTROL))
                                .text_size(text_len(tokens::T_LG))
                                .child(text),
                        ),
                )
                .child(grid)
                // One line at the panel's width: it never wraps or widens the panel; a narrow
                // window truncates it.
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT_2))
                        .child(if ui.form == crate::device::Form::Tv {
                            HINT_TV
                        } else {
                            HINT
                        }),
                ),
        )
        .into_any_element()
}

/// What a screen reader says for the field's text: never the text of a password, its length. In a
/// browser not the length either: there this stands in the page, where every script and extension
/// can read it.
fn text_label(view: &KeyboardView, in_page: bool) -> String {
    match (view.secure, view.length) {
        (_, 0) => format!("{}, empty", view.label),
        (true, _) if in_page => format!("{}, filled", view.label),
        (true, 1) => format!("{}, 1 character", view.label),
        (true, n) => format!("{}, {n} characters", view.label),
        (false, _) => format!("{}, {}", view.label, view.shown),
    }
}

/// What a screen reader says for a key: its name, and Shift or the symbols while on.
fn key_label(cap: &KeyCap) -> String {
    let name = match cap.label.as_str() {
        " " => "Space",
        "." => "Period",
        "-" => "Hyphen",
        "_" => "Underscore",
        "@" => "At",
        "#+=" => "Symbols",
        "ABC" => "Letters",
        other => other,
    };
    if cap.on {
        format!("{name}, on")
    } else {
        name.to_owned()
    }
}

/// One key: its label on the control surface; the beam's ring on the key A types; Shift or the
/// symbol layer, while on, in the strong text on the raised fill.
fn key(cap: &KeyCap, (row, col): (usize, usize), ui: &Ui) -> gpui::Div {
    let body = div()
        .id(gpui::SharedString::from(format!("osk.cap.{row}.{col}")))
        .role(gpui::Role::Button)
        .aria_label(key_label(cap))
        .min_h(len(tokens::S9))
        .min_w(len(tokens::S9))
        .px(len(tokens::S3))
        .flex()
        .items_center()
        .justify_center()
        .rounded(len(tokens::R_CONTROL))
        .bg(color(if cap.on {
            tokens::SURF_RAISED
        } else {
            tokens::SURF_CONTROL
        }))
        .text_size(text_len(tokens::T_LG))
        .font_weight(if cap.on {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(color(if cap.cursor || cap.on {
            tokens::TEXT
        } else {
            tokens::TEXT_2
        }))
        .child(cap.label.clone());
    let body = if cap.wide { body.w_full() } else { body };
    let ringed = ring_shown(elements::OSK_KEY, cap.cursor, ui, body);
    if cap.wide {
        ringed.flex_1()
    } else {
        ringed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_told_by_its_length_and_in_a_page_not_even_by_that() {
        let view = |length, secure| KeyboardView {
            field: "password".to_owned(),
            label: "Password".to_owned(),
            shown: if secure {
                "•".repeat(length)
            } else {
                "a@b".to_owned()
            },
            length,
            secure,
            rows: Vec::new(),
        };
        assert_eq!(text_label(&view(0, true), false), "Password, empty");
        assert_eq!(text_label(&view(1, true), false), "Password, 1 character");
        assert_eq!(text_label(&view(7, true), false), "Password, 7 characters");
        assert_eq!(text_label(&view(0, true), true), "Password, empty");
        assert_eq!(text_label(&view(1, true), true), "Password, filled");
        assert_eq!(text_label(&view(7, true), true), "Password, filled");
        assert_eq!(text_label(&view(3, false), true), "Password, a@b");
    }
}
