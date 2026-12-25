//! A click, a tap or a drag on a letter of a single-line field goes to that letter (issue
//! #326), in a window of gpui's test platform (nothing is drawn on a screen).
//!
//! Each test first finds where the letters are on screen from what the field draws: the caret
//! is put before each letter in turn, as a platform's text input does, and looked at. Then it
//! clicks on a letter and checks where the caret is drawn, and what the text is after typing.
//! The test platform has no real fonts, so this shows that the caret follows the text as it
//! was drawn, wherever and at whatever size; a real font's widths are for a real window.

use super::{FOCUS_HANDLES, INPUT_ENTITIES, Input, InputEntity, InputSize};
use gpui::prelude::*;
use gpui::{
    Context, ElementId, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    Pixels, Point, SharedString, TestAppContext, TouchEvent, TouchId, TouchPhase,
    VisualTestContext, Window, div, point, px,
};
use std::cell::RefCell;
use std::rc::Rc;

const FIELD: &str = "place-test-field";
const CARET: &str = "place-test-field-cursor";
const TEXT: &str = "William is ill";

/// One ordinary field, `inset` pixels from the window's left edge, whose owner keeps its text.
struct Form {
    text: Rc<RefCell<String>>,
    inset: f32,
    size: InputSize,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = Rc::clone(&self.text);
        div().pl(px(self.inset)).w(px(self.inset + 400.0)).child(
            Input::new(FIELD)
                .size(self.size)
                .value(self.text.borrow().clone())
                .on_text_change(move |new, _, _| {
                    new.clone_into(&mut text.borrow_mut());
                }),
        )
    }
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    form: gpui::Entity<Form>,
    text: Rc<RefCell<String>>,
    touches: u64,
}

impl<'a> Rig<'a> {
    /// The form in an active window, drawn once.
    fn new(cx: &'a mut TestAppContext, text: &str, inset: f32, size: InputSize) -> Self {
        let held = Rc::new(RefCell::new(text.to_owned()));
        let shown = Rc::clone(&held);
        let (form, cx) = cx.add_window_view(|_, _| Form {
            text: shown,
            inset,
            size,
        });
        cx.update(|window, _| window.activate_window());
        let mut rig = Rig {
            cx,
            form,
            text: held,
            touches: 0,
        };
        rig.draw();
        rig
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
    }

    fn holds(&self) -> String {
        self.text.borrow().clone()
    }

    fn entity(&self) -> gpui::Entity<InputEntity> {
        INPUT_ENTITIES
            .with(|entities| {
                entities
                    .borrow()
                    .get(&ElementId::Name(SharedString::from(FIELD)))
                    .and_then(gpui::WeakEntity::upgrade)
            })
            .expect("the field is drawn")
    }

    /// Give the field focus without a click, as Tab does.
    fn focus(&mut self) {
        let handle = FOCUS_HANDLES
            .with(|handles| {
                handles
                    .borrow()
                    .get(&ElementId::Name(SharedString::from(FIELD)))
                    .cloned()
            })
            .expect("the field is drawn");
        self.cx.update(|window, cx| window.focus(&handle, cx));
        self.draw();
    }

    /// Where the caret is drawn.
    fn caret(&mut self) -> Pixels {
        self.cx
            .debug_bounds(CARET)
            .expect("the caret is drawn")
            .left()
    }

    /// Where the field draws each of these boundaries of its text (UTF-16 offsets): the caret
    /// is put there as a platform's text input puts it, and looked at.
    fn boundaries(&mut self, offsets: &[usize]) -> Vec<Pixels> {
        self.focus();
        let entity = self.entity();
        let mut drawn = Vec::new();
        for &at in offsets {
            self.cx.update(|window, cx| {
                entity.update(cx, |input, cx| {
                    EntityInputHandler::set_selected_text_range(input, at..at, window, cx);
                });
            });
            self.draw();
            drawn.push(self.caret());
        }
        assert!(
            drawn.windows(2).all(|pair| pair[0] < pair[1]),
            "the boundaries are drawn one after another: {drawn:?}"
        );
        drawn
    }

    /// The height at which the text is.
    fn row(&mut self) -> Pixels {
        self.cx
            .debug_bounds(FIELD)
            .expect("the field is drawn")
            .center()
            .y
    }

