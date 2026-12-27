//! What Photon names to gpui-ios as the focused text field, for every field of every fixture screen,
//! and gpui-ios's session rules over real GPUI fields: each field holds exactly what was typed in it.
//! No UIKit: the native view is a stand-in, so it runs on the build machine.
#![cfg(not(any(target_os = "ios", target_os = "tvos")))]

#[path = "../src/text_fields.rs"]
mod text_fields;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    div, prelude::*, App, Context, Entity, FocusHandle, FocusId, IntoElement, KeyDownEvent,
    Keystroke, Modifiers, Render, SharedString, TestAppContext, VisualTestContext, Window,
};
use gpui_ios::{
    Current, FocusedTextField, KeyboardType, NativeText, TextKey, TextSession, TextStorage,
    TextTarget,
};
use photon::elements::{self, ElementKind};
use photon::fixtures;
use photon::screens::{kit, Actions, Chrome, Focus, Ring, Screen, Ui};
use text_fields::Forms;

fn fixture(name: &str) -> Screen {
    fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .screen
}

// --- what is named -------------------------------------------------------------------------------

#[test]
fn every_text_field_is_named_with_its_label() {
    let mut ids = BTreeSet::new();
    for fixture in fixtures::all() {
        for element in elements::text_fields(&fixture.screen) {
            let at = format!("{} in {}", element.id, fixture.name);
            let field = text_fields::focused(&fixture.screen, &element.id, 7).expect(&at);
            assert_eq!((&field.id, field.incarnation), (&element.id, 7), "{at}");
            assert_eq!(field.label, element.label, "{at}");
            assert!(!field.label.is_empty(), "{at} has no label");
            if element.kind == ElementKind::SecureField {
                assert_eq!(field.traits, Default::default(), "{at}");
            }
            ids.insert(element.id);
        }
    }
    assert!(ids.contains(elements::SIGN_IN_PASSWORD), "{ids:?}");
    // Sign-in's two and the Account page's three passwords; the address, search and so on.
    assert!(ids.len() >= 7, "{ids:?}");
}

#[test]
fn a_field_has_the_keyboard_it_asks_for() {
    let sign_in = fixture("sign-in-empty");
    let email = text_fields::focused(&sign_in, elements::SIGN_IN_EMAIL, 1).unwrap();
    assert_eq!(email.traits.keyboard, KeyboardType::EmailAddress);
    assert!(!email.traits.prose);
    assert_eq!(text_fields::focused(&sign_in, "no-such-field", 1), None);
    // A field of another screen is not one of this screen.
    assert_eq!(
        text_fields::focused(&sign_in, elements::ADD_SERVER_ADDRESS, 1),
        None
    );
}

#[test]
fn a_form_that_replaces_another_has_other_fields() {
    let mut forms = Forms::default();
    let sign_in = fixture("sign-in-empty");
    let first = forms.incarnation(&sign_in);
    // Drawn again, and drawn with other values: the same form.
    assert_eq!(forms.incarnation(&sign_in), first);
    let Screen::SignIn(mut other) = fixture("sign-in-empty") else {
        panic!("not a sign-in screen");
    };
    other.email = "someone".into();
    assert_eq!(forms.incarnation(&Screen::SignIn(other.clone())), first);
    // For another server, and back.
    other.server = "https://another.example".into();
    let second = forms.incarnation(&Screen::SignIn(other));
    assert_ne!(second, first);
    let third = forms.incarnation(&sign_in);
    assert!(third != first && third != second);
}

// --- the screens as the app draws them ----------------------------------------------------------

/// A fixture screen, drawn by what `MobileView::render` draws with.
struct Drawn {
    screen: Screen,
    form_ends: u64,
    focus: Focus,
    forms: Forms,
    has_focus: bool,
}

impl Render for Drawn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = Ui {
            actions: Actions::inert(),
            focus: self.focus.clone(),
            chrome: Chrome::desktop(),
            form: photon::device::Form::Phone,
            ring: Ring::none(),
            art: Default::default(),
            keyboard: None,
        };
        let (drawn, has_focus) = self
            .forms
            .render(&self.screen, &ui, self.form_ends, window, cx);
        self.has_focus = has_focus;
        drawn
    }
}

