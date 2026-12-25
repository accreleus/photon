//! Which taps the software keyboard follows (`AndroidView::follow_keyboard`). It names nothing of
//! Android, so `shells/photon/tests/touch.rs` runs this file on the host.

use gpui::{canvas, div, prelude::*, App, DispatchPhase, Div, MouseDownEvent, Window};

/// `content`, filling the window, with `tapped` told of every press in it, before the press reaches
/// what it lands on.
///
/// Not `capture_any_mouse_down` on the root: that hears a press only while the root counts as
/// hovered, and an occluding layer over it (the search palette, a dialog) takes that away. The tap
/// then reached the palette's field and nothing here was told.
pub fn watched(content: impl IntoElement, tapped: impl Fn(&mut Window, &mut App) + 'static) -> Div {
    let listener = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    tapped(window, cx);
                }
            });
        },
    )
    .absolute()
    .size_0();
    // Painted first, so it hears a press before anything that could stop it.
    div().size_full().child(listener).child(content)
}

/// Whether the activity is asked to show or hide the keyboard: `shown` is what it was last asked
/// for, `wanted` what the focused field asks for now. Asked when the two differ, and after a tap
/// that left a field with focus: the person may have dismissed the keyboard themselves, which the
/// app is not told, and tapped the field to have it back.
pub fn asks<T: PartialEq>(shown: &Option<T>, wanted: &Option<T>, tapped: bool) -> bool {
    shown != wanted || (tapped && wanted.is_some())
}
