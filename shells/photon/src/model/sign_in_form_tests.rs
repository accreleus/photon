//! The sign-in form is one server's own. What is typed into it belongs to that form: every way
//! of leaving the form, and every change of server, starts the next form empty, and a password
//! that was submitted is the model's no longer.

use super::*;

const TYPED: &str = "typed, not submitted";
const SUBMITTED: &str = "submitted once";

/// The sign-in screen, which is the one on screen.
fn form(rig: &Rig, when: &str) -> crate::screens::SignIn {
    match rig.screen() {
        Screen::SignIn(form) => form,
        other => panic!("{when}: not the sign-in screen: {other:?}"),
    }
}

/// Fill in the form on screen and leave it unsubmitted.
fn type_into_form(rig: &mut Rig, when: &str) {
    let _ = form(rig, when);
    rig.model.email_changed("alex@example.com");
    rig.model.password_changed(TYPED);
    assert_eq!(form(rig, when).password.as_str(), TYPED);
}

/// Press Sign in on the form as it is, with an e-mail so that only the password decides, and
/// say whether anything was handed over to be sent.
fn sign_in_sends(rig: &mut Rig) -> bool {
    let runtime = rig.runtime(rig.runtime_count() - 1);
    let email = rig.model.fields.email.clone();
    rig.model.email_changed("someone@example.com");
    let waiting = runtime.jobs.borrow().len();
    rig.model.sign_in();
    let sent = runtime.jobs.borrow().len() > waiting;
    rig.model.email_changed(&email);
    sent
}

/// Type `password` into the form on screen and press Sign in: whether it was handed over.
fn sign_in_sends_with(rig: &mut Rig, password: &str) -> bool {
    let runtime = rig.runtime(rig.runtime_count() - 1);
    rig.model.email_changed("someone@example.com");
    rig.model.password_changed(password);
    let waiting = runtime.jobs.borrow().len();
    rig.model.sign_in();
    let sent = runtime.jobs.borrow().len() > waiting;
    sent
}

/// The form on screen is `server`'s and holds nothing: the field shows no password, the model
/// keeps none, and Sign in sends nothing.
fn assert_form_is_empty(rig: &mut Rig, server: &str, when: &str) {
    let shown = form(rig, when);
    assert!(
        shown.server.contains(server),
        "{when}: the form is {}'s",
        shown.server
    );
    assert_eq!(shown.password.as_str(), "", "{when}: the field shows text");
    assert!(
        rig.model.password.is_empty(),
        "{when}: the model keeps text"
    );
    assert!(!sign_in_sends(rig), "{when}: Sign in handed something over");
}

/// Something done to the model in a test, by name.
type Step = (&'static str, fn(&mut Rig));

/// Every way from a sign-in form to the address form. A new way belongs in this list.
const WAYS_OUT: [Step; 3] = [
    ("Change server", |rig| rig.model.change_server()),
    ("Back", |rig| {
        rig.model.form_back();
    }),
    ("Escape", |rig| {
        rig.model.form_escape();
    }),
];

#[test]
fn the_form_of_the_next_server_starts_empty_whatever_way_the_last_one_was_left() {
    for (way, leave) in WAYS_OUT {
        let store = Store::new();
        let reviewer = TableReviewer::default().offering(A, 1).offering(B, 2);
        let mut rig = Rig::new(&store, reviewer);
        rig.add(A);
        type_into_form(&mut rig, way);

        leave(&mut rig);
        assert!(
            rig.model.password.is_empty(),
            "{way}: the model keeps text once the form is left"
        );
        rig.add(B);

        assert_form_is_empty(&mut rig, "b.example", way);
        assert_eq!(
            form(&rig, way).email,
            "",
            "{way}: the e-mail is another server's"
        );
    }
}

#[test]
fn the_form_of_the_same_server_starts_empty_when_it_is_opened_again() {
    let store = Store::new();
    let reviewer = TableReviewer::default().offering(A, 1);
    let mut rig = Rig::new(&store, reviewer);
    rig.add(A);
    type_into_form(&mut rig, "first visit");

    rig.model.change_server();
    rig.add(A);

    assert_form_is_empty(&mut rig, "a.example", "second visit");
}

#[test]
fn the_form_of_another_saved_server_starts_empty() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let b = store.save(B, pinned(2));
    let mut rig = Rig::new(&store, TableReviewer::default());
    // No saved sign-in is accepted: each server opens on its sign-in form.
    *rig.runtimes.attempt.borrow_mut() = Attempt::Rejected;
    rig.background(); // the launch opens the server used last
    rig.worker(0); // its restore: signed out
    let first = form(&rig, "the server used last").server;
    type_into_form(&mut rig, "the server used last");

    let (other, name) = if first.contains("a.example") {
        (b, "b.example")
    } else {
        (a, "a.example")
    };
    rig.model.change_server();
    assert!(matches!(rig.screen(), Screen::Servers(_)));
    rig.model.open_server(other);
    rig.background();
    rig.worker(1);

    assert_form_is_empty(&mut rig, name, "another saved server");
    assert_eq!(form(&rig, "another saved server").email, "");
}

