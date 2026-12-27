//! The stream's sound among other apps' (Android's audio focus), over core's real player and the fake
//! engine: what core heard and what the engine did, from the pilot's `audio_hold` events. The audio is a
//! fake that says where the sound is; Android's own rules are tested in `platform::android_audio_focus`.

use super::*;
use photon::model::audio::{FakeAudio, SoundPlace};

fn put(audio: &FakeAudio, place: SoundPlace) {
    audio.edit(|state| {
        state.backend = "android";
        state.place = place;
    });
}

/// Turn the app until the last `audio_hold` event says `held` and the engine does it.
fn until_held(rig: &mut Rig, held: bool) {
    let started = Instant::now();
    loop {
        let last = rig
            .lines
            .iter()
            .rfind(|line| line["event"] == json!("audio_hold"))
            .cloned();
        if last
            .as_ref()
            .is_some_and(|line| line["held"] == json!(held))
        {
            let state = rig.ok(json!({"cmd": "state"}));
            if state["audio_hold"]["engine"] == json!(held) {
                return;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never held: {held}: {last:?}"
        );
        rig.ok(json!({"cmd": "state"}));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The sound goes to another app under the loader: the loader's end does not let it out, the return of
/// the focus does, and a later loss silences the engine again with the session going on.
#[test]
fn another_apps_sound_keeps_the_engine_silent_past_the_loader() {
    let fake = fake();
    fake.set_scenario(&json!({"launch": "slow_steps", "step_ms": 300}))
        .unwrap();
    let audio = FakeAudio::default();
    put(&audio, SoundPlace::Here);
    let mut rig = Rig::with_audio(false, audio.clone());
    rig.ok(json!({"cmd": "events", "subscribe": true}));
    rig.sign_in(&fake);
    let app = fake.app_ids()[0].clone();
    rig.ok(json!({"cmd": "act", "kind": "play", "app_id": app}));
    rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "loader.signaling_open"}, "timeout_ms": 15000}));
    put(&audio, SoundPlace::Taken);
    rig.ok(
        json!({"cmd": "wait_for", "predicate": {"event": "loader.revealed"}, "timeout_ms": 20000}),
    );
    rig.ok(json!({"cmd": "wait_for", "predicate": {"frames_at_least": 30}, "timeout_ms": 10000}));
    until_held(&mut rig, true);
    let heard = rig.lines.iter().find(|line| {
        line["event"] == json!("audio_hold")
            && line["attached"] == json!(true)
            && line["held"] == json!(false)
    });
    assert_eq!(heard, None, "let out by the loader's end");

    put(&audio, SoundPlace::Here);
    until_held(&mut rig, false);
    put(&audio, SoundPlace::Away);
    until_held(&mut rig, true);
    let state = rig.ok(json!({"cmd": "state"}));
    assert_eq!(state["phase"], json!("playing"), "{state}");
    put(&audio, SoundPlace::Here);
    until_held(&mut rig, false);
    rig.model.quit_handle().quit();
}

/// Continue playing a session left running: no engine is attached without the hold before the last step
/// has come. With the sound still at another app it is held after that too, until it comes back.
#[test]
fn continue_playing_is_held_until_the_last_step_and_while_the_sound_is_away() {
    for place in [SoundPlace::Here, SoundPlace::Taken] {
        let fake = fake();
        let app = uuid::Uuid::parse_str(&fake.app_ids()[0]).unwrap();
        fake.add_live_session(app, Duration::from_secs(60), false);
        let audio = FakeAudio::default();
        put(&audio, place);
        let mut rig = Rig::with_audio(false, audio.clone());
        rig.ok(json!({"cmd": "events", "subscribe": true}));
        rig.sign_in(&fake);
        rig.ok(json!({"cmd": "act", "kind": "navigate", "to": "home"}));
        until(&mut rig, "Continue playing", |state| {
            state["elements"].as_array().is_some_and(|elements| {
                elements.iter().any(|element| {
                    element["id"] == json!("home.hero.launch")
                        && element["label"]
                            .as_str()
                            .is_some_and(|label| label.starts_with("Continue playing"))
                })
            })
        });
        rig.ok(json!({"cmd": "act", "kind": "click", "target": "home.hero.launch"}));
        rig.ok(json!({"cmd": "wait_for", "predicate": {"event": "loader.revealed"}, "timeout_ms": 20000}));
        rig.ok(
            json!({"cmd": "wait_for", "predicate": {"frames_at_least": 30}, "timeout_ms": 10000}),
        );
        until_held(&mut rig, place == SoundPlace::Taken);
        assert!(
            !requests(&fake, "POST", "/v1/sessions")
                .iter()
                .any(|(path, _)| path == "/v1/sessions"),
            "resumed, not launched"
        );

        // An event said late has its own time in `source_t_ms`.
        let own = |line: &Value| {
            let own = line["source_t_ms"].as_i64();
            own.or(line["t_ms"].as_i64()).unwrap()
        };
        let let_out = |rig: &Rig| -> Vec<i64> {
            rig.lines
                .iter()
                .filter(|line| {
                    line["event"] == json!("audio_hold")
                        && line["attached"] == json!(true)
                        && line["held"] == json!(false)
                })
                .map(own)
                .collect()
        };
        let ready = rig
            .lines
            .iter()
            .find(|line| line["event"] == json!("signal.input_open"))
            .map(own)
            .expect("the last step");
        let heard = let_out(&rig);
        assert!(
            heard.iter().all(|at| *at >= ready),
            "{place:?}: {heard:?} before {ready}"
        );
        if place == SoundPlace::Taken {
            assert!(heard.is_empty(), "the sound is away: {heard:?}");
            put(&audio, SoundPlace::Here);
            until_held(&mut rig, false);
        }
        assert_eq!(let_out(&rig).len(), 1, "{place:?}: let out once");
        rig.model.quit_handle().quit();
    }
}
