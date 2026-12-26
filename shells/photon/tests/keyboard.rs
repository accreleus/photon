//! Tab, Shift-Tab, Return, Space, Escape and Cmd-Q through the real screens, driven with simulated keystrokes
//! on gpui's headless context (so no window, and no display state, is involved).
//!
//! Needs `--features snapshots` (gpui's `test-support`): `cargo test --features snapshots`.
//!
//! A plain `main` instead of libtest: the macOS platform insists on the main thread, and the kit
//! caches button focus handles per thread (they belong to one `App`), so each case also runs in
//! its own process (this binary re-runs itself with the case name).

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, FocusHandle,
    HeadlessAppContext, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    Platform as _, PlatformInput, Render, Window,
};
use gpui_ui_kit::Button;
use photon::screens::{
    self, Actions, AddServer, AddStep, Focus, Offer, Screen, ServerRow, Servers, SignIn, Ui,
};
use uuid::Uuid;

struct View {
    screen: Screen,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        screens::render(&self.screen, &self.ui, cx)
    }
}

#[derive(Default, Clone)]
struct Counts {
    submit_address: Rc<Cell<u32>>,
    sign_in: Rc<Cell<u32>>,
    back: Rc<Cell<u32>>,
    form_back: Rc<Cell<u32>>,
    go_back: Rc<Cell<u32>>,
    trust: Rc<Cell<u32>>,
    quit: Rc<Cell<u32>>,
    remember: Rc<Cell<u32>>,
    confirm_remove: Rc<Cell<u32>>,
    cancel_remove: Rc<Cell<u32>>,
    couch_leave: Rc<Cell<u32>>,
    couch_stay: Rc<Cell<u32>>,
    described_save: Rc<Cell<u32>>,
    password_submit: Rc<Cell<u32>>,
    rename_save: Rc<Cell<u32>>,
    address_edits: Rc<RefCell<Vec<String>>>,
    email_edits: Rc<RefCell<Vec<String>>>,
    password_edits: Rc<RefCell<Vec<String>>>,
    account_field_edits: Rc<RefCell<Vec<(String, String)>>>,
    palette_edits: Rc<RefCell<Vec<String>>>,
    /// Arrows that asked to move focus (`Actions::move_focus`).
    focus_moves: Rc<Cell<u32>>,
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    focus: Focus,
    counts: Counts,
}

fn rig(screen: Screen) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    let counts = Counts::default();
    let quit = Rc::clone(&counts.quit);
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
        app.on_action(move |_: &screens::Quit, _| quit.set(quit.get() + 1));
    });
    let slot: Rc<std::cell::RefCell<Option<Focus>>> = Default::default();
    let (c, s) = (counts.clone(), Rc::clone(&slot));
    let handle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            let count = |cell: &Rc<Cell<u32>>| {
                let cell = Rc::clone(cell);
                Rc::new(move |_: &mut Window, _: &mut App| cell.set(cell.get() + 1))
            };
            actions.submit_address = count(&c.submit_address);
            actions.sign_in = count(&c.sign_in);
            actions.back = count(&c.back);
            actions.form_back = count(&c.form_back);
            actions.go_back = count(&c.go_back);
            actions.cancel_remove = count(&c.cancel_remove);
            let record = |list: &Rc<RefCell<Vec<String>>>| {
                let list = Rc::clone(list);
                Rc::new(move |text: &str, _: &mut Window, _: &mut App| {
                    list.borrow_mut().push(text.to_owned());
                })
            };
            actions.address_changed = record(&c.address_edits);
            actions.email_changed = record(&c.email_edits);
            actions.password_changed = record(&c.password_edits);
            // The dialogs' and forms' buttons are kit buttons: a press reaches the model as its
            // element id, counted here as the callback it stands for.
            let pressed = c.clone();
            actions.activate = Rc::new(move |id: &str, _: &mut Window, _: &mut App| {
                let cell = match id {
                    photon::elements::ADD_SERVER_SUBMIT => &pressed.submit_address,
                    photon::elements::SIGN_IN_SUBMIT => &pressed.sign_in,
                    photon::elements::CERTIFICATE_BACK => &pressed.back,
                    photon::elements::LAN_BACK => &pressed.back,
                    photon::elements::CERTIFICATE_TRUST => &pressed.trust,
                    photon::elements::REMOVE_CONFIRM => &pressed.confirm_remove,
                    photon::elements::REMOVE_CANCEL => &pressed.cancel_remove,
                    photon::elements::COUCH_LEAVE => &pressed.couch_leave,
                    photon::elements::COUCH_STAY => &pressed.couch_stay,
                    DESCRIBED_LANGUAGE_SAVE => &pressed.described_save,
                    photon::model::account::PASSWORD_SUBMIT => &pressed.password_submit,
                    photon::model::account::RENAME_SAVE => &pressed.rename_save,
                    _ => return,
                };
                cell.set(cell.get() + 1);
            });
            let edits = Rc::clone(&c.palette_edits);
            actions.palette_query =
                Rc::new(move |text, _, _| edits.borrow_mut().push(text.to_owned()));
            let moves = Rc::clone(&c.focus_moves);
            actions.move_focus = Rc::new(move |_, _, _| moves.set(moves.get() + 1));
            let edits = Rc::clone(&c.account_field_edits);
            actions.account_field =
                Rc::new(move |id: &str, text: &str, _: &mut Window, _: &mut App| {
                    edits.borrow_mut().push((id.to_owned(), text.to_owned()));
                });
            let remember = Rc::clone(&c.remember);
            actions.remember_changed = Rc::new(move |_, _, _| remember.set(remember.get() + 1));
            let focus = Focus::new(app);
            *s.borrow_mut() = Some(focus.clone());
            let ui = Ui {
                actions,
                focus,
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui })
        })
        .unwrap();
    let window: AnyWindowHandle = handle.into();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        focus,
        counts,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| window.activate_window())
        .unwrap();
    rig.draw();
    rig.cx.run_until_parked();
    rig
}

