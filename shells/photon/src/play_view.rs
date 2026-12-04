//! The one Play (design language §3.2): `play-fill` / `play-ink`, `t-lg` 500, `play-h` (44 pt)
//! high, one radius, a leading play glyph. Home's hero, the game page and the launch options
//! panel's Play now all draw it, so they cannot drift apart. A child module of `screens`.
//!
//! States: enabled, targeted (the beam's ring, drawn by the caller's `ringed`), pressed, busy (the
//! label is "Starting…", no spinner: still the Play colours, but it takes no press), off
//! (`surf-control` fill, `text-2` ink).

use gpui::{div, prelude::*, App, FontWeight};

use super::library_view::{control, ringed};
use super::Ui;
use crate::theme::PointerHover as _;
use crate::theme::{color, len, metrics, text_len, tokens};

/// The glyph that leads Play's word.
const GLYPH: &str = "▶";

/// What Play looks like: its body, to be wrapped in a focusable control (the page's
/// `control`, or the options panel's `panel_control`, which keeps Tab inside the panel).
pub(super) fn play_body(word: &str, enabled: bool, busy: bool) -> gpui::Div {
    let body = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(len(tokens::S2))
        .min_h(len(metrics::PLAY_H))
        .min_w(len(metrics::PLAY_MIN_W))
        .px(len(tokens::S5))
        .rounded(len(tokens::R_MD))
        .text_size(text_len(tokens::T_LG))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .border_1();
    let body = if enabled || busy {
        body.bg(color(tokens::PLAY_FILL))
            .border_color(color(tokens::PLAY_FILL))
            .text_color(color(tokens::PLAY_INK))
            .when(enabled, |body| {
                body.hover_pointer(|style| style.bg(color(tokens::TEXT)))
            })
    } else {
        body.bg(color(tokens::SURF_CONTROL))
            .border_color(color(tokens::LINE_2))
            .text_color(color(tokens::TEXT_2))
    };
    body.when(!busy, |body| body.child(GLYPH))
        .child(word.to_owned())
}

/// A primary action that is not Play itself (the failure card's Launch again, "Go to your
/// session"): the same `play-fill` / `play-ink` pair, height and radius, without the play glyph,
/// so a primary looks primary wherever it is (§3.2). Its label is the secondary's
/// (`BUTTON_LABEL`, the kit's weight): the fill alone says which is primary.
pub(super) fn primary(id: &str, word: &str, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = action_body(word)
        .min_h(len(metrics::PLAY_H))
        .min_w(len(metrics::PLAY_MIN_W))
        .px(len(tokens::S5))
        .rounded(len(tokens::R_MD));
    ringed(
        id,
        tokens::R_MD,
        ui,
        control(id, word, body, false, true, ui, cx),
    )
}

/// [`primary`] at the control height, for a toast (council round 3: at Play's 44 pt and least
/// width a toast's Try again stood far larger than its Details): the height, corners and side
/// room of the disclosure beside it.
pub(super) fn primary_compact(id: &str, word: &str, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = action_body(word)
        .h(len(tokens::CONTROL_H))
        .px(len(metrics::QUIET_INSET))
        .rounded(len(tokens::R_CONTROL));
    ringed(
        id,
        tokens::R_CONTROL,
        ui,
        control(id, word, body, false, true, ui, cx),
    )
}

/// A primary's face: the Play pair, the button label, nothing else (its caller sizes it).
fn action_body(word: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .text_size(text_len(metrics::BUTTON_LABEL))
        .whitespace_nowrap()
        .border_1()
        .bg(color(tokens::PLAY_FILL))
        .border_color(color(tokens::PLAY_FILL))
        .text_color(color(tokens::PLAY_INK))
        .hover_pointer(|style| style.bg(color(tokens::TEXT)))
        .child(word.to_owned())
}

/// Play as a control of a page: an id, its accessible `label` ("Play Rally Forever"), the ring.
/// `word` is what it says ("Play", "Resume", "Starting…").
#[allow(clippy::too_many_arguments)]
pub(super) fn play(
    id: &str,
    label: &str,
    word: &str,
    enabled: bool,
    busy: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    ringed(
        id,
        tokens::R_MD,
        ui,
        control(
            id,
            label,
            play_body(word, enabled, busy),
            false,
            enabled,
            ui,
            cx,
        ),
    )
}
