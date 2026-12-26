//! A text longer than its field moves so that its caret shows (Photon delta 15, issue #429), in
//! a window of gpui's test platform (nothing is drawn on a screen). The field is in a page that
//! scrolls up and down.
//!
//! Where a letter is on screen is worked out from what is drawn, not from what the field
//! recorded: the caret at the text's end, and the letters' width, measured in a field the whole
//! text fits in (on the test platform every letter is equally wide). That the text is cut at the
//! field's edges can only be seen in a picture: the shell's `frame-search-long-…`.

use super::{FOCUS_HANDLES, INPUT_ENTITIES, Input, InputEntity};
use gpui::prelude::*;
use gpui::{
    Bounds, Context, ElementId, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollHandle, ScrollWheelEvent,
    SharedString, TestAppContext, TouchEvent, TouchId, TouchPhase, VisualTestContext, Window, div,
    point, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const FIELD: &str = "scroll-test-field";
const CARET: &str = "scroll-test-field-cursor";
/// Sixty letters, about 500 px at the usual text size.
pub(super) const LONG: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
/// The field's width: about twenty letters.
pub(super) const NARROW: f32 = 200.0;
/// A field `LONG` fits in at every text size here.
const WIDE: f32 = 900.0;
/// Places are rounded to whole pixels, a piece of text at a time.
const PIXEL: f32 = 1.01;

/// What the form shows and hears.
pub(super) struct Owner {
    text: RefCell<String>,
    width: Cell<f32>,
    password: bool,
    /// The text's size, when the owner sets one.
    text_size: Cell<Option<Pixels>>,
    /// Where the caret was said to be last.
    caret: Cell<usize>,
    /// The field is on the page.
    pub(super) shown: Cell<bool>,
    /// What the owner was told at the end of an edit.
    pub(super) ended: RefCell<Vec<String>>,
    /// How many frames were drawn.
    pub(super) frames: Cell<usize>,
}

struct Form {
    owner: Rc<Owner>,
    page: ScrollHandle,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.owner.frames.set(self.owner.frames.get() + 1);
        let [typed, moved, changed, ended] = [(); 4].map(|()| Rc::clone(&self.owner));
        div()
            .id("page")
            .w(px(1000.0))
            .h(px(300.0))
            .overflow_y_scroll()
            .track_scroll(&self.page)
            .child(
                div()
                    .ml(px(60.0))
                    .mt(px(100.0))
                    .w(px(self.owner.width.get()))
                    .children(self.owner.shown.get().then(|| {
                        Input::new(FIELD)
                            .password(self.owner.password)
                            .when_some(self.owner.text_size.get(), Input::text_size)
                            .value(self.owner.text.borrow().clone())
                            .on_change(move |text, _, _| {
                                changed
                                    .ended
                                    .borrow_mut()
                                    .push(format!("changed to {text}"));
                            })
                            .on_edit_end(move |text, _, _| {
                                ended
                                    .ended
                                    .borrow_mut()
                                    .push(format!("ended with {text:?}"));
                            })
                            .on_text_change(move |new, _, _| {
                                new.clone_into(&mut typed.text.borrow_mut());
                            })
                            .on_selection_change(move |selection, _, _| {
                                // The end that moves.
                                moved.caret.set(if selection.reversed {
                                    selection.start
                                } else {
                                    selection.end
                                });
                            })
                    })),
            )
            .child(div().h(px(900.0)))
    }
}

pub(super) struct Rig<'a> {
    pub(super) cx: &'a mut VisualTestContext,
    pub(super) owner: Rc<Owner>,
    page: ScrollHandle,
    touches: u64,
}

impl<'a> Rig<'a> {
    pub(super) fn new(cx: &'a mut TestAppContext, text: &str, width: f32) -> Self {
        Self::with(cx, text, width, false)
    }