impl Rig {
    fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                let _ = window.draw(app);
            })
            .unwrap();
    }

    fn focus(&mut self, handle: &FocusHandle) {
        self.cx
            .update_window(self.window, |_, window, app| window.focus(handle, app))
            .unwrap();
        self.draw();
    }

    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_keystroke(keystroke, app);
                })
                .unwrap();
            self.draw();
            self.cx.run_until_parked();
        }
    }

    /// The key `key` once more, as the repeat of a key held down.
    fn held(&mut self, key: &str) {
        let event = PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap().with_simulated_ime(),
            is_held: true,
            prefer_character_input: false,
        });
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.draw();
        self.cx.run_until_parked();
    }

    /// Draw `screen` from now on in the same window, as a change of the model does.
    fn show(&mut self, screen: Screen) {
        self.cx
            .update_window(self.window, |root, _, app| {
                root.downcast::<View>().unwrap().update(app, |view, cx| {
                    view.screen = screen;
                    cx.notify();
                });
            })
            .unwrap();
        self.draw();
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        let handle = handle.clone();
        self.cx
            .update_window(self.window, |_, window, _| handle.is_focused(window))
            .unwrap()
    }

    fn button(&mut self, id: &'static str) -> FocusHandle {
        self.cx.update(|app| Button::focus_handle_for(id, app))
    }

    fn focused_among(&mut self, ids: &[&'static str]) -> Option<&'static str> {
        let handles: Vec<(&'static str, FocusHandle)> =
            ids.iter().map(|&id| (id, self.button(id))).collect();
        self.cx
            .update_window(self.window, |_, window, _| {
                handles
                    .iter()
                    .find(|(_, handle)| handle.is_focused(window))
                    .map(|(id, _)| *id)
            })
            .unwrap()
    }

    fn blur(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| window.blur(app))
            .unwrap();
        self.draw();
        self.cx.run_until_parked();
    }

    fn click_at(&mut self, x: f32, y: f32) {
        let down = PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(down, app);
            })
            .unwrap();
        self.draw();
        self.cx.run_until_parked();
    }
}

const DESCRIBED_LANGUAGE: &str = "account.described.region_input.region.language";
const DESCRIBED_LANGUAGE_SAVE: &str = "account.described.region_input.region.language:save";

fn described_text_screen() -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "account-described-text")
        .expect("account-described-text fixture")
        .screen
}

fn entry() -> Screen {
    Screen::AddServer(AddServer {
        address: String::new(),
        step: AddStep::Entry {
            error: None,
            detail: None,
            details_open: false,
        },
        has_saved_servers: false,
    })
}

fn sign_in() -> Screen {
    Screen::SignIn(SignIn {
        server: "https://quasar.example:8443".into(),
        notice: None,
        email: String::new(),
        password: photon::screens::Masked::default(),
        remember_password: false,
        signing_in: false,
        saved_elsewhere: false,
        not_remembered: false,
        problems: Vec::new(),
    })
}

fn review() -> Screen {
    Screen::AddServer(AddServer {
        address: String::new(),
        step: AddStep::Review(Offer {
            base_url: "https://quasar.example:8443".into(),
            fingerprint: "AA:BB".into(),
            subject: "CN=quasar.example".into(),
            names: vec![],
            expires: "2027-01-01".into(),
        }),
        has_saved_servers: false,
    })
}

fn removing() -> Screen {
    let row = ServerRow {
        id: Uuid::from_u128(1),
        name: "quasar.example:8443".into(),
        url: "https://quasar.example:8443".into(),
    };
    Screen::Servers(Servers {
        rows: vec![row.clone()],
        confirm_remove: Some(row),
        problem: None,
        set_aside: Vec::new(),
        set_aside_notice: None,
    })
}

fn tab_walks_the_add_server_form_and_shift_tab_walks_back() {
    let mut rig = rig(entry());
    let address = rig.focus.address.clone();
    let continue_button = rig.button(photon::elements::ADD_SERVER_SUBMIT);
    rig.focus(&address);
    rig.press("tab");
    assert!(rig.focused(&continue_button), "Tab: address -> Continue");
    rig.press("tab");
    assert!(rig.focused(&address), "Tab wraps: Continue -> address");
    rig.press("shift-tab");
    assert!(
        rig.focused(&continue_button),
        "Shift-Tab: address -> Continue (wrap)"
    );
    rig.press("shift-tab");
    assert!(rig.focused(&address), "Shift-Tab: Continue -> address");
}

fn tab_walks_the_sign_in_form() {
    let mut rig = rig(sign_in());
    let (email, password) = (rig.focus.email.clone(), rig.focus.password.clone());
    let remember = rig.focus.remember.clone();
    let (sign, change) = (
        rig.button(photon::elements::SIGN_IN_SUBMIT),
        rig.button(photon::elements::SIGN_IN_CHANGE_SERVER),
    );
    rig.focus(&email);
    rig.press("tab");
    assert!(rig.focused(&password), "email -> password");
    rig.press("tab");
    assert!(rig.focused(&remember), "password -> Remember password");
    rig.press("tab");
    assert!(rig.focused(&sign), "Remember password -> Sign in");
    rig.press("tab");
    assert!(rig.focused(&change), "Sign in -> Change server");
    rig.press("tab");
    assert!(rig.focused(&email), "Change server wraps to email");
    rig.press("shift-tab");
    assert!(rig.focused(&change), "Shift-Tab back to Change server");
}

