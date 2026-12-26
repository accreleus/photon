//! The text in a text field follows the person's text size (issue #391): in every kind of field the
//! app has, with the Mac's real text system and the app's font. The letters, a password's dots, the
//! placeholder, the caret and the field's height grow with the text size and with the display's
//! scale, each taken once; the padding does not grow with the text.
//!
//! The kit's side, with a field that has no text size too, is in
//! `third_party/gpui_ui_kit/src/input/size_tests.rs`.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/caret_place.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext,
    IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Platform as _, PlatformInput, Render, ScrollDelta, ScrollWheelEvent, TouchPhase,
    Window,
};
use photon::device::Form;
use photon::elements::{
    self, ADD_SERVER_ADDRESS, LIBRARY_SEARCH, PALETTE_SEARCH, SIGN_IN_EMAIL, SIGN_IN_PASSWORD,
};
use photon::model::account::{
    AccountLayout, Block, Btn, ButtonKind, Dialog, Field, PASSWORD_CONFIRM, PASSWORD_CURRENT,
    PASSWORD_NEW, PASSWORD_SUBMIT, RENAME_FIELD, RENAME_SAVE,
};
use photon::screens::{self, Actions, Chrome, Focus, Masked, Page, Ring, Screen, Ui};
use photon::theme::{tokens, Layout};

/// A window every field is wide enough in for ten letters, at each size here.
const WINDOW: (f32, f32) = (1400.0, 1200.0);
/// What `/play` has of a phone held sideways, and the same with the phone's keyboard open.
const SIDEWAYS: (f32, f32) = (844.0, 350.0);
const KEYBOARD: (f32, f32) = (844.0, 200.0);
/// The person's text sizes above the usual one.
const LARGE: f32 = tokens::TEXT_SCALE_LARGE;
const LARGEST: f32 = tokens::TEXT_SCALE_LARGEST;
/// GPUI's line height for a text.
const LEADING: f32 = std::f32::consts::GOLDEN_RATIO;
/// How long one case may take. Each runs for a few seconds.
const CASE_LIMIT: Duration = Duration::from_secs(40);
/// Stands for the described setting's field, whose id is the server's.
const DESCRIBED: &str = "described";

struct View {
    screen: Rc<RefCell<Screen>>,
    layout: Rc<Cell<Layout>>,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        photon::theme::sync_layout(self.layout.get(), window, cx);
        screens::render(&self.screen.borrow(), &self.ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    layout: Rc<Cell<Layout>>,
    focus: Focus,
    /// The field's element id.
    field: String,
}

/// What a frame drew of a field: its height and its caret's, and how wide ten "m" and ten "@" are.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    field: Pixels,
    caret: Pixels,
    m: Pixels,
    at: Pixels,
}

fn fixture(name: &str) -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .screen
}

/// The screen that has the field `field`.
fn screen_of(field: &str) -> Screen {
    match field {
        SIGN_IN_EMAIL | SIGN_IN_PASSWORD => fixture("sign-in-empty"),
        ADD_SERVER_ADDRESS => fixture("add-server-empty"),
        LIBRARY_SEARCH => fixture("frame-search"),
        PALETTE_SEARCH => fixture("home-palette-keys"),
        PASSWORD_NEW => fixture("account-password"),
        DESCRIBED => fixture("account-described-text-empty"),
        RENAME_FIELD => {
            let mut screen = fixture("account-devices");
            account(&mut screen).dialog = Some(rename());
            screen
        }
        _ => panic!("no screen for {field}"),
    }
}

fn account(screen: &mut Screen) -> &mut photon::model::account::Account {
    let Screen::Frame(frame) = screen else {
        panic!("not a page");
    };
    let Page::Account(account) = &mut frame.page else {
        panic!("not the account");
    };
    account
}

/// The "Rename device" dialog.
fn rename() -> Dialog {
    Dialog {
        title: "Rename device".into(),
        body: Vec::new(),
        field: Some(Field {
            id: RENAME_FIELD.into(),
            label: "Device name".into(),
            placeholder: "Living room".into(),
            text: String::new(),
            secret: None,
            enabled: true,
            submit: None,
        }),
        list: Vec::new(),
        buttons: vec![Btn {
            id: RENAME_SAVE.into(),
            label: "Save".into(),
            kind: ButtonKind::Primary,
            enabled: true,
            action: None,
            words: quasar_client_core::ui::LabelContext::Default,
            row: None,
        }],
        focus: RENAME_FIELD.into(),
    }
}