    pub(super) fn with(cx: &'a mut TestAppContext, text: &str, width: f32, password: bool) -> Self {
        let owner = Rc::new(Owner {
            text: RefCell::new(text.to_owned()),
            width: Cell::new(width),
            password,
            text_size: Cell::new(None),
            caret: Cell::new(0),
            shown: Cell::new(true),
            ended: RefCell::default(),
            frames: Cell::new(0),
        });
        let page = ScrollHandle::new();
        let form = Form {
            owner: Rc::clone(&owner),
            page: page.clone(),
        };
        let (_, cx) = cx.add_window_view(|_, _| form);
        cx.update(|window, _| window.activate_window());
        let mut rig = Rig {
            cx,
            owner,
            page,
            touches: 0,
        };
        rig.draw();
        rig
    }

    pub(super) fn draw(&mut self) {
        self.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
    }

    pub(super) fn holds(&self) -> String {
        self.owner.text.borrow().clone()
    }

    pub(super) fn owner_sets(&mut self, text: &str) {
        text.clone_into(&mut self.owner.text.borrow_mut());
        self.draw();
    }

    pub(super) fn width(&mut self, width: f32) {
        self.owner.width.set(width);
        self.draw();
    }

    pub(super) fn text_size(&mut self, size: f32) {
        self.owner.text_size.set(Some(px(size)));
        self.draw();
    }

    pub(super) fn entity(&self) -> gpui::Entity<InputEntity> {
        INPUT_ENTITIES
            .with(|entities| {
                entities
                    .borrow()
                    .get(&ElementId::Name(SharedString::from(FIELD)))
                    .and_then(gpui::WeakEntity::upgrade)
            })
            .expect("the field is drawn")
    }

    /// Give the field the focus without a click, as Tab does.
    pub(super) fn focus(&mut self) {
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

    pub(super) fn blur(&mut self) {
        self.cx.update(|window, cx| window.blur(cx));
        self.draw();
    }

    pub(super) fn key(&mut self, key: &str) {
        self.cx.simulate_keystrokes(key);
        self.draw();
    }

    pub(super) fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.draw();
    }

    pub(super) fn frame(&mut self) -> Bounds<Pixels> {
        self.cx.debug_bounds(FIELD).expect("the field is drawn")
    }

    /// Where in the window text can be seen: the frame without its line and its padding.
    pub(super) fn room(&mut self) -> (f32, f32) {
        let frame = self.frame();
        let rem = self.cx.update(|window, _| window.rem_size());
        let edge = f32::from(rem) * 0.75 + 1.0;
        (
            f32::from(frame.left()) + edge,
            f32::from(frame.right()) - edge,
        )
    }

    fn row(&mut self) -> Pixels {
        self.frame().center().y
    }

    /// Where the caret is drawn, its left and right side, seen or not.
    pub(super) fn caret(&mut self) -> (f32, f32) {
        let caret = self.cx.debug_bounds(CARET).expect("the caret is drawn");
        (caret.left().into(), caret.right().into())
    }

    /// The caret is in the room.
    fn sees_caret(&mut self, when: &str) {
        let (room, caret) = (self.room(), self.caret());
        assert!(
            room.0 - PIXEL <= caret.0 && caret.1 <= room.1 + PIXEL,
            "{when}: the caret is drawn at {caret:?}, the room is {room:?}"
        );
    }

    /// Where the text's first letter begins, seen or not: how far the line is moved.
    fn start(&mut self) -> f32 {
        self.painted(0)
    }

    /// Where the field recorded that letter `index` begins.
    fn painted(&mut self, index: usize) -> f32 {
        let entity = self.entity();
        self.cx.update(|_, cx| {
            let entity = entity.read(cx);
            let place = entity.text_place.borrow();
            place.as_ref().expect("the text was painted").x_of(index)
        })
    }

    /// How wide a letter is, from the caret before and behind all of `LONG` in a wide field.
    /// Leaves the field narrow, with the focus and the caret at the text's end.
    fn letter(&mut self) -> f32 {
        self.width(WIDE);
        self.focus();
        self.key("home");
        let before = self.caret().0;
        self.key("end");
        let letter = (self.caret().0 - before) / 60.0;
        assert!(letter > 5.0, "{letter}");
        self.width(NARROW);
        let room = self.room();
        assert!(
            letter * 60.0 > 2.0 * (room.1 - room.0),
            "the text is much longer than its field"
        );
        letter
    }