fn return_submits_the_focused_form_once() {
    let mut rig = rig(entry());
    let address = rig.focus.address.clone();
    rig.focus(&address);
    rig.press("h t t p s");
    assert_eq!(rig.counts.submit_address.get(), 0, "typing does not submit");
    rig.press("enter");
    assert_eq!(
        rig.counts.submit_address.get(),
        1,
        "Return in the address field submits"
    );

    let mut rig = self::rig(sign_in());
    let password = rig.focus.password.clone();
    rig.focus(&password);
    rig.press("enter");
    assert_eq!(
        rig.counts.sign_in.get(),
        1,
        "Return in the password field signs in"
    );
    assert_eq!(rig.counts.submit_address.get(), 0);
}

fn leaving_a_field_does_not_submit() {
    let mut rig = rig(entry());
    let address = rig.focus.address.clone();
    rig.focus(&address);
    rig.press("h t t p s");
    rig.press("tab");
    assert_eq!(
        rig.counts.submit_address.get(),
        0,
        "Tab out of an edited field is not Return"
    );
}

fn escape_cancels_the_trust_dialog_from_the_dialog_and_from_its_buttons() {
    let mut rig = rig(review());
    let dialog = rig.focus.dialog.clone();
    rig.focus(&dialog);
    rig.press("escape");
    assert_eq!(rig.counts.back.get(), 1, "Escape with the dialog focused");

    rig.press("tab");
    let trust = rig.button(photon::elements::CERTIFICATE_TRUST);
    assert!(rig.focused(&trust), "Tab from the dialog lands on Trust");
    rig.press("escape");
    assert_eq!(
        rig.counts.back.get(),
        2,
        "Escape with the Trust button focused"
    );
    assert_eq!(rig.counts.trust.get(), 0, "Escape never trusts");
}

fn tab_stays_inside_the_trust_dialog() {
    let mut rig = rig(review());
    let dialog = rig.focus.dialog.clone();
    let (trust, back) = (
        rig.button(photon::elements::CERTIFICATE_TRUST),
        rig.button(photon::elements::CERTIFICATE_BACK),
    );
    rig.focus(&dialog);
    for expected in [&trust, &back, &trust, &back] {
        rig.press("tab");
        assert!(rig.focused(expected), "Tab cycles Trust / Back");
    }
    rig.press("shift-tab");
    assert!(rig.focused(&trust));
}

fn space_toggles_remember_password_and_does_not_sign_in() {
    let mut rig = rig(sign_in());
    let remember = rig.focus.remember.clone();
    rig.focus(&remember);
    rig.press("space");
    assert_eq!(
        rig.counts.remember.get(),
        1,
        "Space on the checkbox toggles it"
    );
    assert_eq!(rig.counts.sign_in.get(), 0, "and does not sign in");
}

fn escape_cancels_the_remove_dialog_and_never_removes() {
    let mut rig = rig(removing());
    let dialog = rig.focus.dialog.clone();
    rig.focus(&dialog);
    rig.press("escape");
    assert_eq!(
        rig.counts.cancel_remove.get(),
        1,
        "Escape with the dialog focused"
    );
    rig.press("tab");
    let confirm = rig.button(photon::elements::REMOVE_CONFIRM);
    assert!(rig.focused(&confirm), "Tab from the dialog lands on Remove");
    rig.press("escape");
    assert_eq!(
        rig.counts.cancel_remove.get(),
        2,
        "Escape with Remove focused"
    );
    assert_eq!(rig.counts.confirm_remove.get(), 0, "Escape never removes");
}

fn tab_stays_inside_the_remove_dialog() {
    let mut rig = rig(removing());
    let dialog = rig.focus.dialog.clone();
    let (confirm, cancel) = (
        rig.button(photon::elements::REMOVE_CONFIRM),
        rig.button(photon::elements::REMOVE_CANCEL),
    );
    rig.focus(&dialog);
    for expected in [&confirm, &cancel, &confirm, &cancel] {
        rig.press("tab");
        assert!(rig.focused(expected), "Tab cycles Remove / Cancel");
    }
}

fn cmd_q_quits_from_a_focused_field() {
    let mut rig = rig(entry());
    let address = rig.focus.address.clone();
    rig.focus(&address);
    rig.press("h t t p s");
    assert_eq!(rig.counts.quit.get(), 0, "typing does not quit");
    rig.press("cmd-q");
    assert_eq!(
        rig.counts.quit.get(),
        1,
        "Cmd-Q in the address field reaches the app's Quit"
    );
    assert_eq!(rig.counts.submit_address.get(), 0, "Cmd-Q is not Return");
}

fn described_text_tab_does_not_save() {
    let mut rig = rig(described_text_screen());
    let field = rig.button(DESCRIBED_LANGUAGE);

    rig.focus(&field);
    rig.press("f r");
    assert!(
        !rig.counts.account_field_edits.borrow().is_empty(),
        "typing updates the draft live"
    );
    assert_eq!(rig.counts.described_save.get(), 0);

    rig.press("tab");
    assert!(
        !rig.focused(&field),
        "Tab moves focus out of the text field"
    );
    assert_eq!(
        rig.counts.described_save.get(),
        0,
        "Tab out of a described text field must not save"
    );
}

fn described_text_blur_does_not_save() {
    let mut rig = rig(described_text_screen());
    let field = rig.button(DESCRIBED_LANGUAGE);

    rig.focus(&field);
    rig.press("d e");
    assert_eq!(rig.counts.described_save.get(), 0);

    rig.blur();
    assert!(
        !rig.focused(&field),
        "blur removes focus from the text field"
    );
    assert_eq!(
        rig.counts.described_save.get(),
        0,
        "blurring a described text field must not save"
    );
}

