//! When the software keyboard is asked for ([`Keyboards`]), the taps that decides on ([`watched`]),
//! and when the input method is kept out altogether ([`InputMethod`]). It names nothing of Android, so `shells/photon/tests/touch.rs` runs this file on
//! the host.

use std::time::Instant;

use gpui::{canvas, div, prelude::*, App, Context, DispatchPhase, Div, MouseDownEvent, Window};
use photon::elements::{keyboard_for, Keyboard};
use photon::screens::{Focus, Screen};

/// What the activity was last asked for, and whether a control took a press since.
#[derive(Default)]
pub struct Keyboards {
    /// The focused field, by element id, and the keyboard of its kind; or none.
    shown: Option<(String, Keyboard)>,
    /// Since the last frame a press landed on a control that takes focus.
    pressed: bool,
    /// When the activity was asked for the keyboard that is wanted; none while none is.
    asked: Option<Instant>,
    /// The next frame asks for the focused field's keyboard, whatever was asked for last.
    again: bool,
}

impl Keyboards {
    /// When the activity was last asked for a keyboard; none once the app wants none.
    pub fn asked(&self) -> Option<Instant> {
        self.asked
    }

    /// The app is in front again, and the keyboard went with it: the first frame asks for it again if a
    /// field has the focus. What was asked for last is kept, since the field may have lost the focus
    /// meanwhile, and then the activity has to hear of that.
    pub fn ask_again(&mut self) {
        self.again = true;
    }

    /// Ask for the keyboard of the text field that has focus, or for none when none has. Once a
    /// frame, and `ask` is called only when the field or its kind changed (two fields of one kind
    /// are two fields: each has its own input connection), or after a tap on the field that already
    /// has focus: the person may have dismissed the keyboard themselves, which the app is not told,
    /// and only such a tap brings it back.
    pub fn follow(
        &mut self,
        screen: &Screen,
        focus: &Focus,
        window: &Window,
        cx: &mut App,
        ask: impl FnOnce(Option<Keyboard>),
    ) {
        let wanted = photon::view::focused_text_field(screen, focus, window, cx).and_then(|id| {
            let keyboard = keyboard_for(screen, &id)?;
            Some((id, keyboard))
        });
        // The control a press lands on takes focus, so the field having it means it was the field.
        let field_tapped = std::mem::take(&mut self.pressed);
        let again = std::mem::take(&mut self.again) || field_tapped;
        if self.shown == wanted && !(again && wanted.is_some()) {
            return;
        }
        self.asked = wanted.is_some().then(Instant::now);
        self.shown = wanted;
        ask(self.shown.as_ref().map(|(_, keyboard)| *keyboard));
    }
}

/// Whether the window has to do with the input method at all. In a session it has not: Android offers
/// every hardware key to the input method first, which can keep it, and a game has to get them all.
/// No session's screen has a text field.
#[derive(Default)]
pub struct InputMethod {
    kept_out: bool,
}

impl InputMethod {
    /// Once a frame; `set` is called when it changes.
    pub fn follow(&mut self, screen: &Screen, set: impl FnOnce(bool)) {
        let keep_out = screen.is_session();
        if std::mem::replace(&mut self.kept_out, keep_out) != keep_out {
            set(keep_out);
        }
    }
}

/// `content`, filling the window, with the view's [`Keyboards`] told of every press that lands on a
/// control that takes focus.
///
/// gpui gives such a control focus and marks the press (`default_prevented`), so a press beside a
/// field, or on something drawn over it, does not count. The listener is the window's own:
/// `capture_any_mouse_down` on the root hears a press only while the root counts as hovered, and an
/// occluding layer over it (the search palette, a dialog) takes that away.
pub fn watched<V: 'static>(
    content: impl IntoElement,
    keyboards: fn(&mut V) -> &mut Keyboards,
    cx: &Context<V>,
) -> Div {
    let view = cx.entity().downgrade();
    let listener = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let view = view.clone();
                // Read once the press has been everywhere, and before the next event.
                window.defer(cx, move |window, cx| {
                    if window.default_prevented() {
                        let _ = view.update(cx, |view, cx| {
                            keyboards(view).pressed = true;
                            cx.notify();
                        });
                    }
                });
            });
        },
    )
    .absolute()
    .size_0();
    // Painted first, so it hears a press before anything that could stop it.
    div().size_full().child(listener).child(content)
}