    fn press(&mut self, x: f32) {
        self.presses(x, 1);
    }

    /// The button goes down for the `count`th time in a row.
    fn presses(&mut self, x: f32, count: usize) {
        let position = point(px(x), self.row());
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: count,
            first_mouse: false,
        });
        self.draw();
    }

    fn release(&mut self, x: f32) {
        let position = point(px(x), self.row());
        self.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        self.draw();
    }

    pub(super) fn click(&mut self, x: f32) {
        self.press(x);
        self.release(x);
    }

    /// The pointer moves to `x` with the button held, or not.
    fn moves(&mut self, x: f32, held: bool) {
        let position = point(px(x), self.row());
        self.cx.simulate_mouse_move(
            position,
            held.then_some(MouseButton::Left),
            Modifiers::default(),
        );
        self.draw();
    }

    fn touch(&mut self, phase: TouchPhase, position: Point<Pixels>) {
        self.cx.simulate_event(TouchEvent {
            id: TouchId(self.touches),
            phase,
            position,
            ..Default::default()
        });
        self.draw();
    }

    /// One tap that is not the second half of a double tap: another one is made first, well
    /// away from it and in the room.
    fn tap(&mut self, x: f32) {
        let (left, right) = self.room();
        let away = if x + 60.0 < right {
            x + 60.0
        } else {
            left + 20.0
        };
        for x in [away, x] {
            self.touches += 1;
            let at = point(px(x), self.row());
            self.touch(TouchPhase::Started, at);
            self.touch(TouchPhase::Ended, at);
        }
    }

    /// A step of a finger's movement as the iPhone's and Android's windows tell it.
    fn slides(&mut self, phase: TouchPhase, at: Point<Pixels>, x: f32, y: f32) {
        self.cx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            touch_phase: phase,
            ..Default::default()
        });
        self.draw();
    }

    /// A finger moves the text by `x` and is lifted.
    pub(super) fn slides_by(&mut self, x: f32) {
        let at = self.frame().center();
        self.slides(TouchPhase::Started, at, x, 0.0);
        self.slides(TouchPhase::Ended, at, 0.0, 0.0);
    }

    /// Whether the field keeps a sideways movement from the page around it.
    fn takes_sideways(&mut self) -> bool {
        let position = self.frame().center();
        let event = PlatformInput::ScrollWheel(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(12.0), px(0.0))),
            touch_phase: TouchPhase::Started,
            ..Default::default()
        });
        !self
            .cx
            .update(|window, cx| window.dispatch_event(event, cx).propagate)
    }

    /// The page scrolled down a little: a movement that reaches it shows, whichever way it goes.
    pub(super) fn page_down(&mut self) {
        let at = self.frame().center();
        self.slides(TouchPhase::Started, at, 0.0, -40.0);
        self.slides(TouchPhase::Ended, at, 0.0, 0.0);
        assert!(near(self.scrolled(), 40.0), "{}", self.scrolled());
    }

    /// How far the page is scrolled down.
    fn scrolled(&self) -> f32 {
        -f32::from(self.page.offset().y)
    }

    /// What the field answers a platform's text input: where `range` is, and which letter is at
    /// `x`.
    fn asked(&mut self, range: std::ops::Range<usize>, x: f32) -> (Bounds<Pixels>, usize) {
        let (frame, entity) = (self.frame(), self.entity());
        let at = point(px(x), self.row());
        self.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                (
                    EntityInputHandler::bounds_for_range(input, range, frame, window, cx)
                        .expect("a place"),
                    EntityInputHandler::character_index_for_point(input, at, window, cx)
                        .expect("a letter"),
                )
            })
        })
    }
}

pub(super) fn near(one: f32, other: f32) -> bool {
    (one - other).abs() <= PIXEL
}

