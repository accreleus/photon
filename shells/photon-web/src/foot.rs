//! The page's foot: the strip under photon's screens the classic link (`web/play.html`,
//! `#classic-link`) sits in. The link is a real HTML element over the canvas, so a control drawn
//! under it (Home's "Browse the library", #187) could be neither read nor pressed. Outside a
//! session the screens end above the foot; in one the link is hidden and they have the whole page.

use gpui::{div, px, AnyElement, IntoElement, ParentElement as _, Styled as _};
use photon::theme::{color, tokens};

/// The foot's height in CSS pixels. Not scaled with the text size: the link is not.
/// `scripts/web/test_serve_play.py` checks that the link fits in it.
const CLASSIC_FOOT: f32 = tokens::S8;

/// The foot's height on a page showing a `session` or not.
pub fn height(session: bool) -> f32 {
    if session {
        0.0
    } else {
        CLASSIC_FOOT
    }
}

/// `screen` with the page's foot under it.
pub fn above(screen: AnyElement, session: bool) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(div().relative().w_full().flex_1().min_h_0().child(screen))
        .child(
            div()
                .flex_none()
                .w_full()
                .h(px(height(session)))
                .bg(color(tokens::SURF_CANVAS)),
        )
}