/// The account's field `field`, on its card or in its dialog.
fn account_field<'a>(screen: &'a mut Screen, field: &str) -> &'a mut Field {
    let account = account(screen);
    if let Some(dialog) = &mut account.dialog {
        return dialog.field.as_mut().expect("the dialog's field");
    }
    let mut fields = account
        .card
        .blocks
        .iter_mut()
        .filter_map(|block| match block {
            Block::Field { field, .. } => Some(field),
            _ => None,
        });
    fields
        .find(|held| field == DESCRIBED || held.id == field)
        .unwrap_or_else(|| panic!("no field {field} on the card"))
}

/// The screen's field `field` holds `text`.
fn put(screen: &mut Screen, field: &str, text: &str) {
    let on_the_account =
        matches!(&*screen, Screen::Frame(frame) if matches!(frame.page, Page::Account(_)));
    if on_the_account {
        let field = account_field(screen, field);
        match &mut field.secret {
            Some(secret) => *secret = Masked::new(text),
            None => text.clone_into(&mut field.text),
        }
        return;
    }
    match (screen, field) {
        (Screen::SignIn(form), SIGN_IN_EMAIL) => text.clone_into(&mut form.email),
        (Screen::SignIn(form), SIGN_IN_PASSWORD) => form.password = Masked::new(text),
        (Screen::AddServer(form), ADD_SERVER_ADDRESS) => text.clone_into(&mut form.address),
        (Screen::Frame(frame), PALETTE_SEARCH) => {
            let palette = frame.palette.as_mut().expect("the palette is open");
            text.clone_into(&mut palette.query);
        }
        (Screen::Frame(frame), LIBRARY_SEARCH) => {
            let Page::Search(library) = &mut frame.page else {
                panic!("not the search");
            };
            text.clone_into(&mut Arc::make_mut(library).query);
        }
        _ => panic!("no field {field} on this screen"),
    }
}

/// `screen` in a window as large as `window` on `form`, laid out as `layout`.
fn rig(
    screen: Screen,
    field: &str,
    form: Form,
    (width, height): (f32, f32),
    layout: Layout,
) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let text_system = gpui_macos::MacPlatform::new(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(layout);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
        // The palette is where it stays from its first frame on.
        app.set_reduce_motion(true);
    });
    let mut screen = screen;
    let field = match field {
        DESCRIBED => account_field(&mut screen, field).id.clone(),
        _ => field.to_owned(),
    };
    let (screen, layout) = (Rc::new(RefCell::new(screen)), Rc::new(Cell::new(layout)));
    let (shown, laid) = (Rc::clone(&screen), Rc::clone(&layout));
    let slot: Rc<RefCell<Option<Focus>>> = Rc::default();
    let kept = Rc::clone(&slot);
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: Chrome::macos(),
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            *kept.borrow_mut() = Some(ui.focus.clone());
            app.new(|_| View {
                screen: shown,
                layout: laid,
                ui,
            })
        })
        .unwrap()
        .into();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        screen,
        layout,
        focus,
        field,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| window.activate_window())
        .unwrap();
    rig.draw();
    rig
}