#[gpui::test]
fn typing_keeps_the_caret_in_sight(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "", NARROW);
    rig.focus();
    for letter in LONG.chars() {
        rig.type_text(&letter.to_string());
        rig.sees_caret(&format!("after {letter:?}"));
    }
    assert_eq!(rig.holds(), LONG);
    let (room, caret) = (rig.room(), rig.caret());
    assert!(
        near(caret.1, room.1),
        "the text's end is at the field's edge: {caret:?}, {room:?}"
    );
}

#[gpui::test]
fn the_arrows_home_and_end_keep_the_caret_in_sight(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.sees_caret("with the focus, at the end");
    for at in (0..LONG.len()).rev() {
        rig.key("left");
        rig.sees_caret(&format!("back to {at}"));
    }
    assert!(near(rig.caret().0, rig.room().0), "at the text's start");
    for at in 1..=LONG.len() {
        rig.key("right");
        rig.sees_caret(&format!("on to {at}"));
    }
    rig.key("home");
    rig.sees_caret("Home");
    rig.key("end");
    rig.sees_caret("End");
}

#[gpui::test]
fn deleting_at_the_end_leaves_no_empty_room(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    let room = rig.room();
    for left in (0..LONG.len()).rev() {
        rig.key("backspace");
        assert_eq!(rig.holds().len(), left);
        let caret = rig.caret();
        let text = f32::from(u16::try_from(left).expect("few letters")) * letter;
        if text + 4.0 < room.1 - room.0 {
            assert!(near(caret.0, room.0 + text), "{left}: {caret:?}, {room:?}");
        } else {
            assert!(
                near(caret.1, room.1) || near(caret.0, room.0 + text),
                "{left}: {caret:?}, {room:?}"
            );
        }
    }
}

#[gpui::test]
fn a_field_that_gets_wider_leaves_no_empty_room(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    for width in [280.0, 400.0] {
        rig.width(width);
        let (room, caret) = (rig.room(), rig.caret());
        assert!(near(caret.1, room.1), "{width}: {caret:?}, {room:?}");
    }
    rig.width(WIDE);
    let (room, start) = (rig.room(), rig.start());
    assert!(
        near(start, room.0),
        "the whole text shows: {start}, {room:?}"
    );
    rig.width(NARROW);
    rig.sees_caret("narrow again");
}

#[gpui::test]
fn a_text_the_owner_gives_shows_its_caret(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "short", NARROW);
    rig.focus();
    rig.owner_sets(LONG);
    rig.sees_caret("a long text for a short one (#301)");
    let (room, caret) = (rig.room(), rig.caret());
    assert!(near(caret.1, room.1), "at its end: {caret:?}, {room:?}");
    rig.owner_sets("short");
    let (room, start) = (rig.room(), rig.start());
    assert!(near(start, room.0), "a short one again: {start}, {room:?}");
}

#[gpui::test]
fn a_password_shows_its_caret_too(cx: &mut TestAppContext) {
    let mut rig = Rig::with(cx, LONG, NARROW, true);
    rig.focus();
    rig.sees_caret("at the end");
    rig.key("home");
    rig.sees_caret("Home");
    // Every click goes to the end.
    let room = rig.room();
    rig.click(room.0 + 30.0);
    rig.sees_caret("after a click");
    // Also when the caret is at the end already, and a finger has moved it out of sight.
    rig.slides_by(200.0);
    assert!(rig.caret().0 > room.1, "out of sight");
    rig.click(room.0 + 30.0);
    rig.sees_caret("after a click that leaves the caret where it is");
    rig.type_text("|");
    rig.sees_caret("after typing");
    assert_eq!(rig.holds(), format!("{LONG}|"));
}

