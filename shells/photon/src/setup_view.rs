//! The area the setup forms sit in (sign-in, the server's address, the plain-HTTP warning, the
//! saved servers): centred where the form fits, and from the top in a scroll where it does not.
//! The form's own height decides, on every device: `/play` on a phone held sideways is a desktop
//! form in a wide, low window (#393).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, Bounds, Edges, FocusHandle, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollHandle, SharedString, Size, Window,
};

use super::{AddStep, Screen, Ui};
use crate::theme::{len, tokens};

/// The forms' scroll, kept from frame to frame. Shared: every frame is drawn from a copy.
#[derive(Clone, Default)]
pub struct SetupScroll {
    handle: ScrollHandle,
    /// The offset the frame being drawn was laid out at.
    laid_out: Rc<Cell<Pixels>>,
    /// The form is higher than the area ([`SetupScroll::measure`]).
    overflows: Rc<Cell<bool>>,
    /// That has just changed: the next frame is laid out anew.
    settling: Rc<Cell<bool>>,
    /// The form drawn last ([`form`]): another one opens at its top.
    form: Rc<Cell<Option<&'static str>>>,
    /// The control last brought into view, and the area's height then.
    shown: Rc<RefCell<Option<(FocusHandle, Pixels)>>>,
    press: Rc<Press>,
    said: Rc<Said>,
}

/// A press on the form: a mouse button down, or a finger. While one is held nothing is brought
/// into view: the control would move away from under it, and the release would miss it.
#[derive(Default)]
struct Press {
    held: Cell<bool>,
    /// By a finger, as the mobile shells tell of it (`PointerEvent`), not by a mouse button.
    finger: Cell<bool>,
}

impl Press {
    fn begin(&self, finger: bool) {
        self.held.set(true);
        self.finger.set(finger);
    }

    /// The press is over: what waited for it comes with the next frame. No click is lost to that:
    /// the mobile shells send a finger's click right after the finger's end, before a frame is
    /// drawn.
    fn end(&self, window: &mut Window) {
        if self.held.replace(false) {
            window.refresh();
        }
    }
}

/// The messages on the form, to tell a new one from one that was there.
#[derive(Default)]
struct Said {
    /// The form has not been drawn yet; it is being drawn for the first time. What it opens with
    /// is not new.
    opening: Cell<bool>,
    first: Cell<bool>,
    before: RefCell<Vec<SharedString>>,
    now: RefCell<Vec<SharedString>>,
}

impl SetupScroll {
    /// A frame is being built with `form` on it, or with none.
    pub(super) fn open(&self, form: Option<&'static str>) {
        if self.form.replace(form) != form {
            self.handle.set_offset(Default::default());
            self.shown.take();
            self.press.held.set(false);
            self.said.opening.set(true);
        }
    }

    /// Notes whether the form is higher than the area. Only then does it get its margin above and
    /// below: a form that fits, but not with the margin, stands in the middle and nothing
    /// scrolls. The form's height does not depend on the answer, and a point of slack on either
    /// side keeps rounding from turning it to and fro in every frame.
    fn measure(&self, window: &Window) {
        let (over, slack) = (self.handle.max_offset().y, px(1.0));
        let margins = len(tokens::S4) + len(tokens::S4);
        let overflows = if self.overflows.get() {
            over > margins - slack
        } else {
            over > slack
        };
        let changed = self.overflows.replace(overflows) != overflows;
        self.settling.set(changed);
        if changed {
            window.on_next_frame(|window, _| window.refresh());
        }
    }

    /// Whether this is no frame to bring anything into view: a press is held, or the margin comes or
    /// goes with the next frame and would move it again. It is brought into view after that.
    fn waits(&self) -> bool {
        self.press.held.get() || self.settling.get()
    }

