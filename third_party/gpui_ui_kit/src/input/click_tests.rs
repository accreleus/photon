//! Clicks and taps in a single-line field, and what is typed after them, in a window of gpui's
//! test platform (nothing is drawn on a screen). Issues #326 and #341, and #301: what is typed
//! after the owner gave the field another value.

use super::{FOCUS_HANDLES, INPUT_ENTITIES, Input};
use gpui::prelude::*;
use gpui::{
    ClipboardItem, Context, ElementId, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, SharedString, TestAppContext, TouchEvent, TouchId, TouchPhase,
    VisualTestContext, Window, div, point, px,
};
use std::cell::RefCell;
use std::rc::Rc;

const PLAIN: &str = "click-test-plain";
const SECRET: &str = "click-test-secret";

/// What the owner holds of its two fields.
#[derive(Default)]
struct Owner {
    plain: RefCell<String>,
    secret: RefCell<String>,
}

/// An ordinary field and a password field, `inset` pixels from the window's left edge.
struct Form {
    owner: Rc<Owner>,
    inset: f32,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (plain, secret) = (Rc::clone(&self.owner), Rc::clone(&self.owner));
        div()
            .pl(px(self.inset))
            .w(px(self.inset + 400.0))
            .child(
                Input::new(PLAIN)
                    .value(self.owner.plain.borrow().clone())
                    .placeholder("A name with some length")
                    .on_text_change(move |text, _, _| {
                        text.clone_into(&mut plain.plain.borrow_mut());
                    }),
            )
            .child(
                Input::new(SECRET)
                    .value(self.owner.secret.borrow().clone())
                    .placeholder("A password with some length")
                    .password(true)
                    .on_text_change(move |text, _, _| {
                        text.clone_into(&mut secret.secret.borrow_mut());
                    }),
            )
    }
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    owner: Rc<Owner>,
    touches: u64,
}

impl<'a> Rig<'a> {
    /// The form in the middle of a wide window, whose fields both hold `text`.
    fn holding(cx: &'a mut TestAppContext, text: &str) -> Self {
        Self::with_inset(cx, text, 400.0)
    }

    fn with_inset(cx: &'a mut TestAppContext, text: &str, inset: f32) -> Self {
        let owner = Rc::new(Owner {
            plain: RefCell::new(text.to_owned()),
            secret: RefCell::new(text.to_owned()),
        });
        let held = Rc::clone(&owner);
        let (_, cx) = cx.add_window_view(|_, _| Form { owner: held, inset });
        cx.update(|window, _| window.activate_window());
        let mut rig = Rig {
            cx,
            owner,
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

    /// The owner gives `field` the value `text`, and a frame is drawn.
    fn owner_sets(&mut self, field: &str, text: &str) {
        let value = if field == PLAIN {
            &self.owner.plain
        } else {
            &self.owner.secret
        };
        text.clone_into(&mut value.borrow_mut());
        self.draw();
    }

    fn holds(&self, field: &str) -> String {
        let value = if field == PLAIN {
            &self.owner.plain
        } else {
            &self.owner.secret
        };
        value.borrow().clone()
    }

    /// A place in `field`, `left` pixels to the left of one near its right end. Every text in
    /// these tests ends well before all the places they use.
    fn behind(&mut self, field: &'static str, left: f32) -> Point<Pixels> {
        let bounds = self.cx.debug_bounds(field).expect("the field is drawn");
        let at = point(bounds.right().floor() - px(40.0 + left), bounds.center().y);
        assert!(at.x > bounds.left() + px(200.0), "the field is wide enough");
        at
    }

    /// Where the ordinary field draws the boundary before its letter `index`: the caret is
    /// put there as a platform's text input puts it, and looked at. Then the field is left
    /// for the other one, so that what follows begins in a field that is not being edited.
    fn before_letter(&mut self, index: usize) -> Point<Pixels> {
        self.focus(PLAIN);
        let entity = INPUT_ENTITIES
            .with(|entities| {
                entities
                    .borrow()
                    .get(&ElementId::Name(SharedString::from(PLAIN)))
                    .and_then(gpui::WeakEntity::upgrade)
            })
            .expect("the field is drawn");
        self.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                EntityInputHandler::set_selected_text_range(input, index..index, window, cx);
            });
        });
        self.draw();
        let caret = self
            .cx
            .debug_bounds("click-test-plain-cursor")
            .expect("the caret is drawn");
        let at = point(caret.left(), caret.center().y);
        let other = self.behind(SECRET, 0.0);
        self.click(other);
        at
    }

    fn press(&mut self, at: Point<Pixels>, click_count: usize) {
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count,
            first_mouse: false,
        });
        self.draw();
    }

    fn release(&mut self, at: Point<Pixels>, click_count: usize) {
        self.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::default(),
            click_count,
        });
        self.draw();
    }

    fn click(&mut self, at: Point<Pixels>) {
        self.press(at, 1);
        self.release(at, 1);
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

    /// The pointer moves to `to` with the button held.
    fn drag(&mut self, to: Point<Pixels>) {
        self.cx
            .simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        self.draw();
    }

    /// Give focus to `field` without a click, as Tab does.
    fn focus(&mut self, field: &'static str) {
        let id = ElementId::Name(SharedString::from(field));
        let handle = FOCUS_HANDLES
            .with(|handles| handles.borrow().get(&id).cloned())
            .expect("the field is drawn");
        self.cx.update(|window, cx| window.focus(&handle, cx));
        self.draw();
    }

    /// The platform asks `field` for its selection, as it does of a focused field.
    fn ask_for_selection(&mut self, field: &'static str) {
        let id = ElementId::Name(SharedString::from(field));
        let entity = INPUT_ENTITIES
            .with(|entities| {
                entities
                    .borrow()
                    .get(&id)
                    .and_then(gpui::WeakEntity::upgrade)
            })
            .expect("the field is drawn");
        self.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                EntityInputHandler::selected_text_range(input, false, window, cx)
            })
        });
        self.draw();
    }

    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.draw();
    }
}

