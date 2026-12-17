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
        screens::render(&self.screen, &self.ui, cx)
    }
}

#[derive(Default, Clone)]
struct Counts {
    submit_address: Rc<Cell<u32>>,
    sign_in: Rc<Cell<u32>>,
    back: Rc<Cell<u32>>,
    trust: Rc<Cell<u32>>,
    quit: Rc<Cell<u32>>,
    remember: Rc<Cell<u32>>,
    confirm_remove: Rc<Cell<u32>>,
    cancel_remove: Rc<Cell<u32>>,
    couch_leave: Rc<Cell<u32>>,
    couch_stay: Rc<Cell<u32>>,
    described_save: Rc<Cell<u32>>,
    account_field_edits: Rc<RefCell<Vec<(String, String)>>>,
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
            actions.cancel_remove = count(&c.cancel_remove);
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
                    _ => return,
                };
                cell.set(cell.get() + 1);
            });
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

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        let handle = handle.clone();
        self.cx
            .update_window(self.window, |_, window, _| handle.is_focused(window))
            .unwrap()
    }

    fn button(&mut self, id: &'static str) -> FocusHandle {
        self.cx.update(|app| Button::focus_handle_for(id, app))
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
