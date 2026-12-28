//! A field that closes, in a window of gpui's test platform (nothing is drawn on a screen).

use super::super::{EDIT_STATES, INPUT_ENTITIES, Input, InputEntity, secure_text_input};
use super::{close_input_edit, continues};
use gpui::prelude::*;
use gpui::{
    Bounds, Context, ElementId, FocusHandle, Pixels, SharedString, TestAppContext,
    VisualTestContext, Window, div,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const NAME: &str = "close-test-name";
const SECRET: &str = "close-test-secret";

/// What the form's owner holds: each field's value, written on every change, and how often
/// the name field's edit was committed.
#[derive(Default)]
struct Owner {
    name: RefCell<String>,
    secret: RefCell<String>,
    commits: Cell<u32>,
}

/// A form with an ordinary field and a secure one, which its owner shows or not, and a place
/// for focus to go that is always there.
struct Form {
    shown: bool,
    owner: Rc<Owner>,
    name: FocusHandle,
    secret: FocusHandle,
    elsewhere: FocusHandle,
}

impl gpui::Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let elsewhere = div().track_focus(&self.elsewhere).child("elsewhere");
        if !self.shown {
            return div().child(elsewhere);
        }
        let (name, secret, commits) = (
            Rc::clone(&self.owner),
            Rc::clone(&self.owner),
            Rc::clone(&self.owner),
        );
        div()
            .child(
                Input::new(NAME)
                    .focus_handle(self.name.clone())
                    .value(self.owner.name.borrow().clone())
                    .on_text_change(move |text, _, _| text.clone_into(&mut name.name.borrow_mut()))
                    .on_change(move |_, _, _| commits.commits.set(commits.commits.get() + 1)),
            )
            .child(
                Input::new(SECRET)
                    .focus_handle(self.secret.clone())
                    .value(self.owner.secret.borrow().clone())
                    .password(true)
                    .on_text_change(move |text, _, _| {
                        text.clone_into(&mut secret.secret.borrow_mut());
                    }),
            )
            .child(elsewhere)
    }
}

struct Rig<'a> {
    cx: &'a mut VisualTestContext,
    form: gpui::Entity<Form>,
    owner: Rc<Owner>,
}

impl<'a> Rig<'a> {
    /// The form in an active window, drawn.
    fn new(cx: &'a mut TestAppContext) -> Self {
        let owner = Rc::new(Owner::default());
        let held = Rc::clone(&owner);
        let (form, cx) = cx.add_window_view(|_, cx| Form {
            shown: true,
            owner: held,
            name: cx.focus_handle(),
            secret: cx.focus_handle(),
            elsewhere: cx.focus_handle(),
        });
        cx.update(|window, _| window.activate_window());
        let mut rig = Rig { cx, form, owner };
        rig.draw();
        rig
    }

    fn draw(&mut self) {
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// Give focus to the field or place `pick` names, and draw.
    fn focus(&mut self, pick: fn(&Form) -> &FocusHandle) {
        let form = self.form.clone();
        self.cx
            .update(|window, cx| pick(form.read(cx)).clone().focus(window, cx));
        self.draw();
    }

    /// Type into the focused field, through the handler the window installed for it.
    fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.draw();
    }

    /// The owner shows or hides the form, after `first` (in the same update), and a frame is
    /// drawn.
    fn show(
        &mut self,
        shown: bool,
        first: impl FnOnce(&mut Form, &mut Window, &mut Context<Form>),
    ) {
        let form = self.form.clone();
        self.cx.update(|window, cx| {
            form.update(cx, |form, cx| {
                first(form, window, cx);
                form.shown = shown;
                cx.notify();
            });
        });
        self.draw();
    }

    /// Where the caret of the field `id` is drawn, or else its selection.
    fn drawn(&mut self, id: &str) -> (Option<Bounds<Pixels>>, Option<Bounds<Pixels>>) {
        // `debug_bounds` takes a name that lives as long as the program.
        let mut find = |part: &str| self.cx.debug_bounds(format!("{id}-{part}").leak());
        (find("cursor"), find("selection"))
    }

    /// The caret's place is kept for the field `id`, for when the window is back.
    fn has_rest(&self, id: &'static str) -> bool {
        EDIT_STATES.with(|states| {
            states
                .borrow()
                .get(&ElementId::Name(SharedString::from(id)))
                .is_some_and(|state| state.borrow().has_rest())
        })
    }