/// What shows the form goes away while the app lives on (a browser's page that is left): the
/// form ends where it stands, and holds nothing when it is shown again.
#[test]
fn a_form_ends_when_what_shows_it_goes_away() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    type_into_form(&mut rig, "typed");
    let ends = rig.model.form_ends();
    rig.model.end_forms();
    assert!(rig.model.form_ends() > ends, "the field's own edit ends");
    assert_form_is_empty(&mut rig, "a.example", "shown again");
}

#[test]
fn a_form_that_stays_keeps_what_is_typed() {
    // The same form of the same server: a state the server publishes meanwhile changes nothing
    // that was typed.
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    type_into_form(&mut rig, "typed");
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    let shown = form(&rig, "after a publish");
    assert_eq!(shown.password.as_str(), TYPED);
    assert_eq!(shown.email, "alex@example.com");
}

/// Submit the form on `A` with what the runtime will answer, and run the sign-in.
fn submitted(attempt: Attempt) -> (Store, Rig) {
    let store = Store::new();
    let mut rig = Rig::new(
        &store,
        TableReviewer::default().offering(A, 1).offering(B, 2),
    );
    *rig.runtimes.attempt.borrow_mut() = attempt;
    rig.add(A);
    rig.model.email_changed("alex@example.com");
    rig.model.password_changed(SUBMITTED);
    rig.model.sign_in();
    assert!(
        rig.model.password.is_empty(),
        "the model kept what it handed over"
    );
    rig.worker(0);
    (store, rig)
}

#[test]
fn a_submitted_password_is_not_in_the_form_after_a_refusal() {
    for attempt in [
        Attempt::Rejected,
        Attempt::NotCompleted("The server could not be reached.".into()),
    ] {
        let when = format!("{attempt:?}");
        let (_store, mut rig) = submitted(attempt);
        assert_form_is_empty(&mut rig, "a.example", &when);

        rig.model.change_server();
        rig.add(B);
        assert_form_is_empty(&mut rig, "b.example", &when);
    }
}

#[test]
fn a_submitted_password_is_not_in_the_form_after_a_sign_out_or_a_lost_sign_in() {
    // Signed in, then signed out by the person.
    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    assert!(matches!(rig.screen(), Screen::Frame(_)));
    rig.model.sign_out();
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    assert_form_is_empty(&mut rig, "a.example", "signed out");
    // Its e-mail is the account's own on its own server, for the next sign-in there.
    assert_eq!(form(&rig, "signed out").email, "alex@example.com");

    // Signed in, then the server ends the sign-in while the library is open.
    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    assert_form_is_empty(&mut rig, "a.example", "the sign-in ended");
}

#[test]
fn what_is_typed_after_a_sign_out_does_not_follow_to_another_server() {
    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig.model.sign_out();
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    // Another account types into the form and leaves for another server.
    type_into_form(&mut rig, "another account");
    rig.model.change_server();
    let last = rig.runtime_count();
    rig.add(B);
    assert_eq!(rig.runtime_count(), last + 1);
    assert_form_is_empty(&mut rig, "b.example", "another server after a sign-out");
    assert_eq!(form(&rig, "another server after a sign-out").email, "");
}