fn described_text_outside_click_does_not_save() {
    let mut rig = rig(described_text_screen());
    let field = rig.button(DESCRIBED_LANGUAGE);

    rig.focus(&field);
    rig.press("e s");
    assert_eq!(rig.counts.described_save.get(), 0);

    // Mouse-down outside the input bounds triggers `input.rs`'s capture-phase `commit_edit`.
    rig.click_at(5.0, 5.0);
    assert_eq!(
        rig.counts.described_save.get(),
        0,
        "an outside click must not save a described text field"
    );
}

fn described_text_enter_dispatches_exactly_one_save() {
    let mut rig = rig(described_text_screen());
    let field = rig.button(DESCRIBED_LANGUAGE);

    rig.focus(&field);
    rig.press("f r");
    assert_eq!(rig.counts.described_save.get(), 0);
    rig.press("enter");
    assert_eq!(
        rig.counts.described_save.get(),
        1,
        "Enter in a described text field dispatches exactly one save"
    );
    rig.held("enter");
    assert_eq!(
        rig.counts.described_save.get(),
        1,
        "a held Enter's repeats save nothing"
    );
    assert!(rig.focused(&field), "and leave the focus in the field");
    for key in ["shift-enter", "cmd-enter"] {
        rig.focus(&field);
        rig.press(key);
        assert_eq!(rig.counts.described_save.get(), 1, "{key} saves nothing");
    }
}

fn described_text_save_button_saves() {
    let mut rig = rig(described_text_screen());
    let save = rig.button(DESCRIBED_LANGUAGE_SAVE);

    rig.focus(&save);
    rig.press("enter");
    assert_eq!(
        rig.counts.described_save.get(),
        1,
        "activating the Save button dispatches exactly one save"
    );
}

fn account_password_screen() -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "account-password")
        .expect("account-password fixture")
        .screen
}

fn account_rename_screen() -> Screen {
    account_rename_screen_with_draft("Old")
}

fn account_rename_screen_with_draft(draft: &str) -> Screen {
    use photon::model::account::{
        Btn, ButtonKind, Dialog, Field, RENAME_CANCEL, RENAME_FIELD, RENAME_SAVE,
    };
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|f| f.name == "account-devices")
        .expect("account-devices fixture")
        .screen;
    let Screen::Frame(frame) = &mut screen else {
        unreachable!()
    };
    let photon::screens::Page::Account(account) = &mut frame.page else {
        unreachable!()
    };
    let btn = |id: &str, label: &str, kind, enabled| Btn {
        id: id.into(),
        label: label.into(),
        kind,
        enabled,
        action: None,
        words: quasar_client_core::ui::LabelContext::Default,
        row: None,
    };
    account.dialog = Some(Dialog {
        title: "Rename device".into(),
        body: Vec::new(),
        field: Some(Field {
            id: RENAME_FIELD.into(),
            label: "Device name".into(),
            placeholder: "Living room".into(),
            text: draft.into(),
            secret: None,
            enabled: true,
            submit: Some(RENAME_SAVE.into()),
        }),
        list: Vec::new(),
        buttons: vec![
            btn(RENAME_CANCEL, "Cancel", ButtonKind::Quiet, true),
            btn(
                RENAME_SAVE,
                "Save",
                ButtonKind::Primary,
                !draft.trim().is_empty(),
            ),
        ],
        focus: RENAME_FIELD.into(),
    });
    screen
}

fn disabled_described_text_screen() -> Screen {
    let mut screen = described_text_screen();
    let Screen::Frame(frame) = &mut screen else {
        unreachable!()
    };
    let photon::screens::Page::Account(account) = &mut frame.page else {
        unreachable!()
    };
    for block in &mut account.card.blocks {
        if let photon::model::account::Block::Field { field, .. } = block {
            if field.id == DESCRIBED_LANGUAGE {
                field.enabled = false;
            }
        }
    }
    screen
}

/// Site pin (`screens::text_input`): typing into the add-server and sign-in fields flows into
/// their text callbacks, and Escape neither clears (`ClearSearch` is not attached) nor backs out.
fn form_fields_emit_text_changes_and_escape_does_not_clear_or_back() {
    let mut rig = rig(entry());
    let address = rig.focus.address.clone();
    rig.focus(&address);
    rig.press("h i");
    assert_eq!(
        rig.counts.address_edits.borrow().last().map(String::as_str),
        Some("hi")
    );
    let before = rig.counts.address_edits.borrow().len();
    rig.press("escape");
    assert_eq!(
        rig.counts.address_edits.borrow().len(),
        before,
        "Escape must not clear address"
    );
    assert_eq!(
        rig.counts.form_back.get(),
        0,
        "Escape in address must not back out"
    );

    let mut rig = self::rig(sign_in());
    let (email, password) = (rig.focus.email.clone(), rig.focus.password.clone());
    rig.focus(&email);
    rig.press("a b");
    assert_eq!(
        rig.counts.email_edits.borrow().last().map(String::as_str),
        Some("ab")
    );
    let before = rig.counts.email_edits.borrow().len();
    rig.press("escape");
    assert_eq!(rig.counts.email_edits.borrow().len(), before);
    assert_eq!(rig.counts.form_back.get(), 0);

    rig.focus(&password);
    rig.press("x y");
    assert_eq!(
        rig.counts
            .password_edits
            .borrow()
            .last()
            .map(String::as_str),
        Some("xy")
    );
    let before = rig.counts.password_edits.borrow().len();
    rig.press("escape");
    assert_eq!(rig.counts.password_edits.borrow().len(), before);
    assert_eq!(rig.counts.form_back.get(), 0);
}

