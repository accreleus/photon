//! The platform's text input is told when the place of the caret changes (Photon delta 16, issue
//! #449), in the window and with the form of `scroll_tests.rs`.
//!
//! The test platform keeps nothing of what it is told. The call puts one piece of work off to the
//! next frame, though, and nothing else in this form does: so the works that are waiting are the
//! calls that were made (`calls`), and running them does what a platform's next frame does. The
//! rectangle is worked out by gpui's own rule from the field's answers, as that work does it.

use super::scroll_tests::{LONG, NARROW, Rig, near};
use gpui::{
    Bounds, EntityInputHandler, Keystroke, Pixels, PlatformInputHandler, TestAppContext, px,
};

/// The calls since the last time, now carried out.
fn calls(rig: &mut Rig) -> usize {
    let calls = rig.cx.update(|window, cx| window.simulate_next_frame(cx));
    rig.cx.run_until_parked();
    calls
}

/// The rectangle the platform gets.
fn told(rig: &mut Rig) -> Bounds<Pixels> {
    let (frame, entity) = (rig.frame(), rig.entity());
    rig.cx.update(|window, cx| {
        entity.update(cx, |input, cx| {
            let marked = EntityInputHandler::marked_text_range(input, window, cx);
            let selection = EntityInputHandler::selected_text_range(input, true, window, cx)
                .expect("a selection");
            PlatformInputHandler::compute_ime_candidate_bounds(marked, &selection, |range| {
                EntityInputHandler::bounds_for_range(input, range, frame, window, cx)
            })
            .expect("a place")
        })
    })
}

/// The rectangle is the caret that is drawn: where it is, and as high as its line.
fn told_the_caret(rig: &mut Rig, when: &str) {
    let (told, caret) = (told(rig), rig.caret());
    let drawn = rig
        .cx
        .debug_bounds("scroll-test-field-cursor")
        .expect("the caret is drawn");
    assert!(
        near(told.left().into(), caret.0),
        "{when}: told {told:?}, drawn at {caret:?}"
    );
    assert!(
        told.top() <= drawn.top() + px(1.0)
            && drawn.bottom() <= told.bottom() + px(1.0)
            && told.size.height < drawn.size.height + px(8.0),
        "{when}: told {told:?}, drawn {drawn:?}"
    );
}

/// The platform's text input marks `text`, or takes it.
fn platform(rig: &mut Rig, text: &str, mark: bool) {
    let entity = rig.entity();
    rig.cx.update(|window, cx| {
        entity.update(cx, |input, cx| {
            if mark {
                let end = text.encode_utf16().count();
                EntityInputHandler::replace_and_mark_text_in_range(
                    input,
                    None,
                    text,
                    Some(end..end),
                    window,
                    cx,
                );
            } else {
                EntityInputHandler::replace_text_in_range(input, None, text, window, cx);
            }
        });
    });
    rig.draw();
}

#[gpui::test]
fn each_change_is_told_once_with_the_caret_that_is_drawn(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    assert_eq!(calls(&mut rig), 0, "no focus yet");
    rig.focus();
    let editing = |rig: &mut Rig| {
        let entity = rig.entity();
        rig.cx
            .update(|_, cx| entity.read(cx).edit_state.borrow().editing)
    };
    // The platform's question for the selection begins the edit: the work that was put off is the
    // one that asks.
    assert!(!editing(&mut rig), "nobody has asked yet");
    assert_eq!(calls(&mut rig), 1, "the focus");
    assert!(editing(&mut rig), "it was asked");
    told_the_caret(&mut rig, "the focus");

    let changes: [(&str, fn(&mut Rig)); 10] = [
        ("the caret", |rig| rig.key("left")),
        ("the text and the caret", |rig| rig.type_text("x")),
        ("to the start", |rig| rig.key("home")),
        ("the text behind the caret alone", |rig| rig.key("delete")),
        ("to the end", |rig| rig.key("end")),
        ("the line under a finger", |rig| rig.slides_by(20.0)),
        ("the field's width", |rig| rig.width(NARROW + 60.0)),
        ("the place of the field: its page", |rig| rig.page_down()),
        ("the text's size (#391)", |rig| rig.text_size(18.9)),
        ("the owner's text", |rig| rig.owner_sets("short")),
    ];
    for (what, change) in changes {
        change(&mut rig);
        assert_eq!(calls(&mut rig), 1, "{what}");
        if what != "the line under a finger" {
            told_the_caret(&mut rig, what);
        }
    }
}

