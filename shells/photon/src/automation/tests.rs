//! The driver over the real model and core's real player, on the canned control plane
//! (`model::fixture`), with no window: requests in, answers and events out, in order. And one
//! round trip over the socket, and what the socket refuses.

use quasar_client_core::timing::{Duration, Instant};
use std::any::Any;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::storage::StoreError;
use serde_json::{json, Value};

use super::driver::{Driver, PilotHost};
use super::Pilot;
use crate::device::{Decoders, DeviceFacts, Form};
use crate::elements;
use crate::model::fixture::{FixtureRuntimes, TableReviewer, APPS};
use crate::model::platform::{
    Device, Host, Job, NoGameInput, Rect, RuntimeFactory, SystemClock, VideoSurface,
};
use crate::model::{AppModel, Lifecycle, Platform};
use crate::screens::{self, Screen};

const SERVER: &str = "https://quasar.example:8443";

/// Background jobs run at once, on the calling thread; their results wait on the model's channel
/// for the next drain. Timers (the controller poll) never fire: there is no game input.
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
    fn pyrowave_decoder(&self) -> crate::device::PyroWaveDecoder {
        crate::device::PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

/// The view's side: focus and the capture are recorded, not done.
#[derive(Default)]
struct NoView {
    focused: Vec<String>,
    /// The element [`PilotHost::focused`] answers with.
    has_focus: Option<String>,
    quits: usize,
    window_ops: Vec<super::protocol::WindowOp>,
}

impl PilotHost for NoView {
    fn focus(&mut self, id: &str) -> Result<(), String> {
        self.focused.push(id.to_owned());
        Ok(())
    }
    fn focused(&mut self, _: &Screen) -> Option<String> {
        self.has_focus.clone()
    }
    fn key(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn screenshot(&mut self, _: &Path) -> Result<(u32, u32), String> {
        Err("no window".into())
    }
    fn quit(&mut self) {
        self.quits += 1;
    }
    fn window_op(&mut self, op: super::protocol::WindowOp) -> Result<(), String> {
        self.window_ops.push(op);
        Ok(())
    }
}

/// The real model over the fixture control plane, with no storage (nothing is kept) and a
/// certificate review that offers a self-signed leaf for [`SERVER`].
fn fixture_model() -> AppModel {
    model_over(Rc::new(FixtureRuntimes))
}

fn model_over(runtimes: Rc<dyn RuntimeFactory>) -> AppModel {
    AppModel::new(
        Platform {
            host: Rc::new(InlineHost),
            clock: Arc::new(SystemClock),
            runtimes,
            reviewer: Arc::new(TableReviewer::default().offering(SERVER, 1)),
            video: Rc::new(NoVideo),
            input: Rc::new(NoGameInput),
            device: Rc::new(Mac),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: std::sync::Arc::new(crate::model::audio::FakeAudio::default()),
            present: Default::default(),
        },
        Err(StoreError("no storage in this test".into())),
    )
}

struct Rig {
    model: AppModel,
    driver: Driver,
    view: NoView,
    next_id: u64,
    /// Every line the driver sent, parsed.
    lines: Vec<Value>,
}

impl Rig {
    fn new() -> Rig {
        Rig::over(fixture_model())
    }

    fn over(model: AppModel) -> Rig {
        Rig {
            model,
            driver: Driver::new(Instant::now()),
            view: NoView::default(),
            next_id: 0,
            lines: Vec::new(),
        }
    }

    /// One turn of the app: drain and tick the model, draw, and let the driver follow.
    fn turn(&mut self) {
        self.model.drain();
        self.model.tick();
        let screen = self.model.screen();
        self.driver.rendered(&screen, Instant::now());
        self.driver.poll(&self.model, Instant::now());
        self.collect();
    }

    fn collect(&mut self) {
        for outgoing in self.driver.take_outbox() {
            assert_eq!(outgoing.conn, 1);
            self.lines
                .push(serde_json::from_str(&outgoing.line).expect("a JSON line"));
        }
    }

    /// Send `request` (an object without `id`), turn the app until its answer arrives, and return
    /// the answer.
    fn request(&mut self, mut request: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        request["id"] = json!(id);
        self.driver.handle(
            &mut self.model,
            &mut self.view,
            1,
            &request.to_string(),
            Instant::now(),
        );
        self.collect();
        let started = Instant::now();
        loop {
            if let Some(answer) = self.lines.iter().find(|line| line["id"] == json!(id)) {
                return answer.clone();
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no answer to {request}"
            );
            std::thread::sleep(Duration::from_millis(5));
            self.turn();
        }
    }

    fn ok(&mut self, request: Value) -> Value {
        let answer = self.request(request.clone());
        assert_eq!(answer["ok"], json!(true), "{request} -> {answer}");
        answer
    }

    fn events(&self) -> Vec<&Value> {
        self.lines
            .iter()
            .filter(|line| line.get("event").is_some())
            .collect()
    }
}

/// The scripted run: add the server (review, trust), sign in, wait for the library, launch. Every
/// act lands on the same model call its element's action makes, and the events come in the order
/// a person would see them, each stamped on the driver's clock.
#[test]
fn a_scripted_driver_signs_in_waits_for_the_library_and_launches() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events", "subscribe": true}));

    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("add-server"));
    let ids: Vec<&str> = state["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|element| element["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [elements::ADD_SERVER_ADDRESS, elements::ADD_SERVER_SUBMIT]
    );

    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": SERVER}));
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "focus"}));
    assert_eq!(rig.view.focused, [elements::ADD_SERVER_ADDRESS]);
    rig.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 5000}));

    // An element that is not on this screen is refused, and nothing is called.
    let refused = rig.request(json!({"cmd": "act", "target": "frame.sign-out", "kind": "click"}));
    assert_eq!(refused["ok"], json!(false));
    assert!(refused["error"]
        .as_str()
        .unwrap()
        .contains("sign-in screen"));
    // A wrong kind for the element is refused too.
    let refused = rig
        .request(json!({"cmd": "act", "target": "sign-in.email", "kind": "toggle", "value": true}));
    assert_eq!(refused["ok"], json!(false));

    rig.ok(json!({"cmd": "act", "target": "sign-in.email", "kind": "type", "text": "alex@example.com"}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.password", "kind": "type", "text": "correct horse"}));
    let state = rig.ok(json!({"cmd": "state"}));
    let password = &state["screen"]["props"]["password"];
    assert_eq!(*password, json!({"redacted": true, "length": 13}));
    assert!(!state.to_string().contains("correct horse"), "{state}");
    rig.ok(json!({"cmd": "act", "target": "sign-in.remember", "kind": "toggle", "value": true}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.submit", "kind": "click"}));
    // A sign-in lands on Home; its sections settle; the library is a click away.
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "home"}, "timeout_ms": 15000}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "home_visible"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(
        state["screen"]["props"]["hero"]["kind"],
        json!("featured"),
        "{state}"
    );
    assert!(state["timeline_ms"]["home_visible"].is_u64(), "{state}");
    rig.ok(json!({"cmd": "act", "target": elements::NAV_LIBRARY, "kind": "click"}));
    // The library has loaded by now: its first painted frame has rows (`library_visible`, read
    // from the timeline below; an `event` wait would only see one recorded after it is asked).
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "library"}, "timeout_ms": 15000}));

    // The HUD belongs to a session: refused without one.
    let hud = rig.request(json!({"cmd": "act", "kind": "hud"}));
    assert_eq!(hud["ok"], json!(false), "{hud}");
    // Bench mode: off until armed; a press needs it armed and a session to route the key to.
    let bench = rig.ok(json!({"cmd": "bench"}));
    assert_eq!(bench["armed"], json!(false), "{bench}");
    let bench = rig.ok(json!({"cmd": "bench", "arm": true}));
    assert_eq!(bench["armed"], json!(true), "{bench}");
    assert_eq!(bench["report"]["frames"], json!(0), "{bench}");
    assert!(bench["windows"].is_array(), "{bench}");
    let press = rig.request(json!({"cmd": "bench", "press": true}));
    assert_eq!(
        press["ok"],
        json!(false),
        "no session to send the key to: {press}"
    );
    let bench = rig.ok(json!({"cmd": "bench", "arm": false}));
    assert_eq!(bench["armed"], json!(false), "{bench}");

    // The frame: its route in `state`, its nav items clicked by id, and `navigate`.
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["route"]["name"], json!("library"), "{state}");
    assert_eq!(state["screen"]["props"]["route"], json!("library"));
    rig.ok(json!({"cmd": "act", "target": elements::NAV_HOME, "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "home"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": elements::NAV_HOME, "kind": "focus"}));
    let game = APPS[1].0;
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "game", "app_id": game}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("game"), "{state}");
    assert_eq!(state["route"]["app_id"], json!(game));
    assert_eq!(state["route"]["can_go_back"], json!(true));
    let refused = rig.request(json!({"cmd": "act", "kind": "navigate", "to": "nowhere"}));
    assert_eq!(refused["ok"], json!(false));
    // The strip's Back on the game page; Home, a top-level destination, draws none (council
    // round 2), so the driver's own `back` goes on from it.
    rig.ok(json!({"cmd": "act", "target": elements::NAV_BACK, "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "home"}, "timeout_ms": 5000}));
    let refused = rig.request(json!({"cmd": "act", "target": elements::NAV_BACK, "kind": "click"}));
    assert_eq!(refused["ok"], json!(false), "{refused}");
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "back"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "library"}, "timeout_ms": 5000}));
    // A navigate that does nothing is refused: already on the library, nothing forward of it.
    let refused = rig.request(json!({"cmd": "act", "kind": "navigate", "to": "library"}));
    assert_eq!(refused["ok"], json!(false), "{refused}");

    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("library"));
    assert_eq!(state["can_play"], json!(true), "this Mac build can play");
    let launch = elements::app_launch(APPS[1].0.parse().unwrap());
    assert!(
        state["elements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|element| element["id"] == json!(launch)),
        "{state}"
    );
    rig.ok(json!({"cmd": "act", "target": launch, "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "phase"}, "timeout_ms": 15000}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "session"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert!(state["loader_steps_ms"]["launch"].is_u64(), "{state}");
    assert!(state["phase"].is_string(), "{state}");
    assert!(state["timeline_ms"]["library_visible"].is_u64(), "{state}");

    // The order a person sees, and the latencies measured at the frame.
    let events = rig.events();
    let names: Vec<&str> = events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect();
    let position = |want: &dyn Fn(&Value) -> bool, what: &str| -> usize {
        events
            .iter()
            .position(|event| want(event))
            .unwrap_or_else(|| panic!("no {what} in {names:?}"))
    };
    let named = |name: &'static str| move |event: &Value| event["event"] == json!(name);
    let screen = |kind: &'static str| {
        move |event: &Value| event["event"] == json!("screen") && event["kind"] == json!(kind)
    };
    let act = |target: String| {
        move |event: &Value| event["event"] == json!("act") && event["target"] == json!(target)
    };
    let order = [
        position(&named("app_started"), "app_started"),
        position(&named("window_shown"), "window_shown"),
        position(&screen("add-server"), "the add-server screen"),
        position(&act(elements::ADD_SERVER_SUBMIT.into()), "the submit act"),
        position(&act(elements::CERTIFICATE_TRUST.into()), "the trust act"),
        position(&screen("sign-in"), "the sign-in screen"),
        position(&act(elements::SIGN_IN_SUBMIT.into()), "the sign-in act"),
        position(&screen("home"), "Home, where a sign-in lands"),
        position(&named("home_visible"), "home_visible"),
        position(&screen("library"), "the library screen"),
        position(&named("library_visible"), "library_visible"),
        position(&act(launch.clone()), "the launch act"),
        position(&named("phase"), "a phase"),
    ];
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "out of order: {order:?} in {names:?}"
    );
    let latency = events
        .iter()
        .find(|event| {
            event["event"] == json!("screen_changed_after_act")
                && event["target"] == json!(elements::SIGN_IN_SUBMIT)
        })
        .unwrap_or_else(|| panic!("no latency for the sign-in act in {names:?}"));
    assert!(latency["latency_ms"].as_f64().unwrap() >= 0.0);
    let times: Vec<u64> = events
        .iter()
        .map(|event| event["t_ms"].as_u64().unwrap())
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");

    // End the session through the screen intent, then quit as the app does.
    rig.ok(json!({"cmd": "act", "kind": "end_session"}));
    rig.model.quit_handle().quit();
}

/// A wait that never holds times out with the state attached.
#[test]
fn a_wait_that_never_holds_times_out_with_the_state() {
    let mut rig = Rig::new();
    rig.turn();
    let answer = rig
        .request(json!({"cmd": "wait_for", "predicate": {"screen": "session"}, "timeout_ms": 50}));
    assert_eq!(answer["ok"], json!(false));
    assert_eq!(answer["error"], json!("timeout"));
    assert_eq!(answer["state"]["screen"]["kind"], json!("add-server"));
}

/// Every string a screen carries, from its `state` form.
fn screen_strings(state: &Value) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(text) => out.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            Value::Object(fields) => fields.values().for_each(|item| walk(item, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&state["screen"], &mut out);
    out
}

/// `privacy {mask_identity}`: the add-server address, the certificate review, the sign-in
/// e-mail being typed, and the library's account and server are masked in the screen's own data
/// (what is drawn), and come back when it is turned off.
#[test]
fn mask_identity_hides_the_account_the_email_and_the_server() {
    const EMAIL: &str = "alex@example.com";
    let leaks = |state: &Value| -> Vec<String> {
        screen_strings(state)
            .into_iter()
            .filter(|text| {
                text.contains("quasar.example") || text.contains(EMAIL) || text.contains("alex@")
            })
            .collect()
    };
    let mut rig = Rig::new();
    rig.turn();
    let on = rig.ok(json!({"cmd": "privacy", "mask_identity": true}));
    assert_eq!(on["mask_identity"], json!(true));
    assert!(rig
        .request(json!({"cmd": "privacy"}))
        .get("error")
        .is_some());
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": SERVER}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["mask_identity"], json!(true));
    assert!(leaks(&state).is_empty(), "{:?}", leaks(&state));
    rig.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 5000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert!(leaks(&state).is_empty(), "the review: {:?}", leaks(&state));
    rig.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.email", "kind": "type", "text": EMAIL}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert!(leaks(&state).is_empty(), "sign-in: {:?}", leaks(&state));
    assert_eq!(
        state["screen"]["props"]["email"],
        json!(crate::model::HIDDEN_FIELD)
    );
    rig.ok(json!({"cmd": "act", "target": "sign-in.password", "kind": "type", "text": "correct horse"}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "home_visible"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("home"));
    assert!(leaks(&state).is_empty(), "home: {:?}", leaks(&state));
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "library"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "library"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("library"));
    assert!(leaks(&state).is_empty(), "library: {:?}", leaks(&state));
    assert_eq!(
        state["screen"]["props"]["account"],
        json!(crate::model::HIDDEN_ACCOUNT)
    );
    assert!(
        state["screen"]["props"]["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "the apps are still listed"
    );
    // Off again: the library says who and where.
    rig.ok(json!({"cmd": "privacy", "mask_identity": false}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["props"]["account"], json!(EMAIL));
    assert!(!leaks(&state).is_empty());
}

/// `quit` reaches the view (which quits the app as Cmd-Q does); `state` says what the build is and
/// has no problem; a `problem` wait takes a kind or `any`.
#[test]
fn quit_build_and_the_problem_predicate() {
    let mut rig = Rig::new();
    rig.turn();
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["problem"], Value::Null);
    assert_eq!(state["build"]["debug_assertions"], json!(true));
    assert!(state["build"]["features"]
        .as_array()
        .unwrap()
        .contains(&json!("automation")));
    assert!(state["build"]["core_version"].is_string(), "{state}");
    assert!(state["build"]["contract_version"].is_string(), "{state}");
    let answer =
        rig.request(json!({"cmd": "wait_for", "predicate": {"problem": "any"}, "timeout_ms": 50}));
    assert_eq!(answer["error"], json!("timeout"));
    let refused = rig.request(json!({"cmd": "wait_for", "predicate": {"problem": 3}}));
    assert_eq!(refused["ok"], json!(false));
    rig.ok(json!({"cmd": "quit"}));
    assert_eq!(rig.view.quits, 1);
}

/// Couch mode through the pilot: `couch` toggles it (or sets it with `on`), and `state` says it
/// is on, the form the screens are laid out in, and no keyboard while none is open.
#[test]
fn the_couch_act_and_state() {
    let mut rig = Rig::new();
    rig.turn();
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["couch"], json!(false));
    assert_eq!(state["form"], json!("mac"));
    assert_eq!(state["keyboard"], Value::Null);
    let answer = rig.ok(json!({"cmd": "act", "kind": "couch"}));
    assert_eq!(answer["couch"], json!(true));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["form"], json!("tv"));
    let couch_item = state["menus"]
        .as_array()
        .unwrap()
        .iter()
        .find(|menu| menu["menu"] == json!("View"))
        .and_then(|view| {
            view["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == json!("Couch Mode"))
                .cloned()
        })
        .expect("View > Couch Mode");
    assert_eq!(couch_item["checked"], json!(true));
    let answer = rig.ok(json!({"cmd": "act", "kind": "couch", "on": true}));
    assert_eq!(answer["couch"], json!(true), "set, not toggled");
    let answer = rig.ok(json!({"cmd": "act", "kind": "couch", "on": false}));
    assert_eq!(answer["couch"], json!(false));
}

/// The window acts (OF2-M) go to the view as they are, answer with the window as AppKit last said,
/// and are not acts on the screen: an `act` event names the window, and no `act_no_change` follows.
#[test]
fn the_window_acts_go_to_the_view() {
    use super::protocol::WindowOp;
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events"}));
    for kind in ["minimize", "system_event", "deminiaturize"] {
        let answer = rig.ok(json!({"cmd": "act", "kind": kind}));
        assert!(answer["t_ms"].is_u64(), "{answer}");
        assert!(answer["window"].is_object(), "{answer}");
    }
    assert_eq!(
        rig.view.window_ops,
        [
            WindowOp::Minimize,
            WindowOp::SystemEvent,
            WindowOp::Deminiaturize
        ]
    );
    rig.turn();
    let later = Instant::now() + super::driver::ACT_NO_CHANGE + Duration::from_millis(50);
    rig.driver.poll(&rig.model, later);
    rig.collect();
    let acts: Vec<_> = rig
        .events()
        .into_iter()
        .filter(|event| event["event"] == json!("act"))
        .map(|event| (event["target"].clone(), event["kind"].clone()))
        .collect();
    assert_eq!(
        acts,
        [
            (json!("window"), json!("minimize")),
            (json!("window"), json!("system_event")),
            (json!("window"), json!("deminiaturize")),
        ]
    );
    assert!(!rig
        .events()
        .iter()
        .any(|event| event["event"] == json!("act_no_change")));
}

/// An act that changes nothing on screen is reported after two seconds.
#[test]
fn an_act_that_changes_nothing_is_reported() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events"}));
    // Typing the same (empty) text changes nothing that is drawn.
    let acted =
        rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": ""}));
    let at = acted["t_ms"].as_u64().unwrap();
    rig.turn();
    let later = Instant::now() + super::driver::ACT_NO_CHANGE + Duration::from_millis(50);
    rig.driver.poll(&rig.model, later);
    rig.collect();
    let event = rig
        .events()
        .into_iter()
        .find(|event| event["event"] == json!("act_no_change"))
        .cloned()
        .expect("act_no_change");
    assert_eq!(event["target"], json!(elements::ADD_SERVER_ADDRESS));
    assert!(event["t_ms"].as_u64().unwrap() >= at + 2000);
    assert!(!rig
        .events()
        .iter()
        .any(|event| event["event"] == json!("screen_changed_after_act")));
}