/// Every field of the app's own screens, focused, is the one gpui-ios sets its input up for. The kit's
/// word for a secure field (`secure_text_input`), the only one gpui-ios goes by, is the screen's own.
/// Drawing a screen gives none of its fields the focus, so none asks for the keyboard.
#[test]
fn a_drawn_screen_names_its_focused_field() {
    gpui_ios::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
    let (mut secure, mut disabled) = (BTreeSet::new(), 0);
    let screens = fixtures::all().into_iter().filter(|fixture| {
        fixture.name == "add-server-empty"
            || elements::text_fields(&fixture.screen)
                .iter()
                .any(|element| element.kind == ElementKind::SecureField)
    });
    // One window for all of them, as in the app.
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        photon::theme::install(cx);
        cx.set_global(photon::theme::HighContrast(Default::default()));
    });
    let (view, cx) = cx.add_window_view(|_, cx| Drawn {
        screen: fixture("add-server-empty"),
        form_ends: 0,
        focus: Focus::new(cx),
        forms: Forms::default(),
        has_focus: true,
    });
    let window = cx.update(|window, _| window.window_handle().window_id());
    let (session, native) = (TextSession::new(window), View::default());
    let gpui = Gpui::new(cx);
    for fixture in screens {
        let (name, screen) = (fixture.name, fixture.screen);
        gpui.update(|window, cx| {
            window.blur(cx);
            view.update(cx, |view, cx| {
                view.screen = screen.clone();
                view.has_focus = true;
                cx.notify();
            });
        });
        session.sync(&native, &gpui);
        assert!(
            !gpui.update(|_, cx| view.read(cx).has_focus),
            "{name}: no field has focus"
        );
        assert_eq!(native.storage.get(), Some(TextStorage::Discard), "{name}");

        for element in elements::text_fields(&screen) {
            let at = format!("{} in {name}", element.id);
            gpui.update(|window, cx| {
                let focus = &view.read(cx).focus;
                let handle = match element.id.as_str() {
                    elements::ADD_SERVER_ADDRESS => focus.address.clone(),
                    elements::SIGN_IN_EMAIL => focus.email.clone(),
                    elements::SIGN_IN_PASSWORD => focus.password.clone(),
                    id => {
                        gpui_ui_kit::Button::focus_handle_for(SharedString::from(id.to_owned()), cx)
                    }
                };
                window.focus(&handle, cx);
            });
            assert!(gpui.update(|_, cx| view.read(cx).has_focus), "{at}");
            gpui.disabled.set(!element.enabled);
            session.sync(&native, &gpui);
            let is_secure = element.kind == ElementKind::SecureField;
            assert_eq!(
                gpui_ui_kit::secure_text_input(window),
                is_secure && element.enabled,
                "{at}"
            );
            let storage = if is_secure || !element.enabled {
                TextStorage::Discard
            } else {
                TextStorage::Keep
            };
            assert_eq!(native.storage.get(), Some(storage), "{at}");
            if !element.enabled {
                disabled += 1;
                continue;
            }
            let (applied, secure_entry) = native.applied.borrow().clone().expect(&at);
            assert_eq!(applied.id, element.id, "{at}");
            assert_eq!(secure_entry, is_secure, "{at}");
            if is_secure {
                secure.insert(element.id);
            }
        }
    }
    assert_eq!(secure.len(), 4, "sign-in's and Account's three: {secure:?}");
    assert!(disabled > 0, "a form being sent has its fields disabled");
}

/// The count of ended forms that a screen is drawn with is the one gpui-ios goes by: text for a secure
/// field waits for the frame that shows the form there is.
#[test]
fn a_drawn_screen_says_which_form_it_is() {
    gpui_ios::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
    let mut cx = TestAppContext::single();
    cx.update(|cx| {
        photon::theme::install(cx);
        cx.set_global(photon::theme::HighContrast(Default::default()));
    });
    let (view, cx) = cx.add_window_view(|_, cx| Drawn {
        screen: fixture("sign-in-empty"),
        form_ends: 3,
        focus: Focus::new(cx),
        forms: Forms::default(),
        has_focus: false,
    });
    let window = cx.update(|window, _| window.window_handle().window_id());
    let (session, native) = (TextSession::new(window), View::default());
    let gpui = Gpui::new(cx);
    gpui.update(|window, cx| {
        let password = view.read(cx).focus.password.clone();
        window.focus(&password, cx);
    });
    session.sync(&native, &gpui);
    let insert = |text: &str| session.insert(&native, &gpui, text, || panic!("stored"));
    insert("a");
    assert_eq!(*gpui.inserted.borrow(), ["a"]);
    gpui.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.form_ends = 5;
            cx.notify();
        });
    });
    insert("b");
    assert_eq!(*gpui.inserted.borrow(), ["a"]);
    session.sync(&native, &gpui);
    insert("c");
    assert_eq!(*gpui.inserted.borrow(), ["a", "c"]);
}