    /// The edit kept for the field `id`: whether one is open, and its text.
    fn kept(&self, id: &'static str) -> (bool, String) {
        EDIT_STATES.with(|states| {
            states
                .borrow()
                .get(&ElementId::Name(SharedString::from(id)))
                .map(|state| {
                    let state = state.borrow();
                    (state.editing, state.text.clone())
                })
                .unwrap_or_default()
        })
    }
}

#[test]
fn only_an_ordinary_field_that_kept_focus_and_its_value_continues_its_edit() {
    assert!(continues(false, true, true));
    assert!(!continues(true, true, true), "a secure field never does");
    assert!(!continues(false, false, true), "focus went elsewhere");
    assert!(
        !continues(false, true, false),
        "the owner changed the value"
    );
}

#[gpui::test]
fn a_field_that_comes_back_with_another_value_starts_from_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("first");
    assert_eq!(rig.kept(NAME), (true, "first".to_owned()));

    // The form goes away as its owner takes the value back (a form that was submitted).
    let owner = Rc::clone(&rig.owner);
    rig.show(false, |_, _, _| owner.name.borrow_mut().clear());
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.kept(NAME), (false, String::new()), "the edit ended");

    rig.type_text("x");
    assert_eq!(*rig.owner.name.borrow(), "x");
}

#[gpui::test]
fn a_secure_field_keeps_nothing_once_it_is_not_drawn(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("made-up");
    assert_eq!(rig.kept(SECRET), (true, "made-up".to_owned()));

    // It goes away with focus on it, and its owner keeps the value it gave.
    rig.show(false, |_, _, _| {});
    assert_eq!(rig.kept(SECRET), (false, String::new()));

    // The field drawn next under the same name starts from its owner's value.
    rig.owner.secret.borrow_mut().clear();
    rig.show(true, |_, _, _| {});
    rig.type_text("x");
    assert_eq!(*rig.owner.secret.borrow(), "x");
}

#[gpui::test]
fn a_secure_field_that_never_had_focus_keeps_nothing_once_it_is_not_drawn(cx: &mut TestAppContext) {
    // Its text was written with focus elsewhere (as an assistive app writes it), so no loss
    // of focus tells of its going: the last frame that drew it does.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.elsewhere);
    let secret = entity(SECRET);
    rig.cx.update(|window, cx| {
        secret.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(input, None, "made-up", window, cx);
        });
    });
    drop(secret);
    assert_eq!(rig.kept(SECRET), (true, "made-up".to_owned()));

    // Its owner keeps the value it gave and stops drawing the form.
    rig.show(false, |_, _, _| {});
    rig.draw();
    assert_eq!(rig.kept(SECRET), (false, String::new()));
}

#[gpui::test]
fn a_secure_field_keeps_nothing_when_focus_moves_as_it_goes(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("made-up");

    // A press elsewhere takes focus and removes the form before the next frame.
    rig.show(false, |form, window, cx| {
        form.elsewhere.clone().focus(window, cx)
    });
    assert_eq!(rig.kept(SECRET), (false, String::new()));
}

#[gpui::test]
fn a_secure_field_keeps_nothing_in_a_window_that_is_not_active(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("made-up");
    rig.cx.deactivate_window();
    rig.draw();
    assert!(
        rig.has_rest(SECRET),
        "the caret's place, for when it is back"
    );

    rig.show(false, |_, _, _| {});
    assert_eq!(rig.kept(SECRET), (false, String::new()));
    assert!(!rig.has_rest(SECRET));
}

/// A form that closes while the window is away, and is there again with a text as long as the
/// one before: the caret is at the end of a text the person has not been in.
#[gpui::test]
fn the_carets_place_goes_with_the_form(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    for (id, pick, value) in [
        (
            NAME,
            (|form| &form.name) as fn(&Form) -> &FocusHandle,
            (|owner| &owner.name) as fn(&Owner) -> &RefCell<String>,
        ),
        (SECRET, |form| &form.secret, |owner| &owner.secret),
    ] {
        rig.focus(pick);
        rig.type_text("abc");
        rig.cx.simulate_keystrokes("left left");
        rig.draw();
        rig.cx.deactivate_window();
        rig.draw();
        assert!(rig.has_rest(id));

        rig.show(false, |_, _, _| {});
        let owner = Rc::clone(&rig.owner);
        rig.show(true, |_, _, _| {
            "new".clone_into(&mut value(&owner).borrow_mut())
        });
        assert!(!rig.has_rest(id));
        rig.cx.update(|window, _| window.activate_window());
        rig.draw();
        rig.type_text("x");
        assert_eq!(*value(&rig.owner).borrow(), "newx");
    }
}

