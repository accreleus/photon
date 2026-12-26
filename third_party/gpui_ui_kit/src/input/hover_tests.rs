//! A field inside a card that scrolls keeps being hovered while the pointer rests on it, and
//! the window settles (issue #399), in a window of gpui's test platform.
//!
//! In a "mobile" window a card's content is a scroll container named after the card's id. If
//! that id changes from frame to frame, the field inside is a new element in every frame: the
//! paint tells it "hovered" and the end of the next frame "not hovered", and each telling
//! asks for another frame.

use super::{INPUT_ENTITIES, Input, InputEntity};
use crate::card::Card;
use gpui::prelude::*;
use gpui::{
    Context, ElementId, Modifiers, MouseButton, SharedString, TestAppContext, VisualTestContext,
    Window, div, px, size,
};
use std::cell::Cell;
use std::rc::Rc;

const FIELD: &str = "hover-test-field";
/// A window that does not settle is stopped here: the form then draws no field any more.
const FUSE: usize = 60;

/// A card with a field in it, and how often it was built.
struct Form {
    built: Rc<Cell<usize>>,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.built.set(self.built.get() + 1);
        if self.built.get() > FUSE {
            return div().into_any_element();
        }
        Card::new()
            .content(div().w(px(300.0)).child(Input::new(FIELD).value("text")))
            .into_any_element()
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn field() -> gpui::Entity<InputEntity> {
    INPUT_ENTITIES
        .with(|entities| {
            entities
                .borrow()
                .get(&ElementId::Name(SharedString::from(FIELD)))
                .and_then(gpui::WeakEntity::upgrade)
        })
        .expect("the field is drawn")
}

#[gpui::test]
fn a_field_in_a_scrolling_card_stays_hovered_and_the_window_settles(cx: &mut TestAppContext) {
    let built = Rc::new(Cell::new(0));
    let counted = Rc::clone(&built);
    let (_, cx) = cx.add_window_view(|_, _| Form { built: counted });
    // Narrow enough for the kit to lay the card out as on a phone: its content scrolls.
    cx.simulate_resize(size(px(390.0), px(600.0)));
    draw(cx);
    assert!(
        cx.update(|window, cx| crate::mobile::is_mobile(window, cx)),
        "the window counts as mobile, so the card's content is a scroll container"
    );
    let on_the_field = cx.debug_bounds(FIELD).expect("the field is drawn").center();
    let hovered = |cx: &mut VisualTestContext| {
        let field = field();
        cx.update(|_, cx| field.read(cx).hovered)
    };
    assert!(!hovered(cx), "nothing is hovered before the pointer comes");

    let before = built.get();
    cx.simulate_mouse_move(on_the_field, None::<MouseButton>, Modifiers::default());
    draw(cx);
    assert!(
        hovered(cx),
        "the pointer is on the field, and a frame was drawn"
    );
    // Frames drawn after that, with the pointer at rest, leave it hovered.
    for frame in 1..=5 {
        draw(cx);
        assert!(
            hovered(cx),
            "frame {frame} with the pointer at rest: the field is still hovered"
        );
    }
    let frames = built.get() - before;
    assert!(
        frames <= 20,
        "six frames were asked for; the window was built {frames} times (it is stopped at \
         {FUSE})"
    );
}