#[gpui::test]
fn a_click_behind_what_was_typed_into_the_empty_field_goes_to_its_end(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        rig.type_text("abcd");
        assert_eq!(rig.holds(field), "abcd", "{field}: the click reached it");
        rig.click(at);
        rig.type_text("w");
        assert_eq!(rig.holds(field), "abcdw", "{field}");
    }
}

#[gpui::test]
fn a_tap_behind_what_was_typed_into_the_empty_field_goes_to_its_end(cx: &mut TestAppContext) {
    // The second tap is some way off the first, so that the two are not a double tap.
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let (first, second) = (rig.behind(field, 0.0), rig.behind(field, 60.0));
        rig.tap(first);
        rig.type_text("abcd");
        assert_eq!(rig.holds(field), "abcd", "{field}: the tap reached it");
        rig.tap(second);
        rig.type_text("w");
        assert_eq!(rig.holds(field), "abcdw", "{field}");
    }
}

#[gpui::test]
fn a_click_behind_a_text_that_has_grown_goes_to_its_end(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "ab");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        rig.type_text("cdef");
        assert_eq!(rig.holds(field), "abcdef", "{field}: a first click");
        rig.click(at);
        rig.type_text("w");
        assert_eq!(rig.holds(field), "abcdefw", "{field}");
    }
}

#[gpui::test]
fn a_click_behind_a_text_that_replaced_another_goes_to_its_end(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abcd");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        // A double click selects everything, and typing replaces it.
        rig.press(at, 2);
        rig.release(at, 2);
        rig.type_text("efghij");
        assert_eq!(rig.holds(field), "efghij", "{field}: all was selected");
        rig.click(at);
        rig.type_text("w");
        assert_eq!(rig.holds(field), "efghijw", "{field}");
    }
}

#[gpui::test]
fn each_click_behind_a_password_goes_to_its_end(cx: &mut TestAppContext) {
    // Two clicks with nothing typed in between, the second one nearer to the text.
    let mut rig = Rig::holding(cx, "");
    let (far, near) = (rig.behind(SECRET, 0.0), rig.behind(SECRET, 60.0));
    rig.click(far);
    rig.type_text("abcd");
    rig.click(far);
    rig.click(near);
    rig.type_text("w");
    assert_eq!(rig.holds(SECRET), "abcdw");
}

#[gpui::test]
fn a_click_behind_a_password_typed_again_goes_to_its_end(cx: &mut TestAppContext) {
    // The owner empties the field (a refused sign-in), and one of the same length is typed.
    let mut rig = Rig::holding(cx, "");
    let (far, near) = (rig.behind(SECRET, 0.0), rig.behind(SECRET, 60.0));
    rig.click(far);
    rig.type_text("abcd");
    rig.click(far);
    rig.owner.secret.borrow_mut().clear();
    rig.draw();
    rig.type_text("efgh");
    assert_eq!(rig.holds(SECRET), "efgh", "the field was emptied");
    rig.click(near);
    rig.type_text("w");
    assert_eq!(rig.holds(SECRET), "efghw");
}

