//! A form's text fields through the real screens and the real model, on gpui's headless context
//! (no window on a display): a field that closes ends its edit, so the field that is shown next
//! under the same name starts from its own value, and a sign-in form starts empty for each
//! server. A click in the password field puts the next letter at the end. Return in Account's
//! rename field does what its Save does.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main` instead of libtest, each
//! case in its own process, as `tests/keyboard.rs` (the kit keeps its fields' state per thread).

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle,
    HeadlessAppContext, IntoElement, Keystroke, Modifiers, Platform as _, Render, Window,
};
use gpui_ui_kit::Button;
use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use photon::elements;
use photon::model::account;
use photon::model::fixture::{FixtureControl, TableReviewer};
use photon::model::nav::Route;
use photon::model::platform::{
    Device, Host, Job, NoGameInput, Rect, RuntimeFactory, SystemClock, VideoSurface,
};
use photon::model::{AppModel, Lifecycle, Platform};
use photon::runtime::{ControlPlane, PlayerRuntime, Runtime};
use photon::screens::{self, Focus, Screen, Ui};
use photon::view::{self, ModelView};
use quasar_client_core::control::exchange::Exchange;
use quasar_client_core::control::{
    ApiError, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportBaseUrl,
};
use quasar_client_core::control_http::TransportFailure;
use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
use quasar_client_core::player::PlayerAction;
use quasar_client_core::storage::StoreError;
use quasar_client_core::timing::Duration;

const A: &str = "https://a.example:8443";
const B: &str = "https://b.example:8443";
/// Typed into a form and never submitted.
const TYPED: &str = "typed-1";

struct InlineHost;
impl Host for InlineHost {
    fn background(&self, job: Job) {
        job();
    }
    fn after(&self, _: Duration, _: Job) {}
}

struct NoVideo;
impl VideoSurface for NoVideo {
    fn set_visible(&self, _: bool) {}
    fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
        None
    }
    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(())
    }
    fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn Any> {
        Box::new(())
    }
}

struct Mac;
impl Device for Mac {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }
    fn decoders(&self) -> Decoders {
        Decoders::VideoToolbox
    }
    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

/// What the servers of a test do with a sign-in, and what each was sent.
#[derive(Default)]
struct Servers {
    /// Every sign-in request: the server and the password it carried.
    sent: Mutex<Vec<(String, String)>>,
    /// Answer sign-ins with a refusal.
    refuse: AtomicBool,
    /// Hold every sign-in and every rename until released: the time it is out.
    held: Mutex<bool>,
    released: Condvar,
    /// Every rename asked for, in order: the device and the name.
    renames: Mutex<Vec<(String, String)>>,
    /// Those that were not refused.
    renamed: Mutex<Vec<(String, String)>>,
    /// Answer a rename to this name with an error.
    refused_name: Mutex<Option<&'static str>>,
}

/// The devices of the account, by id, with the names they start with.
const DEVICES: [(&str, &str); 2] = [
    ("00000000-0000-4000-8000-000000000001", "Desk"),
    ("00000000-0000-4000-8000-000000000002", "Sofa"),
];

impl Servers {
    /// Wait while requests are held.
    fn wait(&self) {
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.released.wait(held).unwrap();
        }
    }

    fn renames(&self) -> Vec<(String, String)> {
        self.renames.lock().unwrap().clone()
    }

    /// The device `id` as the server lists it now.
    fn device(&self, id: &str, first_name: &str) -> serde_json::Value {
        let renamed = self.renamed.lock().unwrap();
        let named = renamed.iter().rev().find(|(device, _)| device == id);
        serde_json::json!({
            "id": id,
            "device_key": format!("key-{id}"),
            "name": named.map_or(first_name, |(_, name)| name.as_str()),
            "trusted": false,
            "current": id == DEVICES[0].0,
            "capabilities": {},
            "first_seen_at": "2026-05-01T09:00:00Z",
            "last_seen_at": "2026-06-01T09:00:00Z",
        })
    }

    /// The answer to a request for the devices or for a new name of one; `None` for any other.
    fn devices_answer(&self, request: &HttpRequest) -> Option<HttpResponse> {
        let ok = |body: serde_json::Value| HttpResponse::new(200, body.to_string().into_bytes());
        let rest = request.path.strip_prefix("/v1/me/devices")?;
        if request.method == HttpMethod::Get && rest.is_empty() {
            let devices = DEVICES.map(|(id, name)| self.device(id, name));
            return Some(ok(serde_json::json!({ "devices": devices })));
        }
        if request.method != HttpMethod::Patch {
            return None;
        }
        let (id, first_name) = DEVICES
            .into_iter()
            .find(|(id, _)| rest.strip_prefix('/') == Some(*id))?;
        let name = request.body.as_ref()?["name"].as_str()?.to_owned();
        let rename = (id.to_owned(), name);
        self.renames.lock().unwrap().push(rename.clone());
        self.wait();
        if *self.refused_name.lock().unwrap() == Some(rename.1.as_str()) {
            let refusal = br#"{"error":"internal","message":"no"}"#;
            return Some(HttpResponse::new(500, refusal.to_vec()));
        }
        self.renamed.lock().unwrap().push(rename);
        Some(ok(self.device(id, first_name)))
    }

    fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.released.notify_all();
    }

    fn sent(&self) -> Vec<(String, String)> {
        self.sent.lock().unwrap().clone()
    }
}

/// The fixture's control plane for one server, with the sign-in as [`Servers`] says.
struct Control {
    inner: FixtureControl,
    servers: Arc<Servers>,
}

impl HttpTransport for Control {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        if request.path.starts_with("/v1/auth/login") {
            let password = request
                .body
                .as_ref()
                .and_then(|body| body["password"].as_str())
                .unwrap_or_default()
                .to_owned();
            self.servers
                .sent
                .lock()
                .unwrap()
                .push((ControlPlane::base_url(&self.inner), password));
            self.servers.wait();
            if self.servers.refuse.load(Ordering::SeqCst) {
                return Ok(HttpResponse::new(
                    401,
                    br#"{"error":"unauthorized","message":"no"}"#.to_vec(),
                ));
            }
        }
        if let Some(answer) = self.servers.devices_answer(&request) {
            return Ok(answer);
        }
        self.inner.execute(request)
    }

    /// Through [`Self::execute`], so that a sign-in is held and counted whichever way it is sent.
    fn exchange(&self, request: HttpRequest) -> Exchange {
        Exchange::from_executed(self.execute(request))
    }
}

