//! A field that has the focus looks the same whether its edit has begun or not (issue #427), in
//! a window of gpui's test platform (nothing is drawn on a screen).
//!
//! The edit begins when the platform's text input first asks the field for its selection or its
//! length, some time after the frame that shows the focus. The question asks for no frame, so
//! what that first frame draws can stay on screen.

use super::{FOCUS_HANDLES, INPUT_ENTITIES, Input, InputEntity, InputSize};
use gpui::prelude::*;
use gpui::{
    Bounds, Context, ElementId, EntityInputHandler, Modifiers, MouseButton, MouseDownEvent, Pixels,
    SharedString, TestAppContext, VisualTestContext, Window, div, point, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const FIELD: &str = "focus-test-field";
const CARET: &str = "focus-test-field-cursor";
/// The field's mark for its placeholder, with the words that are drawn.
const PLACEHOLDER: &str = "focus-test-field-placeholder:Email";

/// What the form's owner holds, how often a field told it anything, and how often the form was
/// built.
#[derive(Default)]
struct Owner {
    value: RefCell<String>,
    told: Cell<u32>,
    built: Cell<usize>,
}

/// One field with a placeholder. `with`: what else is set on it.
struct Form {
    owner: Rc<Owner>,
    size: InputSize,
    password: bool,
    with: fn(Input) -> Input,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.owner.built.set(self.owner.built.get() + 1);
        let tell = |owner: &Rc<Owner>| {
            let owner = Rc::clone(owner);
            move || owner.told.set(owner.told.get() + 1)
        };
        let (typed, changed, started, ended) = (
            Rc::clone(&self.owner),
            tell(&self.owner),
            tell(&self.owner),
            tell(&self.owner),
        );
        div().w(px(400.0)).child((self.with)(
            Input::new(FIELD)
                .size(self.size)
                .password(self.password)
                .placeholder("Email")
                .value(self.owner.value.borrow().clone())
                .on_text_change(move |text, _, _| {
                    typed.told.set(typed.told.get() + 1);
                    text.clone_into(&mut typed.value.borrow_mut());
                })
                .on_change(move |_, _, _| changed())
                .on_edit_start(move |_, _| started())
                .on_edit_end(move |_, _, _| ended()),
        ))
    }
}

/// How the field is drawn: whether its text is the one asked about, and where it and its caret
/// are.
#[derive(Debug, PartialEq)]
struct Look {
    is_the_text: bool,
    field: Bounds<Pixels>,
    caret: Option<Bounds<Pixels>>,
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    owner: Rc<Owner>,
}

impl<'a> Rig<'a> {
    /// The form in an active window, drawn, its field holding `value` and without the focus.
    fn new(cx: &'a mut TestAppContext, value: &str, size: InputSize, password: bool) -> Self {
        Self::with(cx, value, size, password, |input| input)
    }

    /// The same, with something more set on the field.
    fn with(
        cx: &'a mut TestAppContext,
        value: &str,
        size: InputSize,
        password: bool,
        with: fn(Input) -> Input,
    ) -> Self {
        let owner = Rc::new(Owner {
            value: RefCell::new(value.to_owned()),
            ..Owner::default()
        });
        let held = Rc::clone(&owner);
        let (_, cx) = cx.add_window_view(|_, _| Form {
            owner: held,
            size,
            password,
            with,
        });
        cx.update(|window, _| window.activate_window());
        let mut rig = Rig { cx, owner };
        rig.draw();
        rig
    }

    /// Another frame, as when anything in the window changed.
    fn draw(&mut self) {
        self.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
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

    /// The field gets the focus without a click, as from Tab or its owner, and one frame shows it.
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
        assert!(!self.is_edited(), "no edit has begun yet");
    }

    fn is_edited(&self) -> bool {
        let entity = self.entity();
        self.cx
            .read(|cx| entity.read(cx).edit_state.borrow().editing)
    }