    fn press(&mut self, at: Point<Pixels>) {
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        self.draw();
    }

    fn release(&mut self, at: Point<Pixels>) {
        self.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        self.draw();
    }

    fn click(&mut self, at: Point<Pixels>) {
        self.press(at);
        self.release(at);
    }

    /// A finger put down and lifted at one place, as a touch screen reports it.
    fn tap(&mut self, at: Point<Pixels>) {
        self.touches += 1;
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            self.cx.simulate_event(TouchEvent {
                id: TouchId(self.touches),
                phase,
                position: at,
                ..Default::default()
            });
            self.draw();
        }
    }

    /// A tap that is not the second half of a double tap. Two taps near each other in place
    /// and in time are one double tap to gpui, and that selects the whole text; so the finger
    /// first taps further along the field.
    fn tap_alone(&mut self, at: Point<Pixels>) {
        self.tap(point(at.x + px(40.0), at.y));
        self.tap(at);
    }

    /// The pointer moves to `to` with the button held.
    fn drag(&mut self, to: Point<Pixels>) {
        self.cx
            .simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        self.draw();
    }

    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.draw();
    }
}

/// A place on the letter between the boundaries `left` and `right`, `part` of its width in.
fn on_letter(left: Pixels, right: Pixels, part: f32, row: Pixels) -> Point<Pixels> {
    point(left + (right - left) * part, row)
}

/// Every boundary of `TEXT` (all of its letters are one UTF-16 unit).
fn every_boundary() -> Vec<usize> {
    (0..=TEXT.len()).collect()
}

/// A click on the left part of each letter draws the caret before it, one on its right part
/// behind it, with either pointer; and what is typed after a click on the "m" goes before it.
fn every_letter_takes_its_click(
    cx: &mut TestAppContext,
    inset: f32,
    size: InputSize,
    rem: Option<f32>,
    touch: bool,
) {
    let mut rig = Rig::new(cx, TEXT, inset, size);
    if let Some(rem) = rem {
        rig.cx.update(|window, _| window.set_rem_size(px(rem)));
        rig.draw();
    }
    let drawn = rig.boundaries(&every_boundary());
    let row = rig.row();
    for letter in 0..TEXT.len() {
        let (left, right) = (drawn[letter], drawn[letter + 1]);
        for (part, wanted) in [(0.25, left), (0.75, right)] {
            let at = on_letter(left, right, part, row);
            if touch {
                rig.tap_alone(at);
            } else {
                rig.click(at);
            }
            let caret = rig.caret();
            assert!(
                (caret - wanted).abs() < px(0.5),
                "letter {letter}, {part} of its width in ({at:?}): the caret is drawn at \
                 {caret:?} and not at {wanted:?}"
            );
        }
    }

    let m = TEXT.find('m').expect("an m");
    let at = on_letter(drawn[m], drawn[m + 1], 0.25, row);
    if touch {
        rig.tap_alone(at);
    } else {
        rig.click(at);
    }
    rig.type_text("|");
    assert_eq!(rig.holds(), "Willia|m is ill");
}

#[gpui::test]
fn a_click_on_a_letter_goes_to_that_letter_far_from_the_windows_edge(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 400.0, InputSize::Md, None, false);
}

#[gpui::test]
fn a_click_on_a_letter_goes_to_that_letter_at_the_windows_edge(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 0.0, InputSize::Md, None, false);
}

#[gpui::test]
fn a_tap_on_a_letter_goes_to_that_letter(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 16.0, InputSize::Md, None, true);
}

#[gpui::test]
fn a_click_on_a_letter_goes_to_that_letter_in_a_small_field(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 120.0, InputSize::Sm, None, false);
}

#[gpui::test]
fn a_click_on_a_letter_goes_to_that_letter_in_a_large_field(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 120.0, InputSize::Lg, None, false);
}

#[gpui::test]
fn a_click_on_a_letter_goes_to_that_letter_at_a_larger_text_size(cx: &mut TestAppContext) {
    every_letter_takes_its_click(cx, 120.0, InputSize::Md, Some(21.6), false);
}

#[gpui::test]
fn a_click_before_the_first_letter_right_after_the_first_frame(cx: &mut TestAppContext) {
    // Nothing but the first frame was drawn, and the field has no focus yet. The click is in
    // the field, left of its text.
    let mut rig = Rig::new(cx, TEXT, 400.0, InputSize::Md);
    let field = rig.cx.debug_bounds(FIELD).expect("the field is drawn");
    rig.click(point(field.left() + px(2.0), field.center().y));
    rig.type_text("|");
    assert_eq!(rig.holds(), "|William is ill");
}

