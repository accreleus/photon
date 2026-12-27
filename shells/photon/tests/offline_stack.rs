//! The offline stack end to end, headless: `fake-quasar` in-process, the real app model with core's
//! real runtime (`PlayerRuntimes`: core's HTTPS transport and player, with the fake engine), core's
//! real certificate review, and the automation driver, with no window.
//!
//! Add the server, trust its certificate, sign in with the form, wait for the library (both pages),
//! launch, wait for `playing` and for frames, end the session. Then the same with the fake refusing
//! the first launch (`capacity_exhausted_then_ok`), which core retries after the server's
//! `Retry-After`. And the dev sign-in (`PHOTON_DEV_*` from the fake's announcement) landing on
//! the library with nothing typed.
//!
//! `--features automation,fake-engine`; binds a `127.0.0.1` port.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fake_quasar::{FakeQuasar, Options};
use photon::automation::{Driver, PilotHost};
use photon::device::{Decoders, DeviceFacts, Form};
use photon::model::platform::{
    CoreReviewer, Device, Host, Job, NoGameInput, PlayerRuntimes, Rect, SystemClock, VideoSurface,
};
use photon::model::{AppModel, Lifecycle, Platform};
use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::storage::StoreError;
use serde_json::{json, Value};

/// Background jobs run at once, on the calling thread (they block on the fake, which serves on
/// its own thread). Timers never fire: there is no game input to poll.
struct InlineHost;

impl Host for InlineHost {
    fn background(&self, job: Job) {
        job();
    }
    fn after(&self, _: Duration, _: Job) {}
}

/// No layer: core waits its grace for one, then attaches the engine headless.
struct NoVideo;

impl VideoSurface for NoVideo {
    fn set_visible(&self, _: bool) {}
    fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
        None
    }
    fn replace_layer(&self) -> Box<dyn std::any::Any> {
        Box::new(())
    }
    fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn std::any::Any> {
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
    fn pyrowave_decoder(&self) -> photon::device::PyroWaveDecoder {
        photon::device::PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

struct NoView;

impl PilotHost for NoView {
    fn focus(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn screenshot(&mut self, _: &Path) -> Result<(u32, u32), String> {
        Err("no window".into())
    }
    fn quit(&mut self) {}
}

struct Rig {
    model: AppModel,
    driver: Driver,
    next_id: u64,
    lines: Vec<Value>,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(false)
    }

    /// `dev_login`: honour `PHOTON_DEV_*`, as the macOS app does.
    fn with(dev_login: bool) -> Rig {
        Rig::with_audio(dev_login, photon::model::audio::FakeAudio::default())
    }

    fn with_audio(dev_login: bool, audio: photon::model::audio::FakeAudio) -> Rig {
        let model = AppModel::new(
            Platform {
                host: Rc::new(InlineHost),
                clock: Arc::new(SystemClock),
                runtimes: Rc::new(PlayerRuntimes),
                reviewer: Arc::new(CoreReviewer),
                video: Rc::new(NoVideo),
                input: Rc::new(NoGameInput),
                device: Rc::new(Mac),
                lifecycle: Lifecycle::MACOS,
                dev_login,
                artwork: None,
                audio: Arc::new(audio),
                present: Default::default(),
            },
            Err(StoreError("no storage in this test".into())),
        );
        let mut rig = Rig {
            model,
            driver: Driver::new(Instant::now()),
            next_id: 0,
            lines: Vec::new(),
        };
        rig.turn();
        rig
    }

    fn turn(&mut self) {
        self.model.drain();
        self.model.tick();
        let screen = self.model.screen();
        self.driver.rendered(&screen, Instant::now());
        self.driver.poll(&self.model, Instant::now());
        for outgoing in self.driver.take_outbox() {
            self.lines
                .push(serde_json::from_str(&outgoing.line).expect("a JSON line"));
        }
    }

    /// Send `request` and turn the app until it is answered.
    fn request(&mut self, mut request: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        request["id"] = json!(id);
        self.driver.handle(
            &mut self.model,
            &mut NoView,
            1,
            &request.to_string(),
            Instant::now(),
        );
        let started = Instant::now();
        loop {
            self.turn();
            if let Some(answer) = self.lines.iter().find(|line| line["id"] == json!(id)) {
                return answer.clone();
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "no answer to {request}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ok(&mut self, request: Value) -> Value {
        let answer = self.request(request.clone());
        assert_eq!(answer["ok"], json!(true), "{request} -> {answer}");
        answer
    }

    /// Add the fake by its address, trust the leaf it offers, sign in with the form, wait for
    /// Home (where a sign-in lands) to settle, and go to the library.
    fn sign_in(&mut self, fake: &FakeQuasar) {
        self.ok(json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": fake.api()}));
        self.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
        self.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 10000}));
        self.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
        self.ok(
            json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 10000}),
        );
        self.ok(json!({"cmd": "act", "target": "sign-in.email", "kind": "type", "text": fake_quasar::EMAIL}));
        self.ok(json!({"cmd": "act", "target": "sign-in.password", "kind": "type", "text": fake_quasar::PASSWORD}));
        self.ok(json!({"cmd": "act", "target": "sign-in.submit", "kind": "click"}));
        self.ok(
            json!({"cmd": "wait_for", "predicate": {"event": "home_visible"}, "timeout_ms": 20000}),
        );
        self.ok(json!({"cmd": "act", "kind": "navigate", "to": "library"}));
        self.ok(
            json!({"cmd": "wait_for", "predicate": {"screen": "library"}, "timeout_ms": 20000}),
        );
    }

    fn launch_and_play(&mut self, app_id: &str) {
        self.ok(json!({"cmd": "act", "kind": "play", "app_id": app_id}));
        self.ok(json!({"cmd": "wait_for", "predicate": {"phase": "playing"}, "timeout_ms": 30000}));
        self.ok(
            json!({"cmd": "wait_for", "predicate": {"frames_at_least": 30}, "timeout_ms": 10000}),
        );
    }

    /// End the session; the frame comes back on `route`, where it was launched from.
    fn end(&mut self, route: &str) {
        self.ok(json!({"cmd": "act", "kind": "end_session"}));
        self.ok(json!({"cmd": "wait_for", "predicate": {"screen": route}, "timeout_ms": 15000}));
        self.model.quit_handle().quit();
    }
}