// --- order and disabled elements ---------------------------------------------------------------

/// Which key was pressed is not recorded while a secure field has focus.
#[test]
fn a_key_pressed_in_a_secure_field_is_recorded_without_its_name() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": SERVER}));
    rig.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "events", "subscribe": true}));

    let mut targets = Vec::new();
    for field in [elements::SIGN_IN_EMAIL, elements::SIGN_IN_PASSWORD] {
        rig.view.has_focus = Some(field.to_owned());
        rig.lines.clear();
        rig.ok(json!({"cmd": "key", "keystroke": "q"}));
        rig.turn();
        let events = rig.events();
        let act = events
            .iter()
            .find(|event| event["event"] == json!("act") && event["kind"] == json!("key"))
            .unwrap_or_else(|| panic!("no act event for {field}: {events:?}"));
        targets.push(act["target"].clone());
    }
    assert_eq!(targets, [json!("q"), json!("key")]);
}

/// Events go out with `t_ms` that never goes backwards: an act read by the socket thread before a
/// frame that was already reported carries the stream's time, and its own as `source_t_ms`.
#[test]
fn event_times_never_go_backwards_in_the_stream() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events"}));
    // An act whose screen change is painted later: its latency event is stamped then.
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": "a"}));
    let read_early = Instant::now();
    std::thread::sleep(Duration::from_millis(20));
    // A frame painted after the act was read.
    rig.driver.rendered(
        &Screen::AddServer(screens::AddServer {
            address: "changed".into(),
            step: screens::AddStep::Entry {
                error: None,
                detail: None,
                details_open: false,
            },
            has_saved_servers: false,
        }),
        Instant::now(),
    );
    rig.collect();
    rig.driver.handle(
        &mut rig.model,
        &mut rig.view,
        1,
        r#"{"id":99,"cmd":"act","target":"add-server.address","kind":"type","text":"x"}"#,
        read_early,
    );
    rig.collect();
    rig.turn();
    let times: Vec<u64> = rig
        .events()
        .iter()
        .map(|event| event["t_ms"].as_u64().unwrap())
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "{times:?}");
    let act = rig
        .events()
        .into_iter()
        .rfind(|event| event["event"] == json!("act"))
        .cloned()
        .expect("the act");
    assert!(
        act["source_t_ms"].as_u64().unwrap() < act["t_ms"].as_u64().unwrap(),
        "{act}"
    );
}

