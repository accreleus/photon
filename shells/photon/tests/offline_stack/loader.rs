//! The launch loader (U7) against the fake, headless: the four steps on screen in order, the
//! failure card with the app log tail, and Cancel's always-stop.

use super::*;

fn loader_events(rig: &Rig) -> Vec<String> {
    rig.lines
        .iter()
        .filter_map(|line| line["event"].as_str())
        .filter(|name| name.starts_with("loader."))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_loader_steps_come_in_order_and_hand_off_to_the_stream() {
    let fake = fake();
    fake.set_scenario(&json!({"launch": "slow_steps", "step_ms": 300}))
        .unwrap();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let app = fake.app_ids()[0].clone();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(
        json!({"cmd": "wait_for", "predicate": {"element": "loader.cancel"}, "timeout_ms": 5000}),
    );
    rig.ok(json!({"cmd": "wait_for", "predicate": {"phase": "playing"}, "timeout_ms": 15000}));
    rig.ok(
        json!({"cmd": "wait_for", "predicate": {"element": "session.video"}, "timeout_ms": 5000}),
    );
    assert_eq!(
        loader_events(&rig),
        [
            "loader.signaling_open",
            "loader.pc_connected",
            "loader.first_frame",
            "loader.input_open",
            "loader.revealed"
        ]
    );
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["loader"], Value::Null, "{state}");
    let steps = &state["loader_steps_ms"];
    for step in [
        "signaling_open",
        "pc_connected",
        "first_frame",
        "input_open",
    ] {
        assert!(steps[step].is_u64(), "{step}: {state}");
    }
    rig.model.quit_handle().quit();
}

/// The host's sound is held from the engine's attach until every step has come, and released then. From
/// the events alone, so a launch that is over in one look shows it too.
#[test]
fn the_sound_is_held_from_the_attach_until_every_step_has_come() {
    for scenario in [
        json!({"launch": "slow_steps", "step_ms": 300}),
        json!({"launch": "ok"}),
    ] {
        let fake = fake();
        fake.set_scenario(&scenario).unwrap();
        let mut rig = Rig::new();
        rig.ok(json!({"cmd": "events", "subscribe": true}));
        rig.sign_in(&fake);
        let app = fake.app_ids()[0].clone();
        rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
        rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "loader.revealed"}, "timeout_ms": 20000}));
        let released = |rig: &Rig| {
            rig.lines
                .iter()
                .rfind(|line| line["event"] == json!("audio_hold"))
                .is_some_and(|line| line["held"] == json!(false))
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !released(&rig) && std::time::Instant::now() < deadline {
            rig.ok(json!({"cmd": "state"}));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let position = |rig: &Rig, want: &dyn Fn(&Value) -> bool| {
            rig.lines
                .iter()
                .position(want)
                .unwrap_or_else(|| panic!("{scenario}: not there: {:?}", rig.lines))
        };
        let held = position(&rig, &|line| {
            line["event"] == json!("audio_hold") && line["held"] == json!(true)
        });
        assert_eq!(rig.lines[held]["attached"], json!(true), "{scenario}");
        // Never an engine that is there and does not hold, not even for one publish.
        let open = rig.lines[..held]
            .iter()
            .find(|line| line["event"] == json!("audio_hold") && line["attached"] == json!(true));
        assert_eq!(open, None, "{scenario}: held from the attach");
        let ends: Vec<&Value> = rig.lines[held..]
            .iter()
            .filter(|line| line["event"] == json!("audio_hold") && line["held"] == json!(false))
            .collect();
        assert_eq!(ends.len(), 1, "{scenario}: released once: {ends:?}");
        assert_eq!(ends[0]["attached"], json!(true), "{scenario}");
        assert_eq!(ends[0]["engine"], json!(false), "{scenario}");
        // The model lets go when it hands over, after the last step came.
        let ready = position(&rig, &|line| line["event"] == json!("signal.input_open"));
        // An event said late has its own time in `source_t_ms`.
        let own = |line: &Value| {
            let own = line["source_t_ms"].as_i64();
            own.or(line["t_ms"].as_i64()).unwrap()
        };
        let (end, ready) = (own(ends[0]), own(&rig.lines[ready]));
        assert!(end >= ready, "{scenario}: {end} before {ready}");
        rig.model.quit_handle().quit();
    }
}

#[test]
fn a_session_that_fails_after_playing_holds_its_card_with_the_log_tail() {
    let fake = fake();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let app = fake.app_ids()[0].clone();
    // A refusal first, as the e2e plan runs them: its toast is still up at the next Play.
    fake.set_scenario(&json!({"launch": "client_too_old"}))
        .unwrap();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(
        json!({"cmd": "wait_for", "predicate": {"problem": "compatibility"}, "timeout_ms": 15000}),
    );
    fake.set_scenario(&json!({"launch": "app_quit_early", "fail_after_ms": 4000}))
        .unwrap();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"phase": "playing"}, "timeout_ms": 15000}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"element": "loader.failure.back"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["screen"]["kind"], json!("session"), "{state}");
    assert_eq!(
        state["loader"]["failure"],
        json!("The app exited before producing any video")
    );
    assert_eq!(state["loader"]["log_tail"], json!(true));
    // A card takes no press for its first moment (`lifecycle::CARD_ARM_MS`).
    std::thread::sleep(std::time::Duration::from_millis(450));
    rig.ok(json!({"cmd": "act", "kind": "click", "target": "loader.failure.back"}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "game"}, "timeout_ms": 2000}));
    rig.model.quit_handle().quit();
}

#[test]
fn cancel_mid_load_releases_the_session_and_returns_to_the_library() {
    let fake = fake();
    fake.set_scenario(&json!({"launch": "slow_steps", "step_ms": 2000}))
        .unwrap();
    let mut rig = Rig::new();
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let app = fake.app_ids()[0].clone();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "loader.signaling_open"}, "timeout_ms": 15000}));
    let state = rig.ok(json!({"cmd": "state"}));
    let session = state["session_id"].as_str().expect("a session").to_owned();
    rig.ok(json!({"cmd": "act", "kind": "click", "target": "loader.cancel"}));
    // Back where Play was pressed: the tile's, on the library (#106).
    rig.ok(json!({"cmd": "wait_for", "predicate": {"screen": "library"}, "timeout_ms": 1000}));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let deleted = requests(&fake, "DELETE", &format!("/v1/sessions/{session}"));
        if !deleted.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the session was never released"
        );
        rig.ok(json!({"cmd": "state"}));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // It ended with the sound held. The next launch still says its own hold.
    fake.set_scenario(&json!({"launch": "ok"})).unwrap();
    let before = rig.lines.len();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(
        json!({"cmd": "wait_for", "predicate": {"event": "loader.revealed"}, "timeout_ms": 20000}),
    );
    let held = rig.lines[before..].iter().find(|line| {
        line["event"] == json!("audio_hold")
            && line["held"] == json!(true)
            && line["session_id"] != json!(session)
    });
    assert!(held.is_some(), "{:?}", &rig.lines[before..]);
    rig.model.quit_handle().quit();
}
