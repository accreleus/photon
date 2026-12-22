//! The one Play (design language §3.2): `play-fill` / `play-ink`, `t-lg` 500, `play-h` (44 pt)
//! high, one radius, a leading play glyph. Home's hero, the game page and the launch options
//! panel's Play now all draw it, so they cannot drift apart. A child module of `screens`.
//!
//! States: enabled, targeted (the beam's ring, drawn by the caller's `ringed`), pressed, busy (the
//! label is "Starting…", no spinner: still the Play colours, but it takes no press), off
//! (`surf-control` fill, `text-2` ink).

use gpui::{prelude::*, App};
use quasar_client_core::ui::Tone;

use super::kit::{self, ButtonSize, ButtonState, ButtonSurface};
use super::library_view::{control, ringed};
use super::Ui;
use crate::theme::tokens;

/// The glyph that leads Play's word.
const GLYPH: &str = "▶";

/// What Play looks like: its body, to be wrapped in a focusable control (the page's
/// `control`, or the options panel's `panel_control`, which keeps Tab inside the panel).
pub(super) fn play_body(word: &str, enabled: bool, busy: bool) -> gpui::Div {
    let state = if enabled {
        ButtonState::Enabled
    } else if busy {
        ButtonState::Busy
    } else {
        ButtonState::Off
    };
    kit::button_body(Tone::Primary, ButtonSurface::Page, ButtonSize::Play, state)
        .when(!busy, |body| body.child(GLYPH))
        .child(word.to_owned())
}

/// A primary at the control height, for a toast (council round 3: at Play's 44 pt and least
/// width a toast's Try again stood far larger than its Details): the height, corners and side
/// room of the disclosure beside it.
pub(super) fn primary_compact(id: &str, word: &str, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = kit::button_body(
        Tone::Primary,
        ButtonSurface::Page,
        ButtonSize::Compact,
        ButtonState::Enabled,
    )
    .child(word.to_owned());
    ringed(
        id,
        tokens::R_CONTROL,
        ui,
        control(id, word, body, false, true, ui, cx),
    )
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