/// The app's view has no other way of drawing a screen, and draws it with its model's count.
#[test]
fn the_app_draws_its_screens_by_that_way_only() {
    let app = include_str!("../src/lib.rs");
    assert_eq!(app.matches("self.forms.render(").count(), 1);
    assert!(!app.contains("screens::render("));
    assert!(app.contains("let form_ends = self.model.form_ends();"));
}

/// The app tells gpui-ios where to ask which field is secure before it opens the window.
#[test]
fn the_app_sets_the_source_before_it_opens_a_window() {
    let app = include_str!("../src/lib.rs");
    let set = app
        .find("gpui_ios::set_secure_text_input_source(gpui_ui_kit::secure_text_input)")
        .expect("the source is set");
    let opened = app
        .find("ios_ffi::gpui_ios_foreign_create_with(")
        .expect("the window is opened");
    assert!(set < opened);
}

// --- real fields ---------------------------------------------------------------------------------

/// Made up; nothing uses it.
const TYPED: &str = "Zebra-Quartz-42";

const FIELDS: [&str; 2] = [elements::SIGN_IN_EMAIL, elements::SIGN_IN_PASSWORD];

/// Sign-in's two fields as the app draws and names them.
struct Form {
    screen: Screen,
    handles: [FocusHandle; 2],
    values: [String; 2],
    incarnation: u64,
    form_ends: u64,
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = (0..2).find(|&field| self.handles[field].is_focused(window));
        gpui_ios::set_focused_text_field(
            window,
            focused.and_then(|field| {
                text_fields::focused(&self.screen, FIELDS[field], self.incarnation)
            }),
        );
        gpui_ios::set_text_form(window, self.form_ends);
        let fields: Vec<_> = (0..2)
            .map(|field| {
                let form = cx.entity().downgrade();
                kit::field(
                    FIELDS[field],
                    self.values[field].clone(),
                    "",
                    Rc::new(move |text, _, cx| {
                        let text = text.to_owned();
                        let _ = form.update(cx, |form, cx| {
                            form.values[field] = text;
                            cx.notify();
                        });
                    }),
                )
                .focus_handle(self.handles[field].clone())
                .password(FIELDS[field] == elements::SIGN_IN_PASSWORD)
                .build(cx)
            })
            .collect();
        div().children(fields)
    }
}

/// The native view's stand-in: a text, stored when the session lets the view's own method run.
#[derive(Default)]
struct View {
    text: RefCell<String>,
    storage: Cell<Option<TextStorage>>,
    /// With secure entry or not.
    applied: RefCell<Option<(FocusedTextField, bool)>>,
}

impl NativeText for View {
    fn clear(&self) {
        self.text.borrow_mut().clear();
    }
    fn set_storage(&self, storage: TextStorage) {
        self.storage.set(Some(storage));
    }
    fn apply(&self, field: &FocusedTextField, secure: bool) {
        *self.applied.borrow_mut() = Some((field.clone(), secure));
    }
    fn has_marked_text(&self) -> bool {
        false
    }
    fn unmark(&self) {}
}

/// GPUI's side as `IosWindow` does it, over a test window.
struct Gpui<'a> {
    cx: RefCell<&'a mut VisualTestContext>,
    /// The focused field takes no text. A test window does not tell.
    disabled: Cell<bool>,
    /// What the session had it type.
    inserted: RefCell<Vec<String>>,
}

impl<'a> Gpui<'a> {
    fn new(cx: &'a mut VisualTestContext) -> Self {
        Self {
            cx: RefCell::new(cx),
            disabled: Cell::new(false),
            inserted: RefCell::default(),
        }
    }

    fn update<R>(&self, update: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx.borrow_mut().update(update)
    }