/// In a text that is moved, a click or a tap on the left part of each letter in sight goes
/// before it and one on its right part behind it (#326, #397), and the line stays where it is.
/// `text`: the text's size, when the owner sets one.
fn every_letter_in_sight_takes_its_click(cx: &mut TestAppContext, text: Option<f32>, touch: bool) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let usual = rig.letter();
    if let Some(size) = text {
        rig.text_size(size);
    }
    let letter = rig.letter();
    let wanted = usual * text.map_or(1.0, |size| size / 14.0);
    assert!(
        (letter - wanted).abs() < 0.05,
        "a letter is {letter} wide, and {usual} at the usual size"
    );
    let room = rig.room();
    let end = rig.caret().0;
    let before = |index: usize| {
        end - f32::from(u16::try_from(LONG.len() - index).expect("few letters")) * letter
    };
    let mut clicked = 0;
    for index in 0..LONG.len() {
        if before(index) < room.0 + 1.0 {
            continue;
        }
        for (part, wanted) in [(0.25, index), (0.75, index + 1)] {
            let at = before(index) + letter * part;
            if touch {
                rig.tap(at);
            } else {
                rig.click(at);
            }
            let caret = rig.caret().0;
            assert!(
                near(caret, before(wanted)),
                "{part} into letter {index} ({at}): the caret is drawn at {caret}, not at {}",
                before(wanted)
            );
            rig.type_text("|");
            let mut text = LONG.to_owned();
            text.insert(wanted, '|');
            assert_eq!(rig.holds(), text, "{part} into letter {index}");
            rig.key("backspace");
            rig.key("end");
            clicked += 1;
        }
    }
    assert!(clicked > 15, "many letters were in sight: {clicked}");
}

#[gpui::test]
fn a_click_in_a_moved_text_goes_to_its_letter(cx: &mut TestAppContext) {
    every_letter_in_sight_takes_its_click(cx, None, false);
}

#[gpui::test]
fn a_click_in_a_moved_text_goes_to_its_letter_at_135_percent(cx: &mut TestAppContext) {
    every_letter_in_sight_takes_its_click(cx, Some(18.9), false);
}

#[gpui::test]
fn a_tap_in_a_moved_text_goes_to_its_letter(cx: &mut TestAppContext) {
    every_letter_in_sight_takes_its_click(cx, None, true);
}

#[gpui::test]
fn a_tap_in_a_moved_text_goes_to_its_letter_at_135_percent(cx: &mut TestAppContext) {
    every_letter_in_sight_takes_its_click(cx, Some(18.9), true);
}

#[gpui::test]
fn a_click_on_the_padding_goes_to_the_nearest_letter_in_sight(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    let (room, end) = (rig.room(), rig.caret().0);
    let frame = rig.frame();
    // The boundary nearest to the room's left edge.
    let nearest = (0..=LONG.len())
        .min_by_key(|index| {
            let hidden = u16::try_from(LONG.len() - index).expect("few letters");
            let at = end - f32::from(hidden) * letter;
            // In thousandths, to have an order.
            ((at - room.0).abs() * 1000.0) as u64
        })
        .expect("a letter");
    rig.click(f32::from(frame.left()) + 2.0);
    assert_eq!(rig.owner.caret.get(), nearest);
    rig.sees_caret("after the click");
}

#[gpui::test]
fn a_selection_dragged_past_the_edge_goes_on_by_a_letter_for_each_movement(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    rig.key("home");
    let room = rig.room();
    let from = room.0 + letter * 3.25;
    let in_sight = ((room.1 - room.0) / letter) as usize;
    rig.press(from);
    assert_eq!(rig.owner.caret.get(), 3);

    // Far outside the frame at once: to the first letter that is out of sight, and no further.
    let outside = f32::from(rig.frame().right()) + 150.0;
    rig.moves(outside, true);
    let first = rig.owner.caret.get();
    assert!(
        first == in_sight || first == in_sight + 1,
        "to {first}; {in_sight} letters are in sight"
    );
    // The pointer stands still: so does the line, however many frames are drawn, and however
    // often the system tells the same movement again, as the Mac does while a button is held.
    let start = rig.start();
    for _ in 0..10 {
        rig.moves(outside, true);
        rig.draw();
    }
    assert_eq!(rig.owner.caret.get(), first);
    assert!(near(rig.start(), start), "the line stands still");

    // Each movement takes one letter more, and the line follows.
    for step in 1..=10_u8 {
        rig.moves(outside + f32::from(step), true);
        assert_eq!(rig.owner.caret.get(), first + usize::from(step));
        let moved = start - rig.start();
        assert!(
            (moved - f32::from(step) * letter).abs() <= PIXEL + 0.5,
            "{step} movements moved the line by {moved}"
        );
    }

    // Out at the other side: the selection goes back over where it began, to the text's start.
    let left = room.0 - 40.0;
    for step in 0..40_u8 {
        rig.moves(left - f32::from(step) * 0.5, true);
    }
    assert_eq!(rig.owner.caret.get(), 0);
    assert!(near(rig.start(), room.0));

    // Let go outside, the drag is over: later movements select nothing.
    rig.release(left);
    rig.moves(from + 60.0, true);
    assert_eq!(rig.owner.caret.get(), 0);
    rig.type_text("-");
    assert_eq!(rig.holds(), format!("-{}", &LONG[3..]));
}