impl TransportBaseUrl for Control {
    fn transport_base_url(&self) -> String {
        self.inner.transport_base_url()
    }
}

impl ControlPlane for Control {
    fn base_url(&self) -> String {
        ControlPlane::base_url(&self.inner)
    }
    fn last_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn measure_warm_rtt_ms(&self) -> Option<i64> {
        None
    }
}

/// Real runtimes over [`Control`], each kept so that a test can act as its server.
#[derive(Default)]
struct Kept {
    servers: Arc<Servers>,
    made: RefCell<Vec<Rc<dyn Runtime>>>,
}

impl RuntimeFactory for Kept {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let control = Arc::new(Control {
            inner: FixtureControl::new(server_url, &trust)?,
            servers: Arc::clone(&self.servers),
        });
        let runtime: Rc<dyn Runtime> = Rc::new(PlayerRuntime::over(control, trust, device_key)?);
        self.made.borrow_mut().push(Rc::clone(&runtime));
        Ok(runtime)
    }

    fn media_engine(&self) -> bool {
        photon::runtime::has_media_engine()
    }
}

/// The real model drawn by the real screens, as the app's view does it: the model's screen, its
/// callbacks, and the focus it asks for.
struct LiveView {
    model: AppModel,
    focus: Focus,
}

impl ModelView for LiveView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }
    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }
}

impl Render for LiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        let screen = Rc::new(self.model.screen());
        if let Some(target) = self.model.take_focus() {
            let handle = view::focus_handle(&self.focus, target, cx);
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: screens::Chrome::macos(),
            form: self.model.form(),
            ring: screens::Ring::none(),
            art: Default::default(),
            keyboard: self.model.keyboard_view(),
        };
        screens::render(&screen, &ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    view: Entity<LiveView>,
    focus: Focus,
    runtimes: Rc<Kept>,
}

impl Rig {
    /// The app as it starts with nothing saved: the address form. Two servers answer, each
    /// with a certificate to trust, and each signs in whoever submits a password.
    fn new() -> Rig {
        let runtimes = Rc::new(Kept::default());
        let model = AppModel::new(
            Platform {
                host: Rc::new(InlineHost),
                clock: Arc::new(SystemClock),
                runtimes: Rc::clone(&runtimes) as Rc<dyn RuntimeFactory>,
                reviewer: Arc::new(TableReviewer::default().offering(A, 1).offering(B, 2)),
                video: Rc::new(NoVideo),
                input: Rc::new(NoGameInput),
                device: Rc::new(Mac),
                lifecycle: Lifecycle::MACOS,
                dev_login: false,
                artwork: None,
                audio: Arc::new(photon::model::audio::FakeAudio::default()),
                present: Default::default(),
            },
            Err(StoreError("no storage in this test".into())),
        );
        gpui_ui_kit::input::clear_all_input_states();
        let platform = gpui_macos::MacPlatform::new(true);
        let text_system = platform.text_system();
        drop(platform);
        let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
        cx.update(|app| {
            photon::theme::install(app);
            screens::bind_keys(app);
        });
        type Opened = Rc<RefCell<Option<(Entity<LiveView>, Focus)>>>;
        let slot: Opened = Default::default();
        let filled = Rc::clone(&slot);
        let handle = cx
            .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
                let focus = Focus::new(app);
                let view = app.new(|_| LiveView {
                    model,
                    focus: focus.clone(),
                });
                *filled.borrow_mut() = Some((view.clone(), focus));
                view
            })
            .unwrap();
        let (view, focus) = slot.borrow_mut().take().unwrap();
        let mut rig = Rig {
            cx,
            window: handle.into(),
            view,
            focus,
            runtimes,
        };
        rig.settle();
        rig
    }

    fn draw(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                let _ = window.draw(app);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Let the model act on what its jobs sent, and draw until nothing changes.
    fn settle(&mut self) {
        for _ in 0..6 {
            let view = self.view.clone();
            self.cx.update(|app| {
                view.update(app, |view, cx| {
                    view.model.drain();
                    view.model.tick();
                    cx.notify();
                });
            });
            self.draw();
        }
    }

    fn screen(&mut self) -> Screen {
        let view = self.view.clone();
        self.cx.update(|app| view.read(app).model.screen())
    }

    /// The sign-in screen on screen.
    fn sign_in_form(&mut self, when: &str) -> screens::SignIn {
        match self.screen() {
            Screen::SignIn(form) => form,
            other => panic!("{when}: not the sign-in screen: {other:?}"),
        }
    }

    /// The address form on screen.
    fn address_form(&mut self, when: &str) -> screens::AddServer {
        match self.screen() {
            Screen::AddServer(form) => form,
            other => panic!("{when}: not the address form: {other:?}"),
        }
    }

    fn dispatch(&mut self, keystroke: Keystroke) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.settle();
    }

    /// Press named keys (`enter`, `tab`, `escape`).
    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.dispatch(Keystroke::parse(key).unwrap());
        }
    }

    /// Type `text` into whatever has focus, a key at a time.
    fn type_text(&mut self, text: &str) {
        for character in text.chars() {
            self.dispatch(Keystroke {
                modifiers: Modifiers::default(),
                key: character.to_string(),
                key_char: Some(character.to_string()),
            });
        }
    }

    fn mouse(&mut self, at: gpui::Point<gpui::Pixels>) {
        let modifiers = Modifiers::default();
        let button = gpui::MouseButton::Left;
        for event in [
            gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers,
            }),
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                button,
                position: at,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                button,
                position: at,
                modifiers,
                click_count: 1,
            }),
        ] {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(event, app);
                })
                .unwrap();
            self.cx.run_until_parked();
        }
        self.settle();
    }

    /// A real click on the control `id`, at the centre of where it was laid out.
    fn click(&mut self, id: &str) {
        let at = photon::theme::placed(id)
            .unwrap_or_else(|| panic!("{id} was not drawn"))
            .center();
        self.mouse(at);
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        let handle = handle.clone();
        self.cx
            .update_window(self.window, |_, window, _| handle.is_focused(window))
            .unwrap()
    }

    /// A real click into the text field whose focus handle is `field`. A field's place is not
    /// recorded as a button's is, so the pointer is pressed at points above the button
    /// `below` (which is under the field in the same column) until the field has focus.
    fn click_field(&mut self, field: &FocusHandle, below: &str) {
        let button =
            photon::theme::placed(below).unwrap_or_else(|| panic!("{below} was not drawn"));
        let x = button.center().x;
        let mut y = button.origin.y - px(6.0);
        while y > px(0.0) {
            self.mouse(gpui::point(x, y));
            if self.focused(field) {
                return;
            }
            y -= px(10.0);
        }
        panic!("no click above {below} reached the field");
    }

    /// Add `server` from the address form, which has focus: type it, Enter, trust.
    fn add(&mut self, server: &str) {
        let _ = self.address_form("adding a server");
        let address = self.focus.address.clone();
        assert!(self.focused(&address), "the address field has focus");
        self.type_text(server);
        assert_eq!(self.address_form("typed").address, server);
        self.press("enter");
        self.click(elements::CERTIFICATE_TRUST);
        let form = self.sign_in_form("after trusting");
        assert_eq!(form.server, server);
    }

    /// Click into the sign-in form's e-mail and password fields and type into each.
    fn fill_sign_in(&mut self, email: &str, password: &str) {
        let (email_field, password_field) = (self.focus.email.clone(), self.focus.password.clone());
        self.click_field(&password_field, elements::SIGN_IN_SUBMIT);
        self.type_text(password);
        if !self.focused(&email_field) {
            self.press("shift-tab");
        }
        assert!(
            self.focused(&email_field),
            "Shift-Tab from the password is the e-mail"
        );
        self.type_text(email);
        let form = self.sign_in_form("filled");
        assert_eq!(form.email, email);
        assert_eq!(form.password.as_str(), password);
    }

    /// Whether the sign-in form is still on screen and nothing was submitted from it.
    fn still_at_sign_in(&mut self) -> bool {
        matches!(self.screen(), Screen::SignIn(form) if !form.signing_in)
    }
}