    fn key(&self, key: &str, key_char: Option<&str>) {
        self.cx.borrow_mut().simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: key.to_owned(),
                key_char: key_char.map(str::to_owned),
            },
            is_held: false,
            prefer_character_input: key_char.is_some(),
        });
    }
}

impl TextTarget for Gpui<'_> {
    fn make_current(&self) -> Current {
        self.cx
            .borrow_mut()
            .simulate_event(gpui_ios::draw_if_dirty_event());
        Current::Yes
    }
    fn handler_focus(&self) -> Option<FocusId> {
        None
    }
    fn accepts_text(&self) -> bool {
        !self.disabled.get() && self.update(|window, cx| window.focused(cx).is_some())
    }
    fn insert(&self, text: &str) {
        self.inserted.borrow_mut().push(text.to_owned());
        self.key(text, Some(text));
    }
    fn delete_backward(&self) {
        self.key("backspace", None);
    }
    fn press(&self, key: TextKey) {
        self.key(
            match key {
                TextKey::Enter => "enter",
                TextKey::Tab => "tab",
            },
            None,
        );
    }
    fn replace_all(&self, _: &str) {
        unreachable!("a test window does not give out its input handler");
    }
    fn mark(&self, _: &str, _: Range<usize>) {
        unreachable!("as `replace_all`");
    }
    fn unmark(&self) {
        unreachable!("as `replace_all`");
    }
}

struct Rig<'a> {
    form: Entity<Form>,
    gpui: Gpui<'a>,
    session: TextSession,
    view: View,
}

impl<'a> Rig<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        gpui_ios::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
        cx.update(photon::theme::install);
        let (form, cx) = cx.add_window_view(|_, cx| Form {
            screen: fixture("sign-in-empty"),
            handles: [cx.focus_handle(), cx.focus_handle()],
            values: Default::default(),
            incarnation: 1,
            form_ends: 0,
        });
        let window = cx.update(|window, _| window.window_handle().window_id());
        let rig = Rig {
            form,
            gpui: Gpui::new(cx),
            session: TextSession::new(window),
            view: View::default(),
        };
        rig.frame();
        rig
    }

    /// The display link's tick: the view follows after the frame.
    fn frame(&self) {
        self.session.sync(&self.view, &self.gpui);
    }

    /// Focus moves, and no tick has followed yet.
    fn focus(&self, field: usize) {
        self.gpui.cx.borrow_mut().update(|window, cx| {
            let handle = self.form.read(cx).handles[field].clone();
            window.focus(&handle, cx);
        });
    }

    fn type_each(&self, text: &str) {
        for typed in text.chars().map(String::from) {
            self.session
                .insert_typed(&self.view, &self.gpui, &typed, || {
                    self.view.text.borrow_mut().push_str(&typed);
                });
        }
    }

    fn values(&self) -> [String; 2] {
        let mut cx = self.gpui.cx.borrow_mut();
        cx.update(|_, cx| self.form.read(cx).values.clone())
    }
}

#[test]
fn each_field_holds_exactly_what_was_typed_in_it() {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    rig.focus(0);
    rig.frame();
    rig.type_each("me@example.test");
    assert_eq!(rig.values(), ["me@example.test", ""]);
    assert_eq!(*rig.view.text.borrow(), "me@example.test");

    // The first key comes before the tick that sets the view up for the password field.
    rig.focus(1);
    rig.type_each(TYPED);
    assert_eq!(rig.values(), ["me@example.test", TYPED]);
    assert_eq!(
        *rig.view.text.borrow(),
        "",
        "a secure field keeps no native text"
    );
    assert_eq!(rig.view.storage.get(), Some(TextStorage::Discard));
    rig.frame();
    let (applied, secure) = rig.view.applied.borrow().clone().expect("traits");
    assert!(secure);
    assert_eq!(applied.id, elements::SIGN_IN_PASSWORD);

    rig.session.delete_backward(&rig.view, &rig.gpui, || {});
    let shorter = &TYPED[..TYPED.len() - 1];
    assert_eq!(rig.values(), ["me@example.test", shorter]);

    // Back in the first, again before any tick.
    rig.focus(0);
    rig.type_each("x");
    assert_eq!(rig.values()[1], shorter);
    assert_eq!(
        rig.values()[0].matches('x').count(),
        2,
        "one more than in the address"
    );
    assert_eq!(
        *rig.view.text.borrow(),
        "x",
        "an ordinary field starts empty"
    );
}