#[gpui::test]
fn a_drag_selects_from_where_it_began(cx: &mut TestAppContext) {
    // From behind the text to before its third letter. In the password field the press goes
    // to the end and the drag selects by the distance it travels: two letters' width.
    let mut rig = Rig::holding(cx, "abcd");
    let before_c = rig.before_letter(2);
    for field in [PLAIN, SECRET] {
        let from = rig.behind(field, 0.0);
        let to = if field == PLAIN {
            before_c
        } else {
            rig.behind(field, 16.0)
        };
        rig.press(from, 1);
        rig.drag(to);
        rig.release(to, 1);
        rig.type_text("w");
        assert_eq!(rig.holds(field), "abw", "{field}");
    }
}

#[gpui::test]
fn a_click_left_of_the_last_one_in_an_unchanged_text_moves_the_caret(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abcd");
    let middle = rig.before_letter(2);
    let end = rig.behind(PLAIN, 0.0);
    rig.click(end);
    rig.click(middle);
    rig.type_text("w");
    assert_eq!(rig.holds(PLAIN), "abwcd");
}

#[gpui::test]
fn a_click_behind_the_text_of_a_field_that_was_left_goes_to_its_end(cx: &mut TestAppContext) {
    // The field is left for another one, and clicked again nearer to its text.
    let mut rig = Rig::holding(cx, "abcd");
    let (far, near) = (rig.behind(PLAIN, 0.0), rig.behind(PLAIN, 60.0));
    let other = rig.behind(SECRET, 0.0);
    rig.click(far);
    rig.click(other);
    rig.click(near);
    rig.type_text("w");
    assert_eq!(rig.holds(PLAIN), "abcdw");
}

#[gpui::test]
fn a_click_after_the_field_was_entered_by_keyboard_goes_to_its_end(cx: &mut TestAppContext) {
    // As above, but the field is being edited already when it is clicked.
    let mut rig = Rig::holding(cx, "abcd");
    let (far, near) = (rig.behind(PLAIN, 0.0), rig.behind(PLAIN, 60.0));
    rig.click(far);
    rig.focus(SECRET);
    rig.ask_for_selection(SECRET);
    rig.focus(PLAIN);
    rig.ask_for_selection(PLAIN);
    rig.click(near);
    rig.type_text("w");
    assert_eq!(rig.holds(PLAIN), "abcdw");
}

/// Twenty letters: its mask reaches further right than [`close_to_the_edge`].
const LONG: &str = "abcdefghijklmnopqrst";

/// A place in the password field 96 px from the window's left edge, on the mask of [`LONG`].
fn close_to_the_edge(rig: &mut Rig<'_>) -> Point<Pixels> {
    let bounds = rig.cx.debug_bounds(SECRET).expect("the field is drawn");
    let at = point(px(96.0), bounds.center().y);
    assert!(bounds.contains(&at), "the place is in the field");
    at
}

#[gpui::test]
fn a_click_in_a_long_password_near_the_windows_edge_goes_to_its_end(cx: &mut TestAppContext) {
    let mut rig = Rig::with_inset(cx, LONG, 8.0);
    let at = close_to_the_edge(&mut rig);
    rig.click(at);
    rig.type_text("w");
    assert_eq!(rig.holds(SECRET), format!("{LONG}w"));
}

#[gpui::test]
fn a_drag_in_a_long_password_near_the_windows_edge_selects_from_its_end(cx: &mut TestAppContext) {
    let mut rig = Rig::with_inset(cx, LONG, 8.0);
    let from = close_to_the_edge(&mut rig);
    let to = point(from.x - px(16.0), from.y);
    rig.press(from, 1);
    rig.drag(to);
    rig.release(to, 1);
    rig.type_text("w");
    assert_eq!(rig.holds(SECRET), "abcdefghijklmnopqrw");
}

#[gpui::test]
fn letters_typed_with_the_button_held_stay_in_order(cx: &mut TestAppContext) {
    // The pointer moves a little before the button is let go.
    let mut rig = Rig::with_inset(cx, "", 8.0);
    let at = close_to_the_edge(&mut rig);
    let moved = point(at.x + px(1.0), at.y);
    rig.press(at, 1);
    rig.type_text(LONG);
    rig.drag(moved);
    rig.release(moved, 1);
    rig.type_text("w");
    assert_eq!(rig.holds(SECRET), format!("{LONG}w"));
}