#[gpui::test]
fn a_button_let_go_unseen_ends_the_selection(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    rig.key("home");
    let room = rig.room();
    rig.press(room.0 + letter * 3.25);
    rig.moves(room.0 + letter * 6.25, true);
    assert_eq!(rig.owner.caret.get(), 6);
    // Outside the window it was let go, and the pointer comes back.
    rig.moves(room.0 + letter * 9.25, false);
    rig.moves(room.0 + letter * 12.25, true);
    assert_eq!(rig.owner.caret.get(), 6);
}

#[gpui::test]
fn an_input_method_is_told_the_place_the_caret_is_drawn_at(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    let (room, end) = (rig.room(), rig.caret());
    let (place, index) = rig.asked(60..60, end.0 - letter * 4.0);
    assert!(near(place.left().into(), end.0), "{place:?}, {end:?}");
    assert_eq!(index, 56);
    // Back by ten letters, all in sight.
    for _ in 0..10 {
        rig.key("left");
    }
    let caret = rig.caret();
    let (place, _) = rig.asked(50..50, 0.0);
    assert!(near(place.left().into(), caret.0), "{place:?}, {caret:?}");
    // What is out of sight is answered at the edge it lies behind, not outside the frame.
    let (hidden, first) = rig.asked(0..1, room.0 - 100.0);
    assert!(near(hidden.left().into(), room.0), "{hidden:?}, {room:?}");
    assert!(first > 30, "a letter in sight, not {first}");
}

#[gpui::test]
fn select_all_leaves_the_line_where_it_is(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.key("home");
    let room = rig.room();
    rig.key("cmd-a");
    assert_eq!(rig.owner.caret.get(), LONG.len(), "all is selected");
    assert!(near(rig.start(), room.0), "the text's start still shows");
    // Nor do a copy (the test platform's own clipboard) and a key that is not the field's, now
    // or in a later frame.
    for key in ["cmd-c", "cmd-s"] {
        rig.key(key);
        rig.draw();
        assert!(near(rig.start(), room.0), "after {key}");
    }
    rig.key("end");
    rig.sees_caret("End");
}

#[gpui::test]
fn a_double_click_leaves_the_line_where_it_is(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let letter = rig.letter();
    rig.key("home");
    let room = rig.room();
    let at = room.0 + letter * 4.0;
    rig.click(at);
    rig.presses(at, 2);
    rig.release(at);
    assert_eq!(rig.owner.caret.get(), LONG.len(), "all is selected");
    assert!(near(rig.start(), room.0), "the text's start still shows");
}