/// Leave the window and come back, each with a frame.
fn leave_and_return(rig: &mut Rig<'_>) {
    rig.cx.deactivate_window();
    rig.draw();
    rig.cx.update(|window, _| window.activate_window());
    rig.draw();
}

/// Another tab or window, and back (#385): the person types on where the caret was.
#[gpui::test]
fn the_caret_is_where_it_was_after_the_window_was_left(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    for (id, pick, value) in [
        (
            NAME,
            (|form| &form.name) as fn(&Form) -> &FocusHandle,
            (|owner| &owner.name) as fn(&Owner) -> &RefCell<String>,
        ),
        (SECRET, |form| &form.secret, |owner| &owner.secret),
    ] {
        rig.focus(pick);
        rig.type_text("abcdef");
        let at_the_end = rig.drawn(id);
        rig.cx.simulate_keystrokes("left left left");
        rig.draw();
        let before = rig.drawn(id);
        assert!(before.0.is_some() && before != at_the_end);
        leave_and_return(&mut rig);
        assert_eq!(rig.drawn(id), before, "the caret is drawn there");
        rig.type_text("x");
        assert_eq!(*value(&rig.owner).borrow(), "abcxdef");
        // By a key too, and twice in a row with nothing typed between.
        leave_and_return(&mut rig);
        leave_and_return(&mut rig);
        rig.cx.simulate_keystrokes("backspace");
        rig.draw();
        assert_eq!(*value(&rig.owner).borrow(), "abcdef");
        // A selection is there again, in sight, and the next letter takes its place.
        rig.cx.simulate_keystrokes("shift-right shift-right");
        rig.draw();
        let before = rig.drawn(id);
        assert!(before.0.is_none() && before.1.is_some());
        leave_and_return(&mut rig);
        assert_eq!(rig.drawn(id), before, "the selection is drawn");
        rig.type_text("y");
        assert_eq!(*value(&rig.owner).borrow(), "abcyf");
    }
}

/// The place is the window's leaving only: a field that lost the focus to another one begins at its
/// end, and so does one whose owner gave it a text of another length meanwhile.
#[gpui::test]
fn the_caret_is_at_the_end_after_the_focus_was_elsewhere(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let into_the_middle = |rig: &mut Rig<'_>| {
        rig.focus(|form| &form.name);
        rig.cx.simulate_keystrokes("left left");
        rig.draw();
    };
    rig.focus(|form| &form.name);
    rig.type_text("abcd");
    into_the_middle(&mut rig);
    rig.focus(|form| &form.elsewhere);
    rig.focus(|form| &form.name);
    rig.type_text("1");
    assert_eq!(*rig.owner.name.borrow(), "abcd1");

    // The focus goes elsewhere while the window is away, and comes back to the field later.
    into_the_middle(&mut rig);
    rig.cx.deactivate_window();
    rig.draw();
    rig.focus(|form| &form.elsewhere);
    rig.cx.update(|window, _| window.activate_window());
    rig.draw();
    rig.focus(|form| &form.name);
    rig.type_text("2");
    assert_eq!(*rig.owner.name.borrow(), "abcd12");

    into_the_middle(&mut rig);
    rig.cx.deactivate_window();
    rig.draw();
    let owner = Rc::clone(&rig.owner);
    rig.show(true, |_, _, _| {
        "new".clone_into(&mut owner.name.borrow_mut())
    });
    assert!(!rig.has_rest(NAME), "a text of another length");
    rig.cx.update(|window, _| window.activate_window());
    rig.draw();
    rig.type_text("3");
    assert_eq!(*rig.owner.name.borrow(), "new3");

    // A sign-in that empties its password while the window is away.
    rig.focus(|form| &form.secret);
    rig.type_text("made-up");
    rig.cx.deactivate_window();
    rig.draw();
    assert!(rig.has_rest(SECRET));
    let owner = Rc::clone(&rig.owner);
    rig.show(true, |_, _, _| owner.secret.borrow_mut().clear());
    assert!(!rig.has_rest(SECRET));
}

#[gpui::test]
fn an_ordinary_field_that_lost_focus_while_away_starts_from_its_value(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("first");

    rig.show(false, |form, window, cx| {
        form.elsewhere.clone().focus(window, cx)
    });
    assert_eq!(rig.kept(NAME), (false, String::new()), "the edit ended");
}