#[gpui::test]
fn a_click_on_a_letter_right_after_the_first_frame(cx: &mut TestAppContext) {
    // Nothing but the first frame was drawn. The letters' places are found afterwards, and
    // the caret the click drew is compared with the boundary nearest to the click.
    let mut rig = Rig::new(cx, TEXT, 400.0, InputSize::Md);
    let field = rig.cx.debug_bounds(FIELD).expect("the field is drawn");
    // A place inside the text: the field's left edge and its padding are well under 40 px,
    // and the text is longer than that.
    let at = point(field.left() + px(40.0), field.center().y);
    rig.click(at);
    let caret = rig.caret();
    let drawn = rig.boundaries(&every_boundary());
    let nearest = drawn
        .iter()
        .copied()
        .min_by(|one, other| {
            (*one - at.x)
                .abs()
                .partial_cmp(&(*other - at.x).abs())
                .expect("places are numbers")
        })
        .expect("boundaries");
    assert!(
        (caret - nearest).abs() < px(0.5),
        "the caret was drawn at {caret:?}; the boundary nearest to {at:?} is at {nearest:?}"
    );
    assert!(
        nearest > drawn[0] && nearest < drawn[TEXT.len()],
        "the click was inside the text"
    );
}

#[gpui::test]
fn a_click_follows_the_field_when_the_form_has_moved(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, TEXT, 0.0, InputSize::Md);
    let before = rig.boundaries(&every_boundary());
    let row = rig.row();

    // The form moves to the right (as a keyboard or a resized window moves it), and is drawn.
    let form = rig.form.clone();
    rig.cx.update(|_, cx| {
        form.update(cx, |form, cx| {
            form.inset = 137.0;
            cx.notify();
        });
    });
    rig.draw();
    let after = rig.boundaries(&every_boundary());
    assert!(
        (after[0] - before[0] - px(137.0)).abs() < px(0.5),
        "the text moved with the form: {:?} to {:?}",
        before[0],
        after[0]
    );

    let m = TEXT.find('m').expect("an m");
    rig.click(on_letter(after[m], after[m + 1], 0.25, row));
    let caret = rig.caret();
    assert!(
        (caret - after[m]).abs() < px(0.5),
        "the caret is drawn at {caret:?} and not at {:?}",
        after[m]
    );
    rig.type_text("|");
    assert_eq!(rig.holds(), "Willia|m is ill");
}

#[gpui::test]
fn a_drag_selects_the_letters_it_passes(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, TEXT, 400.0, InputSize::Md);
    let drawn = rig.boundaries(&every_boundary());
    let row = rig.row();

    // From the left part of the first "l" to the right part of the "m": "lliam".
    let from = on_letter(drawn[2], drawn[3], 0.25, row);
    let to = on_letter(drawn[6], drawn[7], 0.75, row);
    rig.press(from);
    rig.drag(to);
    rig.release(to);
    rig.type_text("-");
    assert_eq!(rig.holds(), "Wi- is ill");
}

#[gpui::test]
fn a_click_on_a_letter_with_a_combining_mark_stays_outside_it(cx: &mut TestAppContext) {
    // "a", "e" with a combining acute accent, "b": the accent has no boundary of its own.
    let mut rig = Rig::new(cx, "ae\u{301}b", 400.0, InputSize::Md);
    let drawn = rig.boundaries(&[0, 1, 3, 4]);
    let row = rig.row();

    // On the left part of the accented letter: before it.
    rig.click(on_letter(drawn[1], drawn[2], 0.25, row));
    let caret = rig.caret();
    assert!(
        (caret - drawn[1]).abs() < px(0.5),
        "before the letter: {caret:?}"
    );
    // On its right part: behind the whole of it.
    rig.click(on_letter(drawn[1], drawn[2], 0.75, row));
    let caret = rig.caret();
    assert!(
        (caret - drawn[2]).abs() < px(0.5),
        "behind the letter: {caret:?}"
    );
    rig.type_text("|");
    assert_eq!(rig.holds(), "ae\u{301}|b");
}