fn fake() -> FakeQuasar {
    FakeQuasar::start(Options::default()).expect("the fake starts")
}

fn requests(fake: &FakeQuasar, method: &str, prefix: &str) -> Vec<(String, u16)> {
    fake.requests()
        .into_iter()
        .filter(|request| request.method == method && request.path.starts_with(prefix))
        .map(|request| (request.path, request.status))
        .collect()
}

#[test]
fn sign_in_library_launch_play_and_end_against_the_fake() {
    let fake = fake();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);

    // Both pages of the library, every app listed with its Play.
    let pages = requests(&fake, "GET", "/v1/apps");
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert!(pages[1].0.contains("cursor="), "{pages:?}");
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("library"));
    assert_eq!(state["can_play"], json!(true), "{state}");
    let launches: Vec<&str> = state["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|element| element["id"].as_str())
        .filter(|id| id.starts_with("library.app.") && id.ends_with(".launch"))
        .collect();
    assert_eq!(launches.len(), fake.app_ids().len(), "{launches:?}");

    let app = fake.app_ids()[0].clone();
    rig.launch_and_play(&app);
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["phase"], json!("playing"));
    assert_eq!(state["app_id"], json!(app));
    let steps = &state["loader_steps_ms"];
    for step in ["launch", "signaling_open", "pc_connected", "first_frame"] {
        assert!(steps[step].is_u64(), "{step}: {state}");
    }
    assert!(
        state["stats"]["frames_in_window"].as_u64().unwrap_or(0) >= 30,
        "{state}"
    );
    assert_eq!(
        requests(&fake, "POST", "/v1/sessions")
            .into_iter()
            .filter(|(path, _)| path == "/v1/sessions")
            .map(|(_, status)| status)
            .collect::<Vec<_>>(),
        [201]
    );

    rig.end("library");
    assert!(
        !requests(&fake, "DELETE", "/v1/sessions/").is_empty(),
        "the session was released"
    );
}