#[gpui::test]
fn a_platforms_edit_shows_the_caret(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    // Each leaves the text and the caret as they are, so nothing but the edit itself shows it.
    let edits: [(
        &str,
        fn(&mut InputEntity, &mut Window, &mut Context<InputEntity>),
    ); 3] = [
        ("a selection", |input, window, cx| {
            EntityInputHandler::set_selected_text_range(input, 60..60, window, cx);
        }),
        ("a replacement", |input, window, cx| {
            EntityInputHandler::replace_text_in_range(input, Some(60..60), "", window, cx);
        }),
        ("a composition", |input, window, cx| {
            let range = Some(60..60);
            EntityInputHandler::replace_and_mark_text_in_range(input, range, "", None, window, cx);
        }),
    ];
    for (what, edit) in edits {
        rig.slides_by(200.0);
        let (room, caret) = (rig.room(), rig.caret());
        assert!(caret.0 > room.1, "out of sight before {what}");
        let entity = rig.entity();
        rig.cx
            .update(|window, cx| entity.update(cx, |input, cx| edit(input, window, cx)));
        rig.draw();
        rig.sees_caret(what);
    }
    assert_eq!(rig.holds(), LONG);
}

#[gpui::test]
fn a_long_composition_begins_at_the_edge_it_lies_behind(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "ab", NARROW);
    rig.focus();
    let (room, frame, entity) = (rig.room(), rig.frame(), rig.entity());
    // Forty letters are marked behind the text and drawn; then one more, and the platform asks
    // where they begin before a frame is drawn, as the Mac does.
    let asked = |rig: &mut Rig, marked: &str| {
        let end = marked.len();
        rig.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                EntityInputHandler::replace_and_mark_text_in_range(
                    input,
                    None,
                    marked,
                    Some(end..end),
                    window,
                    cx,
                );
                EntityInputHandler::bounds_for_range(input, 2..2 + end, frame, window, cx)
            })
        })
    };
    asked(&mut rig, &LONG[..40]);
    rig.draw();
    rig.sees_caret("behind the composition");
    let place = asked(&mut rig, &LONG[..41]).expect("a place");
    assert!(near(place.left().into(), room.0), "{place:?}, {room:?}");
}

#[gpui::test]
fn a_field_without_the_focus_shows_its_text_from_the_start_on_one_line(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "short", NARROW);
    let one_line = rig.frame().size.height;
    rig.owner_sets("several words that are much longer than the field is wide");
    assert_eq!(rig.frame().size.height, one_line);
    let room = rig.room();
    assert!(near(rig.start(), room.0));
    rig.focus();
    rig.sees_caret("with the focus");
    assert_eq!(rig.frame().size.height, one_line);
    assert!(rig.start() < room.0 - 50.0, "moved to the caret");
    rig.blur();
    assert!(near(rig.start(), room.0), "from its start again");
    assert_eq!(rig.frame().size.height, one_line);
}

#[gpui::test]
fn a_finger_that_goes_sideways_moves_the_text_and_not_the_page(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.page_down();
    let (room, caret, start) = (rig.room(), rig.caret(), rig.start());
    let mut at = rig.frame().center();
    rig.slides(TouchPhase::Started, at, 12.0, 3.0);
    assert!(near(rig.caret().0, caret.0 + 12.0), "with the finger");
    // It bends, and it strays off the field.
    rig.slides(TouchPhase::Moved, at, 20.0, 25.0);
    at.y += px(90.0);
    rig.slides(TouchPhase::Moved, at, 20.0, 5.0);
    assert!(near(rig.start(), start + 52.0));
    // To the text's start and further.
    rig.slides(TouchPhase::Moved, at, 900.0, 0.0);
    assert!(near(rig.start(), room.0));
    rig.slides(TouchPhase::Moved, at, 30.0, 0.0);
    rig.slides(TouchPhase::Ended, at, 30.0, 0.0);
    // The system lets it run on.
    rig.slides(TouchPhase::Moved, at, 30.0, 0.0);
    assert!(near(rig.start(), room.0), "no empty room before the text");
    assert!(near(rig.scrolled(), 40.0), "the page took nothing");
    // The next letter goes where the caret is, and shows it.
    rig.type_text("|");
    assert_eq!(rig.holds(), format!("{LONG}|"));
    rig.sees_caret("after typing");
}