/// Site pin (`account_view::field_view`, described text): Escape clears via `PhotonText`
/// `ClearSearch` without saving, and Shift-Tab moves focus out without saving.
fn described_text_escape_clears_and_shift_tab_moves_without_saving() {
    let mut rig = rig(described_text_screen());
    let field = rig.button(DESCRIBED_LANGUAGE);
    rig.focus(&field);
    rig.press("f r");
    rig.press("escape");
    assert_eq!(
        rig.counts.account_field_edits.borrow().last(),
        Some(&(DESCRIBED_LANGUAGE.to_owned(), String::new())),
        "Escape clears described text field via ClearSearch"
    );
    assert_eq!(rig.counts.described_save.get(), 0);
    rig.focus(&field);
    rig.press("shift-tab");
    assert!(
        !rig.focused(&field),
        "Shift-Tab moves focus out of described text field"
    );
    assert_eq!(rig.counts.described_save.get(), 0);
}

/// The library with the palette open over it.
fn palette_screen() -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "library-palette")
        .expect("the palette's fixture")
        .screen
}

/// In a text field over the frame Left and Right move the caret, and never the focus: also at the
/// start and at the end of the text, where there is nowhere left for the caret to go.
fn left_and_right_move_the_caret_in(screen: Screen, id: &'static str) {
    let mut rig = rig(screen);
    let text = |rig: &Rig| -> String {
        if id == photon::elements::PALETTE_SEARCH {
            return rig.counts.palette_edits.borrow().last().cloned().unwrap();
        }
        let edits = rig.counts.account_field_edits.borrow();
        let (field, text) = edits.last().unwrap();
        assert_eq!(field, id);
        text.clone()
    };
    let field = rig.button(id);
    rig.focus(&field);
    rig.press("a b left x");
    assert!(
        text(&rig).contains("axb"),
        "{id}: Left, in {:?}",
        text(&rig)
    );
    rig.press("left right y");
    assert!(
        text(&rig).contains("axyb"),
        "{id}: Right, in {:?}",
        text(&rig)
    );
    let far = |key: &str| vec![key; text(&rig).len() + 2].join(" ");
    let (left, right) = (far("left"), far("right"));
    rig.press(&left);
    assert!(rig.focused(&field), "{id}: Left at the start stays");
    rig.press("s");
    assert!(text(&rig).starts_with('s'), "{id}: the start");
    rig.press(&right);
    assert!(rig.focused(&field), "{id}: Right at the end stays");
    rig.press("e");
    assert!(text(&rig).ends_with('e'), "{id}: the end");
    assert_eq!(rig.counts.focus_moves.get(), 0, "{id}: no focus move");
}

fn left_and_right_move_the_caret_in_the_palette() {
    left_and_right_move_the_caret_in(palette_screen(), photon::elements::PALETTE_SEARCH);
}

fn left_and_right_move_the_caret_in_account_fields() {
    use photon::model::account::{PASSWORD_CURRENT, RENAME_FIELD};
    left_and_right_move_the_caret_in(account_password_screen(), PASSWORD_CURRENT);
    left_and_right_move_the_caret_in(account_rename_screen(), RENAME_FIELD);
}

/// Site pin (`account_view::field_view`, password & rename fields): Tab advances focus (window
/// order on the password card, modal cycle in the rename dialog), Enter submits the rename and
/// not the password, typing flows to `account_field`, and Escape clears via `ClearSearch`.
fn account_non_described_fields_advance_tab_submit_the_rename_only_and_clear_on_escape() {
    let mut rig = rig(account_password_screen());
    let current = rig.button(photon::model::account::PASSWORD_CURRENT);
    let new = rig.button(photon::model::account::PASSWORD_NEW);
    rig.focus(&current);
    rig.press("a b");
    assert_eq!(
        rig.counts.account_field_edits.borrow().last(),
        Some(&(
            photon::model::account::PASSWORD_CURRENT.to_owned(),
            "ab".to_owned()
        ))
    );
    rig.press("tab");
    assert!(
        rig.focused(&new),
        "Tab must advance from current to new password field"
    );
    rig.focus(&current);
    rig.press("enter");
    assert_eq!(
        rig.counts.password_submit.get(),
        0,
        "Enter must not submit password"
    );
    rig.focus(&current);
    rig.press("escape");
    assert_eq!(
        rig.counts.account_field_edits.borrow().last(),
        Some(&(
            photon::model::account::PASSWORD_CURRENT.to_owned(),
            String::new()
        ))
    );

    let mut rig = self::rig(account_rename_screen());
    let rename = rig.button(photon::model::account::RENAME_FIELD);
    let cancel = rig.button(photon::model::account::RENAME_CANCEL);
    rig.focus(&rename);
    rig.press("x");
    assert!(rig
        .counts
        .account_field_edits
        .borrow()
        .iter()
        .any(|(id, _)| id == photon::model::account::RENAME_FIELD));
    rig.press("tab");
    assert!(
        rig.focused(&cancel),
        "Tab must advance from Account rename field to Cancel"
    );
    rig.focus(&rename);
    assert_eq!(rig.counts.rename_save.get(), 0, "Tab must not save");
    rig.press("enter");
    assert_eq!(
        rig.counts.rename_save.get(),
        1,
        "Enter in the rename field is its Save"
    );
    rig.focus(&rename);
    rig.press("escape");
    assert_eq!(
        rig.counts.account_field_edits.borrow().last(),
        Some(&(
            photon::model::account::RENAME_FIELD.to_owned(),
            String::new()
        ))
    );
}

/// Site pin (`account_view::field_view`, disabled described text): marks `AriaState::Disabled`
/// and suppresses Enter submit.
fn disabled_described_text_field_does_not_submit_on_enter() {
    let mut rig = rig(disabled_described_text_screen());
    let disabled = rig.cx.update(|app| {
        app.global::<gpui_ui_kit::AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .find(|n| matches!(&n.element_id, gpui::ElementId::Name(id) if id.as_ref() == DESCRIBED_LANGUAGE))
            .is_some_and(|n| n.props.states.contains(&gpui_ui_kit::AriaState::Disabled))
    });
    assert!(
        disabled,
        "disabled described text field must mark AriaState::Disabled"
    );
    let field = rig.button(DESCRIBED_LANGUAGE);
    rig.focus(&field);
    rig.press("enter");
    assert_eq!(
        rig.counts.described_save.get(),
        0,
        "Enter on disabled field must not save"
    );
}