/// The form of server B after a password was typed for A and A's form was left by `leave`:
/// what a click into the password field and Enter do, and then what typing does.
fn the_next_servers_form_is_its_own(leave: fn(&mut Rig)) {
    let mut rig = Rig::new();
    rig.add(A);
    rig.fill_sign_in("alex@example.com", TYPED);

    leave(&mut rig);
    rig.add(B);

    // The form shows nothing and Enter sends nothing.
    let password = rig.focus.password.clone();
    rig.click_field(&password, elements::SIGN_IN_SUBMIT);
    let form = rig.sign_in_form("B's form");
    assert_eq!(form.password.as_str(), "", "B's password field has a value");
    assert_eq!(form.email, "", "B's e-mail field has a value");
    rig.press("enter");
    assert!(rig.still_at_sign_in(), "Enter submitted B's form");

    // What is typed now is all the field holds.
    rig.type_text("x");
    assert_eq!(rig.sign_in_form("typed in B's form").password.as_str(), "x");
    let email = rig.focus.email.clone();
    rig.press("shift-tab");
    assert!(rig.focused(&email));
    rig.type_text("b");
    assert_eq!(rig.sign_in_form("typed in B's form").email, "b");
}

fn change_server_with_the_password_focused() {
    the_next_servers_form_is_its_own(|rig| {
        let password = rig.focus.password.clone();
        rig.click_field(&password, elements::SIGN_IN_SUBMIT);
        rig.click(elements::SIGN_IN_CHANGE_SERVER);
    });
}

fn change_server_after_focus_moved_on() {
    the_next_servers_form_is_its_own(|rig| {
        let password = rig.focus.password.clone();
        rig.click_field(&password, elements::SIGN_IN_SUBMIT);
        rig.press("tab");
        assert!(!rig.focused(&password));
        rig.click(elements::SIGN_IN_CHANGE_SERVER);
    });
}

fn change_server_by_keyboard() {
    the_next_servers_form_is_its_own(|rig| {
        let password = rig.focus.password.clone();
        rig.click_field(&password, elements::SIGN_IN_SUBMIT);
        let button = rig
            .cx
            .update(|app| Button::focus_handle_for(elements::SIGN_IN_CHANGE_SERVER, app));
        for _ in 0..4 {
            if rig.focused(&button) {
                break;
            }
            rig.press("tab");
        }
        assert!(rig.focused(&button), "Tab reaches Change server");
        rig.press("space");
    });
}

/// The address field after its form went away with Enter and came back: empty, and what is
/// typed is all it holds.
fn the_address_field_starts_empty_when_its_form_comes_back() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.click(elements::SIGN_IN_CHANGE_SERVER);

    // The app gives the field focus; what is typed is all it holds, with no click first.
    assert_eq!(rig.address_form("back at the address form").address, "");
    let address = rig.focus.address.clone();
    assert!(rig.focused(&address));
    rig.type_text("b");
    assert_eq!(rig.address_form("typed").address, "b");
    rig.click_field(&address, elements::ADD_SERVER_SUBMIT);
    rig.type_text("c");
    assert_eq!(rig.address_form("typed after a click").address.len(), 2);
}

impl Rig {
    /// Let the model and its runtime work until `reached` says so.
    fn wait_for(&mut self, what: &str, reached: fn(&Screen) -> bool) {
        for _ in 0..400 {
            if reached(&self.screen()) {
                // The model has it; the screen that shows it is drawn before the test goes on.
                self.settle();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.settle();
        }
        panic!("{what}: still {:?}", self.screen());
    }

    /// Fill in A's form and submit it, with Enter or with the button, up to the library.
    fn sign_in_on_a(&mut self, with_the_button: bool) {
        self.add(A);
        self.fill_sign_in("alex@example.com", "submitted-1");
        if with_the_button {
            self.click(elements::SIGN_IN_SUBMIT);
        } else {
            self.press("enter");
        }
        self.wait_for("signing in", |screen| matches!(screen, Screen::Frame(_)));
    }

    /// The sign-in form that follows a sign-in that ended: it holds nothing, a click into its
    /// password field and Enter send nothing, and what is typed then is all the field holds.
    fn the_form_after_a_sign_in_is_empty(&mut self, when: &str) {
        self.wait_for(when, |screen| matches!(screen, Screen::SignIn(_)));
        assert_eq!(self.sign_in_form(when).password.as_str(), "", "{when}");
        let password = self.focus.password.clone();
        self.click_field(&password, elements::SIGN_IN_SUBMIT);
        self.press("enter");
        assert!(self.still_at_sign_in(), "{when}: Enter submitted the form");
        self.type_text("y");
        assert_eq!(self.sign_in_form(when).password.as_str(), "y", "{when}");
    }

    fn sign_out(&mut self) {
        let view = self.view.clone();
        self.cx.update(|app| {
            view.update(app, |view, cx| {
                view.model.sign_out();
                cx.notify();
            });
        });
    }
}

/// A form that stays: a sign-in that is submitted empties the password field while the form is
/// still shown, and after a sign-out the field is empty and takes what is typed.
fn submitted_with_enter_then_signed_out() {
    let mut rig = Rig::new();
    rig.sign_in_on_a(false);
    rig.sign_out();
    rig.the_form_after_a_sign_in_is_empty("signed out");
}

fn submitted_with_the_button_then_signed_out() {
    let mut rig = Rig::new();
    rig.sign_in_on_a(true);
    rig.sign_out();
    rig.the_form_after_a_sign_in_is_empty("signed out");
}

/// The sign-in ends without the person asking (the server's side of it), with the library open.
fn submitted_then_the_sign_in_ended() {
    let mut rig = Rig::new();
    rig.sign_in_on_a(false);
    let runtime = Rc::clone(rig.runtimes.made.borrow().last().unwrap());
    runtime.dispatch(PlayerAction::SignOut);
    rig.the_form_after_a_sign_in_is_empty("the sign-in ended");
}

impl Rig {
    /// Let the model take what its runtime and its jobs sent, WITHOUT a frame: the view is not
    /// told, so nothing is drawn.
    fn model_only(&mut self) {
        let view = self.view.clone();
        self.cx.update(|app| {
            view.update(app, |view, _| {
                view.model.drain();
                view.model.tick();
            });
        });
    }

