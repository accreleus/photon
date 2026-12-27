//! `loader_audio_held` from a launch's events.

use super::*;

fn hold(t_ms: i64, held: bool, attached: bool) -> Value {
    json!({"event": "audio_hold", "t_ms": t_ms, "held": held, "attached": attached, "engine": null})
}

fn event(t_ms: i64, name: &str) -> Value {
    json!({"event": name, "t_ms": t_ms})
}

/// A launch that is right: Play at 0, held from the engine's attach at 40, every step in at 500, handed
/// over at 520 and painted at 540.
fn launch() -> Vec<Value> {
    vec![
        event(0, "act"),
        hold(10, false, false),
        hold(40, true, true),
        event(300, "loader.pc_connected"),
        event(500, "signal.input_open"),
        hold(520, false, true),
        event(540, "loader.revealed"),
    ]
}

fn with(changed: impl FnOnce(&mut Vec<Value>)) -> Option<bool> {
    let mut seen = launch();
    changed(&mut seen);
    sound_hold(&seen).pass
}

#[test]
fn a_hold_from_the_attach_until_every_step_has_come_passes() {
    assert_eq!(with(|_| {}), Some(true));
    // Its last events are said together, in the order of the look and not of their times.
    assert_eq!(with(|seen| seen.swap(4, 5)), Some(true));
    // A slow paint after the release: the loader's picture is not what the sound waits for.
    assert_eq!(
        with(|seen| seen[6]["t_ms"] = json!(2_000)),
        Some(true),
        "a paint that came late"
    );
    // A connection lost before any sound: the engine goes, and the next one is held as well.
    let reattached = with(|seen| {
        seen.insert(3, hold(100, false, false));
        seen.insert(4, hold(200, true, true));
    });
    assert_eq!(reattached, Some(true));
    // Released late: `audio_released_at_handoff` judges how late.
    assert_eq!(with(|seen| drop(seen.remove(5))), Some(true));
}

#[test]
fn sound_that_could_be_heard_under_the_loader_fails() {
    assert_eq!(
        with(|seen| seen[5]["t_ms"] = json!(400)),
        Some(false),
        "released early, also if it is said after the last step"
    );
    // Both said late, after a paint at 600: `t_ms` is one, their own times are not.
    let said_late = |released: i64| {
        with(|seen| {
            seen[4] = json!({"event": "signal.input_open", "t_ms": 600, "source_t_ms": 500});
            seen[5] = hold(600, false, true);
            seen[5]["source_t_ms"] = json!(released);
            seen[6]["t_ms"] = json!(600);
        })
    };
    assert_eq!((said_late(520), said_late(400)), (Some(true), Some(false)));
    let late = with(|seen| {
        seen[2] = hold(40, false, true);
        seen.insert(3, hold(60, true, true));
    });
    assert_eq!(late, Some(false), "attached before it was held");
    let gap = with(|seen| {
        seen.insert(3, hold(350, false, true));
        seen.insert(4, hold(351, true, true));
    });
    assert_eq!(gap, Some(false), "a gap");
    assert_eq!(
        with(|seen| seen.retain(|event| event["held"] != json!(true))),
        Some(false),
        "never held"
    );
    assert_eq!(
        with(|seen| seen.retain(|event| event["event"] != json!("audio_hold"))),
        Some(false),
        "nothing said of it"
    );
    assert_eq!(
        with(|seen| seen[2]["engine"] = json!(false)),
        Some(false),
        "the engine did not take it"
    );
}

/// Said to be unmeasured, never green: no loader, or a launch that did not come out from under it.
#[test]
fn a_launch_without_a_loader_or_a_reveal_is_not_measured() {
    let found = |seen: &[Value]| {
        let found = sound_hold(seen);
        (found.pass, found.note)
    };
    assert_eq!(
        found(&[event(0, "act"), hold(40, true, true)]),
        (None, Some("no loader was shown"))
    );
    assert_eq!(
        found(&launch()[..4]),
        (None, Some("the loader was still up"))
    );
    let mut failed = launch()[..4].to_vec();
    failed.push(json!({"event": "problem", "kind": "session", "t_ms": 350}));
    failed.push(hold(351, false, true));
    assert_eq!(
        found(&failed),
        (None, Some("the launch failed under its loader"))
    );
    // But a fault that was seen stays one.
    failed.insert(3, hold(200, false, true));
    assert_eq!(found(&failed).0, Some(false));
}

#[test]
fn an_earlier_launch_is_not_this_one() {
    let mut seen = launch();
    seen.extend(launch().into_iter().map(|mut event| {
        event["t_ms"] = json!(event["t_ms"].as_i64().unwrap() + 10_000);
        event
    }));
    assert_eq!(since(&seen, 10_000), 7);
    assert_eq!(since(&seen, 99_999), seen.len());
}
