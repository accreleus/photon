//! Over a real `GPUITextInputView`, on the simulator (`PHOTON.md`, item 5, has the command).
//!
//! UIKit wants the main thread and libtest runs every test off it, so the checks run in this test
//! binary's initialiser, on the main thread before `main`, and each `#[test]` reports its own. They are
//! written out, not made by a macro: `check-tests-have-a-gate.py` counts tests by reading.

use super::super::register::register_text_input_view_class;
use super::*;
use crate::text_field::{
    Current, TextFieldTraits, TextKey, TextTarget, name_field, set_secure_text_input_source,
};
use gpui::{FocusId, WindowId};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

const CHECKS: &[(&str, fn())] = &[
    (
        "a_field_gives_the_view_its_traits_and_its_name",
        a_field_gives_the_view_its_traits_and_its_name,
    ),
    (
        "no_field_has_the_system_write_on_its_own",
        no_field_has_the_system_write_on_its_own,
    ),
    (
        "every_way_of_writing_leaves_a_secure_view_empty",
        every_way_of_writing_leaves_a_secure_view_empty,
    ),
    (
        "an_ordinary_field_starts_empty_and_keeps_only_its_own_text",
        an_ordinary_field_starts_empty_and_keeps_only_its_own_text,
    ),
    (
        "composition_is_not_native_in_a_secure_field",
        composition_is_not_native_in_a_secure_field,
    ),
    (
        "a_suspended_view_is_empty_and_stays_so",
        a_suspended_view_is_empty_and_stays_so,
    ),
    (
        "the_session_ends_an_ordinary_views_composition",
        the_session_ends_an_ordinary_views_composition,
    ),
    (
        "the_view_offers_no_edit_actions_where_it_keeps_no_text",
        the_view_offers_no_edit_actions_where_it_keeps_no_text,
    ),
    (
        "a_shortcut_is_told_from_the_edit_menu",
        a_shortcut_is_told_from_the_edit_menu,
    ),
];

mod reported {
    use super::report;

    #[test]
    fn a_field_gives_the_view_its_traits_and_its_name() {
        report("a_field_gives_the_view_its_traits_and_its_name");
    }

    #[test]
    fn no_field_has_the_system_write_on_its_own() {
        report("no_field_has_the_system_write_on_its_own");
    }

    #[test]
    fn every_way_of_writing_leaves_a_secure_view_empty() {
        report("every_way_of_writing_leaves_a_secure_view_empty");
    }

    #[test]
    fn an_ordinary_field_starts_empty_and_keeps_only_its_own_text() {
        report("an_ordinary_field_starts_empty_and_keeps_only_its_own_text");
    }

    #[test]
    fn composition_is_not_native_in_a_secure_field() {
        report("composition_is_not_native_in_a_secure_field");
    }

    #[test]
    fn a_suspended_view_is_empty_and_stays_so() {
        report("a_suspended_view_is_empty_and_stays_so");
    }

    #[test]
    fn the_session_ends_an_ordinary_views_composition() {
        report("the_session_ends_an_ordinary_views_composition");
    }

    #[test]
    fn the_view_offers_no_edit_actions_where_it_keeps_no_text() {
        report("the_view_offers_no_edit_actions_where_it_keeps_no_text");
    }

    #[test]
    fn a_shortcut_is_told_from_the_edit_menu() {
        report("a_shortcut_is_told_from_the_edit_menu");
    }
}

/// What each check said: its panic message, or nothing.
static OUTCOMES: Mutex<Vec<(&str, Option<String>)>> = Mutex::new(Vec::new());

#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static RUN_CHECKS: extern "C" fn() = {
    extern "C" fn run() {
        for &(name, check) in CHECKS {
            let outcome = objc::rc::autoreleasepool(|| std::panic::catch_unwind(check));
            let failure = outcome.err().map(|panic| {
                panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                    .unwrap_or_else(|| "panicked".to_owned())
            });
            OUTCOMES.lock().unwrap().push((name, failure));
        }
    }
    run
};

fn report(name: &str) {
    // Another check's report panics with this lock held: that is no failure of this one.
    let outcomes = OUTCOMES.lock().unwrap_or_else(PoisonError::into_inner);
    let (_, failure) = outcomes
        .iter()
        .find(|(ran, _)| *ran == name)
        .expect("the check ran before main");
    if let Some(failure) = failure {
        panic!("{failure}");
    }
}