/// While a sign-in is out, "Sign in" is listed disabled (as `screens.rs` draws it, from the same
/// rule), and an act on it is refused, as a click on the drawn button does nothing.
///
/// Core publishes `SigningIn` only together with the sign-in's outcome (the worker holds the
/// state until the call returns), so the live model never shows it; the refusal is checked on
/// the screen props directly.
#[test]
fn acting_on_a_disabled_element_is_refused() {
    let sign_in = |signing_in| {
        Screen::SignIn(screens::SignIn {
            server: SERVER.into(),
            notice: None,
            email: "alex@example.com".into(),
            password: screens::Masked::new("pw"),
            remember_password: false,
            signing_in,
            saved_elsewhere: false,
            not_remembered: false,
            problems: Vec::new(),
        })
    };
    let listed = elements::elements(&sign_in(true));
    let submit = listed
        .iter()
        .find(|element| element.id == elements::SIGN_IN_SUBMIT)
        .unwrap();
    assert!(!submit.enabled);
    let error = super::driver::actionable(&sign_in(true), elements::SIGN_IN_SUBMIT).unwrap_err();
    assert!(error.contains("disabled"), "{error}");
    // The fields stay usable, and the button is back once the sign-in is not out.
    assert!(super::driver::actionable(&sign_in(true), elements::SIGN_IN_EMAIL).is_ok());
    assert!(super::driver::actionable(&sign_in(false), elements::SIGN_IN_SUBMIT).is_ok());
}