#[gpui::test]
fn a_field_scrolled_away_and_back_continues_its_edit(cx: &mut TestAppContext) {
    // Not drawn for a frame, focus still on it, the same value from its owner: as before.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("first");

    rig.show(false, |_, _, _| {});
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.kept(NAME), (true, "first".to_owned()));
    rig.type_text("!");
    assert_eq!(*rig.owner.name.borrow(), "first!");
}

#[gpui::test]
fn a_field_that_came_back_commits_when_focus_leaves_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("first");
    rig.show(false, |_, _, _| {});
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.owner.commits.get(), 0);

    rig.focus(|form| &form.elsewhere);
    assert_eq!(
        rig.owner.commits.get(),
        1,
        "the edit was committed to its owner"
    );
    assert_eq!(rig.kept(NAME), (false, String::new()));
}

#[gpui::test]
fn a_form_that_stays_takes_its_owners_new_value(cx: &mut TestAppContext) {
    // The owner empties the secure field while the form is shown (a refused sign-in).
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("made-up");
    let owner = Rc::clone(&rig.owner);
    rig.show(true, |_, _, _| owner.secret.borrow_mut().clear());
    assert_eq!(rig.kept(SECRET), (true, String::new()));
    rig.type_text("x");
    assert_eq!(*rig.owner.secret.borrow(), "x");
}

/// The entity that draws the field `id`.
fn entity(id: &'static str) -> gpui::Entity<InputEntity> {
    INPUT_ENTITIES
        .with(|entities| {
            entities
                .borrow()
                .get(&ElementId::Name(SharedString::from(id)))
                .and_then(gpui::WeakEntity::upgrade)
        })
        .expect("the field is drawn")
}

#[gpui::test]
fn a_field_that_is_only_redrawn_keeps_its_edit(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("ab");
    let drawing = (entity(NAME), entity(SECRET));
    for _ in 0..3 {
        rig.show(true, |_, _, _| {});
    }
    assert_eq!(
        drawing,
        (entity(NAME), entity(SECRET)),
        "the same entities draw them"
    );
    assert_eq!(rig.kept(SECRET), (true, "ab".to_owned()));
    rig.type_text("c");
    assert_eq!(*rig.owner.secret.borrow(), "abc");
}

#[gpui::test]
fn a_new_entity_for_a_field_still_on_screen_keeps_its_edit(cx: &mut TestAppContext) {
    // The field is drawn in every frame, but by another entity from one frame on.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("ab");
    let first = entity(SECRET);
    INPUT_ENTITIES.with(|entities| {
        entities
            .borrow_mut()
            .remove(&ElementId::Name(SharedString::from(SECRET)))
    });
    rig.show(true, |_, _, _| {});
    assert_ne!(first, entity(SECRET), "another entity draws it");
    drop(first);
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.kept(SECRET), (true, "ab".to_owned()));
    rig.type_text("c");
    assert_eq!(*rig.owner.secret.borrow(), "abc");
}

#[gpui::test]
fn focus_from_field_to_field_commits_each_and_keeps_what_they_hold(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("n1");
    rig.focus(|form| &form.secret);
    assert_eq!(rig.owner.commits.get(), 1);
    assert_eq!(rig.kept(NAME), (false, String::new()));
    rig.type_text("s1");
    rig.focus(|form| &form.name);
    assert_eq!(rig.kept(SECRET), (false, String::new()));
    rig.type_text("!");
    assert_eq!(*rig.owner.name.borrow(), "n1!");
    assert_eq!(*rig.owner.secret.borrow(), "s1");
}

#[gpui::test]
fn a_value_written_by_an_assistive_app_reaches_the_owner(cx: &mut TestAppContext) {
    // As a password manager fills a field: the focused one, and one without focus.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    rig.type_text("old");
    let (secret, name) = (entity(SECRET), entity(NAME));
    rig.cx.update(|window, cx| {
        secret.update(cx, |input, cx| {
            input.apply_accessibility_write("filled", true, window, cx);
        });
        name.update(cx, |input, cx| {
            input.apply_accessibility_write("someone", true, window, cx);
        });
    });
    rig.draw();
    assert_eq!(*rig.owner.secret.borrow(), "filled");
    assert_eq!(*rig.owner.name.borrow(), "someone");
    assert_eq!(rig.kept(SECRET), (true, "filled".to_owned()));
    assert_eq!(rig.kept(NAME), (false, String::new()), "no edit was opened");

    // And nothing of the fill is kept once the form is gone.
    drop((secret, name));
    rig.show(false, |_, _, _| {});
    assert_eq!(rig.kept(SECRET), (false, String::new()));
}