fn couch_leave_screen() -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "couch-leave")
        .expect("couch-leave fixture")
        .screen
}

fn tab_stays_inside_the_couch_prompt() {
    let mut rig = rig(couch_leave_screen());
    let dialog = rig.focus.dialog.clone();
    let (leave, stay) = (
        rig.button(photon::elements::COUCH_LEAVE),
        rig.button(photon::elements::COUCH_STAY),
    );
    rig.focus(&dialog);
    for expected in [&leave, &stay, &leave, &stay] {
        rig.press("tab");
        assert!(rig.focused(expected), "Tab cycles Leave Couch mode / Stay");
    }
    rig.press("shift-tab");
    assert!(rig.focused(&leave), "Shift-Tab wraps back to Leave");
}

fn escape_and_stay_close_the_couch_prompt_without_leaving() {
    let mut rig = rig(couch_leave_screen());
    let dialog = rig.focus.dialog.clone();
    let (leave, stay) = (
        rig.button(photon::elements::COUCH_LEAVE),
        rig.button(photon::elements::COUCH_STAY),
    );
    rig.focus(&dialog);
    rig.press("escape");
    assert_eq!(rig.counts.couch_stay.get(), 1, "Escape with dialog focused");
    assert_eq!(rig.counts.couch_leave.get(), 0, "Escape never leaves");

    rig.press("tab");
    assert!(rig.focused(&leave), "Tab lands on Leave Couch mode");
    rig.press("escape");
    assert_eq!(
        rig.counts.couch_stay.get(),
        2,
        "Escape with Leave button focused"
    );
    assert_eq!(rig.counts.couch_leave.get(), 0, "Escape never leaves");

    rig.press("tab");
    assert!(rig.focused(&stay), "Tab lands on Stay");
    rig.press("enter");
    assert_eq!(
        rig.counts.couch_stay.get(),
        3,
        "Enter on Stay closes the prompt"
    );
    assert_eq!(rig.counts.couch_leave.get(), 0, "Stay never leaves");
}

/// Pin 1 (#181): in the password-change card, Tab and Shift-Tab move through every field in
/// visual order and out to the next pressable (Update password), and Shift-Tab returns back in.
fn account_password_tab_walks_fields_and_button_and_shift_tab_returns() {
    use photon::model::account::{
        PASSWORD_CONFIRM, PASSWORD_CURRENT, PASSWORD_NEW, PASSWORD_SUBMIT,
    };
    let mut rig = rig(account_password_screen());
    let sessions = rig.button("account.section.sessions");
    let current = rig.button(PASSWORD_CURRENT);
    let new = rig.button(PASSWORD_NEW);
    let confirm = rig.button(PASSWORD_CONFIRM);
    let submit = rig.button(PASSWORD_SUBMIT);

    rig.focus(&sessions);
    rig.press("tab");
    assert!(
        rig.focused(&current),
        "Tab from last section row enters current password field"
    );
    rig.press("tab");
    assert!(rig.focused(&new), "Tab: current -> new password");
    rig.press("tab");
    assert!(rig.focused(&confirm), "Tab: new -> confirm password");
    rig.press("tab");
    assert!(
        rig.focused(&submit),
        "Tab: confirm -> Update password button"
    );

    rig.press("shift-tab");
    assert!(
        rig.focused(&confirm),
        "Shift-Tab: Update password button -> confirm password"
    );
    rig.press("shift-tab");
    assert!(rig.focused(&new), "Shift-Tab: confirm -> new password");
    rig.press("shift-tab");
    assert!(rig.focused(&current), "Shift-Tab: new -> current password");
    rig.press("shift-tab");
    assert!(
        rig.focused(&sessions),
        "Shift-Tab: current password -> previous pressable (Sessions section)"
    );
}

/// Pin 2 (#181): in the rename dialog, Tab and Shift-Tab cycle through field and buttons and
/// wrap, never leaving the modal.
fn account_rename_dialog_tab_and_shift_tab_cycle_and_wrap() {
    use photon::model::account::{RENAME_CANCEL, RENAME_FIELD, RENAME_SAVE};
    let mut rig = rig(account_rename_screen());
    let field = rig.button(RENAME_FIELD);
    let cancel = rig.button(RENAME_CANCEL);
    let save = rig.button(RENAME_SAVE);
    let behind = rig.button("account.section.devices");

    rig.focus(&field);
    for (expected, msg) in [
        (&cancel, "Tab: rename field -> Cancel"),
        (&save, "Tab: Cancel -> Save"),
        (&field, "Tab wraps: Save -> rename field"),
        (&cancel, "Tab second cycle: rename field -> Cancel"),
    ] {
        rig.press("tab");
        assert!(rig.focused(expected), "{msg}");
        assert!(!rig.focused(&behind), "Tab must never leave the modal");
    }

    for (expected, msg) in [
        (&field, "Shift-Tab: Cancel -> rename field"),
        (&save, "Shift-Tab wraps: rename field -> Save"),
        (&cancel, "Shift-Tab: Save -> Cancel"),
        (&field, "Shift-Tab: Cancel -> rename field"),
    ] {
        rig.press("shift-tab");
        assert!(rig.focused(expected), "{msg}");
        assert!(
            !rig.focused(&behind),
            "Shift-Tab must never leave the modal"
        );
    }
}