/// The model's sources (`src/model`), without their tests.
fn model_sources() -> Vec<(String, String)> {
    let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/model");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(&model).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            sources.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
    sources
}

/// The epoch moves whenever a server's runtime is installed, retired or superseded, and that
/// is when a sign-in form ends. The model moves it in one place, which is where what was typed
/// is wiped: a new way of changing server passes there or does not compile into the rule.
#[test]
fn the_model_moves_its_epoch_in_one_place_which_empties_the_form() {
    let mut moves = Vec::new();
    for (name, source) in model_sources() {
        for (number, line) in source.lines().enumerate() {
            if line.contains("epoch.advance()") {
                moves.push(format!("{name}:{}", number + 1));
            }
        }
    }
    assert_eq!(moves.len(), 1, "the epoch is moved at {moves:?}");

    let source = model_sources()
        .into_iter()
        .find(|(name, _)| name == "mod.rs")
        .unwrap()
        .1;
    let body = |name: &str| {
        let start = source.find(name).unwrap_or_else(|| panic!("no {name}"));
        source[start..start + source[start..].find("\n    }\n").unwrap()].to_owned()
    };
    for needed in [
        "self.end_sign_in_form()",
        "self.fields.server_changed()",
        "self.epoch.advance()",
    ] {
        assert!(
            body("fn next_epoch(&mut self)").contains(needed),
            "next_epoch has no `{needed}`"
        );
    }
    for needed in ["self.password.zeroize()", "self.keyboard_drop_on("] {
        assert!(
            body("fn end_sign_in_form(&mut self)").contains(needed),
            "end_sign_in_form has no `{needed}`"
        );
    }
    // The net runs with the events, before anything in `tick` can return.
    let drain = body("pub fn drain(&mut self)");
    assert!(drain.contains("self.hold_form_rule()"));
    let tick = body("pub fn tick(&mut self)");
    assert!(
        tick.find("self.drain()").unwrap() < tick.find("return drained").unwrap(),
        "tick returns before it has taken its events"
    );
}

// --- the table: every ending, and every place of the model that holds what was typed ----------
//
// Asserted here: the model's password, the sign-in screen's field, the on-screen keyboard (its
// text and what it draws), what Sign in hands over, and what one more key on the keyboard
// does. The fields' own edits (the toolkit's) are asserted through the window, in
// `tests/field_close.rs`.

use crate::elements::{SIGN_IN_CHANGE_SERVER, SIGN_IN_PASSWORD, SIGN_IN_SUBMIT};
use crate::model::keyboard::Input as Key;
use quasar_client_core::storage::{SignedIn, StorageError};

const RETYPED: &str = "typed again in flight";

/// How the password field was being used when its form ended.
#[derive(Clone, Copy, Debug)]
enum Using {
    /// Typed into the field.
    Field,
    /// Typed with the on-screen keyboard, which is still open on the field.
    Keyboard,
}

const USES: [Using; 2] = [Using::Field, Using::Keyboard];

/// Type `text` into the password field of the form on screen.
fn type_password(rig: &mut Rig, using: Using, text: &str) {
    rig.model.email_changed("alex@example.com");
    match using {
        Using::Field => rig.model.password_changed(text),
        Using::Keyboard => {
            rig.model.password_changed("");
            rig.model.pad_activate(SIGN_IN_PASSWORD).unwrap();
            for character in text.chars() {
                rig.model.keyboard_input(Key::Char(character));
            }
            assert!(
                rig.model.keyboard_open(),
                "the keyboard is open on the field"
            );
        }
    }
    assert_eq!(rig.model.password.as_str(), text);
}