    fn form_ends(&mut self) -> u64 {
        let view = self.view.clone();
        self.cx.update(|app| view.read(app).model.form_ends())
    }

    /// Keys given to the window one after another with no frame between them.
    fn keys_within_one_frame(&mut self, text: &str, then: &str) {
        let mut keys: Vec<Keystroke> = text
            .chars()
            .map(|character| Keystroke {
                modifiers: Modifiers::default(),
                key: character.to_string(),
                key_char: Some(character.to_string()),
            })
            .collect();
        keys.extend(
            then.split(' ')
                .filter(|key| !key.is_empty())
                .map(|key| Keystroke::parse(key).unwrap()),
        );
        self.cx
            .update_window(self.window, |_, window, app| {
                for key in keys {
                    window.dispatch_keystroke(key, app);
                }
            })
            .unwrap();
    }

    /// Keys given to the window and then a step of the model, with no frame in between.
    fn keys_then_the_model_within_one_frame(&mut self, text: &str, then: fn(&mut AppModel)) {
        let view = self.view.clone();
        self.cx
            .update_window(self.window, |_, window, app| {
                for character in text.chars() {
                    window.dispatch_keystroke(
                        Keystroke {
                            modifiers: Modifiers::default(),
                            key: character.to_string(),
                            key_char: Some(character.to_string()),
                        },
                        app,
                    );
                }
                view.update(app, |view, _| then(&mut view.model));
            })
            .unwrap();
    }

    /// What the model's sign-in form holds as its password.
    fn password(&mut self, when: &str) -> String {
        self.sign_in_form(when).password.as_str().to_owned()
    }

    /// The passwords the servers were sent, in order.
    fn sent(&self) -> Vec<String> {
        self.runtimes
            .servers
            .sent()
            .into_iter()
            .map(|(_, password)| password)
            .collect()
    }

    /// Wait until the servers have been sent `count` sign-ins.
    fn wait_until_sent(&mut self, count: usize) {
        for _ in 0..400 {
            if self.sent().len() >= count {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.settle();
        }
        panic!(
            "sign-in {count} never reached its server: {:?}",
            self.sent()
        );
    }

    /// Draw until the model has ended a form since it counted `ends`.
    fn wait_for_an_ending(&mut self, ends: u64) {
        for _ in 0..400 {
            if self.form_ends() != ends {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.settle();
        }
        panic!("no form ended");
    }

    /// Submit the form with Enter while the server holds its answer, type `in_flight` while the
    /// sign-in is out, then let the answer come.
    fn submit_and_type_while_it_is_out(&mut self, in_flight: &str) {
        let sent = self.sent().len();
        self.runtimes.servers.hold();
        self.press("enter");
        self.wait_until_sent(sent + 1);
        self.type_text(in_flight);
        assert_eq!(self.password("typed while it was out"), in_flight);
        self.runtimes.servers.release();
    }
}

/// A runtime without storage tells the model of a sign-in's end by its state alone. Refused
/// twice, each time with text typed while the sign-in was out: none of it is in the form after
/// either answer, and each request carried only what was submitted.
fn refused_twice_with_text_typed_while_each_was_out() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.runtimes.servers.refuse.store(true, Ordering::SeqCst);
    rig.fill_sign_in("alex@example.com", "first-1");
    let password = rig.focus.password.clone();
    rig.click_field(&password, elements::SIGN_IN_SUBMIT);
    rig.submit_and_type_while_it_is_out("r");
    rig.wait_for(
        "the first refusal",
        |screen| matches!(screen, Screen::SignIn(form) if form.password.as_str().is_empty()),
    );
    assert_eq!(rig.sign_in_form("refused").email, "alex@example.com");

    // The second try, typed afresh into the same form while the first refusal is still shown.
    rig.type_text("second-2");
    assert_eq!(rig.password("typed for the second try"), "second-2");
    rig.submit_and_type_while_it_is_out("s");
    rig.wait_for(
        "the second refusal",
        |screen| matches!(screen, Screen::SignIn(form) if form.password.as_str().is_empty()),
    );
    rig.type_text("x");
    assert_eq!(rig.password("typed after the second refusal"), "x");
    assert_eq!(rig.sent(), ["first-1", "second-2"]);
}

/// Accepted, with text typed while the sign-in was out, then signed out: the form is empty.
fn accepted_with_text_typed_while_it_was_out() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.fill_sign_in("alex@example.com", "first-1");
    let password = rig.focus.password.clone();
    rig.click_field(&password, elements::SIGN_IN_SUBMIT);
    rig.submit_and_type_while_it_is_out("r");
    rig.wait_for("signing in", |screen| matches!(screen, Screen::Frame(_)));
    rig.sign_out();
    rig.the_form_after_a_sign_in_is_empty("signed out");
    assert_eq!(rig.sent(), ["first-1"]);
}

/// A form filled and sent within one frame, then refused: the field never showed the toolkit
/// the value the model took, and still starts from nothing. It is sent as a pad's press or a
/// fill's own submit sends it: by the model, with the field still being edited (Enter in the
/// field would end its edit by itself).
fn filled_and_sent_within_one_frame_then_refused() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.runtimes.servers.refuse.store(true, Ordering::SeqCst);
    rig.fill_sign_in("alex@example.com", "");
    let password = rig.focus.password.clone();
    rig.click_field(&password, elements::SIGN_IN_SUBMIT);
    rig.runtimes.servers.hold();
    rig.keys_then_the_model_within_one_frame("filled-1", AppModel::sign_in);
    rig.wait_until_sent(1);
    let ends = rig.form_ends();
    rig.runtimes.servers.release();
    rig.wait_for_an_ending(ends);
    assert_eq!(rig.password("refused"), "");
    rig.type_text("x");
    assert_eq!(rig.password("typed after the refusal"), "x");
    assert_eq!(rig.sent(), ["filled-1"]);
}

