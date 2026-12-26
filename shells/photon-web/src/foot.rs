//! The page's foot: the strip under photon's screens the classic link (`web/play.html`,
//! `#classic-link`) sits in. The link is a real HTML element over the canvas, so a control drawn
//! under it (Home's "Browse the library", #187) could be neither read nor pressed. Outside a
//! session the screens end above the foot; in one the link is hidden and they have the whole page.

use gpui::{
    div, px, AnyElement, Edges, IntoElement, ParentElement as _, Pixels, Styled as _, Window,
};
use photon::screens::{self, Screen};
use photon::theme::{color, len, tokens};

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

/// What of the page is out of sight at its top and bottom while a setup form (`screen`) is shown,
/// nothing on every other screen. The browser leaves the canvas its size when the phone's keyboard
/// opens and shrinks only what is visible of the page, and it may move the page up under that: a
/// form as high as the canvas would begin above it and end behind the keyboard (#393).
pub fn out_of_sight(screen: &Screen, window: &Window) -> Edges<Pixels> {
    if screen.is_setup() {
        screens::out_of_sight(window.viewport_size(), window.visual_viewport_bounds())
    } else {
        Edges::default()
    }
}

/// `screen` with the page's foot under it, as high as what the keyboard covers (`hidden`) where
/// that is more. Where the page's top is out of sight the screen begins lower: its bar may lie
/// above what is visible, the form under the bar not.
pub fn above(screen: AnyElement, session: bool, hidden: Edges<Pixels>) -> impl IntoElement {
    let blank = |height: Pixels| {
        div()
            .flex_none()
            .w_full()
            .h(height)
            .bg(color(tokens::SURF_CANVAS))
    };
    let top = (hidden.top - len(tokens::TOPBAR_H)).max(px(0.0));
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(blank(top))
        .child(div().relative().w_full().flex_1().min_h_0().child(screen))
        .child(blank(px(height(session)).max(hidden.bottom)))
}