/// Every place of the model that still holds any of `texts`.
fn holders(rig: &Rig, texts: &[&str]) -> Vec<&'static str> {
    let has = |held: &str| texts.iter().any(|text| held.contains(text));
    let mut holders = Vec::new();
    if has(&rig.model.password) {
        holders.push("the model's password");
    }
    if matches!(rig.screen(), Screen::SignIn(form) if has(form.password.as_str())) {
        holders.push("the form's field");
    }
    if rig
        .model
        .keyboard
        .as_ref()
        .is_some_and(|keyboard| has(keyboard.text()))
    {
        holders.push("the on-screen keyboard");
    }
    holders
}

/// The rule, at this moment: nothing typed before holds anywhere in the model; the net's idea
/// of the screen is the screen; the on-screen keyboard went with the form, so a key changes
/// nothing; and Sign in, if the form is on screen, hands nothing over.
fn assert_nothing_is_kept(rig: &mut Rig, when: &str) {
    let typed = [TYPED, SUBMITTED, RETYPED];
    rig.model.tick();
    assert_eq!(
        crate::model::present::shows_sign_in(&rig.model),
        matches!(rig.screen(), Screen::SignIn(_)),
        "{when}: the net and the screen disagree"
    );
    assert_eq!(holders(rig, &typed), Vec::<&str>::new(), "{when}");
    rig.model.keyboard_input(Key::Char('x'));
    assert_eq!(
        holders(rig, &typed),
        Vec::<&str>::new(),
        "{when}: after a key"
    );
    if matches!(rig.screen(), Screen::SignIn(_)) {
        assert!(
            !rig.model.keyboard_open(),
            "{when}: the keyboard is still open"
        );
        rig.model.password_changed("");
        assert!(!sign_in_sends(rig), "{when}: Sign in handed something over");
    } else {
        assert!(rig.model.password.is_empty(), "{when}: typed with no form");
    }
}

/// A's form, filled in and not submitted.
fn filled(using: Using) -> (Store, Rig) {
    let store = Store::new();
    let reviewer = TableReviewer::default().offering(A, 1).offering(B, 2);
    let mut rig = Rig::new(&store, reviewer);
    rig.add(A);
    type_password(&mut rig, using, TYPED);
    (store, rig)
}

/// Every way out of the form that leads to the address form.
const LEAVES: [Step; 6] = [
    ("Change server", |rig| rig.model.change_server()),
    ("Back", |rig| {
        rig.model.form_back();
    }),
    ("Escape", |rig| {
        rig.model.form_escape();
    }),
    ("B on a pad", |rig| {
        rig.model.ui_input(crate::model::ui_input::UiInput::Back);
    }),
    ("the Change server button", |rig| {
        rig.model.activate(SIGN_IN_CHANGE_SERVER).unwrap();
    }),
    ("Change server after the server's state changed", |rig| {
        rig.runtime(0).publish(PlayerState::default());
        rig.model.tick();
        rig.model.change_server();
    }),
];

#[test]
fn a_form_that_is_left_keeps_nothing_and_the_next_form_starts_empty() {
    for using in USES {
        for (way, leave) in LEAVES {
            let when = format!("{way}, {using:?}");
            let (_store, mut rig) = filled(using);
            leave(&mut rig);
            // An input the open on-screen keyboard took for itself (B is its backspace): the
            // keyboard is closed, and then the form is left.
            if matches!(rig.screen(), Screen::SignIn(_)) {
                rig.model.keyboard_input(Key::Close);
                leave(&mut rig);
            }
            assert!(
                !matches!(rig.screen(), Screen::SignIn(_)),
                "{when}: not left"
            );
            assert_nothing_is_kept(&mut rig, &format!("{when}: left"));
            rig.add(B);
            assert_nothing_is_kept(&mut rig, &format!("{when}: the next form"));
            assert_eq!(form(&rig, &when).email, "", "{when}");
        }
    }
}

#[test]
fn the_certificate_dialog_of_another_server_and_back_keeps_nothing() {
    for using in USES {
        let (_store, mut rig) = filled(using);
        rig.model.change_server();
        rig.type_address(B);
        rig.background(); // B's certificate is offered
        assert_nothing_is_kept(&mut rig, "at the certificate dialog");
        rig.model.back();
        assert_nothing_is_kept(&mut rig, "backed out of it");
        rig.add(A);
        assert_nothing_is_kept(&mut rig, "A's form again");
    }
}