#[test]
fn userinfo_typed_in_an_address_is_not_in_state() {
    use super::driver::without_userinfo;
    assert_eq!(
        without_userinfo("https://alex:secret@quasar.example:8443/x"),
        "https://<redacted>@quasar.example:8443/x"
    );
    assert_eq!(
        without_userinfo("alex:secret@192.0.2.10"),
        "<redacted>@192.0.2.10"
    );
    assert_eq!(
        without_userinfo("https://quasar.example"),
        "https://quasar.example"
    );
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": "https://alex:secret@quasar.example"}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert!(!state.to_string().contains("secret"), "{state}");
    assert_eq!(
        state["screen"]["props"]["address"],
        json!("https://<redacted>@quasar.example")
    );
}

// --- the socket ---------------------------------------------------------------------------------

/// A directory of its own for each test, with `mode` set explicitly (not left to the umask).
fn socket_dir(name: &str, mode: u32) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    dir
}

/// A socket path of its own for each test, in a private (0700) directory.
fn socket_path(name: &str) -> PathBuf {
    socket_dir(name, 0o700).join("pilot.sock")
}

/// The socket's directory must be private: a 0700 directory of this user's works, a 0755 one and
/// a symlink to a private one are refused, and nothing is bound in either.
#[test]
fn only_a_private_directory_holds_the_socket() {
    let private = socket_path("private");
    let (pilot, _incoming) = Pilot::start(&private, Instant::now()).expect("a 0700 parent");
    drop(pilot);

    let open = socket_dir("open", 0o755).join("pilot.sock");
    let error = Pilot::start(&open, Instant::now()).err().expect("refused");
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error}"
    );
    assert!(error.to_string().contains("0755"), "{error}");
    assert!(!open.exists(), "nothing bound");

    let target = socket_dir("link-target", 0o700);
    let link = std::env::temp_dir().join(format!("pp-{}-parent-link", std::process::id()));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let error = Pilot::start(&link.join("pilot.sock"), Instant::now())
        .err()
        .expect("refused");
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error}"
    );
    assert!(error.to_string().contains("symlink"), "{error}");
    assert!(!target.join("pilot.sock").exists(), "nothing bound");
    std::fs::remove_file(&link).unwrap();
}