/// The form ends in the model and, before any frame is drawn, its field sends text again (an
/// input method, a fill, a paste): the model takes none of it.
fn text_from_a_field_whose_form_has_ended_is_refused() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.runtimes.servers.refuse.store(true, Ordering::SeqCst);
    rig.fill_sign_in("alex@example.com", "first-1");
    let password = rig.focus.password.clone();
    rig.click_field(&password, elements::SIGN_IN_SUBMIT);
    rig.runtimes.servers.hold();
    rig.press("enter");
    rig.wait_until_sent(1);
    rig.type_text("r");
    let ends = rig.form_ends();
    rig.runtimes.servers.release();
    // The answer reaches the model; no frame is drawn.
    for _ in 0..400 {
        rig.model_only();
        if rig.form_ends() != ends {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_ne!(rig.form_ends(), ends, "the refusal ended the form");
    assert_eq!(rig.password("ended, not drawn"), "");
    rig.keys_within_one_frame("z", "");
    rig.model_only();
    assert_eq!(rig.password("a key from the old field"), "");
    // Drawn again, the field starts from nothing.
    rig.settle();
    rig.type_text("x");
    assert_eq!(rig.password("typed into the drawn form"), "x");
    assert_eq!(rig.sent(), ["first-1"]);
}

const ACCOUNT_FIELDS: [&str; 3] = [
    account::PASSWORD_CURRENT,
    account::PASSWORD_NEW,
    account::PASSWORD_CONFIRM,
];

impl Rig {
    /// Signed in on A, with Account's password form open.
    fn at_the_password_form() -> Rig {
        let mut rig = Rig::new();
        rig.sign_in_on_a(false);
        rig.model(|model| {
            assert!(model.navigate(Route::Account));
            model.activate(&account::Section::Password.id()).unwrap();
        });
        rig.settle();
        rig
    }

    /// A step of the model, WITHOUT a frame: the view is not told.
    fn model<T>(&mut self, step: impl FnOnce(&mut AppModel) -> T) -> T {
        let view = self.view.clone();
        self.cx
            .update(|app| view.update(app, |view, _| step(&mut view.model)))
    }

    /// Give focus to one of the password form's fields, and draw.
    fn focus_account_field(&mut self, id: &'static str) {
        self.cx
            .update_window(self.window, |_, window, app| {
                let handle = Button::focus_handle_for(gpui::SharedString::from(id), app);
                window.focus(&handle, app);
            })
            .unwrap();
        self.settle();
    }

    /// What the password form's three fields hold in the model.
    fn account_fields(&mut self) -> [String; 3] {
        let Screen::Frame(screens::Frame {
            page: screens::Page::Account(page),
            ..
        }) = self.screen()
        else {
            panic!("not the Account page: {:?}", self.screen());
        };
        ACCOUNT_FIELDS.map(|id| {
            page.card
                .blocks
                .iter()
                .find_map(|block| match block {
                    account::Block::Field { field, .. } if field.id == id => {
                        Some(field.secret.as_ref().expect("a secure field").as_str())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{id} is not on the page"))
                .to_owned()
        })
    }
}

/// Account's password form ends in the model and, before any frame is drawn, one of its fields
/// sends text again: the model takes none of it, whichever field it is.
fn text_from_an_account_field_whose_form_has_ended_is_refused() {
    let mut rig = Rig::at_the_password_form();
    for id in ACCOUNT_FIELDS {
        rig.focus_account_field(id);
        rig.type_text("typed-1");
        assert!(
            rig.account_fields().iter().any(|field| field == "typed-1"),
            "{id} takes what is typed: {:?}",
            rig.account_fields()
        );
        // The section is left and opened again; no frame is drawn.
        let ends = rig.form_ends();
        rig.model(|model| {
            model.activate(&account::Section::Devices.id()).unwrap();
            model.activate(&account::Section::Password.id()).unwrap();
        });
        assert_ne!(rig.form_ends(), ends, "leaving the section ended the form");
        assert_eq!(rig.account_fields(), ["", "", ""]);
        rig.keys_within_one_frame("z", "");
        assert_eq!(
            rig.account_fields(),
            ["", "", ""],
            "a key from the old {id}"
        );
        rig.settle();
    }
}

/// The same through a controller's presses: the press that ends the form is acted on by the
/// model at once, on a screen that is not drawn yet, and text that one of the old frame's fields
/// sends before the next frame is not taken.
fn text_from_an_account_field_is_refused_after_a_controllers_press() {
    let mut rig = Rig::at_the_password_form();
    for id in ACCOUNT_FIELDS {
        rig.focus_account_field(id);
        rig.type_text("typed-1");
        assert!(
            rig.account_fields().iter().any(|field| field == "typed-1"),
            "{id} takes what is typed: {:?}",
            rig.account_fields()
        );
        // A on another section's row, then A on this one's again; no frame is drawn.
        let ends = rig.form_ends();
        rig.model(|model| {
            model.pad_activate(&account::Section::Devices.id()).unwrap();
            model
                .pad_activate(&account::Section::Password.id())
                .unwrap();
        });
        assert_ne!(rig.form_ends(), ends, "the press ended the form");
        assert_eq!(rig.account_fields(), ["", "", ""]);
        rig.keys_within_one_frame("z", "");
        assert_eq!(
            rig.account_fields(),
            ["", "", ""],
            "a key from the old {id}"
        );
        rig.settle();
    }
}

/// Account's password form typed into and sent within one frame (by the model, as a pad's press
/// sends it), then answered: each field starts from nothing afterwards.
fn an_account_form_sent_within_one_frame_starts_from_nothing() {
    let mut rig = Rig::at_the_password_form();
    for (id, text) in [
        (account::PASSWORD_NEW, "a-brand-new-password"),
        (account::PASSWORD_CONFIRM, "a-brand-new-password"),
    ] {
        rig.focus_account_field(id);
        rig.type_text(text);
    }
    rig.focus_account_field(account::PASSWORD_CURRENT);
    let ends = rig.form_ends();
    rig.keys_then_the_model_within_one_frame("made-up-old", |model| {
        model.activate(account::PASSWORD_SUBMIT).unwrap();
    });
    assert_ne!(rig.form_ends(), ends, "sending the change ended the form");
    // The answer comes, whichever it is, and the page is drawn again.
    for _ in 0..400 {
        rig.settle();
        if rig.account_fields() == ["", "", ""] {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        rig.account_fields(),
        ["", "", ""],
        "the answer empties the form"
    );
    for (at, id) in ACCOUNT_FIELDS.into_iter().enumerate() {
        rig.focus_account_field(id);
        rig.type_text("x");
        assert_eq!(rig.account_fields()[at], "x", "{id} after the answer");
    }
}

/// The password field is clicked while it is empty, typed into, clicked again at the same place
/// (which is behind the text now) and typed into: the server is sent the letters in the order
/// they were typed.
fn a_password_typed_around_a_click_is_sent_in_order() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.click(elements::SIGN_IN_PASSWORD);
    let password = rig.focus.password.clone();
    assert!(rig.focused(&password), "the click reached the field");
    rig.type_text("abcd");
    rig.click(elements::SIGN_IN_PASSWORD);
    rig.type_text("w");

    rig.click(elements::SIGN_IN_EMAIL);
    let email = rig.focus.email.clone();
    assert!(rig.focused(&email), "the click reached the field");
    rig.type_text("alex@example.com");
    rig.press("enter");
    rig.wait_until_sent(1);
    assert_eq!(rig.sent(), ["abcdw"]);
}

/// The page once a rename was answered.
#[derive(Debug, PartialEq)]
struct Renamed {
    dialog_open: bool,
    /// The control of the page that has the focus.
    focus: Option<String>,
    /// The names of the devices, as the page shows them.
    shown: Vec<String>,
    /// The section's line.
    said: Option<String>,
    /// What the server was sent.
    sent: Vec<(String, String)>,
}

/// The "Rename" button of the device at `index`.
fn rename_button(index: usize) -> String {
    account::device_id(DEVICES[index].0.parse().unwrap(), "rename")
}

/// The renames the server is expected to have been sent.
fn renames(expected: &[(usize, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|&(index, name)| (DEVICES[index].0.to_owned(), name.to_owned()))
        .collect()
}

impl Rig {
    /// Signed in on A, with Account's devices listed.
    fn at_the_devices() -> Rig {
        let mut rig = Rig::new();
        rig.sign_in_on_a(false);
        rig.model(|model| {
            assert!(model.navigate(Route::Account));
            model.activate(&account::Section::Devices.id()).unwrap();
        });
        rig.wait_for_account("the devices", |page| {
            page.card_ids().contains(&rename_button(1))
        });
        rig
    }

    fn account_page(&mut self) -> account::Account {
        match self.screen() {
            Screen::Frame(screens::Frame {
                page: screens::Page::Account(page),
                ..
            }) => page,
            other => panic!("not the Account page: {other:?}"),
        }
    }

    fn wait_for_account(&mut self, what: &str, reached: impl Fn(&account::Account) -> bool) {
        for _ in 0..400 {
            self.settle();
            if reached(&self.account_page()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("{what}: still {:?}", self.account_page());
    }

    fn has_focus(&mut self, id: &str) -> bool {
        let id = gpui::SharedString::from(id.to_owned());
        let handle = self.cx.update(|app| Button::focus_handle_for(id, app));
        self.focused(&handle)
    }

    /// Return as a key held down repeats it, `times` times.
    fn held_return(&mut self, times: usize) {
        for _ in 0..times {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.dispatch_event(
                        gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                            keystroke: Keystroke::parse("enter").unwrap().with_simulated_ime(),
                            is_held: true,
                            prefer_character_input: false,
                        }),
                        app,
                    );
                })
                .unwrap();
            self.cx.run_until_parked();
            self.settle();
        }
    }

    /// The name in the open rename dialog; `None` with no dialog open.
    fn name_field(&mut self) -> Option<String> {
        let dialog = self.account_page().dialog?;
        Some(dialog.field.expect("the dialog has a field").text)
    }

    /// Press "Rename" on the device at `index`: the dialog is open on `name`, with the focus in
    /// its field.
    fn open_rename(&mut self, index: usize, name: &str) {
        self.click(&rename_button(index));
        assert_eq!(self.name_field().as_deref(), Some(name));
        assert!(self.has_focus(account::RENAME_FIELD), "the field has focus");
    }

    /// Wait for the server's answer to rename number `count`, and say how the page is then.
    fn renamed(&mut self, count: usize) -> Renamed {
        let servers = Arc::clone(&self.runtimes.servers);
        self.wait_for_account("the rename's answer", |page| {
            servers.renames().len() >= count && said(page).is_some()
        });
        self.renames_page()
    }

    /// How the page is now.
    fn renames_page(&mut self) -> Renamed {
        let page = self.account_page();
        let focus = page.card_ids().into_iter().find(|id| self.has_focus(id));
        Renamed {
            dialog_open: page.dialog.is_some(),
            focus,
            shown: page
                .card
                .blocks
                .iter()
                .filter_map(|block| match block {
                    account::Block::Item { item } => Some(item.title.clone()),
                    _ => None,
                })
                .collect(),
            said: said(&page),
            sent: self.runtimes.servers.renames(),
        }
    }

    /// With the server holding its answers: rename "Sofa" to "Sofas" with Return, open the dialog
    /// again with Return, and press Return there. The dialog opened with the name on its way.
    fn three_returns_while_the_answer_is_out(&mut self) {
        self.runtimes.servers.hold();
        self.open_rename(1, "Sofa");
        self.type_text("s");
        self.press("enter");
        let servers = Arc::clone(&self.runtimes.servers);
        self.wait_for_account("the request", |_| servers.renames().len() == 1);
        let page = self.renames_page();
        assert_eq!(page.shown, ["Desk", "Sofas"], "shown while it is out");
        assert_eq!(page.focus, Some(rename_button(1)));
        self.press("enter");
        assert_eq!(
            self.name_field().as_deref(),
            Some("Sofas"),
            "the dialog opens with the name that is shown"
        );
        self.press("enter");
        assert_eq!(self.name_field(), None, "the third Return closed it");
        self.runtimes.servers.release();
    }

    /// Rename "Desk" to "Desks" as rename number `count`. Requests go out in order, so one that
    /// should not have been sent stands before this.
    fn then_rename_the_desk(&mut self, count: usize) -> Renamed {
        self.open_rename(0, "Desk");
        self.type_text("s");
        self.press("enter");
        self.renamed(count)
    }
}

/// What the section says of its last save.
fn said(page: &account::Account) -> Option<String> {
    page.card.blocks.iter().find_map(|block| match block {
        account::Block::Note { text, .. } if text.contains("rename") => Some(text.clone()),
        _ => None,
    })
}

/// Return in the rename field does what a click on Save does: the same request, the dialog
/// closed, the focus back on the button that opened it, the same line. The next device's field
/// is its own.
fn return_in_the_rename_field_does_what_save_does() {
    let rename_with = |save: fn(&mut Rig)| {
        let mut rig = Rig::at_the_devices();
        rig.open_rename(1, "Sofa");
        rig.type_text("s");
        assert_eq!(rig.name_field().as_deref(), Some("Sofas"));
        assert!(
            rig.runtimes.servers.renames().is_empty(),
            "typing saves nothing"
        );
        save(&mut rig);
        let renamed = rig.renamed(1);
        rig.open_rename(0, "Desk");
        rig.type_text("s");
        save(&mut rig);
        rig.renamed(2);
        assert_eq!(
            rig.runtimes.servers.renames(),
            renames(&[(1, "Sofas"), (0, "Desks")])
        );
        renamed
    };
    let by_click = rename_with(|rig| rig.click(account::RENAME_SAVE));
    let by_return = rename_with(|rig| rig.press("enter"));
    assert_eq!(
        by_click,
        Renamed {
            dialog_open: false,
            focus: Some(rename_button(1)),
            shown: vec!["Desk".into(), "Sofas".into()],
            said: Some("Device renamed.".into()),
            sent: renames(&[(1, "Sofas")]),
        }
    );
    assert_eq!(by_return, by_click);
}

/// While Save is off, for an empty name or one of spaces, Return does nothing at all: the dialog
/// stays, the field keeps the focus and takes the next letter, and nothing is sent.
fn return_does_nothing_while_the_rename_dialogs_save_is_off() {
    let mut rig = Rig::at_the_devices();
    rig.open_rename(1, "Sofa");
    rig.press("escape");
    for name in ["", "  "] {
        rig.type_text(name);
        assert_eq!(rig.name_field().as_deref(), Some(name));
        rig.press("enter");
        assert_eq!(rig.name_field().as_deref(), Some(name), "still open");
        assert!(rig.has_focus(account::RENAME_FIELD), "{name:?}: the focus");
    }
    rig.type_text("Attic");
    rig.press("enter");
    // The first request the server gets is this one, so none came before it.
    assert_eq!(rig.renamed(1).sent, renames(&[(1, "Attic")]));
}

/// Return twice before the page is drawn again sends one request: the first closed the dialog.
fn a_second_return_with_the_rename_on_its_way_sends_nothing() {
    let mut rig = Rig::at_the_devices();
    rig.open_rename(1, "Sofa");
    rig.type_text("s");
    rig.keys_within_one_frame("", "enter enter");
    assert_eq!(rig.name_field(), None, "the dialog is closed");
    rig.renamed(1);
    assert_eq!(
        rig.then_rename_the_desk(2).sent,
        renames(&[(1, "Sofas"), (0, "Desks")])
    );
}

/// Save on the name that is shown already closes the dialog and sends nothing, by click and by
/// Return. So a held Return whose repeats are not marked as such (#413) sends nothing either.
fn the_name_that_is_shown_already_is_not_sent() {
    let ways: [fn(&mut Rig); 2] = [
        |rig| rig.click(account::RENAME_SAVE),
        |rig| rig.press("enter"),
    ];
    for save in ways {
        let mut rig = Rig::at_the_devices();
        rig.open_rename(1, "Sofa");
        rig.type_text(" ");
        save(&mut rig);
        assert_eq!(rig.name_field(), None, "the dialog is closed");
        assert!(rig.has_focus(&rename_button(1)), "the focus is back");
        rig.press("enter enter enter enter");
        assert_eq!(rig.name_field(), None, "opened and closed twice");
        assert_eq!(rig.then_rename_the_desk(1).sent, renames(&[(0, "Desks")]));
    }
}

/// Return three times while the server holds its answer to the rename: the second opens the dialog
/// with the new name, the third sends nothing, and the new name stays.
fn three_returns_while_a_rename_is_out_do_not_undo_it() {
    let mut rig = Rig::at_the_devices();
    rig.three_returns_while_the_answer_is_out();
    let page = rig.renamed(1);
    assert_eq!(page.shown, ["Desk", "Sofas"]);
    assert_eq!(page.said.as_deref(), Some("Device renamed."));
    let page = rig.then_rename_the_desk(2);
    assert_eq!(page.sent, renames(&[(1, "Sofas"), (0, "Desks")]));
    assert_eq!(page.shown, ["Desks", "Sofas"]);
}

/// The same with a rename that the server then refuses: the page keeps the name that was typed
/// and offers Retry, the dialog opens with that name, and Return there sends it again.
fn a_refused_rename_is_sent_again_by_return() {
    let mut rig = Rig::at_the_devices();
    *rig.runtimes.servers.refused_name.lock().unwrap() = Some("Sofas");
    rig.three_returns_while_the_answer_is_out();
    let page = rig.renamed(1);
    let said = page.said.expect("the section says so");
    assert!(said.starts_with("Could not rename device."), "{said}");
    assert_eq!(page.shown, ["Desk", "Sofas"], "the choice is kept");
    let retry = account::save_retry_id(account::Section::Devices);
    assert!(rig.account_page().card_ids().contains(&retry), "Retry");

    *rig.runtimes.servers.refused_name.lock().unwrap() = None;
    assert!(rig.has_focus(&rename_button(1)));
    rig.press("enter");
    assert_eq!(rig.name_field().as_deref(), Some("Sofas"));
    rig.press("enter");
    let line = rig.renames_page().said.unwrap_or_default();
    assert!(
        !line.starts_with("Could not"),
        "Return sends the refused name again: {line}"
    );
    let page = rig.renamed(2);
    assert_eq!(page.said.as_deref(), Some("Device renamed."));
    assert_eq!(page.shown, ["Desk", "Sofas"]);
    assert_eq!(page.sent, renames(&[(1, "Sofas"), (1, "Sofas")]));
}

/// Two renames of one device are out, the server refuses the first and takes the second: the page
/// shows the second, and so does the dialog. The refused one does not come back.
fn a_refused_rename_gives_way_to_a_later_one_that_was_accepted() {
    let mut rig = Rig::at_the_devices();
    *rig.runtimes.servers.refused_name.lock().unwrap() = Some("Attic");
    rig.runtimes.servers.hold();
    for (shown, name) in [("Sofa", "Attic"), ("Attic", "Barn")] {
        rig.open_rename(1, shown);
        rig.press("escape");
        rig.type_text(name);
        rig.press("enter");
    }
    rig.runtimes.servers.release();
    // The refusal comes first; while it stands, its line is there and not this one.
    rig.wait_for_account("the refusal gives way to the accepted rename", |page| {
        said(page).as_deref() == Some("Device renamed.")
    });
    let page = rig.renames_page();
    assert_eq!(page.shown, ["Desk", "Barn"], "the accepted name is shown");
    assert_eq!(page.sent, renames(&[(1, "Attic"), (1, "Barn")]));
    rig.open_rename(1, "Barn");
    rig.press("enter");
    assert_eq!(
        rig.then_rename_the_desk(3).sent,
        renames(&[(1, "Attic"), (1, "Barn"), (0, "Desks")])
    );
}

/// Return on "Rename" opens the dialog with the name in it and the focus there. The same key
/// still held down does not save that name, and after a save it does not open the dialog again.
fn a_return_still_held_down_neither_saves_nor_opens_the_dialog_again() {
    let mut rig = Rig::at_the_devices();
    let button = gpui::SharedString::from(rename_button(1));
    let handle = rig.cx.update(|app| Button::focus_handle_for(button, app));
    rig.cx
        .update_window(rig.window, |_, window, app| window.focus(&handle, app))
        .unwrap();
    rig.settle();
    rig.press("enter");
    assert!(rig.has_focus(account::RENAME_FIELD), "the dialog is open");
    rig.held_return(3);
    assert_eq!(rig.name_field().as_deref(), Some("Sofa"), "still open");
    assert!(rig.has_focus(account::RENAME_FIELD), "still in the field");
    rig.type_text("s");
    rig.press("enter");
    rig.held_return(3);
    assert_eq!(rig.name_field(), None, "the dialog stays closed");
    assert_eq!(rig.renamed(1).sent, renames(&[(1, "Sofas")]));
}

/// An input method that ends its composition on Return keeps that key (the platform's window
/// gives it no key) and hands over the text alone, through the field's input handler. That text
/// is typed, and nothing is saved until a Return of its own.
fn what_an_input_method_commits_is_typed_and_not_saved() {
    let mut rig = Rig::at_the_devices();
    rig.open_rename(1, "Sofa");
    rig.type_text("s");
    // gpui's test window gives its input handler the text of a key that nothing took, and the
    // field takes no key with Alt.
    rig.dispatch(Keystroke {
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
        key: "input-method".into(),
        key_char: Some("名前".into()),
    });
    assert_eq!(rig.name_field().as_deref(), Some("Sofas名前"));
    assert!(rig.has_focus(account::RENAME_FIELD), "still in the field");
    rig.press("enter");
    assert_eq!(rig.renamed(1).sent, renames(&[(1, "Sofas名前")]));
}

type Case = (&'static str, fn());

const CASES: &[Case] = &[
    (
        "change_server_with_the_password_focused",
        change_server_with_the_password_focused,
    ),
    (
        "change_server_after_focus_moved_on",
        change_server_after_focus_moved_on,
    ),
    ("change_server_by_keyboard", change_server_by_keyboard),
    (
        "the_address_field_starts_empty_when_its_form_comes_back",
        the_address_field_starts_empty_when_its_form_comes_back,
    ),
    (
        "submitted_with_enter_then_signed_out",
        submitted_with_enter_then_signed_out,
    ),
    (
        "submitted_with_the_button_then_signed_out",
        submitted_with_the_button_then_signed_out,
    ),
    (
        "submitted_then_the_sign_in_ended",
        submitted_then_the_sign_in_ended,
    ),
    (
        "refused_twice_with_text_typed_while_each_was_out",
        refused_twice_with_text_typed_while_each_was_out,
    ),
    (
        "accepted_with_text_typed_while_it_was_out",
        accepted_with_text_typed_while_it_was_out,
    ),
    (
        "filled_and_sent_within_one_frame_then_refused",
        filled_and_sent_within_one_frame_then_refused,
    ),
    (
        "text_from_a_field_whose_form_has_ended_is_refused",
        text_from_a_field_whose_form_has_ended_is_refused,
    ),
    (
        "text_from_an_account_field_whose_form_has_ended_is_refused",
        text_from_an_account_field_whose_form_has_ended_is_refused,
    ),
    (
        "text_from_an_account_field_is_refused_after_a_controllers_press",
        text_from_an_account_field_is_refused_after_a_controllers_press,
    ),
    (
        "an_account_form_sent_within_one_frame_starts_from_nothing",
        an_account_form_sent_within_one_frame_starts_from_nothing,
    ),
    (
        "a_password_typed_around_a_click_is_sent_in_order",
        a_password_typed_around_a_click_is_sent_in_order,
    ),
    (
        "return_in_the_rename_field_does_what_save_does",
        return_in_the_rename_field_does_what_save_does,
    ),
    (
        "return_does_nothing_while_the_rename_dialogs_save_is_off",
        return_does_nothing_while_the_rename_dialogs_save_is_off,
    ),
    (
        "a_second_return_with_the_rename_on_its_way_sends_nothing",
        a_second_return_with_the_rename_on_its_way_sends_nothing,
    ),
    (
        "the_name_that_is_shown_already_is_not_sent",
        the_name_that_is_shown_already_is_not_sent,
    ),
    (
        "three_returns_while_a_rename_is_out_do_not_undo_it",
        three_returns_while_a_rename_is_out_do_not_undo_it,
    ),
    (
        "a_refused_rename_is_sent_again_by_return",
        a_refused_rename_is_sent_again_by_return,
    ),
    (
        "a_refused_rename_gives_way_to_a_later_one_that_was_accepted",
        a_refused_rename_gives_way_to_a_later_one_that_was_accepted,
    ),
    (
        "a_return_still_held_down_neither_saves_nor_opens_the_dialog_again",
        a_return_still_held_down_neither_saves_nor_opens_the_dialog_again,
    ),
    (
        "what_an_input_method_commits_is_typed_and_not_saved",
        what_an_input_method_commits_is_typed_and_not_saved,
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