#[gpui::test]
fn a_selection_is_replaced_once_while_the_button_is_held(cx: &mut TestAppContext) {
    // Two letters are selected by a drag; the pointer moves a little between the two typed.
    let mut rig = Rig::holding(cx, "abcd");
    let before_c = rig.before_letter(2);
    for field in [PLAIN, SECRET] {
        let from = rig.behind(field, 0.0);
        let (to, moved) = if field == PLAIN {
            (before_c, point(before_c.x + px(1.0), before_c.y))
        } else {
            (rig.behind(field, 16.0), rig.behind(field, 15.0))
        };
        rig.press(from, 1);
        rig.drag(to);
        rig.type_text("x");
        assert_eq!(
            rig.holds(field),
            "abx",
            "{field}: the selection is replaced"
        );
        rig.drag(moved);
        rig.type_text("y");
        rig.release(moved, 1);
        assert_eq!(rig.holds(field), "abxy", "{field}");
    }
}

#[gpui::test]
fn a_letter_deleted_with_the_button_held_takes_no_other_with_it(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "abcd");
    let middle = rig.before_letter(2);
    let end = rig.behind(PLAIN, 0.0);
    rig.click(end);
    rig.press(middle, 1);
    rig.cx.simulate_keystrokes("backspace");
    rig.draw();
    assert_eq!(
        rig.holds(PLAIN),
        "acd",
        "the caret was after the second letter"
    );
    rig.type_text("w");
    rig.release(middle, 1);
    assert_eq!(rig.holds(PLAIN), "awcd");
}

#[gpui::test]
fn select_all_in_an_empty_field_loses_no_letter(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        rig.cx.simulate_keystrokes("cmd-a");
        rig.draw();
        rig.type_text("abcd");
        assert_eq!(rig.holds(field), "abcd", "{field}");
    }
}

#[gpui::test]
fn a_double_click_in_an_empty_field_loses_no_letter(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        rig.press(at, 2);
        rig.release(at, 2);
        rig.type_text("abcd");
        assert_eq!(rig.holds(field), "abcd", "{field}");
    }
}

#[gpui::test]
fn an_empty_field_entered_by_keyboard_loses_no_letter(cx: &mut TestAppContext) {
    // The edit begins with the first key, or when the platform asks for the selection.
    let mut rig = Rig::holding(cx, "");
    for (field, asked) in [(PLAIN, false), (SECRET, true)] {
        rig.focus(field);
        if asked {
            rig.ask_for_selection(field);
        }
        rig.type_text("abcd");
        assert_eq!(rig.holds(field), "abcd", "{field}");
    }
}

#[gpui::test]
fn a_paste_after_select_all_in_an_empty_field_stays(cx: &mut TestAppContext) {
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let at = rig.behind(field, 0.0);
        rig.click(at);
        rig.cx
            .update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ab".to_owned())));
        rig.cx.simulate_keystrokes("cmd-a cmd-v");
        rig.draw();
        rig.type_text("c");
        assert_eq!(rig.holds(field), "abc", "{field}");
        // And after an undo. An ordinary field takes its last letter back; a secure text
        // field keeps no history (Photon delta 9) and holds what it held.
        rig.cx.simulate_keystrokes("cmd-z");
        rig.draw();
        let held = if field == SECRET { "abc" } else { "ab" };
        assert_eq!(rig.holds(field), held, "{field}");
        rig.type_text("d");
        assert_eq!(rig.holds(field), format!("{held}d"), "{field}");
    }
}

/// The owner empties `field` while it is edited, as Escape does, and fills it again.
fn refill(cx: &mut TestAppContext, field: &'static str) {
    let mut rig = Rig::holding(cx, "Old");
    rig.focus(field);
    rig.type_text("x");
    assert_eq!(rig.holds(field), "Oldx", "it is edited");
    rig.owner_sets(field, "");
    rig.owner_sets(field, "Old");
    rig.type_text("z");
    assert_eq!(rig.holds(field), "Oldz");
}

#[gpui::test]
fn what_is_typed_after_a_cleared_field_was_refilled_follows_the_text(cx: &mut TestAppContext) {
    refill(cx, PLAIN);
}

#[gpui::test]
fn what_is_typed_after_a_cleared_password_was_refilled_follows_it(cx: &mut TestAppContext) {
    refill(cx, SECRET);
}