/// Turn the app until `holds` is true of `state` (at most 20 s).
fn until(rig: &mut Rig, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
    let started = Instant::now();
    loop {
        let state = rig.ok(json!({"cmd": "state"}));
        if holds(&state) {
            return state;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never {what}: {state}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn hud(state: &Value) -> &Value {
    &state["screen"]["props"]["hud"]
}

/// U8: the HUD over a playing session, against the fake: summoned, each section, a display change
/// (`PATCH /v1/sessions/{id}/display`), the synced dock (`PATCH /v1/me/ui-preferences`), the
/// verdict poll, a switch of game (`POST .../swap`, the loader's scene, then the new app), and
/// Escape back to rest.
#[test]
fn the_hud_summons_changes_the_display_syncs_its_dock_and_switches_game() {
    let fake = fake();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let apps = fake.app_ids();
    rig.launch_and_play(&apps[0]);
    // The HUD is up with the defaults (dock `bottom`) until the read is answered, so wait for the
    // fake's stored presentation (fixtures/fake-quasar) rather than look once.
    until(&mut rig, "a HUD at rest, docked as stored", |state| {
        hud(state)["level"] == json!("pill") && hud(state)["prefs"]["dock"] == json!("top")
    });
    assert!(
        !requests(&fake, "GET", "/v1/me/ui-preferences").is_empty(),
        "the presentation is read for the session"
    );

    let summoned = rig.ok(json!({"cmd": "act", "kind": "hud"}));
    assert_eq!(summoned["hud"], json!("bar"), "{summoned}");
    for tab in ["games", "input", "stats", "display"] {
        rig.ok(json!({"cmd": "act", "target": format!("hud.tab.{tab}"), "kind": "click"}));
        let state = rig.ok(json!({"cmd": "state"}));
        assert_eq!(hud(&state)["level"], json!("shelf"), "{tab}");
        assert_eq!(hud(&state)["tab"], json!(tab));
    }

    // Display: the second render size, sent to the host.
    let state = rig.ok(json!({"cmd": "state"}));
    let render = hud(&state)["render_choices"][1]["id"]
        .as_str()
        .expect("a render size below the stream's")
        .to_owned();
    rig.ok(json!({"cmd": "act", "target": render, "kind": "click"}));
    until(&mut rig, "the render size selected", |state| {
        hud(state)["render_choices"][1]["selected"] == json!(true)
            && hud(state)["display_busy"] == json!(false)
    });
    let patches = requests(&fake, "PATCH", "/v1/sessions/");
    assert!(
        patches
            .iter()
            .any(|(path, status)| path.ends_with("/display") && *status == 202),
        "{patches:?}"
    );

    // The dock, synced to the account and shown at once.
    rig.ok(json!({"cmd": "act", "target": "hud.prefs.dock.left", "kind": "click"}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(hud(&state)["prefs"]["dock"], json!("left"), "optimistic");
    until(&mut rig, "the dock confirmed", |state| {
        hud(state)["prefs_saving"] == json!(false) && hud(state)["prefs"]["dock"] == json!("left")
    });
    assert_eq!(
        requests(&fake, "PATCH", "/v1/me/ui-preferences")
            .iter()
            .map(|(_, status)| *status)
            .collect::<Vec<_>>(),
        [200]
    );

    // Stats: the verdict is read while the section is open.
    rig.ok(json!({"cmd": "act", "target": "hud.tab.stats", "kind": "click"}));
    until(&mut rig, "a verdict", |state| {
        hud(state)["verdict"].is_object()
    });
    assert!(requests(&fake, "GET", "/v1/sessions/")
        .iter()
        .any(|(path, _)| path.ends_with("/verdict")));

    // Switch game: the loader's scene over the target, then the new app on the same stream.
    rig.ok(json!({"cmd": "act", "target": "hud.tab.games", "kind": "click"}));
    let target = apps[1].clone();
    rig.ok(json!({"cmd": "act", "target": format!("hud.games.{target}"), "kind": "click"}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(hud(&state)["swap"]["app_id"], json!(target), "{state}");
    until(&mut rig, "the new game", |state| {
        state["app_id"] == json!(target) && hud(state)["swap"].is_null()
    });
    assert_eq!(
        requests(&fake, "POST", "/v1/sessions/")
            .iter()
            .filter(|(path, _)| path.ends_with("/swap"))
            .count(),
        1
    );
    assert_eq!(rig.ok(json!({"cmd": "state"}))["phase"], json!("playing"));

    // Escape (the HUD's) steps back to rest; it never ends the session.
    rig.ok(json!({"cmd": "act", "kind": "hud"}));
    assert!(rig.model.activate("hud.escape").is_ok());
    rig.turn();
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(hud(&state)["level"], json!("pill"));
    assert_eq!(state["phase"], json!("playing"));
    let events: Vec<&Value> = rig
        .lines
        .iter()
        .filter(|line| line["event"] == json!("hud"))
        .collect();
    assert!(
        events.iter().any(|event| event["summon_ms"].is_number()),
        "{events:?}"
    );
    rig.end("library");
}

#[test]
fn a_refused_launch_is_retried_and_then_plays() {
    let fake = fake();
    fake.set_scenario(&json!({"launch": "capacity_exhausted_then_ok"}))
        .unwrap();
    let mut rig = Rig::new();
    rig.sign_in(&fake);
    let app = fake.app_ids()[1].clone();
    rig.launch_and_play(&app);
    let launches: Vec<u16> = requests(&fake, "POST", "/v1/sessions")
        .into_iter()
        .filter(|(path, _)| path == "/v1/sessions")
        .map(|(_, status)| status)
        .collect();
    assert_eq!(launches, [503, 201], "the refusal was retried");
    rig.end("library");
}

/// Bench mode against the fake engine: armed through the pilot, the engine paints the bench app's
/// marker into its frames, core reads it back, and `bench` answers glass-to-glass; the closed
/// windows reach the server as `bench.window` trace events. (No game input here, so no
/// input-to-photon: the e2e `bench` scenario presses a key in the real app.)
#[test]
fn bench_mode_reads_the_marker_from_the_fake_engines_frames() {
    let fake = fake();
    let mut rig = Rig::new();
    rig.sign_in(&fake);
    let armed = rig.ok(json!({"cmd": "bench", "arm": true}));
    assert_eq!(armed["armed"], json!(true));
    rig.launch_and_play(&fake.app_ids()[0]);
    let started = Instant::now();
    let report = loop {
        let bench = rig.ok(json!({"cmd": "bench"}));
        if bench["report"]["windows"].as_u64().unwrap_or(0) >= 2 {
            break bench["report"].clone();
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no windows: {bench}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(report["decoded"].as_u64().unwrap() >= 60, "{report}");
    let g2g = report["g2g"]["p50_ms"].as_f64().unwrap();
    assert!(
        (38.0..=45.0).contains(&g2g),
        "the fake's 38-44 ms: {report}"
    );
    assert_eq!(report["missing_indices"], json!(0), "{report}");
    // The windows go out on the stats cadence.
    let started = Instant::now();
    while !fake.telemetry()["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|post| !post["bench_windows"].as_array().unwrap().is_empty())
    {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "no bench.window posted"
        );
        let _ = rig.ok(json!({"cmd": "state"}));
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(fake.telemetry()["violations"], json!([]));
    rig.end("library");
}

/// The documented run line's sign-in: `PHOTON_DEV_API`, `PHOTON_DEV_TOKEN` and
/// `PHOTON_DEV_TLS_SHA256` from the fake's announcement. Only this test sets them, and only its
/// model reads them (`dev_login` is off in the others).
#[test]
fn the_dev_sign_in_from_the_announcement_lands_on_home() {
    let fake = fake();
    let line: Value = serde_json::from_str(&fake.announcement()).unwrap();
    std::env::set_var("PHOTON_DEV_API", line["api"].as_str().unwrap());
    std::env::set_var("PHOTON_DEV_TOKEN", line["token"].as_str().unwrap());
    std::env::set_var(
        "PHOTON_DEV_TLS_SHA256",
        line["tls_sha256"].as_str().unwrap(),
    );
    let mut rig = Rig::with(true);
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "home_visible"}, "timeout_ms": 20000}));
    assert!(
        requests(&fake, "POST", "/v1/auth/login").is_empty(),
        "the token was used, no password"
    );
    // Home over the fake's highlights and play history (each asked for once).
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("home"), "{state}");
    assert_eq!(
        state["screen"]["props"]["hero"]["props"]["name"],
        json!("Rally Forever"),
        "the server's first highlight"
    );
    assert_eq!(requests(&fake, "GET", "/v1/me/highlights").len(), 1);
    // The hero's Play: the featured app's default profile.
    rig.ok(json!({"cmd": "act", "target": "home.hero.launch", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"phase": "playing"}, "timeout_ms": 30000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["app_id"], json!(fake.app_ids()[0]), "{state}");
    rig.end("home");
}

/// A refused launch the person must see: `state` carries the problem's classification and words,
/// `wait_for {"problem"}` holds for its kind (and for `any`), and a `problem` event reports it once.
#[test]
fn a_refusal_is_classified_in_state_events_and_waits() {
    let fake = fake();
    fake.set_scenario(&json!({"launch": "no_host_available.home_host_unavailable"}))
        .unwrap();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["problem"], Value::Null, "{state}");
    assert!(state["build"]["features"]
        .as_array()
        .unwrap()
        .contains(&json!("fake-engine")));
    let app = fake.app_ids()[0].clone();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"problem": "any"}, "timeout_ms": 15000}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"problem": "no_host"}, "timeout_ms": 1000}));
    let other = rig.request(
        json!({"cmd": "wait_for", "predicate": {"problem": "quota_exceeded"}, "timeout_ms": 50}),
    );
    assert_eq!(other["error"], json!("timeout"), "{other}");
    let state = rig.ok(json!({"cmd": "state"}));
    let problem = &state["problem"];
    assert_eq!(problem["kind"], json!("no_host"), "{state}");
    assert_eq!(problem["launch_refusal"], json!("home_host_unavailable"));
    assert_eq!(problem["retryable"], json!(false));
    assert!(problem["message"].as_str().is_some_and(|m| !m.is_empty()));
    let reported: Vec<&Value> = rig
        .lines
        .iter()
        .filter(|line| line["event"] == json!("problem"))
        .collect();
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(reported[0]["kind"], json!("no_host"));
    assert_eq!(
        reported[0]["launch_refusal"],
        json!("home_host_unavailable")
    );
    rig.model.quit_handle().quit();
}