    /// The platform asks for the selection, and for nothing else. No frame is drawn here.
    fn ask_for_selection(&mut self) {
        let entity = self.entity();
        self.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                EntityInputHandler::selected_text_range(input, false, window, cx)
            })
        });
        self.cx.run_until_parked();
        assert!(self.is_edited(), "the question begins the edit");
    }

    /// The same with the text's length.
    fn ask_for_length(&mut self) {
        let entity = self.entity();
        self.cx.update(|window, cx| {
            entity.update(cx, |input, cx| {
                EntityInputHandler::text_length_utf16(input, window, cx)
            })
        });
        self.cx.run_until_parked();
        assert!(self.is_edited(), "the question begins the edit");
    }

    /// Whether the last frame drew the placeholder's words.
    fn draws_the_placeholder(&mut self) -> bool {
        self.cx.debug_bounds(PLACEHOLDER).is_some()
    }

    /// How the last frame drew the field. `text`: what is asked about, as it is painted (a
    /// password field's mask).
    fn look(&mut self, text: &str) -> Look {
        let entity = self.entity();
        let is_the_text = self
            .cx
            .read(|cx| entity.read(cx).text_place_of(text).is_some());
        Look {
            is_the_text,
            field: self.cx.debug_bounds(FIELD).expect("the field is drawn"),
            caret: self.cx.debug_bounds(CARET),
        }
    }
}

/// An empty field gets the focus. That frame draws the caret and no placeholder, and so does the
/// next one, after `ask`, which itself asks for none.
fn the_first_frame_is_the_look(
    cx: &mut TestAppContext,
    password: bool,
    ask: impl FnOnce(&mut Rig<'_>),
) {
    let mut rig = Rig::new(cx, "", InputSize::Md, password);
    assert_eq!(rig.look("").caret, None, "no caret without the focus");
    rig.focus();
    let first = rig.look("");
    assert!(!rig.draws_the_placeholder(), "the placeholder went");
    assert!(first.is_the_text, "the placeholder is not drawn as a text");
    assert!(first.caret.is_some(), "the caret is drawn");

    let built = rig.owner.built.get();
    ask(&mut rig);
    assert_eq!(rig.owner.built.get(), built, "a question asks for no frame");
    rig.draw();
    assert_eq!(rig.look(""), first, "the next frame draws the same");
}

#[gpui::test]
fn an_empty_field_with_the_focus_looks_the_same_once_asked_for_its_selection(
    cx: &mut TestAppContext,
) {
    the_first_frame_is_the_look(cx, false, |rig| rig.ask_for_selection());
}

#[gpui::test]
fn an_empty_field_with_the_focus_looks_the_same_once_asked_for_its_length(cx: &mut TestAppContext) {
    the_first_frame_is_the_look(cx, false, |rig| rig.ask_for_length());
}

#[gpui::test]
fn an_empty_password_field_with_the_focus_looks_the_same_once_asked(cx: &mut TestAppContext) {
    the_first_frame_is_the_look(cx, true, |rig| rig.ask_for_length());
}

/// An empty field that cannot be typed in, or not now, draws its placeholder.
fn the_placeholder_stays(cx: &mut TestAppContext, with: fn(Input) -> Input, focus: bool) {
    let mut rig = Rig::with(cx, "", InputSize::Md, false, with);
    if focus {
        rig.focus();
    }
    assert!(rig.draws_the_placeholder());
    assert_eq!(rig.look("").caret, None, "and no caret");
}

#[gpui::test]
fn an_empty_field_without_the_focus_draws_its_placeholder(cx: &mut TestAppContext) {
    the_placeholder_stays(cx, |input| input, false);
}

#[gpui::test]
fn an_empty_disabled_field_draws_its_placeholder(cx: &mut TestAppContext) {
    the_placeholder_stays(cx, |input| input.disabled(true), false);
}

#[gpui::test]
fn an_empty_read_only_field_draws_its_placeholder_with_the_focus_too(cx: &mut TestAppContext) {
    the_placeholder_stays(cx, |input| input.readonly(true), true);
}

/// A field that holds a text gets the focus: the caret is drawn at the text's end from the first
/// frame, where the edit puts it.
fn the_caret_begins_at_the_end(cx: &mut TestAppContext, password: bool) {
    let mut rig = Rig::new(cx, "abcd", InputSize::Md, password);
    rig.focus();
    let caret = |rig: &mut Rig<'_>| rig.look("").caret.expect("the caret is drawn").left();
    let first = caret(&mut rig);
    rig.ask_for_selection();
    rig.draw();
    assert_eq!(first, caret(&mut rig));
}

#[gpui::test]
fn the_caret_is_at_the_end_from_the_first_frame(cx: &mut TestAppContext) {
    the_caret_begins_at_the_end(cx, false);
}

#[gpui::test]
fn the_caret_is_at_a_passwords_end_from_the_first_frame(cx: &mut TestAppContext) {
    the_caret_begins_at_the_end(cx, true);
}

#[gpui::test]
fn an_edit_that_ends_with_the_focus_still_there_brings_no_placeholder(cx: &mut TestAppContext) {
    // A press beside the field ends the edit; nothing else there takes the focus.
    let mut rig = Rig::new(cx, "", InputSize::Md, false);
    rig.focus();
    rig.ask_for_selection();
    rig.draw();
    let edited = rig.look("");
    let beside = edited.field.bottom() + px(40.0);
    rig.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(10.0), beside),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    rig.draw();
    assert!(!rig.is_edited(), "the press ended the edit");
    assert_eq!(rig.look(""), edited);
}