/// `field` is edited, with the caret before the third of its letters "abcd".
fn in_the_middle<'a>(cx: &'a mut TestAppContext, field: &'static str) -> Rig<'a> {
    let mut rig = Rig::holding(cx, "abcd");
    rig.focus(field);
    rig.ask_for_selection(field);
    rig.cx.simulate_keystrokes("left left");
    rig.draw();
    rig
}

fn replace_around_the_caret(cx: &mut TestAppContext, field: &'static str) {
    let mut rig = in_the_middle(cx, field);
    rig.owner_sets(field, "efgh");
    rig.type_text("w");
    assert_eq!(rig.holds(field), "efwgh");
}

#[gpui::test]
fn a_caret_in_the_middle_stays_there_when_the_owner_replaces_the_text(cx: &mut TestAppContext) {
    replace_around_the_caret(cx, PLAIN);
}

#[gpui::test]
fn a_caret_in_a_password_stays_there_when_the_owner_replaces_it(cx: &mut TestAppContext) {
    replace_around_the_caret(cx, SECRET);
}

/// `field` is pressed behind its text; the owner's value comes; the pointer moves on to before
/// the third letter (in the password field, two letters' width) and is let go.
fn replace_during_a_drag(cx: &mut TestAppContext, field: &'static str) {
    let mut rig = Rig::holding(cx, "abcd");
    let to = if field == PLAIN {
        rig.before_letter(2)
    } else {
        rig.behind(field, 16.0)
    };
    let from = rig.behind(field, 0.0);
    rig.press(from, 1);
    rig.owner_sets(field, "abcde");
    rig.drag(to);
    rig.release(to, 1);
    rig.type_text("w");
    assert_eq!(rig.holds(field), "abcdew");
}

#[gpui::test]
fn a_drag_ends_when_the_owner_replaces_the_text(cx: &mut TestAppContext) {
    replace_during_a_drag(cx, PLAIN);
}

#[gpui::test]
fn a_drag_ends_when_the_owner_replaces_the_password(cx: &mut TestAppContext) {
    replace_during_a_drag(cx, SECRET);
}

#[gpui::test]
fn an_owner_that_gives_back_what_is_typed_moves_nothing(cx: &mut TestAppContext) {
    // Every letter comes back as the field's value with the next frame. The caret stays in the
    // middle, and the last letter can still be taken back.
    let mut rig = in_the_middle(cx, PLAIN);
    for (letter, held) in [("x", "abxcd"), ("y", "abxycd")] {
        rig.type_text(letter);
        assert_eq!(rig.holds(PLAIN), held);
    }
    rig.cx.simulate_keystrokes("cmd-z");
    rig.draw();
    assert_eq!(rig.holds(PLAIN), "abxcd", "the history is kept");
}

#[gpui::test]
fn an_owner_that_gives_back_a_password_as_it_is_typed_moves_nothing(cx: &mut TestAppContext) {
    // As above, without a history: a secure text field keeps none (Photon delta 9).
    let mut rig = in_the_middle(cx, SECRET);
    for (letter, held) in [("x", "abxcd"), ("y", "abxycd")] {
        rig.type_text(letter);
        assert_eq!(rig.holds(SECRET), held);
    }
}

/// What the clipboard holds as text.
fn clipboard(rig: &mut Rig<'_>) -> Option<String> {
    rig.cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

#[gpui::test]
fn copy_and_cut_take_nothing_from_a_secure_text_field(cx: &mut TestAppContext) {
    // An ordinary field's selection goes to the clipboard, and Cut removes it. A secure text
    // field's does neither (Photon delta 9): the clipboard and the field stay as they were.
    let mut rig = Rig::holding(cx, "");
    for field in [PLAIN, SECRET] {
        let secure = field == SECRET;
        rig.focus(field);
        rig.type_text("abc");

        for (keys, left) in [("cmd-a cmd-c", "abc"), ("cmd-a cmd-x", "")] {
            rig.cx.update(|_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("before".to_owned()));
            });
            rig.cx.simulate_keystrokes(keys);
            rig.draw();
            let taken = if secure { "before" } else { "abc" };
            assert_eq!(
                clipboard(&mut rig).as_deref(),
                Some(taken),
                "{field}, {keys}"
            );
            let held = if secure { "abc" } else { left };
            assert_eq!(rig.holds(field), held, "{field}, {keys}");
        }
    }
}