/// Pin 3 (#181): a single-field context (rename dialog with an empty draft so Save is disabled,
/// leaving one field and one button) never traps Tab: Tab leaves the field to the dialog's
/// enabled button and wraps back.
fn account_single_field_rename_dialog_never_traps_tab() {
    use photon::model::account::{RENAME_CANCEL, RENAME_FIELD, RENAME_SAVE};
    let mut rig = rig(account_rename_screen_with_draft(""));
    let field = rig.button(RENAME_FIELD);
    let cancel = rig.button(RENAME_CANCEL);
    let save = rig.button(RENAME_SAVE);

    rig.focus(&field);
    rig.press("tab");
    assert!(
        rig.focused(&cancel),
        "Tab leaves single field to Cancel button"
    );
    assert!(!rig.focused(&save), "disabled Save button is skipped");
    rig.press("tab");
    assert!(
        rig.focused(&field),
        "Tab wraps from Cancel back to single field"
    );
    rig.press("shift-tab");
    assert!(
        rig.focused(&cancel),
        "Shift-Tab wraps from single field to Cancel"
    );
    rig.press("shift-tab");
    assert!(
        rig.focused(&field),
        "Shift-Tab returns from Cancel to single field"
    );
}

/// #208 review: a disabled field is not a Tab stop. While a password change is in progress the
/// three fields are disabled, and Tab from the section list goes past them (as it already skips
/// the disabled Update button), not onto greyed-out inputs.
fn account_busy_password_fields_are_not_tab_stops() {
    use photon::model::account::{PASSWORD_CONFIRM, PASSWORD_CURRENT, PASSWORD_NEW};
    let screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "account-password-busy")
        .expect("account-password-busy fixture")
        .screen;
    let mut rig = rig(screen);
    let sessions = rig.button("account.section.sessions");
    let fields = [PASSWORD_CURRENT, PASSWORD_NEW, PASSWORD_CONFIRM];
    rig.focus(&sessions);
    for _ in 0..4 {
        rig.press("tab");
        assert_eq!(
            rig.focused_among(&fields),
            None,
            "Tab must not land on a disabled password field"
        );
    }
}

/// #301: the name field, cleared by Escape and filled again while it stays on screen, is typed in
/// behind the name.
fn a_rename_field_refilled_in_place_is_typed_in_at_its_end() {
    use photon::model::account::RENAME_FIELD;
    let mut rig = rig(account_rename_screen_with_draft("Old"));
    let field = rig.button(RENAME_FIELD);
    rig.focus(&field);
    rig.press("x escape");
    rig.show(account_rename_screen_with_draft(""));
    rig.show(account_rename_screen_with_draft("Old"));
    rig.press("z");
    assert_eq!(
        rig.counts.account_field_edits.borrow().last(),
        Some(&(RENAME_FIELD.to_owned(), "Oldz".to_owned()))
    );
}

/// #224: in the rename dialog, Escape in the name field clears it, and Escape in the then empty
/// field is the frame's Back, which closes the dialog (`AppModel::go_back`, as from its buttons).
/// A field of the page itself keeps Escape: empty, it never goes back.
fn escape_clears_the_rename_field_then_leaves_the_dialog() {
    use photon::model::account::{PASSWORD_CURRENT, RENAME_CANCEL, RENAME_FIELD};
    let mut rig = rig(account_rename_screen_with_draft("Old"));
    let field = rig.button(RENAME_FIELD);
    rig.focus(&field);
    rig.press("escape");
    assert_eq!(
        *rig.counts.account_field_edits.borrow(),
        [(RENAME_FIELD.to_owned(), String::new())],
        "the first Escape clears the field"
    );
    assert_eq!(rig.counts.go_back.get(), 0, "and keeps the dialog open");

    rig.show(account_rename_screen_with_draft(""));
    assert!(rig.focused(&field), "the cleared field keeps focus");
    rig.press("escape");
    assert_eq!(
        rig.counts.go_back.get(),
        1,
        "Escape in the empty field leaves the dialog"
    );
    assert_eq!(
        rig.counts.account_field_edits.borrow().len(),
        1,
        "with nothing left to clear"
    );
    let cancel = rig.button(RENAME_CANCEL);
    rig.focus(&cancel);
    rig.press("escape");
    assert_eq!(
        rig.counts.go_back.get(),
        2,
        "the same way as Escape on Cancel"
    );

    let mut rig = self::rig(account_password_screen());
    let current = rig.button(PASSWORD_CURRENT);
    rig.focus(&current);
    rig.press("escape");
    assert_eq!(
        rig.counts.go_back.get(),
        0,
        "Escape in an empty field of the page never goes back"
    );
}