impl Rig {
    fn draw(&mut self) {
        for _ in 0..2 {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.refresh();
                    let _ = window.draw(app);
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    /// Everything at `scale` times its size, as on a television or a tablet, and text at `text`
    /// times that, while the field is there.
    fn lay_out(&mut self, scale: f32, text: f32) {
        self.layout.set(
            Layout {
                scale,
                ..Layout::DESKTOP
            }
            .with_text(text),
        );
        self.draw();
    }

    fn holds(&mut self, text: &str) {
        let field = self.field.clone();
        put(&mut self.screen.borrow_mut(), &field, text);
        self.draw();
    }

    fn send(&mut self, event: PlatformInput) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.draw();
    }

    /// A click in the middle of the field.
    fn click(&mut self) {
        let position = self.frame().center();
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }));
    }

    fn key(&mut self, key: &str) {
        let keystroke = Keystroke::parse(key).unwrap();
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app);
            })
            .unwrap();
        self.draw();
    }

    fn blur(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| window.blur(app))
            .unwrap();
        self.draw();
    }

    fn bounds(&mut self, mark: &str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(self.window, mark)
            .unwrap()
            .unwrap_or_else(|| panic!("{mark} is not drawn"))
    }

    fn frame(&mut self) -> Bounds<Pixels> {
        self.bounds(&self.field.clone())
    }

    fn caret(&mut self) -> Bounds<Pixels> {
        self.bounds(&format!("{}-cursor", self.field))
    }

    /// The field's name and description in the native accessibility tree.
    fn told(&mut self) -> (String, Option<String>) {
        let json = self
            .cx
            .update_window(self.window, |_, window, _| window.debug_a11y_tree_json())
            .unwrap()
            .expect("gpui built a native tree (GPUI_A11Y_ACTIVE=1)");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let id = format!("Name(\"{}\")", self.field);
        let nodes = tree["nodes"].as_object().expect("the tree's nodes");
        let field = nodes
            .values()
            .find(|node| node["element_id"].as_str() == Some(&id))
            .unwrap_or_else(|| panic!("{id} is not in the native tree"));
        let text = |name: &str| field["aria"][name].as_str().map(str::to_owned);
        (text("label").unwrap_or_default(), text("description"))
    }

    /// Whether all of the control `id`, or only the `part` points in its middle, is on screen, or
    /// is there once a wheel over what it scrolls in has been turned.
    fn reach(&mut self, id: &str, part: Option<f32>) -> bool {
        for _ in 0..80 {
            let at = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} is not drawn"));
            let clip = photon::theme::placed_clip(id).expect("it has a clip");
            let half = part.map_or(at.size.height, px) / 2.0;
            let (top, bottom) = (at.center().y - half, at.center().y + half);
            if clip.top() <= top && bottom <= clip.bottom() {
                return true;
            }
            let by = px(if top < clip.top() { 12.0 } else { -12.0 });
            let (position, modifiers) = (clip.center(), Modifiers::default());
            self.send(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }));
            self.send(PlatformInput::ScrollWheel(ScrollWheelEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), by)),
                modifiers,
                touch_phase: TouchPhase::Moved,
            }));
        }
        false
    }

    /// From the caret before the text the field holds to the one behind it.
    fn width_of(&mut self, text: &str) -> Pixels {
        self.holds(text);
        self.key("home");
        let start = self.caret().left();
        self.key("end");
        self.caret().left() - start
    }

    /// The field at `scale` and `text`. With the focus and without it, and with nothing but its
    /// placeholder, it is as high.
    fn drawn(&mut self, scale: f32, text: f32) -> Drawn {
        self.lay_out(scale, text);
        self.holds("m");
        self.click();
        let drawn = Drawn {
            m: self.width_of(&"m".repeat(10)),
            at: self.width_of(&"@".repeat(10)),
            field: self.frame().size.height,
            caret: self.caret().size.height,
        };
        let case = format!("{} at {scale} and {text}", self.field);
        self.blur();
        let without = self.frame().size.height;
        assert_eq!(without, drawn.field, "{case}: without the focus");
        self.holds("");
        let hint = self.frame().size.height;
        assert_eq!(hint, drawn.field, "{case}: the placeholder");
        drawn
    }
}

/// `one` is `times` as much as `other`. The font sets its letters a little closer when they are
/// larger, and places are rounded to pixels.
fn grown(one: Pixels, other: Pixels, times: f32) -> bool {
    let wanted = f32::from(other) * times;
    let one = f32::from(one);
    wanted * 0.93 - 1.0 < one && one < wanted * 1.03 + 1.0
}