/// The pump, as the view's task runs it: hand the main thread what arrived, turn by turn, until
/// `done` (given whether a request was applied) says so.
fn pump(
    pilot: &mut Pilot,
    incoming: &mpsc::Receiver<super::Incoming>,
    model: &mut AppModel,
    view: &mut NoView,
    mut done: impl FnMut(bool) -> bool,
) {
    let started = Instant::now();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "nothing arrived"
        );
        let batch: Vec<_> = incoming
            .recv_timeout(Duration::from_millis(20))
            .into_iter()
            .collect();
        let applied = pilot.step(model, view, batch);
        if done(applied) {
            return;
        }
    }
}

fn read_line(client: &UnixStream) -> Value {
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut line = String::new();
    BufReader::new(client).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|_| panic!("not a JSON line: {line:?}"))
}

/// Over the socket: a client sends `state` and reads one line back. The socket is this user's
/// only, and its file goes with the pilot.
#[test]
fn state_round_trips_over_the_socket() {
    let path = socket_path("state");
    let (mut pilot, incoming) = Pilot::start(&path, Instant::now()).expect("bind the socket");
    let mode = std::fs::symlink_metadata(&path).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    let mut model = fixture_model();
    let mut view = NoView::default();
    pilot.drawing(&model.screen());
    pilot.painted();

    let mut client = UnixStream::connect(&path).expect("connect");
    client.write_all(b"{\"id\":7,\"cmd\":\"state\"}\n").unwrap();
    pump(&mut pilot, &incoming, &mut model, &mut view, |applied| {
        applied
    });
    let answer = read_line(&client);
    assert_eq!(answer["id"], json!(7));
    assert_eq!(answer["ok"], json!(true));
    assert_eq!(answer["screen"]["kind"], json!("add-server"));
    drop(pilot);
    assert!(!path.exists(), "the socket file is removed with the pilot");
}