#[test]
fn a_saved_server_that_is_removed_and_added_again_starts_empty() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    *rig.runtimes.attempt.borrow_mut() = Attempt::Rejected;
    rig.background();
    // While its saved sign-in is being tried, the form is not on screen: nothing typed then
    // (by a tool, say) is kept.
    rig.model.password_changed(TYPED);
    assert_nothing_is_kept(&mut rig, "while the server is being checked");
    rig.worker(0);
    type_password(&mut rig, Using::Field, TYPED);

    rig.model.change_server();
    rig.model.ask_remove(a);
    rig.model.confirm_remove();
    rig.local();
    assert_nothing_is_kept(&mut rig, "removed");
    rig.add(A);
    assert_nothing_is_kept(&mut rig, "added again");
}

/// Every answer a sign-in can have, as the model is told it.
fn answers() -> Vec<(&'static str, Result<SignedIn, StorageError>)> {
    vec![
        ("refused", Ok(SignedIn::Rejected)),
        (
            "not completed",
            Ok(SignedIn::NotCompleted(
                "The server could not be reached.".into(),
            )),
        ),
        ("superseded", Err(StorageError::Superseded)),
        ("the list is full", Err(StorageError::Full)),
        ("no such server", Err(StorageError::UnknownServer)),
    ]
}

#[test]
fn what_is_typed_while_a_sign_in_is_out_ends_with_it_whatever_the_answer() {
    for using in USES {
        for (answer, result) in answers() {
            let when = format!("{answer}, {using:?}");
            let (_store, mut rig) = filled(Using::Field);
            rig.model.password_changed(SUBMITTED);
            rig.model.remember_changed(true);
            rig.model.sign_in();
            assert_nothing_is_kept(&mut rig, &format!("{when}: submitted"));
            // Typed again while the sign-in is out.
            type_password(&mut rig, using, RETYPED);
            rig.model.handle(super::super::Event::SignedIn(result));
            assert_nothing_is_kept(&mut rig, &format!("{when}: answered"));
            assert_eq!(
                form(&rig, &when).email,
                "alex@example.com",
                "{when}: the e-mail stays for another try"
            );
            assert!(
                form(&rig, &when).remember_password,
                "{when}: the choice to remember stays for another try"
            );
        }
    }
}

#[test]
fn what_is_typed_while_a_sign_in_is_out_is_gone_when_it_is_accepted_and_after() {
    for using in USES {
        for ended_by in ["the person signs out", "the server ends the sign-in"] {
            let when = format!("{ended_by}, {using:?}");
            let (_store, mut rig) = filled(Using::Field);
            rig.model.password_changed(SUBMITTED);
            rig.model.sign_in();
            // No state in between says "signing in": the runtime publishes after the job.
            rig.model.tick();
            type_password(&mut rig, using, RETYPED);
            rig.worker(0); // accepted
            rig.runtime(0).sign_in_state();
            assert_nothing_is_kept(&mut rig, &format!("{when}: accepted"));
            assert!(matches!(rig.screen(), Screen::Frame(_)));

            if ended_by == "the person signs out" {
                rig.model.sign_out();
            }
            rig.runtime(0).publish(PlayerState::default());
            assert_nothing_is_kept(&mut rig, &format!("{when}: the form again"));
            let _ = form(&rig, &when);
        }
    }
}