/// The field at the usual size, at the larger text sizes, at a tablet's and a television's display
/// scale, and at a tablet's with the largest text.
fn follows_the_text_size(field: &str) {
    let mut rig = rig(screen_of(field), field, Form::Mac, WINDOW, Layout::DESKTOP);
    let usual = rig.drawn(1.0, 1.0);
    println!("{field}: {usual:?}");
    // What it was before the text size reached it.
    assert_eq!(usual.field, px(40.5), "{field}");
    assert_eq!(usual.caret, px(20.0), "{field}");
    let secret = usual.m == usual.at;
    assert_eq!(
        secret,
        [SIGN_IN_PASSWORD, PASSWORD_NEW].contains(&field),
        "{field}: dots are equally wide, and letters are not: {usual:?}"
    );
    let (pad, tv) = (tokens::FORM_PAD.scale, tokens::FORM_TV.scale);
    for (scale, text) in [
        (1.0, LARGE),
        (1.0, LARGEST),
        (pad, 1.0),
        (pad, LARGEST),
        (tv, 1.0),
    ] {
        let drawn = rig.drawn(scale, text);
        println!("{field} at {scale} and {text}: {drawn:?}");
        let times = scale * text;
        assert!(
            grown(drawn.m, usual.m, times) && grown(drawn.at, usual.at, times),
            "{field} at {scale} and {text}: ten letters are {:?} and {:?} wide, {:?} and {:?} at \
             the usual size",
            drawn.m,
            drawn.at,
            usual.m,
            usual.at
        );
        // The line of text, the padding above and below it, and the border.
        let height = tokens::FIELD_TEXT * times * LEADING + 16.0 + 2.0;
        assert!(
            (drawn.field - px(height)).abs() < px(0.51),
            "{field} at {scale} and {text}: {:?} high, not {height}",
            drawn.field
        );
        assert!(
            (drawn.caret - px(20.0 * times)).abs() < px(0.51),
            "{field} at {scale} and {text}: the caret is {:?} high",
            drawn.caret
        );
    }
    assert_eq!(
        rig.drawn(1.0, 1.0),
        usual,
        "{field}: back at the usual size"
    );
}

fn the_email() {
    follows_the_text_size(SIGN_IN_EMAIL);
}

fn the_password_has_larger_dots() {
    follows_the_text_size(SIGN_IN_PASSWORD);
}

fn the_servers_address() {
    follows_the_text_size(ADD_SERVER_ADDRESS);
}

fn the_devices_name() {
    follows_the_text_size(RENAME_FIELD);
}

fn the_search_page() {
    follows_the_text_size(LIBRARY_SEARCH);
}

fn the_palette() {
    follows_the_text_size(PALETTE_SEARCH);
}

fn a_described_setting() {
    follows_the_text_size(DESCRIBED);
}

fn a_new_password() {
    follows_the_text_size(PASSWORD_NEW);
}

/// A password longer than its field at 135 %: its caret is in the field wherever it stands, and a
/// click goes to the end, as in every password field.
fn a_long_password_keeps_its_caret_in_sight_at_135_percent() {
    let phone = (390.0, 844.0);
    let layout = Layout::DESKTOP.with_text(LARGEST);
    let screen = screen_of(SIGN_IN_PASSWORD);
    let mut rig = rig(screen, SIGN_IN_PASSWORD, Form::Phone, phone, layout);
    let letters = 64;
    rig.holds(&"a".repeat(letters));
    rig.click();
    let sees = |rig: &mut Rig, when: &str| {
        let (frame, caret) = (rig.frame(), rig.caret());
        assert!(
            frame.left() + px(4.0) < caret.left() && caret.right() < frame.right() - px(4.0),
            "{when}: the caret is drawn at {caret:?}, the field at {frame:?}"
        );
        caret.left()
    };
    let end = sees(&mut rig, "after a click");
    for left in (0..letters).rev() {
        rig.key("left");
        sees(&mut rig, &format!("back to {left}"));
    }
    assert!(sees(&mut rig, "at the start") < end - px(100.0));
    rig.click();
    assert_eq!(sees(&mut rig, "after another click"), end);
}

