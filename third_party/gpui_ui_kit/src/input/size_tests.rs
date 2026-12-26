//! The size of a field's text, when its owner sets one (Photon delta 17, issue #391), and a
//! placeholder that is too long, in a window of gpui's test platform (nothing is drawn on a screen;
//! every letter is equally wide there).

use super::{FOCUS_HANDLES, Input, InputSize};
use crate::accessibility::AccessibilityTree;
use gpui::prelude::*;
use gpui::{
    Context, ElementId, Pixels, SharedString, TestAppContext, TextLayout, VisualTestContext,
    Window, div, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const FIELD: &str = "size-test-field";
const CARET: &str = "size-test-field-cursor";
/// Ten letters.
const TEN: &str = "abcdefghij";
/// The usual text size of a medium field, and 135 % of it.
const USUAL: f32 = 14.0;
const LARGEST: f32 = 18.9;

thread_local! {
    static HINT: RefCell<Option<TextLayout>> = const { RefCell::new(None) };
}

/// The field draws its placeholder with this layout.
pub(super) fn note_hint(layout: &TextLayout) {
    HINT.with(|held| held.replace(Some(layout.clone())));
}

/// What the owner sets.
#[derive(Clone, Copy)]
struct Look {
    size: InputSize,
    text: Option<f32>,
    password: bool,
    multiline: bool,
    hint: &'static str,
}

const LOOK: Look = Look {
    size: InputSize::Md,
    text: None,
    password: false,
    multiline: false,
    hint: "Email",
};

struct Form {
    look: Rc<Cell<Look>>,
    value: Rc<RefCell<String>>,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let look = self.look.get();
        div().w(px(400.0)).child(
            Input::new(FIELD)
                .size(look.size)
                .when_some(look.text.map(px), Input::text_size)
                .password(look.password)
                .multiline(look.multiline)
                .placeholder(look.hint)
                .value(self.value.borrow().clone()),
        )
    }
}

/// How large the field and its caret are drawn, and how wide ten letters are.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    field: Pixels,
    caret: Pixels,
    ten: Pixels,
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    look: Rc<Cell<Look>>,
    value: Rc<RefCell<String>>,
}

impl<'a> Rig<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| cx.set_global(AccessibilityTree::new()));
        let look = Rc::new(Cell::new(LOOK));
        let value = Rc::new(RefCell::new(String::new()));
        let form = Form {
            look: Rc::clone(&look),
            value: Rc::clone(&value),
        };
        let (_, cx) = cx.add_window_view(|_, _| form);
        cx.update(|window, _| window.activate_window());
        Rig { cx, look, value }
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
    }

    fn shows(&mut self, look: Look, value: &str) {
        self.look.set(look);
        value.clone_into(&mut self.value.borrow_mut());
        self.draw();
    }

    fn height(&mut self) -> Pixels {
        let field = self.cx.debug_bounds(FIELD).expect("the field is drawn");
        field.size.height
    }

    /// The field with ten letters and the focus, which goes again.
    fn drawn(&mut self, look: Look) -> Drawn {
        self.shows(look, TEN);
        let handle = FOCUS_HANDLES
            .with(|handles| {
                let id = ElementId::Name(SharedString::from(FIELD));
                handles.borrow().get(&id).cloned()
            })
            .expect("the field is drawn");
        self.cx.update(|window, cx| window.focus(&handle, cx));
        self.draw();
        let carets = ["home", "end"].map(|key| {
            self.cx.simulate_keystrokes(key);
            self.draw();
            self.cx.debug_bounds(CARET).expect("the caret is drawn")
        });
        let field = self.height();
        self.cx.update(|window, cx| window.blur(cx));
        self.draw();
        assert_eq!(self.height(), field, "as high without the focus");
        Drawn {
            field,
            caret: carets[1].size.height,
            ten: carets[1].left() - carets[0].left(),
        }
    }

    /// The placeholder as it is drawn, and how high the empty field is.
    fn hint(&mut self, look: Look) -> (String, Pixels) {
        HINT.with(|held| held.replace(None));
        self.shows(look, "");
        let height = self.height();
        let drawn = HINT.with(|held| held.borrow().as_ref().map(TextLayout::text));
        (drawn.unwrap_or_default(), height)
    }
}

fn near(one: Pixels, other: f32) -> bool {
    (one - px(other)).abs() <= px(0.51)
}

/// `one` is as wide as `other` with letters 135 % as large. Widths are drawn in whole pixels.
fn grown(one: Pixels, other: Pixels) -> bool {
    (one - other * (LARGEST / USUAL)).abs() < px(1.01)
}