#[test]
fn a_second_sign_in_is_not_sent_while_one_is_out() {
    let (_store, mut rig) = filled(Using::Field);
    rig.model.password_changed(SUBMITTED);
    rig.model.sign_in();
    let out = rig.runtime(0).jobs.borrow().len();
    // Enter again, with text typed meanwhile.
    rig.model.password_changed(RETYPED);
    rig.model.sign_in();
    assert_eq!(
        rig.runtime(0).jobs.borrow().len(),
        out,
        "a second one was queued"
    );
    // Once the first has its answer the form takes a new try.
    rig.model
        .handle(super::super::Event::SignedIn(Ok(SignedIn::Rejected)));
    assert_nothing_is_kept(&mut rig, "answered");
    rig.model.email_changed("alex@example.com");
    rig.model.password_changed("another try");
    rig.model.sign_in();
    assert_eq!(rig.runtime(0).jobs.borrow().len(), out + 1);
    // And leaving the form frees it too, whatever became of the answer.
    rig.model.change_server();
    rig.add(B);
    assert!(
        sign_in_sends_with(&mut rig, "typed for B"),
        "B's form is stuck"
    );
}

#[test]
fn an_answer_that_the_server_is_saved_already_opens_that_entry_with_an_empty_form() {
    let store = Store::new();
    let b = store.save(B, pinned(2));
    let reviewer = TableReviewer::default().offering(A, 1);
    let mut rig = Rig::new(&store, reviewer);
    *rig.runtimes.attempt.borrow_mut() = Attempt::Rejected;
    rig.background(); // the launch opens the saved server
    rig.worker(0);
    rig.model.change_server();
    rig.add(A);
    type_password(&mut rig, Using::Field, SUBMITTED);
    rig.model.sign_in();
    type_password(&mut rig, Using::Keyboard, RETYPED);
    let ends = rig.model.form_ends();
    rig.model.handle(super::super::Event::SignedIn(Err(
        StorageError::AlreadySaved(b),
    )));
    assert!(
        rig.model.form_ends() > ends,
        "the fields' own edits do not end"
    );
    assert_nothing_is_kept(&mut rig, "answered: saved already");
    rig.background();
    let last = rig.runtime_count() - 1;
    rig.worker(last);
    assert_nothing_is_kept(&mut rig, "the saved entry's form");
}

#[test]
fn the_keyboard_on_the_e_mail_field_ends_with_the_form_too() {
    let (_store, mut rig) = filled(Using::Field);
    rig.model
        .pad_activate(crate::elements::SIGN_IN_EMAIL)
        .unwrap();
    rig.model.keyboard_input(Key::Char('z'));
    assert!(rig.model.keyboard_open());
    rig.model.password_changed(SUBMITTED);
    rig.model.activate(SIGN_IN_SUBMIT).unwrap();
    assert!(
        rig.model.keyboard.is_none(),
        "sent with the keyboard still open"
    );
    rig.model
        .pad_activate(crate::elements::SIGN_IN_EMAIL)
        .unwrap();
    rig.model
        .handle(super::super::Event::SignedIn(Ok(SignedIn::Rejected)));
    assert!(
        rig.model.keyboard.is_none(),
        "answered with the keyboard still open"
    );
}

#[test]
fn text_set_while_signed_in_is_not_in_the_form_after_the_sign_out() {
    // Set by a tool with no form on screen, and signed out before the model looks again.
    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig.model.password_changed(TYPED);
    let ends = rig.model.form_ends();
    rig.model.sign_out();
    assert!(rig.model.form_ends() > ends);
    rig.runtime(0).publish(PlayerState::default());
    assert_nothing_is_kept(&mut rig, "signed out");
}

#[test]
fn the_fields_own_edits_are_told_of_every_ending() {
    // The view ends the fields' own edits when this count moves.
    let (_store, mut rig) = filled(Using::Field);
    let ends = rig.model.form_ends();
    rig.model.sign_in();
    assert!(rig.model.form_ends() > ends, "sent");
    let ends = rig.model.form_ends();
    rig.model
        .handle(super::super::Event::SignedIn(Ok(SignedIn::Rejected)));
    assert!(rig.model.form_ends() > ends, "answered");
    let ends = rig.model.form_ends();
    rig.model.change_server();
    assert!(rig.model.form_ends() > ends, "left");
}