    /// Scrolls what was laid out at `bounds` into view, with room for a focus ring round it.
    fn bring(&self, bounds: Bounds<Pixels>, window: &Window) {
        let room = len(tokens::S2);
        let view = self.handle.bounds();
        let mut offset = self.handle.offset();
        let to = super::game_view::offset_showing(
            offset.y,
            // Not the offset now: something else in this frame may have been brought into view.
            self.laid_out.get(),
            (bounds.top() - room, bounds.bottom() + room),
            (view.top(), view.bottom()),
        )
        .min(px(0.0))
        .max(-self.handle.max_offset().y);
        if to == offset.y {
            return;
        }
        offset.y = to;
        self.handle.set_offset(offset);
        // A jump, not a motion: the next frame is drawn there.
        window.on_next_frame(|window, _| window.refresh());
    }
}

/// Which setup form `screen` is, or `None` for any other screen. Checking an address and coming
/// back from it with an error is one form: the error is new on it.
pub(super) fn form(screen: &Screen) -> Option<&'static str> {
    match screen {
        Screen::Servers(_) => Some("servers"),
        Screen::AddServer(add) => Some(match &add.step {
            AddStep::Entry { .. } | AddStep::Checking { .. } => "address",
            AddStep::OtherServer { .. } => "other-server",
            AddStep::Review(_) => "certificate",
            AddStep::LanWarning { .. } => "plain-http",
        }),
        Screen::SignIn(_) => Some("sign-in"),
        Screen::Frame(_) | Screen::Session(_) => None,
    }
}