/// A client that sends its requests and closes its sending side still gets every reply,
/// including a `wait_for` answered later; then the connection closes.
#[test]
fn replies_still_arrive_after_the_client_half_closes() {
    let path = socket_path("half");
    let (mut pilot, incoming) = Pilot::start(&path, Instant::now()).expect("bind the socket");
    let mut model = fixture_model();
    let mut view = NoView::default();
    let mut client = UnixStream::connect(&path).expect("connect");
    client
        .write_all(
            b"{\"id\":1,\"cmd\":\"state\"}\n\
              {\"id\":2,\"cmd\":\"wait_for\",\"predicate\":{\"screen\":\"add-server\"},\"timeout_ms\":5000}\n",
        )
        .unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    // Every request and the half-close arrive; the wait holds only once a frame is painted.
    let mut turns = 0;
    pump(&mut pilot, &incoming, &mut model, &mut view, |_| {
        turns += 1;
        turns >= 10
    });
    pilot.drawing(&model.screen());
    pilot.painted();
    let mut turns = 0;
    pump(&mut pilot, &incoming, &mut model, &mut view, |_| {
        turns += 1;
        turns >= 3
    });
    // EINVAL on macOS when the server has already closed: then nothing is left to wait for.
    let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
    let mut text = String::new();
    std::io::Read::read_to_string(&mut client, &mut text).expect("read until the server closes");
    let ids: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].clone())
        .collect();
    assert_eq!(ids, [json!(1), json!(2)], "{text}");
}