#[test]
fn an_answer_that_arrives_after_the_form_was_left_changes_nothing() {
    for attempt in [Attempt::SignedIn, Attempt::Rejected] {
        let store = Store::new();
        let reviewer = TableReviewer::default().offering(A, 1).offering(B, 2);
        let mut rig = Rig::new(&store, reviewer);
        *rig.runtimes.attempt.borrow_mut() = attempt.clone();
        rig.add(A);
        type_password(&mut rig, Using::Field, SUBMITTED);
        rig.model.sign_in();
        rig.model.password_changed(RETYPED);
        rig.model.change_server();
        rig.add(B);
        rig.worker(0); // A's answer, late
        assert_nothing_is_kept(&mut rig, &format!("{attempt:?}, late"));
        assert!(form(&rig, "late").server.contains("b.example"));
    }
}

#[test]
fn a_sign_in_through_the_button_behind_the_on_screen_keyboard_ends_the_keyboard() {
    for attempt in [Attempt::Rejected, Attempt::SignedIn] {
        let (_store, mut rig) = filled(Using::Keyboard);
        *rig.runtimes.attempt.borrow_mut() = attempt.clone();
        // The button behind the keyboard, by mouse.
        rig.model.activate(SIGN_IN_SUBMIT).unwrap();
        assert!(
            !rig.model.keyboard_open(),
            "{attempt:?}: the keyboard stayed open"
        );
        rig.worker(0);
        assert_nothing_is_kept(&mut rig, &format!("{attempt:?}: behind the keyboard"));
    }
}

#[test]
fn a_form_that_stays_keeps_what_is_typed_through_what_does_not_end_it() {
    let stays: [Step; 3] = [
        ("a state that changes nothing", |rig| {
            rig.runtime(0).publish(PlayerState::default());
        }),
        ("the window loses and regains its key state", |rig| {
            rig.model.window_key_changed(false);
            rig.model.window_key_changed(true);
        }),
        ("time passing", |rig| {
            rig.model.tick();
            rig.model.drain();
        }),
    ];
    for using in USES {
        for (what, happen) in stays {
            let (_store, mut rig) = filled(using);
            happen(&mut rig);
            rig.model.tick();
            let shown = form(&rig, what);
            assert_eq!(shown.password.as_str(), TYPED, "{what}, {using:?}");
            assert_eq!(shown.email, "alex@example.com", "{what}, {using:?}");
        }
    }
}

/// Removing a saved server removes its sign-in: the shell is told of that sign-out at the
/// confirm, with the server's address, before storage is asked ([`AppModel::on_sign_out`]).
/// Change server alone is no sign-out, and neither is the question.
#[test]
fn removing_a_server_is_told_as_the_sign_out_it_is() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    let told = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&told);
    rig.model
        .on_sign_out(move |server| seen.borrow_mut().push(server.to_owned()));
    rig.background();
    rig.worker(0);

    rig.model.change_server();
    assert!(told.borrow().is_empty(), "Change server");
    rig.model.ask_remove(a);
    assert!(told.borrow().is_empty(), "asked, not confirmed");
    rig.model.confirm_remove();
    assert_eq!(
        told.borrow().len(),
        1,
        "at the confirm: {:?}",
        told.borrow()
    );
    assert!(
        told.borrow()[0].contains("a.example"),
        "{:?}",
        told.borrow()
    );
    // Nothing more once storage has done it.
    rig.local();
    assert_eq!(told.borrow().len(), 1);
}

/// After a sign-out the form offers the address that was signed in. A shell whose form is
/// one sign-in's own says otherwise ([`AppModel::forget_email_at_sign_out`]): there
/// the form is empty, the address that was typed for that sign-in included.
#[test]
fn the_form_is_empty_after_a_sign_out_where_the_shell_says_so() {
    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig.model.sign_out();
    assert_eq!(rig.model.fields.email, "alex@example.com");

    let (_store, mut rig) = submitted(Attempt::SignedIn);
    rig.model.forget_email_at_sign_out();
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    assert_eq!(
        rig.model.fields.email, "alex@example.com",
        "while signed in"
    );
    rig.model.sign_out();
    assert_eq!(rig.model.fields.email, "");
}