#[gpui::test]
fn without_a_text_size_a_field_is_as_large_as_ever(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    // The kit is for other apps too: these are its sizes before the property was there.
    for (size, field, caret) in [
        (InputSize::Xs, 25.5, 14.0),
        (InputSize::Sm, 29.5, 14.0),
        (InputSize::Md, 40.5, 20.0),
        (InputSize::Lg, 52.0, 24.0),
    ] {
        let look = Look { size, ..LOOK };
        let drawn = rig.drawn(look);
        assert_eq!(drawn.field, px(field), "{size:?}");
        assert_eq!(drawn.caret, px(caret), "{size:?}");
        assert_eq!(rig.hint(look), ("Email".to_owned(), px(field)), "{size:?}");
    }
    // Its text follows the window's rem, and its caret does not.
    let usual = rig.drawn(LOOK);
    rig.cx.update(|window, _| window.set_rem_size(px(21.6)));
    let larger = rig.drawn(LOOK);
    assert!(grown(larger.ten, usual.ten), "{usual:?}, {larger:?}");
    assert!(near(larger.field, 48.5), "{larger:?}");
    assert_eq!(larger.caret, px(20.0));
}

#[gpui::test]
fn the_usual_text_size_changes_nothing(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    for (size, text) in [
        (InputSize::Xs, 12.0),
        (InputSize::Sm, 12.0),
        (InputSize::Md, 14.0),
        (InputSize::Lg, 16.0),
    ] {
        let without = Look { size, ..LOOK };
        let with = Look {
            text: Some(text),
            ..without
        };
        assert_eq!(rig.drawn(with), rig.drawn(without), "{size:?}");
        assert_eq!(rig.hint(with), rig.hint(without), "{size:?}");
    }
}

#[gpui::test]
fn the_text_the_dots_the_line_and_the_caret_have_the_text_size(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    for password in [false, true] {
        let usual = Look { password, ..LOOK };
        let large = Look {
            text: Some(LARGEST),
            ..usual
        };
        let (before, after) = (rig.drawn(usual), rig.drawn(large));
        assert!(
            grown(after.ten, before.ten),
            "{password}: {before:?}, {after:?}"
        );
        assert!(near(after.caret, 27.0), "{password}: {after:?}");
        // The line, and the padding and the border as before.
        assert!(near(after.field, 48.5), "{password}: {after:?}");
        // The setting changes while the field is there.
        assert_eq!(rig.drawn(usual), before, "{password}: and back");
    }
}

#[gpui::test]
fn the_text_size_is_not_taken_times_the_windows_rem(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let look = Look {
        text: Some(LARGEST),
        ..LOOK
    };
    let before = rig.drawn(look);
    rig.cx.update(|window, _| window.set_rem_size(px(21.6)));
    let after = rig.drawn(look);
    assert_eq!(after, before);
}

#[gpui::test]
fn the_placeholder_has_the_text_size(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let look = Look {
        text: Some(LARGEST),
        ..LOOK
    };
    let (_, height) = rig.hint(look);
    assert!(near(height, 48.5), "{height:?}");
    assert_eq!(rig.drawn(look).field, height, "as high as with a text");
}

#[gpui::test]
fn a_placeholder_that_is_too_long_ends_in_an_ellipsis(cx: &mut TestAppContext) {
    const LONG: &str = "Install default (a name that is much longer than the field it stands in, \
                        and a few words more)";
    let mut rig = Rig::new(cx);
    for text in [None, Some(LARGEST)] {
        let look = Look { text, ..LOOK };
        let (short, one_line) = rig.hint(look);
        assert_eq!(short, "Email");
        let (drawn, height) = rig.hint(Look { hint: LONG, ..look });
        assert_eq!(height, one_line, "{text:?}: one line");
        let whole = drawn.strip_suffix('…');
        let whole = whole.unwrap_or_else(|| panic!("{text:?}: it ends in an ellipsis: {drawn:?}"));
        assert!(LONG.starts_with(whole) && whole.len() > 20, "{drawn:?}");
        // It is the name of a field without a label, and that is all of it.
        let label = rig.cx.read(|cx| {
            let id = ElementId::Name(SharedString::from(FIELD));
            let node = cx.global::<AccessibilityTree>().get(&id);
            node.expect("the field is registered").label.clone()
        });
        assert_eq!(label, LONG);
    }
}

#[gpui::test]
fn a_field_of_several_lines_has_the_text_size(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let usual = Look {
        multiline: true,
        ..LOOK
    };
    rig.shows(usual, TEN);
    assert_eq!(rig.height(), px(58.0));
    let large = Look {
        text: Some(LARGEST),
        ..usual
    };
    rig.shows(large, TEN);
    assert!(near(rig.height(), 72.0), "{:?}", rig.height());
    rig.shows(large, "one\ntwo\nthree");
    let three = rig.height();
    assert!(near(three, 3.0 * 27.0 + 18.0), "{three:?}");
}