/// A placeholder that is too long for its field stays inside it, on one line, at both text sizes.
fn a_long_placeholder_stays_in_its_field() {
    let phone = (390.0, 844.0);
    let mut screen = screen_of(DESCRIBED);
    account(&mut screen).layout = AccountLayout::Card;
    let mut rig = rig(screen, DESCRIBED, Form::Phone, phone, Layout::DESKTOP);
    let long = "Install default, as the server has it. ".repeat(4);
    for text in [1.0, LARGEST] {
        rig.lay_out(1.0, text);
        let [short, long] = ["Short", long.as_str()].map(|hint| {
            hint.clone_into(
                &mut account_field(&mut rig.screen.borrow_mut(), DESCRIBED).placeholder,
            );
            rig.draw();
            let (frame, mark) = (rig.frame(), format!("{}-placeholder:{hint}", rig.field));
            let words = rig.bounds(&mark);
            assert!(
                frame.left() < words.left() && words.right() < frame.right(),
                "at {text}: the words are at {words:?}, the field at {frame:?}"
            );
            frame
        });
        assert_eq!(long, short, "at {text}");
        assert!(long.right() <= px(phone.0), "at {text}: {long:?}");
    }
}

/// A screen reader hears the label of a field, and while the field is empty its placeholder too,
/// all of it where the field cuts it: the screen shows both. Not one that only repeats the label,
/// nor a password's dots.
fn an_empty_field_tells_its_placeholder_too() {
    // gpui builds the native tree as though a screen reader were there.
    std::env::set_var("GPUI_A11Y_ACTIVE", "1");
    let long = "Install default (America/Argentina/Buenos Aires)";
    let cases = [
        (DESCRIBED, "Language tag", Some(long)),
        (RENAME_FIELD, "Device name", Some("Living room")),
        (
            ADD_SERVER_ADDRESS,
            "Server address",
            Some("https://quasar.example:8443"),
        ),
        (SIGN_IN_EMAIL, "Email", None),
        (SIGN_IN_PASSWORD, "Password", None),
        (PASSWORD_NEW, "New password", None),
        (LIBRARY_SEARCH, "Search your library", None),
        (PALETTE_SEARCH, "Search games and pages", None),
    ];
    for (field, name, more) in cases {
        let mut screen = screen_of(field);
        if field == DESCRIBED {
            account(&mut screen).layout = AccountLayout::Card;
            long.clone_into(&mut account_field(&mut screen, field).placeholder);
        }
        let layout = Layout::DESKTOP.with_text(LARGEST);
        let mut rig = rig(screen, field, Form::Phone, (390.0, 844.0), layout);
        rig.holds("");
        let more = more.map(str::to_owned);
        assert_eq!(rig.told(), (name.to_owned(), more), "{field}, empty");
        rig.holds("something");
        assert_eq!(rig.told(), (name.to_owned(), None), "{field}, not empty");
    }
}

/// On a phone held sideways, with its keyboard open or not, the rename dialog's button is whole on
/// screen, and the line of text in its field is or can be scrolled to.
fn the_rename_dialog_is_in_reach_in_a_low_window() {
    for window in [SIDEWAYS, KEYBOARD] {
        for text in [1.0, LARGEST] {
            let layout = Layout::DESKTOP.with_text(text);
            let screen = screen_of(RENAME_FIELD);
            let mut rig = rig(screen, RENAME_FIELD, Form::Phone, window, layout);
            assert!(rig.reach(RENAME_SAVE, None), "{window:?} at {text}: Save");
            let line = tokens::FIELD_TEXT * text * LEADING;
            assert!(
                rig.reach(RENAME_FIELD, Some(line)),
                "{window:?} at {text}: the field"
            );
            assert!(
                rig.reach(RENAME_SAVE, None),
                "{window:?} at {text}: Save, with the field scrolled to"
            );
        }
    }
}

/// The same for the three fields of the password form and its button, which stand in the
/// account's card. With the keyboard open it is reported only: the page's title and the bar leave
/// the card little room there at the usual text size too.
fn the_password_form_is_in_reach_in_a_low_window() {
    for (window, wanted) in [(SIDEWAYS, true), (KEYBOARD, false)] {
        for text in [1.0, LARGEST] {
            let layout = Layout::DESKTOP.with_text(text);
            let screen = screen_of(PASSWORD_NEW);
            let mut rig = rig(screen, PASSWORD_NEW, Form::Phone, window, layout);
            let line = tokens::FIELD_TEXT * text * LEADING;
            for (id, part) in [
                (PASSWORD_CURRENT, Some(line)),
                (PASSWORD_NEW, Some(line)),
                (PASSWORD_CONFIRM, Some(line)),
                (PASSWORD_SUBMIT, None),
            ] {
                let reached = rig.reach(id, part);
                let clip = photon::theme::placed_clip(id).expect("it has a clip");
                println!(
                    "{window:?} at {text}: {id} in reach: {reached}; the card shows {:?} to {:?}",
                    clip.top(),
                    clip.bottom()
                );
                assert!(reached || !wanted, "{window:?} at {text}: {id}");
            }
        }
    }
}