#[test]
fn a_path_that_is_not_a_socket_is_refused() {
    let file = socket_path("file");
    std::fs::write(&file, b"keep me").unwrap();
    assert!(Pilot::start(&file, Instant::now()).is_err());
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"keep me",
        "the file was touched"
    );
    std::fs::remove_file(&file).unwrap();

    // A symlink, even to a dead socket, is never followed or replaced.
    let target = socket_path("target");
    drop(std::os::unix::net::UnixListener::bind(&target).unwrap());
    let link = socket_path("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(Pilot::start(&link, Instant::now()).is_err());
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    std::fs::remove_file(&link).unwrap();
    std::fs::remove_file(&target).unwrap();
}

#[test]
fn a_dead_socket_is_replaced_and_a_live_one_refused() {
    let path = socket_path("stale");
    // Bound and dropped: the file stays, nobody answers.
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    let (pilot, _incoming) =
        Pilot::start(&path, Instant::now()).expect("a dead socket is replaced");
    // The live one answers: a second driver on the same path is refused, and the first keeps
    // its socket.
    let error = Pilot::start(&path, Instant::now()).err().expect("refused");
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse, "{error}");
    UnixStream::connect(&path).expect("the first driver still answers");
    drop(pilot);
    assert!(!path.exists());
}

/// The socket file is removed only while it is still the one bound: a path replaced since is
/// left alone.
#[test]
fn the_socket_file_is_removed_only_if_it_is_still_ours() {
    let path = socket_path("ours");
    let (pilot, _incoming) = Pilot::start(&path, Instant::now()).unwrap();
    let file = pilot.socket_file();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, b"someone else's").unwrap();
    file.remove();
    drop(pilot);
    assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
    std::fs::remove_file(&path).unwrap();
}

#[cfg(photon_macos)]
#[test]
fn a_screenshot_is_never_written_through_a_symlink() {
    let target = socket_path("shot-target");
    let link = socket_path("shot-link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let error = super::screenshot::capture_window(1, &link).unwrap_err();
    assert!(error.contains("symlink"), "{error}");
    assert!(!target.exists());
    std::fs::remove_file(&link).unwrap();
}

/// The window's key and visibility changes are events, once per change, and `state` carries
/// them: a wait that times out while the window is hidden (nothing is painted then) can be told
/// from the app failing to change its screen.
#[test]
fn window_key_and_visibility_are_reported() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["window"], json!({"key": null, "visible": null}));
    rig.driver.window_key(true, Instant::now());
    rig.driver.window_visible(true, Instant::now());
    rig.driver.window_key(false, Instant::now());
    rig.driver.window_visible(false, Instant::now());
    rig.driver.window_visible(false, Instant::now());
    rig.turn();
    let changes: Vec<Value> = rig
        .events()
        .into_iter()
        .filter(|event| {
            event["event"] == json!("window_key") || event["event"] == json!("window_visibility")
        })
        .map(|event| json!([event["event"], event["key"], event["visible"]]))
        .collect();
    assert_eq!(
        changes,
        [
            json!(["window_key", true, null]),
            json!(["window_visibility", null, true]),
            json!(["window_key", false, null]),
            json!(["window_visibility", null, false]),
        ]
    );
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["window"], json!({"key": false, "visible": false}));
}

/// U11: the window's full screen, frame and kept state are in `state`, a full screen change is a
/// `window_fullscreen` event, and `menus` is the menu bar the app sets for the screen.
#[test]
fn window_full_screen_and_the_menus_are_reported() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    let info = |fullscreen: bool| super::WindowInfo {
        fullscreen,
        frame: Some((200.0, 150.0, 1000.0, 640.0)),
        scale: 2.0,
        refresh_hz: Some(120),
        saved: Some((200.0, 150.0, 1000.0, 640.0, false)),
        launch_fullscreen: true,
    };
    rig.driver.window_state(info(false), Instant::now());
    rig.driver.window_state(info(false), Instant::now());
    rig.driver.window_state(info(true), Instant::now());
    rig.driver.window_state(info(false), Instant::now());
    rig.turn();
    let changes: Vec<Value> = rig
        .events()
        .into_iter()
        .filter(|event| event["event"] == json!("window_fullscreen"))
        .map(|event| event["fullscreen"].clone())
        .collect();
    assert_eq!(changes, [json!(true), json!(false)], "once per change");
    let state = rig.ok(json!({"cmd": "state"}));
    let window = &state["window"];
    assert_eq!(window["fullscreen"], json!(false));
    assert_eq!(
        window["frame"],
        json!({"x": 200.0, "y": 150.0, "width": 1000.0, "height": 640.0})
    );
    assert_eq!(window["saved"]["fullscreen"], json!(false));
    assert_eq!(window["refresh_hz"], json!(120));
    let menus: Vec<Value> = state["menus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|menu| menu["menu"].clone())
        .collect();
    assert_eq!(
        menus,
        [
            json!("Photon"),
            json!("File"),
            json!("Edit"),
            json!("View"),
            json!("Go"),
            json!("Stream"),
            json!("Window"),
            json!("Help")
        ]
    );
    // Signed out: Stream's items are greyed, its note says why.
    let stream = &state["menus"][5]["items"];
    assert_eq!(stream[0]["name"], json!(crate::screens::NO_SESSION_ITEM));
    assert_eq!(stream[0]["enabled"], json!(false));
}