#[gpui::test]
fn a_finger_on_the_glass_moves_the_text_and_not_the_page(cx: &mut TestAppContext) {
    // The touches themselves, as a browser's window passes them on.
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.page_down();
    let start = rig.start();
    let mut at = rig.frame().center();
    at.x -= px(40.0);
    rig.touch(TouchPhase::Started, at);
    for _ in 0..8 {
        at.x += px(10.0);
        rig.touch(TouchPhase::Moved, at);
    }
    let moved = rig.start() - start;
    assert!((40.0..=81.0).contains(&moved), "moved by {moved}");
    rig.touch(TouchPhase::Ended, at);
    assert!(near(rig.scrolled(), 40.0), "the page took nothing");
    assert_eq!(rig.holds(), LONG);
}

#[gpui::test]
fn a_finger_that_goes_up_or_down_scrolls_the_page_and_not_the_text(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    let start = rig.start();
    let at = rig.frame().center();
    rig.slides(TouchPhase::Started, at, 4.0, -12.0);
    rig.slides(TouchPhase::Moved, at, 3.0, -20.0);
    assert!(near(rig.scrolled(), 32.0), "{}", rig.scrolled());
    // It bends: still the page's, and still not the text's.
    rig.slides(TouchPhase::Moved, at, 25.0, -2.0);
    rig.slides(TouchPhase::Ended, at, 0.0, -10.0);
    assert!(near(rig.start(), start), "the text stood still");
    assert!(rig.scrolled() > 32.0);
}

#[gpui::test]
fn a_press_ends_the_gesture_before_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    let at = rig.frame().center();
    // Its end is never told.
    rig.slides(TouchPhase::Started, at, 30.0, 0.0);
    rig.click(at.x.into());
    let start = rig.start();
    rig.slides(TouchPhase::Moved, at, 0.0, -30.0);
    assert!(near(rig.scrolled(), 30.0), "the page's: {}", rig.scrolled());
    assert!(near(rig.start(), start));
}

#[gpui::test]
fn a_wheel_with_notches_moves_the_text_or_the_page(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    let start = rig.start();
    let position = rig.frame().center();
    let turn = |rig: &mut Rig, x: f32, y: f32| {
        rig.cx.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Lines(point(x, y)),
            ..Default::default()
        });
        rig.draw();
    };
    turn(&mut rig, 2.0, 0.0);
    let moved = rig.start();
    assert!(moved > start + 10.0, "sideways it moves the text");
    assert_eq!(rig.scrolled(), 0.0);
    // Right after it, down: each notch is decided alone.
    turn(&mut rig, 0.0, -2.0);
    assert!(rig.scrolled() > 10.0, "the page: {}", rig.scrolled());
    assert!(near(rig.start(), moved));
}

#[gpui::test]
fn a_text_that_fits_takes_no_movement(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "short", NARROW);
    rig.focus();
    let start = rig.start();
    let at = rig.frame().center();
    assert!(!rig.takes_sideways(), "it goes on to the page");
    rig.slides(TouchPhase::Ended, at, 20.0, 0.0);
    assert!(near(rig.start(), start));
    rig.slides(TouchPhase::Started, at, 0.0, -30.0);
    rig.slides(TouchPhase::Ended, at, 0.0, 0.0);
    assert!(near(rig.start(), start));
    assert!(rig.scrolled() > 20.0, "the page scrolls under it");
    // A long one does take it.
    rig.owner_sets(LONG);
    assert!(rig.takes_sideways());
}

#[gpui::test]
fn a_long_text_without_the_focus_can_be_moved_and_clicked(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    let (room, at) = (rig.room(), rig.frame().center());
    rig.slides(TouchPhase::Started, at, -100.0, 0.0);
    rig.slides(TouchPhase::Ended, at, 0.0, 0.0);
    assert!(near(rig.start(), room.0 - 100.0));
    let (left, right) = (rig.painted(20), rig.painted(21));
    rig.click(left + (right - left) * 0.25);
    assert_eq!(rig.owner.caret.get(), 20);
    assert!(near(rig.start(), room.0 - 100.0), "the click moves nothing");
}