/// `body` in the middle of the screen's body, or scrolling from its top under the bar where the
/// body is lower than it: it neither rises over the bar nor ends below the window.
pub(super) fn centered(ui: &Ui, body: impl IntoElement) -> gpui::Div {
    let scroll = &ui.focus.setup_scroll;
    let [down, up, cancel, key] = [(); 4].map(|()| Rc::clone(&scroll.press));
    div().size_full().child(
        div()
            .id("setup.scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll.handle)
            // A finger on the mobile shells: its click comes only when it lifts, and until then the
            // keyboard may close or a notice come up.
            .on_pointer_down(move |_, _, _| down.begin(true))
            .on_pointer_up(move |_, window, _| up.end(window))
            .on_pointer_cancel(move |_, window, _| cancel.end(window))
            // Whoever types is not pressing, whatever became of the release.
            .capture_key_down(move |_, _, _| key.held.set(false))
            // Before the form, whose controls read what it notes.
            .child(watch(scroll))
            .child(
                div()
                    .min_h_full()
                    .w_full()
                    // Clear of the window's edges when the window is narrower than the panel (a
                    // phone), and of the area's where the form scrolls.
                    .px(len(tokens::S4))
                    .when(scroll.overflows.get(), |area| area.py(len(tokens::S4)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(body),
            ),
    )
}

/// Notes what a frame starts from, and the mouse's presses on the form. Forgets the control last
/// shown once focus has left it, so that it is shown again when focus comes back.
fn watch(scroll: &SetupScroll) -> impl IntoElement {
    let (noted, scroll) = (scroll.clone(), scroll.clone());
    canvas(
        move |_, window, cx| {
            noted.laid_out.set(noted.handle.offset().y);
            noted.measure(window);
            let said = &noted.said;
            said.first.set(said.opening.replace(false));
            said.before.replace(said.now.take());
            let focused = window.focused(cx);
            let mut shown = noted.shown.borrow_mut();
            if shown.as_ref().map(|(control, _)| control) != focused.as_ref() {
                *shown = None;
            }
        },
        move |_, (), window, _| {
            let (press, handle) = (Rc::clone(&scroll.press), scroll.handle.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                // Not one on the bar, which may drag the window away with the release.
                if phase.capture() && handle.bounds().contains(&event.position) {
                    press.begin(false);
                }
            });
            let press = Rc::clone(&scroll.press);
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                if phase.capture() {
                    press.end(window);
                }
            });
            // A mouse button's release may never come (a browser takes the pointer away): a move
            // with no button down says that it is over. It says nothing of a finger: iOS sends
            // such a move right after the finger has come down.
            let press = Rc::clone(&scroll.press);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase.capture() && event.pressed_button.is_none() && !press.finger.get() {
                    press.end(window);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
}

/// `controls` (a field with its label, a row of buttons), brought into view with the focus ring
/// when focus gets to one of `handles`, and when the area's height changes under it (a phone
/// turned, its keyboard opened). Focus gets there by Tab, the arrow keys or a controller, and by a
/// screen reader where the platform passes its focus on: not on iOS, whose bridge has no such
/// action, nor on `/play`, which has no accessibility tree yet. A focus that stays leaves the form
/// to the wheel or the finger.
pub(super) fn in_view<E: Styled + ParentElement>(
    controls: E,
    handles: Vec<FocusHandle>,
    ui: &Ui,
) -> E {
    let scroll = ui.focus.setup_scroll.clone();
    controls.relative().child(
        canvas(
            move |bounds, window, _| {
                let focused = handles.into_iter().find(|handle| handle.is_focused(window));
                let Some(focused) = focused.filter(|_| !scroll.waits()) else {
                    return;
                };
                let now = Some((focused, scroll.handle.bounds().size.height));
                if scroll.shown.replace(now.clone()) != now {
                    scroll.bring(bounds, window);
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// `notice`, which says `message`, brought into view when it comes up on a form that is open: an
/// answer to what was just sent may be out of sight, behind a phone's keyboard. The focus stays.
pub(super) fn heard<E: Styled + ParentElement>(
    notice: E,
    message: impl Into<SharedString>,
    ui: &Ui,
) -> E {
    let (scroll, message) = (ui.focus.setup_scroll.clone(), message.into());
    notice.relative().child(
        canvas(
            move |bounds, window, _| {
                let said = &scroll.said;
                let new = !said.first.get() && !said.before.borrow().contains(&message);
                if new && scroll.waits() {
                    // Still new in the next frame.
                    return;
                }
                said.now.borrow_mut().push(message);
                if new {
                    scroll.bring(bounds, window);
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// How much of the top and of the bottom of a `window` lies outside its `visible` part. A phone's
/// keyboard covers the bottom, where the browser leaves the page its size and shrinks only the
/// visible part; and the browser may move the page up under it. Nothing while the page is zoomed
/// in, where the visible part is narrower too and moves with the fingers.
pub fn out_of_sight(window: Size<Pixels>, visible: Bounds<Pixels>) -> Edges<Pixels> {
    if visible.size.width < window.width - px(1.0) {
        return Edges::default();
    }
    Edges {
        top: visible.top().max(px(0.0)),
        bottom: (window.height - visible.bottom()).max(px(0.0)),
        ..Edges::default()
    }
}

#[cfg(test)]
mod tests {
    use super::out_of_sight;
    use gpui::{point, px, size, Bounds};

    /// What is out of sight at the top and at the bottom of a page of 844 by 390.
    fn hidden((left, top, width, height): (f32, f32, f32, f32)) -> (f32, f32) {
        let visible = Bounds::new(point(px(left), px(top)), size(px(width), px(height)));
        let hidden = out_of_sight(size(px(844.0), px(390.0)), visible);
        (f32::from(hidden.top), f32::from(hidden.bottom))
    }

    #[test]
    fn a_phones_keyboard_covers_the_bottom_of_the_page() {
        assert_eq!(hidden((0.0, 0.0, 844.0, 390.0)), (0.0, 0.0), "no keyboard");
        assert_eq!(hidden((0.0, 0.0, 844.0, 180.0)), (0.0, 210.0), "open");
    }

    #[test]
    fn a_browser_that_moves_the_page_hides_its_top_too() {
        assert_eq!(hidden((0.0, 150.0, 844.0, 180.0)), (150.0, 60.0));
    }

    #[test]
    fn a_page_zoomed_in_is_not_a_keyboard() {
        assert_eq!(hidden((100.0, 50.0, 422.0, 195.0)), (0.0, 0.0));
        // Before the browser has been asked.
        assert_eq!(hidden((0.0, 0.0, 0.0, 0.0)), (0.0, 0.0));
    }
}