/// A refresh stamps the frames drawn before it; one drawn after it (presented after that refresh)
/// waits for the next.
#[test]
fn a_paint_stamps_only_the_frames_drawn_before_its_refresh() {
    let screen = |address: &str| {
        Screen::AddServer(screens::AddServer {
            address: address.into(),
            step: screens::AddStep::Entry {
                error: None,
                detail: None,
                details_open: false,
            },
            has_saved_servers: false,
        })
    };
    let mut driver = Driver::new(Instant::now());
    assert!(
        driver.drawing(&screen("a")),
        "the first frame arms the stamp"
    );
    let refresh = Instant::now();
    std::thread::sleep(Duration::from_millis(2));
    assert!(!driver.drawing(&screen("b")));
    assert!(
        driver.painted(refresh),
        "the frame drawn after the refresh waits"
    );
    let shown = |driver: &Driver| {
        driver
            .events()
            .filter(|event| event["event"] == json!("window_shown"))
            .count()
    };
    assert_eq!(shown(&driver), 1);
    assert!(!driver.painted(Instant::now()));
    assert_eq!(shown(&driver), 1);
}

/// What the view draws at once (`take_acted`): an act that changes the screen, never a query
/// (`state`, `wait_for`, `events`), so a query just before an act cannot push the act's own draw
/// into the display link's next tick.
#[test]
fn an_act_is_drawn_at_once_and_a_query_is_not() {
    let mut rig = Rig::new();
    rig.turn();
    assert!(!rig.driver.take_acted());
    rig.ok(json!({"cmd": "state"}));
    rig.ok(json!({"cmd": "events"}));
    assert!(!rig.driver.take_acted(), "queries are not drawn at once");
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": "a"}));
    assert!(rig.driver.take_acted(), "an act is");
    assert!(!rig.driver.take_acted(), "once");
}

/// Issue #100: `navigate` to the route already on screen closes an open palette and reports
/// success (not "nothing to do"), while keeping `AppModel::navigate`'s route-changed return value
/// unchanged. With the palette closed, or when `forward` does not close it, it still refuses.
#[test]
fn navigate_to_current_route_with_palette_open_succeeds() {
    let mut rig = Rig::new();
    rig.turn();
    rig.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": SERVER}));
    rig.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 5000}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.email", "kind": "type", "text": "alex@example.com"}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.password", "kind": "type", "text": "correct horse"}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "home"}, "timeout_ms": 15000}));

    // Palette open on Home: navigating to Home closes the palette and succeeds.
    rig.ok(json!({"cmd": "act", "kind": "palette", "command": "toggle"}));
    assert!(rig.model.palette_open());
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "home"}));
    assert!(!rig.model.palette_open(), "navigate closed the palette");
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["route"]["name"], json!("home"));

    // Palette closed on Home: navigating to Home is still a no-op error.
    let refused = rig.request(json!({"cmd": "act", "kind": "navigate", "to": "home"}));
    assert_eq!(refused["ok"], json!(false), "{refused}");

    // Palette open with nothing forward: `forward` neither moves nor closes it, so it still fails.
    rig.ok(json!({"cmd": "act", "kind": "palette", "command": "toggle"}));
    assert!(rig.model.palette_open());
    let refused = rig.request(json!({"cmd": "act", "kind": "navigate", "to": "forward"}));
    assert_eq!(refused["ok"], json!(false), "{refused}");
    assert!(rig.model.palette_open(), "forward left the palette open");

    // Navigate to Library, then open palette + on-screen keyboard: `navigate back` closes the
    // keyboard first, keeping the palette open and staying on Library.
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "library"}));
    rig.model.pad_activate(elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());
    assert!(rig.model.keyboard_open());
    rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "back"}));
    assert!(
        !rig.model.keyboard_open(),
        "navigate back closes the keyboard first"
    );
    assert!(rig.model.palette_open(), "palette stays open");
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["route"]["name"], json!("library"));
}