/// What is typed after the form was sent and before the next display-link frame reaches no field,
/// although the edit itself has GPUI draw the form that follows.
#[test]
fn text_typed_before_the_frame_after_a_form_is_sent_reaches_no_field() {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    rig.focus(1);
    rig.frame();
    for sent in ["first", "second"] {
        rig.type_each(sent);
        assert_eq!(rig.values(), ["", sent]);
        {
            let mut cx = rig.gpui.cx.borrow_mut();
            rig.form.update(&mut **cx, |form, cx| {
                form.values[1].clear();
                form.form_ends += 1;
                cx.notify();
            });
            cx.run_until_parked();
        }
        rig.type_each("xy");
        assert_eq!(rig.values(), ["", ""]);
        rig.frame();
    }
    rig.type_each("third");
    assert_eq!(rig.values(), ["", "third"]);
    assert_eq!(*rig.view.text.borrow(), "");
}

/// Having GPUI draw is no key press, with Shift held on a hardware keyboard or let go. Nor is it the
/// keyboard being used, which would give the palette's field the focus where a tap opened it
/// (`view::touch_takes_focus`).
#[test]
fn having_gpui_draw_presses_no_key() {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    let pressed = Rc::new(RefCell::new(Vec::new()));
    let presses = Rc::clone(&pressed);
    let mut cx = rig.gpui.cx.borrow_mut();
    let _observed = cx.update(|_, cx| {
        cx.intercept_keystrokes(move |event, _, _| {
            presses.borrow_mut().push(event.keystroke.key.clone());
        })
    });
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let draw = gpui_ios::draw_if_dirty_event;
    cx.simulate_event(draw());
    assert!(!cx.update(|window, _| window.last_input_was_keyboard()));
    // A tap with Shift held, an edit with no key, and one with Shift let go: no key was pressed.
    for modifiers in [shift, Modifiers::default()] {
        cx.simulate_mouse_move(gpui::point(gpui::px(1.), gpui::px(1.)), None, modifiers);
        cx.simulate_event(draw());
    }
    assert!(pressed.borrow().is_empty());
    for modifiers in [shift, Modifiers::default()] {
        cx.simulate_event(draw());
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: "f5".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(draw());
    }
    assert_eq!(*pressed.borrow(), ["f5", "f5"]);
    assert_eq!(draw().modifiers, Modifiers::default());
}

/// What the view was holding when focus moved belongs to neither field.
#[test]
fn an_edit_of_text_the_view_held_before_focus_moved_reaches_no_field() {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    rig.focus(0);
    rig.frame();
    rig.type_each("ab");
    rig.focus(1);
    rig.session
        .replace_range(&rig.view, &rig.gpui, "abc", || panic!("stored"));
    assert_eq!(rig.values(), ["ab", ""]);
    assert_eq!(*rig.view.text.borrow(), "");
}

#[test]
fn a_field_of_a_form_made_again_starts_with_an_empty_view() {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    rig.focus(0);
    rig.frame();
    rig.type_each("ab");
    assert_eq!(*rig.view.text.borrow(), "ab");
    {
        let mut cx = rig.gpui.cx.borrow_mut();
        rig.form.update(&mut **cx, |form, cx| {
            form.incarnation += 1;
            cx.notify();
        });
        cx.run_until_parked();
    }
    rig.frame();
    assert_eq!(*rig.view.text.borrow(), "");
}

/// The on-screen keyboard's Return and Tab, over a real field: it takes neither as text.
fn return_and_tab_in(field: usize) {
    let mut cx = TestAppContext::single();
    let rig = Rig::new(&mut cx);
    rig.focus(field);
    rig.frame();
    rig.type_each("ab\n");
    assert_eq!(rig.values()[field], "ab");
    rig.frame();
    rig.focus(field);
    rig.frame();
    rig.type_each("c\t");
    assert!(rig.values()[field].ends_with('c'));
    assert!(!rig.values()[field].contains(['\n', '\t']));
    assert!(!rig.view.text.borrow().contains(['\n', '\t']));
}

#[test]
fn return_and_tab_are_not_typed_into_an_ordinary_field() {
    return_and_tab_in(0);
}

#[test]
fn return_and_tab_are_not_typed_into_a_secure_field() {
    return_and_tab_in(1);
}