/// Made up; nothing uses it.
const TYPED: &str = "Zebra-Quartz-42";

thread_local! {
    /// The windows whose focused field is secure, as the toolkit says it.
    static SECURE: RefCell<HashSet<WindowId>> = RefCell::default();
}

/// A GPUI with nothing to draw. The views here have no window, so no edit gets as far as it.
struct Idle;

impl TextTarget for Idle {
    fn make_current(&self) -> Current {
        Current::Yes
    }
    fn handler_focus(&self) -> Option<FocusId> {
        None
    }
    fn accepts_text(&self) -> bool {
        true
    }
    fn insert(&self, _: &str) {}
    fn replace_all(&self, _: &str) {}
    fn mark(&self, _: &str, _: Range<usize>) {}
    fn unmark(&self) {}
    fn delete_backward(&self) {}
    fn press(&self, _: TextKey) {}
}

struct View {
    view: *mut Object,
    window: WindowId,
    session: TextSession,
}

impl View {
    fn new() -> Self {
        static WINDOWS: AtomicU64 = AtomicU64::new(1);
        let window = WindowId::from(WINDOWS.fetch_add(1, Ordering::Relaxed));
        let view: *mut Object = unsafe { msg_send![register_text_input_view_class(), new] };
        configure(view);
        set_secure_text_input_source(|window| {
            SECURE.with_borrow(|secure| secure.contains(&window))
        });
        Self {
            view,
            window,
            session: TextSession::new(window),
        }
    }

    /// `field` has focus, and a frame has been drawn. The one called "password" is secure.
    fn focus(&self, field: Option<(&str, TextFieldTraits)>) {
        SECURE.with_borrow_mut(|secure| {
            if field.is_some_and(|(id, _)| id == "password") {
                secure.insert(self.window);
            } else {
                secure.remove(&self.window);
            }
        });
        name_field(
            self.window,
            field.map(|(id, traits)| FocusedTextField {
                id: id.to_owned(),
                incarnation: 1,
                label: format!("The {id}"),
                traits,
            }),
        );
        self.session.sync(&TextView::new(self.view), &Idle);
    }

    fn insert(&self, text: &str) {
        unsafe {
            let _: () = msg_send![self.view, insertText: ns_string(text)];
        }
    }

    /// What it holds, by its text storage: the text queries are overridden.
    fn stored(&self) -> String {
        unsafe {
            let storage: *mut Object = msg_send![self.view, textStorage];
            ns_string_to_string(msg_send![storage, string]).unwrap_or_default()
        }
    }

    fn says(&self, query: Sel) -> Option<String> {
        let answer: *mut Object =
            unsafe { (*self.view).send_message::<_, *mut Object>(query, ()) }.expect("a query");
        characters(answer)
    }

    fn whole_range(&self) -> *mut Object {
        unsafe {
            let start: *mut Object = msg_send![self.view, beginningOfDocument];
            let end: *mut Object = msg_send![self.view, endOfDocument];
            msg_send![self.view, textRangeFromPosition: start toPosition: end]
        }
    }

    fn is_secure(&self) -> bool {
        let secure: BOOL = unsafe { msg_send![self.view, isSecureTextEntry] };
        secure == YES
    }