#[gpui::test]
fn the_caret_is_told_where_it_is_drawn_at_every_place_in_the_text(cx: &mut TestAppContext) {
    // Before the first letter too, where no letter ends at the caret; and all of it again with a
    // larger text (#391).
    let mut rig = Rig::new(cx, "", NARROW);
    rig.focus();
    for (text, size) in [
        ("", 14.0),
        ("abc", 14.0),
        (LONG, 14.0),
        ("", 18.9),
        (LONG, 18.9),
    ] {
        rig.text_size(size);
        rig.owner_sets(text);
        rig.key("home");
        told_the_caret(&mut rig, "at the start");
        for at in 1..=text.len() {
            rig.key("right");
            told_the_caret(&mut rig, &format!("behind letter {at} of {}", text.len()));
        }
    }
}

#[gpui::test]
fn a_click_on_the_first_letter_behind_the_caret_goes_to_its_nearer_side(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "abc", NARROW);
    rig.focus();
    rig.key("home");
    let (_, left) = rig.caret();
    rig.key("end");
    // The three letters without the caret before them: from the start to the caret at their end.
    let letter = (rig.caret().0 - rig.room().0) / 3.0;
    for (part, wanted) in [(0.3, "|abc"), (0.7, "a|bc")] {
        rig.key("home");
        rig.click(left + letter * part);
        rig.type_text("|");
        assert_eq!(rig.holds(), wanted, "{part} into the letter");
        rig.key("backspace");
    }
}

#[gpui::test]
fn a_caret_that_stays_at_the_edge_is_told_too(cx: &mut TestAppContext) {
    // The line moves by a letter under the caret, which stays where it is on screen.
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.key("home");
    for _ in 0..30 {
        rig.key("right");
    }
    let before = rig.caret();
    calls(&mut rig);
    rig.key("right");
    assert!(near(rig.caret().0, before.0), "at the edge still");
    assert_eq!(calls(&mut rig), 1);
}

#[gpui::test]
fn nothing_is_told_and_no_frame_asked_for_when_nothing_changed(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    rig.key("left");
    calls(&mut rig);
    // The call itself asks for no frame, and for no other call.
    let frames = rig.owner.frames.get();
    for _ in 0..5 {
        assert_eq!(calls(&mut rig), 0);
    }
    assert_eq!(rig.owner.frames.get(), frames, "no frame was drawn");
    // Frames that are drawn for another reason.
    for _ in 0..10 {
        rig.draw();
    }
    assert!(rig.owner.frames.get() >= frames + 10);
    assert_eq!(calls(&mut rig), 0);
}

#[gpui::test]
fn a_field_without_the_focus_tells_nothing(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "short", NARROW);
    rig.owner_sets(LONG);
    rig.slides_by(-60.0);
    rig.width(NARROW + 60.0);
    rig.page_down();
    assert_eq!(calls(&mut rig), 0);
    rig.focus();
    assert_eq!(calls(&mut rig), 1, "the focus comes");
    rig.blur();
    assert_eq!(calls(&mut rig), 0, "it goes");
    rig.owner_sets("short");
    assert_eq!(calls(&mut rig), 0);
    // To the same place as before.
    rig.owner_sets(LONG);
    rig.focus();
    assert_eq!(calls(&mut rig), 1, "it comes back");
}