/// In a low window the palette's field and at least one result stay in sight at 135 %. A phone held
/// sideways with its keyboard open is reported only: what is left there has no room for a result
/// at the usual size either.
fn the_palette_keeps_its_field_and_a_result_in_sight() {
    let windows = [
        (Form::Mac, (720.0, 480.0), true),
        (Form::Phone, (844.0, 390.0), true),
        (Form::Phone, (390.0, 508.0), true),
        (Form::Phone, (844.0, 200.0), false),
    ];
    for (form, window, whole) in windows {
        for text in [1.0, LARGEST] {
            let layout = Layout::DESKTOP.with_text(text);
            let screen = screen_of(PALETTE_SEARCH);
            let mut rig = rig(screen, PALETTE_SEARCH, form, window, layout);
            let field = rig.frame();
            let list = rig.focus.palette_scroll.bounds();
            let item = elements::palette_item(0);
            let row = photon::theme::placed(&item).expect("the first result is laid out");
            let clip = photon::theme::placed_clip(&item).expect("it has a clip");
            let seen = row.intersect(&clip).size.height;
            println!(
                "{form:?} {window:?} at {text}: the field ends at {:?}; the results are {:?} to \
                 {:?}; the first is {:?} high, {seen:?} of it in sight",
                field.bottom(),
                list.top(),
                list.bottom(),
                row.size.height
            );
            assert!(
                px(0.0) <= field.top() && field.bottom() <= px(window.1),
                "{form:?} {window:?} at {text}: the field is at {field:?}"
            );
            assert!(
                !whole || seen >= row.size.height - px(0.5),
                "{form:?} {window:?} at {text}: {seen:?} of the first result is in sight"
            );
        }
    }
}

const CASES: &[(&str, fn())] = &[
    ("the_email", the_email),
    ("the_password_has_larger_dots", the_password_has_larger_dots),
    ("the_servers_address", the_servers_address),
    ("the_devices_name", the_devices_name),
    ("the_search_page", the_search_page),
    ("the_palette", the_palette),
    ("a_described_setting", a_described_setting),
    ("a_new_password", a_new_password),
    (
        "a_long_password_keeps_its_caret_in_sight_at_135_percent",
        a_long_password_keeps_its_caret_in_sight_at_135_percent,
    ),
    (
        "a_long_placeholder_stays_in_its_field",
        a_long_placeholder_stays_in_its_field,
    ),
    (
        "an_empty_field_tells_its_placeholder_too",
        an_empty_field_tells_its_placeholder_too,
    ),
    (
        "the_rename_dialog_is_in_reach_in_a_low_window",
        the_rename_dialog_is_in_reach_in_a_low_window,
    ),
    (
        "the_password_form_is_in_reach_in_a_low_window",
        the_password_form_is_in_reach_in_a_low_window,
    ),
    (
        "the_palette_keeps_its_field_and_a_result_in_sight",
        the_palette_keeps_its_field_and_a_result_in_sight,
    ),
];

/// Every case, three at once and each in a process of its own; or the one named, here.
fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        // A window that never settles is a failure, not a wait.
        std::thread::spawn(|| {
            std::thread::sleep(CASE_LIMIT);
            eprintln!("not done after {CASE_LIMIT:?}");
            std::process::exit(124);
        });
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for together in CASES.chunks(3) {
        let running: Vec<_> = together
            .iter()
            .map(|(name, _)| {
                let case = std::process::Command::new(&exe).arg(name).spawn().unwrap();
                (name, case)
            })
            .collect();
        for (name, mut case) in running {
            let passed = case.wait().unwrap().success();
            println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
            failed += u32::from(!passed);
        }
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