/// Home follows the server's `GET /v1/me/home` layout (amendment 101) end to end through
/// fake-quasar's `custom` scenario: server order, custom titles, disabled and unknown sections
/// skipped, and a neutral Welcome hero when `highlights` is not first.
#[test]
fn home_follows_the_servers_custom_layout_end_to_end() {
    let fake = fake();
    fake.set_scenario(&json!({"home_layout": "custom"}))
        .expect("set custom home_layout");
    let mut rig = Rig::new();
    rig.ok(
        json!({"cmd": "act", "target": "add-server.address", "kind": "type", "text": fake.api()}),
    );
    rig.ok(json!({"cmd": "act", "target": "add-server.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "certificate.trust"}, "timeout_ms": 10000}));
    rig.ok(json!({"cmd": "act", "target": "certificate.trust", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "sign-in"}, "timeout_ms": 10000}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.email", "kind": "type", "text": fake_quasar::EMAIL}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.password", "kind": "type", "text": fake_quasar::PASSWORD}));
    rig.ok(json!({"cmd": "act", "target": "sign-in.submit", "kind": "click"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "home_visible"}, "timeout_ms": 20000}));

    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("home"), "{state}");
    assert_eq!(
        state["screen"]["props"]["hero"]["kind"],
        json!("welcome"),
        "highlights is not first, so hero is Welcome: {state}"
    );
    let rails: Vec<(&str, &str)> = state["screen"]["props"]["rails"]
        .as_array()
        .expect("rails array")
        .iter()
        .map(|rail| {
            (
                rail["kind"].as_str().unwrap_or_default(),
                rail["title"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        rails,
        [
            ("favourites", "Pinned favourites"),
            ("highlights", "Staff picks"),
        ]
    );
    assert_eq!(requests(&fake, "GET", "/v1/me/home").len(), 1);
    rig.model.quit_handle().quit();
}

#[path = "offline_stack/loader.rs"]
mod loader;
#[path = "offline_stack/sound.rs"]
mod sound;