/// The height of a field of `size`, in a window whose text is `rem` pixels high: with its
/// placeholder and no focus, with the focus before and after its edit began, and with a letter.
fn the_height_stays(cx: &mut TestAppContext, size: InputSize, rem: f32) {
    let mut rig = Rig::new(cx, "", size, false);
    rig.cx.update(|window, _| window.set_rem_size(px(rem)));
    rig.draw();
    let mut heights = vec![rig.look("").field.size.height];
    rig.focus();
    heights.push(rig.look("").field.size.height);
    rig.ask_for_selection();
    rig.draw();
    heights.push(rig.look("").field.size.height);
    rig.cx.simulate_input("a");
    rig.draw();
    assert_eq!(*rig.owner.value.borrow(), "a");
    heights.push(rig.look("a").field.size.height);
    assert!(
        heights.iter().all(|height| *height == heights[0]),
        "without the focus, with it, edited, with a letter: {heights:?}"
    );
}

#[gpui::test]
fn a_field_is_as_high_with_the_focus_as_without(cx: &mut TestAppContext) {
    the_height_stays(cx, InputSize::Md, 16.0);
}

#[gpui::test]
fn a_small_field_is_as_high_with_the_focus_as_without(cx: &mut TestAppContext) {
    the_height_stays(cx, InputSize::Sm, 16.0);
}

#[gpui::test]
fn a_large_field_is_as_high_with_the_focus_as_without(cx: &mut TestAppContext) {
    the_height_stays(cx, InputSize::Lg, 16.0);
}

#[gpui::test]
fn a_field_with_a_larger_text_is_as_high_with_the_focus_as_without(cx: &mut TestAppContext) {
    // As on a TV. The caret does not grow with the text.
    the_height_stays(cx, InputSize::Md, 32.0);
}

#[gpui::test]
fn the_focus_and_the_questions_tell_the_owner_nothing_and_the_window_rests(
    cx: &mut TestAppContext,
) {
    let mut rig = Rig::new(cx, "abcd", InputSize::Md, false);
    rig.focus();
    let built = rig.owner.built.get();
    rig.ask_for_selection();
    rig.ask_for_length();
    assert_eq!(rig.owner.built.get(), built, "no frame is asked for");
    // Nor does a frame ask for another one: each `draw` builds the form once.
    rig.draw();
    let one = rig.owner.built.get() - built;
    for _ in 0..3 {
        rig.draw();
    }
    assert_eq!(rig.owner.built.get() - built, 4 * one);
    assert!(one <= 2, "one frame was asked for, {one} were drawn");
    assert_eq!(rig.owner.told.get(), 0, "no key was typed");
    assert_eq!(*rig.owner.value.borrow(), "abcd");
}