    /// Correction, spell checking, smart quotes and smart dashes.
    fn assistance(&self) -> [isize; 4] {
        unsafe {
            [
                msg_send![self.view, autocorrectionType],
                msg_send![self.view, spellCheckingType],
                msg_send![self.view, smartQuotesType],
                msg_send![self.view, smartDashesType],
            ]
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.session.close(&TextView::new(self.view));
        unsafe {
            let _: () = msg_send![self.view, release];
        }
    }
}

const SEARCH: TextFieldTraits = TextFieldTraits {
    keyboard: KeyboardType::Default,
    prose: true,
};

const PASSWORD: TextFieldTraits = TextFieldTraits {
    keyboard: KeyboardType::Default,
    // Asked for, and not given to a secure field.
    prose: true,
};

fn a_field_gives_the_view_its_traits_and_its_name() {
    let view = View::new();
    view.focus(Some(("password", PASSWORD)));
    assert!(view.is_secure());
    assert_eq!(view.assistance(), [1; 4]);
    assert_eq!(
        view.says(sel!(accessibilityLabel)).as_deref(),
        Some("The password, secure text field")
    );
    assert_eq!(view.says(sel!(textContentType)), None);

    view.focus(Some(("search", SEARCH)));
    assert!(!view.is_secure());
    assert_eq!(view.assistance(), [0; 4]);
    assert_eq!(
        view.says(sel!(accessibilityLabel)).as_deref(),
        Some("The search")
    );
}

fn no_field_has_the_system_write_on_its_own() {
    let view = View::new();
    for (id, traits) in [("password", PASSWORD), ("search", SEARCH)] {
        view.focus(Some((id, traits)));
        for (getter, off) in [
            (sel!(inlinePredictionType), 1),
            (sel!(mathExpressionCompletionType), 1),
            (sel!(writingToolsBehavior), -1),
        ] {
            // Older systems lack some.
            let responds: BOOL = unsafe { msg_send![view.view, respondsToSelector: getter] };
            if responds == YES {
                let value: isize =
                    unsafe { (*view.view).send_message(getter, ()) }.expect("a trait");
                assert_eq!(value, off, "{getter:?} in {id}");
            }
        }
    }
}

fn every_way_of_writing_leaves_a_secure_view_empty() {
    let view = View::new();
    view.focus(Some(("password", PASSWORD)));
    let this = view.view;
    let (text, attributed) = unsafe {
        let text = ns_string(TYPED);
        let attributed: *mut Object = msg_send![class!(NSAttributedString), alloc];
        let attributed: *mut Object = msg_send![attributed, initWithString: text];
        (text, autoreleased(attributed))
    };
    let none: *mut Object = std::ptr::null_mut();
    let all = ObjcRange {
        location: 0,
        length: 0,
    };
    // `accessibilityValue` proves little here: with no app in this process a plain text view gives
    // none either. `UITests/TextFieldTests.swift` asks for it in the app.
    let empty = |way: &str| {
        assert_eq!(view.stored(), "", "{way}");
        for query in [sel!(text), sel!(attributedText), sel!(accessibilityValue)] {
            assert_eq!(view.says(query).unwrap_or_default(), "", "{way}: {query:?}");
        }
        let range = view.whole_range();
        let said = characters(unsafe { msg_send![this, textInRange: range] });
        assert_eq!(said.unwrap_or_default(), "", "{way}: textInRange:");
    };
    unsafe {
        let _: () = msg_send![this, insertText: text];
        empty("insertText:");
        let _: () = msg_send![this, setMarkedText: text selectedRange: all];
        empty("setMarkedText:selectedRange:");
        let marked: *mut Object = msg_send![this, markedTextRange];
        assert!(marked.is_null());
        let _: () = msg_send![this, setAttributedMarkedText: attributed selectedRange: all];
        empty("setAttributedMarkedText:selectedRange:");
        let _: () = msg_send![this, unmarkText];
        empty("unmarkText");
        let _: () = msg_send![this, setMarkedText: none selectedRange: all];
        empty("setMarkedText:selectedRange: with null");
        let _: () = msg_send![this, replaceRange: view.whole_range() withText: text];
        empty("replaceRange:withText:");
        let _: () = msg_send![this, insertAttributedText: attributed];
        empty("insertAttributedText:");
        let _: () = msg_send![this, setText: text];
        empty("setText:");
        let _: () = msg_send![this, setAttributedText: attributed];
        empty("setAttributedText:");
        let placeholder: *mut Object = msg_send![this, insertDictationResultPlaceholder];
        let frame: ObjcRect = msg_send![this, frameForDictationResultPlaceholder: placeholder];
        assert_eq!((frame.size.width, frame.size.height), (0.0, 0.0));
        let _: () =
            msg_send![this, removeDictationResultPlaceholder: placeholder willInsertResult: NO];
        empty("the dictation placeholder");
        let _: () = msg_send![this, paste: none];
        empty("paste:");
        let _: () = msg_send![this, deleteBackward];
        empty("deleteBackward");

        // Past every override, straight into the storage: the notification takes it out.
        let storage: *mut Object = msg_send![this, textStorage];
        let _: () = msg_send![storage, setAttributedString: attributed];
        let center: *mut Object = msg_send![class!(NSNotificationCenter), defaultCenter];
        let _: () = msg_send![center,
            postNotificationName: UITextViewTextDidChangeNotification object: this];
        empty("the text storage");
    }
}

fn an_ordinary_field_starts_empty_and_keeps_only_its_own_text() {
    let view = View::new();
    view.focus(Some(("first", SEARCH)));
    view.insert("one");
    assert_eq!(view.stored(), "one");
    assert_eq!(view.says(sel!(text)).as_deref(), Some("one"));
    // As a plain text view answers.
    let plain = unsafe {
        let plain: *mut Object = autoreleased(msg_send![class!(UITextView), new]);
        let _: () = msg_send![plain, setText: ns_string("one")];
        characters(msg_send![plain, accessibilityValue])
    };
    assert_eq!(view.says(sel!(accessibilityValue)), plain);
    view.focus(Some(("second", SEARCH)));
    assert_eq!(view.stored(), "");
    view.insert("two");
    assert_eq!(view.stored(), "two");
    unsafe {
        let _: () = msg_send![view.view, deleteBackward];
    }
    assert_eq!(view.stored(), "tw");
    view.focus(None);
    assert_eq!(view.stored(), "");
}

fn composition_is_not_native_in_a_secure_field() {
    let view = View::new();
    view.focus(Some(("password", PASSWORD)));
    unsafe {
        let selected = ObjcRange {
            location: 2,
            length: 0,
        };
        let _: () = msg_send![view.view, setMarkedText: ns_string("ni") selectedRange: selected];
        let marked: *mut Object = msg_send![view.view, markedTextRange];
        assert!(marked.is_null());
    }
    assert_eq!(view.stored(), "");
}

fn the_session_ends_an_ordinary_views_composition() {
    let view = View::new();
    view.focus(Some(("search", SEARCH)));
    unsafe {
        let selected = ObjcRange {
            location: 2,
            length: 0,
        };
        let _: () = msg_send![view.view, setMarkedText: ns_string("ni") selectedRange: selected];
    }
    let native = TextView::new(view.view);
    assert!(native.has_marked_text(), "it composes with no window too");
    native.unmark();
    assert!(!native.has_marked_text());
    assert_eq!(view.stored(), "ni", "the text stays");
}

fn a_suspended_view_is_empty_and_stays_so() {
    let view = View::new();
    view.focus(Some(("search", SEARCH)));
    view.insert("one");
    view.session.suspend(&TextView::new(view.view));
    assert_eq!(view.stored(), "");
    for query in [sel!(text), sel!(attributedText), sel!(accessibilityValue)] {
        assert_eq!(view.says(query).unwrap_or_default(), "", "{query:?}");
    }
    view.insert("two");
    assert_eq!(view.stored(), "");
    // The next frame sets it up again.
    view.focus(Some(("search", SEARCH)));
    view.insert("three");
    assert_eq!(view.stored(), "three");
}

fn the_view_offers_no_edit_actions_where_it_keeps_no_text() {
    // With no window there is no field to paste into either.
    let view = View::new();
    view.focus(Some(("password", PASSWORD)));
    let nobody: *mut Object = std::ptr::null_mut();
    for action in [
        sel!(paste:),
        sel!(copy:),
        sel!(cut:),
        sel!(select:),
        sel!(selectAll:),
    ] {
        let can: BOOL =
            unsafe { msg_send![view.view, canPerformAction: action withSender: nobody] };
        assert!(can == NO, "{action:?}");
    }
}

fn a_shortcut_is_told_from_the_edit_menu() {
    /// UIKeyModifierCommand.
    const COMMAND: isize = 1 << 20;
    let shortcut: *mut Object = unsafe {
        msg_send![class!(UIKeyCommand),
            keyCommandWithInput: ns_string("v") modifierFlags: COMMAND action: sel!(paste:)]
    };
    assert!(is_shortcut(shortcut));
    let view = View::new();
    assert!(!is_shortcut(view.view));
    assert!(!is_shortcut(std::ptr::null_mut()));
}