#[gpui::test]
fn a_field_that_goes_away_tells_nothing_and_does_when_it_is_back(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, LONG, NARROW);
    rig.focus();
    calls(&mut rig);
    // It goes with a call still waiting: nobody is there to answer it.
    rig.key("left");
    rig.owner.shown.set(false);
    rig.draw();
    assert_eq!(calls(&mut rig), 1);
    rig.draw();
    assert_eq!(calls(&mut rig), 0, "gone");
    rig.owner.shown.set(true);
    rig.draw();
    rig.focus();
    assert_eq!(calls(&mut rig), 1, "back");
    told_the_caret(&mut rig, "back");
}

/// The edit ends by `key` while a call waits, and the next frame's work comes before that frame is
/// drawn, as a platform runs the two. What the owner was told.
fn ended_by(cx: &mut TestAppContext, key: &str) -> Vec<String> {
    let mut rig = Rig::new(cx, "old", NARROW);
    rig.focus();
    calls(&mut rig);
    rig.type_text("x");
    let key = Keystroke::parse(key).expect("a key");
    let waiting = rig.cx.update(|window, cx| {
        window.dispatch_keystroke(key, cx);
        // The handler of the frame before is still there to be asked.
        window.simulate_next_frame(cx)
    });
    assert_eq!(waiting, 1, "a call was waiting");
    rig.cx.run_until_parked();
    rig.draw();
    let entity = rig.entity();
    let editing = rig
        .cx
        .update(|_, cx| entity.read(cx).edit_state.borrow().editing);
    assert!(!editing, "no other edit has begun");
    rig.owner.ended.take()
}

#[gpui::test]
fn a_waiting_call_begins_no_edit_after_enter(cx: &mut TestAppContext) {
    let told = ended_by(cx, "enter");
    assert_eq!(told, ["changed to oldx", "ended with Some(\"oldx\")"]);
}

#[gpui::test]
fn a_waiting_call_begins_no_edit_after_escape(cx: &mut TestAppContext) {
    assert_eq!(ended_by(cx, "escape"), ["ended with None"]);
}

#[gpui::test]
fn a_composition_is_told_by_its_start_and_its_end_by_the_caret(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "ab", NARROW);
    rig.focus();
    let start = rig.caret().0;
    calls(&mut rig);
    platform(&mut rig, "\u{304b}\u{306a}", true);
    assert_eq!(calls(&mut rig), 1, "marked");
    assert!(rig.caret().0 > start + 10.0, "the caret is behind it");
    let place = told(&mut rig);
    assert!(near(place.left().into(), start), "{place:?}, {start}");
    // Taken as it stands: the same text, the same caret, and yet another place.
    platform(&mut rig, "\u{304b}\u{306a}", false);
    assert_eq!(calls(&mut rig), 1, "taken");
    told_the_caret(&mut rig, "taken");
}

#[gpui::test]
fn a_selection_is_told_by_the_end_that_moves(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "a selection", NARROW);
    rig.focus();
    rig.key("left");
    rig.key("left");
    let caret = rig.caret().0;
    rig.key("end");
    calls(&mut rig);
    rig.key("shift-left");
    assert_eq!(calls(&mut rig), 1);
    rig.key("shift-left");
    assert_eq!(calls(&mut rig), 1);
    let place = told(&mut rig);
    assert!(near(place.left().into(), caret), "{place:?}, {caret}");
}

#[gpui::test]
fn a_password_tells_its_place_and_not_its_text(cx: &mut TestAppContext) {
    let mut rig = Rig::with(cx, "secret", NARROW, true);
    rig.focus();
    assert_eq!(calls(&mut rig), 1);
    rig.type_text("x");
    assert_eq!(calls(&mut rig), 1);
    told_the_caret(&mut rig, "a letter more");
    let entity = rig.entity();
    let text = rig.cx.update(|window, cx| {
        entity.update(cx, |input, cx| {
            EntityInputHandler::text_for_range(input, 0..7, &mut None, window, cx)
        })
    });
    assert_eq!(text, None);
}