#[gpui::test]
fn an_owner_that_took_the_value_within_one_frame_ends_the_edit_itself(cx: &mut TestAppContext) {
    // Typed and taken by the owner before the next frame (a form filled and sent at once):
    // the owner's value is what it was at the last frame, so the field cannot see a change.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.secret);
    let (secret, owner) = (entity(SECRET), Rc::clone(&rig.owner));
    rig.cx.update(|window, cx| {
        secret.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(input, None, "made-up", window, cx);
        });
        assert_eq!(*owner.secret.borrow(), "made-up");
        owner.secret.borrow_mut().clear();
    });
    drop(secret);
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.kept(SECRET), (true, "made-up".to_owned()), "as before");

    close_input_edit(&ElementId::Name(SharedString::from(SECRET)));
    assert_eq!(rig.kept(SECRET), (false, String::new()));
    rig.type_text("x");
    assert_eq!(*rig.owner.secret.borrow(), "x");
}

/// Ending an edit overwrites its text and its history where they are, and keeps none.
#[test]
fn closing_overwrites_the_text_and_the_history() {
    let mut state = super::EditState::new("first");
    state.clear_selection();
    state.insert_text(" second");
    let (text, capacity) = (state.text.as_ptr(), state.text.capacity());

    state.close();

    assert!(!state.editing);
    assert!(state.text.is_empty());
    assert!(!state.undo());
    assert_eq!(
        (state.text.as_ptr(), state.text.capacity()),
        (text, capacity)
    );
    // SAFETY: the state still owns the allocation, and closing wrote every byte of it.
    let bytes = unsafe { std::slice::from_raw_parts(text, capacity) };
    assert!(bytes.iter().all(|byte| *byte == 0));
}

/// The window's secure text input is a field that a frame draws: one that went away with the
/// window's focus still on it is not it. `active`: in an active window, or in one that was
/// deactivated first.
fn the_flag_after_a_focused_secure_field_went_away(rig: &mut Rig<'_>, active: bool) -> bool {
    let window = rig
        .cx
        .update(|window, _| window.window_handle().window_id());
    rig.focus(|form| &form.secret);
    assert!(secure_text_input(window));
    if !active {
        rig.cx.deactivate_window();
        rig.draw();
        assert!(secure_text_input(window), "a window only deactivated");
    }

    // The owner stops drawing the form; nothing else takes focus.
    rig.show(false, |_, _, _| {});
    rig.draw();
    secure_text_input(window)
}

#[gpui::test]
fn a_secure_field_that_is_not_drawn_is_not_the_secure_text_input(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    assert!(!the_flag_after_a_focused_secure_field_went_away(
        &mut rig, true
    ));
}

#[gpui::test]
fn nor_is_it_in_a_window_that_is_not_active(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    assert!(!the_flag_after_a_focused_secure_field_went_away(
        &mut rig, false
    ));
}

/// Focus that leaves a secure field as the field goes is told to the flag in that frame.
#[gpui::test]
fn focus_that_leaves_a_secure_field_as_it_goes_clears_the_flag(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let window = rig
        .cx
        .update(|window, _| window.window_handle().window_id());
    rig.focus(|form| &form.secret);
    assert!(secure_text_input(window));

    rig.show(false, |form, window, cx| {
        form.elsewhere.clone().focus(window, cx)
    });
    assert!(!secure_text_input(window));
}

#[gpui::test]
fn a_cleared_field_that_closes_and_opens_refilled_is_typed_in_at_its_end(cx: &mut TestAppContext) {
    // A dialog's name field (#301): cleared, the dialog left, and opened again with the name.
    let mut rig = Rig::new(cx);
    rig.focus(|form| &form.name);
    rig.type_text("Oldx");
    rig.owner.name.borrow_mut().clear();
    rig.show(true, |_, _, _| {});
    assert_eq!(rig.kept(NAME), (true, String::new()), "cleared, and edited");
    rig.show(false, |_, _, _| {});
    rig.show(true, |form, _, _| {
        "Old".clone_into(&mut form.owner.name.borrow_mut());
    });
    rig.focus(|form| &form.name);
    rig.type_text("z");
    assert_eq!(*rig.owner.name.borrow(), "Oldz");
}