/// Pin 4 (#181): the sequence of focused element ids walked by Tab matches the on-screen
/// top-to-bottom, left-to-right visual order read from `photon::theme::placed(id)`.
fn account_field_tab_order_matches_visual_order() {
    use photon::model::account::{
        PASSWORD_CONFIRM, PASSWORD_CURRENT, PASSWORD_NEW, PASSWORD_SUBMIT, RENAME_CANCEL,
        RENAME_FIELD, RENAME_SAVE,
    };

    fn visual_order(ids: &[&'static str]) -> Vec<&'static str> {
        let mut positioned: Vec<(&'static str, f32, f32)> = ids
            .iter()
            .map(|&id| {
                let bounds = photon::theme::placed(id)
                    .unwrap_or_else(|| panic!("{id} was not recorded in theme::placed"));
                (id, f32::from(bounds.origin.y), f32::from(bounds.origin.x))
            })
            .collect();
        positioned.sort_by(|(_, y1, x1), (_, y2, x2)| {
            // Controls on the same visual row (within 2 pt) order left-to-right.
            if (y1 - y2).abs() <= 2.0 {
                x1.total_cmp(x2)
            } else {
                y1.total_cmp(y2)
            }
        });
        positioned.into_iter().map(|(id, _, _)| id).collect()
    }

    fn walk_tab(
        rig: &mut Rig,
        start: &'static str,
        candidates: &[&'static str],
    ) -> Vec<&'static str> {
        let handle = rig.button(start);
        rig.focus(&handle);
        let mut seen = Vec::with_capacity(candidates.len());
        for step in 0..candidates.len() {
            if step > 0 {
                rig.press("tab");
            }
            let focused = rig
                .focused_among(candidates)
                .unwrap_or_else(|| panic!("step {step}: focus left {candidates:?}"));
            seen.push(focused);
        }
        seen
    }

    let password_ids = [
        PASSWORD_CURRENT,
        PASSWORD_NEW,
        PASSWORD_CONFIRM,
        PASSWORD_SUBMIT,
    ];
    let mut pw_rig = rig(account_password_screen());
    let pw_visual = visual_order(&password_ids);
    let pw_walked = walk_tab(&mut pw_rig, pw_visual[0], &password_ids);
    assert_eq!(
        pw_walked, pw_visual,
        "password-change card Tab order must match top-to-bottom/left-to-right visual order"
    );

    let rename_ids = [RENAME_FIELD, RENAME_CANCEL, RENAME_SAVE];
    let mut rename_rig = rig(account_rename_screen());
    let rename_visual = visual_order(&rename_ids);
    let rename_walked = walk_tab(&mut rename_rig, rename_visual[0], &rename_ids);
    assert_eq!(
        rename_walked, rename_visual,
        "rename dialog Tab order must match top-to-bottom/left-to-right visual order"
    );
}

const CASES: &[(&str, fn())] = &[
    (
        "tab_walks_the_add_server_form_and_shift_tab_walks_back",
        tab_walks_the_add_server_form_and_shift_tab_walks_back,
    ),
    ("tab_walks_the_sign_in_form", tab_walks_the_sign_in_form),
    (
        "return_submits_the_focused_form_once",
        return_submits_the_focused_form_once,
    ),
    (
        "leaving_a_field_does_not_submit",
        leaving_a_field_does_not_submit,
    ),
    (
        "escape_cancels_the_trust_dialog_from_the_dialog_and_from_its_buttons",
        escape_cancels_the_trust_dialog_from_the_dialog_and_from_its_buttons,
    ),
    (
        "tab_stays_inside_the_trust_dialog",
        tab_stays_inside_the_trust_dialog,
    ),
    (
        "cmd_q_quits_from_a_focused_field",
        cmd_q_quits_from_a_focused_field,
    ),
    (
        "space_toggles_remember_password_and_does_not_sign_in",
        space_toggles_remember_password_and_does_not_sign_in,
    ),
    (
        "escape_cancels_the_remove_dialog_and_never_removes",
        escape_cancels_the_remove_dialog_and_never_removes,
    ),
    (
        "tab_stays_inside_the_remove_dialog",
        tab_stays_inside_the_remove_dialog,
    ),
    (
        "tab_stays_inside_the_couch_prompt",
        tab_stays_inside_the_couch_prompt,
    ),
    (
        "escape_and_stay_close_the_couch_prompt_without_leaving",
        escape_and_stay_close_the_couch_prompt_without_leaving,
    ),
    (
        "described_text_tab_does_not_save",
        described_text_tab_does_not_save,
    ),
    (
        "described_text_blur_does_not_save",
        described_text_blur_does_not_save,
    ),
    (
        "described_text_outside_click_does_not_save",
        described_text_outside_click_does_not_save,
    ),
    (
        "described_text_enter_dispatches_exactly_one_save",
        described_text_enter_dispatches_exactly_one_save,
    ),
    (
        "described_text_save_button_saves",
        described_text_save_button_saves,
    ),
    (
        "form_fields_emit_text_changes_and_escape_does_not_clear_or_back",
        form_fields_emit_text_changes_and_escape_does_not_clear_or_back,
    ),
    (
        "described_text_escape_clears_and_shift_tab_moves_without_saving",
        described_text_escape_clears_and_shift_tab_moves_without_saving,
    ),
    (
        "left_and_right_move_the_caret_in_the_palette",
        left_and_right_move_the_caret_in_the_palette,
    ),
    (
        "left_and_right_move_the_caret_in_account_fields",
        left_and_right_move_the_caret_in_account_fields,
    ),
    (
        "account_non_described_fields_advance_tab_submit_the_rename_only_and_clear_on_escape",
        account_non_described_fields_advance_tab_submit_the_rename_only_and_clear_on_escape,
    ),
    (
        "disabled_described_text_field_does_not_submit_on_enter",
        disabled_described_text_field_does_not_submit_on_enter,
    ),
    (
        "account_password_tab_walks_fields_and_button_and_shift_tab_returns",
        account_password_tab_walks_fields_and_button_and_shift_tab_returns,
    ),
    (
        "account_rename_dialog_tab_and_shift_tab_cycle_and_wrap",
        account_rename_dialog_tab_and_shift_tab_cycle_and_wrap,
    ),
    (
        "account_single_field_rename_dialog_never_traps_tab",
        account_single_field_rename_dialog_never_traps_tab,
    ),
    (
        "escape_clears_the_rename_field_then_leaves_the_dialog",
        escape_clears_the_rename_field_then_leaves_the_dialog,
    ),
    (
        "a_rename_field_refilled_in_place_is_typed_in_at_its_end",
        a_rename_field_refilled_in_place_is_typed_in_at_its_end,
    ),
    (
        "account_field_tab_order_matches_visual_order",
        account_field_tab_order_matches_visual_order,
    ),
    (
        "account_busy_password_fields_are_not_tab_stops",
        account_busy_password_fields_are_not_tab_stops,
    ),
];

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for (name, _) in CASES {
        let status = std::process::Command::new(&exe).arg(name).status().unwrap();
        println!(
            "test {name} ... {}",
            if status.success() { "ok" } else { "FAILED" }
        );
        failed += u32::from(!status.success());
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
