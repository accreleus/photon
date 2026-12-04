//! The `bench` and `telemetry` scenarios (plan §5, Phase 2).
//!
//! `bench`: the pilot's `bench` (core's `bench` meter over the engine's decoded frames). Armed,
//! a session of the app (the one playing, or `app` launched), the input captured so a key reaches
//! the game, `warmup_s`, then `presses` keys `press_every_ms` apart, `hold_s` more, and the report:
//! glass-to-glass and input-to-photon, into `bench.json` and `result.json` `observed.bench`, and
//! the run's `timings.json` `bench`. Offline the fake engine paints the bench app's marker (38 to
//! 44 ms glass-to-glass, a 45 ms echo); in a lab the app must be `quasar-benchapp`.
//!
//! `telemetry`: offline only. What fake-quasar recorded of the app's telemetry over the whole run
//! (`GET /__fake/telemetry`), into `telemetry.json`: the stats posts at the 5 s cadence, every
//! post contract-shaped, every sample with its `client_health`, the trace events posted. Put it
//! after `stop`, so the stop's last flush is in.

use super::*;

/// How a bench run's frames were made.
fn bench_source(mode: Mode) -> &'static str {
    match mode {
        Mode::Offline => "fake-engine",
        Mode::Lab => "lab",
    }
}

impl Worker {
    pub(super) fn bench(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let warmup = Duration::from_secs_f64(entry.number("warmup_s", 2.0));
        let hold = Duration::from_secs_f64(entry.number("hold_s", 5.0));
        let presses = entry.whole("presses", 5);
        let every = Duration::from_millis(entry.whole("press_every_ms", 700));
        let keycode = entry.whole("keycode", 11);
        let min_decoded = entry.whole("min_decoded", 30);
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 60.0));
        let pause = |worker: &mut Worker, run: &mut Run, length: Duration| {
            let _ = worker.wait_event(run, length, |_| None::<()>);
        };

        let armed = self
            .pilot
            .request(
                json!({"cmd": "bench", "arm": true}),
                Duration::from_secs(15),
            )
            .map_err(|error| format!("bench arm: {}", short(&error)))?;
        run.criterion(
            "bench_armed",
            Some(armed["armed"] == json!(true)),
            armed["armed"].clone(),
            json!(true),
        );
        let state = self.state(run)?;
        if state["phase"] != json!("playing") {
            let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
            self.act(run, json!({"kind": "play", "app_id": app_id}))?;
            if !self.wait_playing(run, step_timeout)? {
                return Err("the session never played".into());
            }
        }
        // The key goes to the game only while the input is captured.
        let state = self.state(run)?;
        let captured_before = state["screen"]["props"]["captured"] == json!(true);
        if !captured_before {
            self.act(run, json!({"target": "session.video", "kind": "click"}))?;
            self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
        }
        pause(self, run, warmup);
        let mut refused = Vec::new();
        for _ in 0..presses {
            if let Err(error) = self.pilot.request(
                json!({"cmd": "bench", "press": true, "keycode": keycode}),
                Duration::from_secs(5),
            ) {
                refused.push(short(&error));
            }
            pause(self, run, every);
        }
        pause(self, run, hold);
        self.shot(run, "bench");
        let answer = self
            .pilot
            .request(json!({"cmd": "bench"}), Duration::from_secs(15))
            .map_err(|error| format!("bench: {}", short(&error)))?;
        let report = answer["report"].clone();
        let source = bench_source(self.args.mode);
        let bench = json!({"source": source, "report": report, "windows": answer["windows"]});
        if let Err(error) = write_json(&run.dir.join("bench.json"), &bench) {
            run.notes.push(format!("bench.json: {error}"));
        }
        run.observed.insert(
            "bench".into(),
            json!({"source": source, "report": report, "presses_refused": refused}),
        );

        let decoded = report["decoded"].as_u64().unwrap_or(0);
        run.criterion(
            "marker_decoded",
            Some(decoded >= min_decoded),
            json!({"decoded": decoded, "frames": report["frames"]}),
            json!(format!(">= {min_decoded} frames with the marker read")),
        );
        let g2g_n = report["g2g"]["n"].as_u64().unwrap_or(0);
        run.criterion(
            "g2g_measured",
            Some(g2g_n > 0),
            report["g2g"].clone(),
            json!("glass-to-glass p50/p95/max from the marker's host time"),
        );
        if presses > 0 {
            let i2p_n = report["i2p"]["n"].as_u64().unwrap_or(0);
            run.criterion(
                "i2p_measured",
                Some(i2p_n > 0 && refused.is_empty()),
                json!({"i2p": report["i2p"], "refused": refused}),
                json!(format!("{presses} presses sent, echoes timed")),
            );
            run.criterion(
                "every_press_answered",
                Some(i2p_n == presses && report["i2p_missed"] == json!(0)),
                json!({"answered": i2p_n, "missed": report["i2p_missed"], "sent": report["i2p_sent"]}),
                json!(format!("{presses} echoes, none missed")),
            );
        }

        // Leave the session as it was found: the input released when this took it, the meter off.
        if !captured_before {
            // The release chord, through core's router (⌃⌥⇧Z: keycode 6 with the flags).
            let chord = 0x0004_0000_u64 | 0x0008_0000 | 0x0002_0000;
            for pressed in [true, false] {
                let _ = self.pilot.request(
                    json!({"cmd": "input", "key": {"keycode": 6, "pressed": pressed, "flags": chord}}),
                    Duration::from_secs(5),
                );
            }
        }
        let _ = self.pilot.request(
            json!({"cmd": "bench", "arm": false}),
            Duration::from_secs(15),
        );
        self.pump(run);
        Ok(())
    }

    pub(super) fn telemetry(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let min_posts = entry.whole("min_posts", 2);
        let cadence_ms = entry.number("cadence_s", 5.0) * 1000.0;
        let tolerance_ms = entry.number("tolerance_s", 0.5) * 1000.0;
        let api = self
            .api
            .clone()
            .ok_or("no API token for the fake's control API")?;
        let telemetry = api.fake_telemetry()?;
        if let Err(error) = write_json(&run.dir.join("telemetry.json"), &telemetry) {
            run.notes.push(format!("telemetry.json: {error}"));
        }
        let judged = judge_telemetry(&telemetry, min_posts, cadence_ms, tolerance_ms);
        for (id, pass, observed, expected) in judged.criteria {
            run.criterion(id, Some(pass), observed, expected);
        }
        run.observed.insert("telemetry".into(), judged.summary);
        Ok(())
    }
}

pub(super) struct Judged {
    pub criteria: Vec<(&'static str, bool, Value, Value)>,
    pub summary: Value,
}

/// The `telemetry` scenario's criteria over fake-quasar's record (pure, for the tests).
pub(super) fn judge_telemetry(
    telemetry: &Value,
    min_posts: u64,
    cadence_ms: f64,
    tolerance_ms: f64,
) -> Judged {
    let empty = Vec::new();
    let stats = telemetry["stats"].as_array().unwrap_or(&empty);
    let events = telemetry["events"].as_array().unwrap_or(&empty);
    let clock = telemetry["clock"].as_array().unwrap_or(&empty);
    let violations = telemetry["violations"].as_array().unwrap_or(&empty);

    // The cadence: per session, the gaps between posts. A session's last post is the flush at its
    // stop and comes whenever the stop does, so the gap into it is not the cadence's.
    let mut by_session: std::collections::BTreeMap<&str, Vec<f64>> = Default::default();
    for post in stats {
        if let (Some(session), Some(t)) = (post["session_id"].as_str(), post["t_ms"].as_f64()) {
            by_session.entry(session).or_default().push(t);
        }
    }
    let mut gaps = Vec::new();
    for times in by_session.values_mut() {
        times.sort_by(|a, b| a.total_cmp(b));
        if times.len() >= 3 {
            gaps.extend(
                times[..times.len() - 1]
                    .windows(2)
                    .map(|pair| pair[1] - pair[0]),
            );
        }
    }
    // The display's refresh rate rides every sample from the first: each session's first post.
    let mut first_posts: std::collections::BTreeMap<&str, (f64, &Value)> = Default::default();
    for post in stats {
        if let (Some(session), Some(t)) = (post["session_id"].as_str(), post["t_ms"].as_f64()) {
            let entry = first_posts.entry(session).or_insert((t, post));
            if t < entry.0 {
                *entry = (t, post);
            }
        }
    }
    let first_without_refresh: Vec<&str> = first_posts
        .iter()
        .filter(|(_, (_, post))| {
            !post["keys"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|key| key == "display_refresh_hz"))
        })
        .map(|(session, _)| *session)
        .collect();
    let off_cadence: Vec<f64> = gaps
        .iter()
        .copied()
        .filter(|gap| (gap - cadence_ms).abs() > tolerance_ms)
        .collect();

    // Samples inside a post are the 1 s automatic samples.
    let mut sample_gaps = Vec::new();
    let mut samples = 0u64;
    let mut classes: std::collections::BTreeMap<String, u64> = Default::default();
    let mut unclassified = 0u64;
    for post in stats {
        samples += post["samples"].as_u64().unwrap_or(0);
        let ts: Vec<f64> = post["sample_ts_unix_ms"]
            .as_array()
            .map(|ts| ts.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        sample_gaps.extend(ts.windows(2).map(|pair| pair[1] - pair[0]));
        for class in post["client_health"].as_array().unwrap_or(&empty) {
            match class.as_str() {
                Some(class) => *classes.entry(class.to_owned()).or_default() += 1,
                None => unclassified += 1,
            }
        }
    }
    sample_gaps.sort_by(|a, b| a.total_cmp(b));
    let median_sample_gap = sample_gaps.get(sample_gaps.len() / 2).copied();
    let types: std::collections::BTreeSet<&str> = events
        .iter()
        .flat_map(|post| post["types"].as_array().unwrap_or(&empty).iter())
        .filter_map(Value::as_str)
        .collect();
    let keys: std::collections::BTreeSet<&str> = stats
        .iter()
        .flat_map(|post| post["keys"].as_array().unwrap_or(&empty).iter())
        .filter_map(Value::as_str)
        .collect();

    let criteria = vec![
        (
            "stats_posted",
            stats.len() as u64 >= min_posts,
            json!({"posts": stats.len(), "sessions": by_session.len(), "samples": samples}),
            json!(format!(">= {min_posts} stats posts")),
        ),
        (
            "stats_every_5s",
            !gaps.is_empty() && off_cadence.is_empty(),
            json!({"gaps_ms": gaps, "off_cadence_ms": off_cadence}),
            json!(format!(
                "every gap between a session's posts (its stop's flush aside) {cadence_ms} ± {tolerance_ms} ms, at least one"
            )),
        ),
        (
            "display_refresh_hz_from_the_first_post",
            !first_posts.is_empty() && first_without_refresh.is_empty(),
            json!({"sessions": first_posts.len(), "first_post_without_it": first_without_refresh}),
            json!("every session's first stats post carries display_refresh_hz"),
        ),
        (
            "samples_every_second",
            median_sample_gap.is_some_and(|gap| (800.0..=1_300.0).contains(&gap)),
            json!({"median_gap_ms": median_sample_gap}),
            json!("samples about 1 s apart inside a post"),
        ),
        (
            "client_health_every_sample",
            samples > 0 && unclassified == 0,
            json!({"classes": classes, "unclassified": unclassified}),
            json!("a client_health class on every sample"),
        ),
        (
            "trace_events_posted",
            types.contains("webrtc.state_changed"),
            json!({"posts": events.len(), "types": types}),
            json!("webrtc.state_changed among the trace events"),
        ),
        (
            "telemetry_contract_shaped",
            violations.is_empty(),
            json!({"violations": violations}),
            json!("no post outside the contract (fake-quasar's check)"),
        ),
    ];
    Judged {
        criteria,
        summary: json!({
            "stats_posts": stats.len(),
            "trace_event_posts": events.len(),
            "clock_posts": clock.len(),
            "samples": samples,
            "cadence_gaps_ms": gaps,
            "metric_keys": keys,
            "client_health": classes,
            "event_types": types,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(session: &str, t_ms: u64, health: &[&str]) -> Value {
        let ts: Vec<u64> = (0..health.len() as u64)
            .map(|i| 1_000_000 + t_ms + i * 1000)
            .collect();
        json!({"t_ms": t_ms, "session_id": session, "samples": health.len(),
               "sample_ts_unix_ms": ts, "client_health": health,
               "keys": ["fps", "display_refresh_hz"], "violations": []})
    }

    #[test]
    fn a_five_second_cadence_with_its_stop_flush_passes() {
        let telemetry = json!({
            "stats": [
                post("a", 10_000, &["smooth"; 5]),
                post("a", 15_400, &["smooth"; 5]),
                post("a", 20_400, &["smooth"; 5]),
                post("a", 22_000, &["smooth"]),
                post("b", 40_000, &["smooth"]),
            ],
            "events": [{"types": ["webrtc.state_changed"], "violations": []}],
            "clock": [],
            "violations": [],
        });
        let judged = judge_telemetry(&telemetry, 2, 5_000.0, 500.0);
        for (id, pass, observed, _) in &judged.criteria {
            assert!(pass, "{id}: {observed}");
        }
    }

    #[test]
    fn a_late_post_a_missing_class_and_a_violation_fail() {
        let telemetry = json!({
            "stats": [
                post("a", 0, &["smooth"]),
                post("a", 9_000, &["smooth"]),
                post("a", 14_000, &["smooth"]),
                post("a", 15_000, &["smooth"]),
                {"t_ms": 16_000, "session_id": "a", "samples": 1, "sample_ts_unix_ms": [1],
                 "client_health": [null], "keys": [], "violations": []},
            ],
            "events": [],
            "clock": [],
            "violations": [{"kind": "stats", "violation": "x"}],
        });
        let judged = judge_telemetry(&telemetry, 2, 5_000.0, 500.0);
        let failed: Vec<&str> = judged
            .criteria
            .iter()
            .filter(|(_, pass, _, _)| !pass)
            .map(|(id, _, _, _)| *id)
            .collect();
        assert_eq!(
            failed,
            vec![
                "stats_every_5s",
                "samples_every_second",
                "client_health_every_sample",
                "trace_events_posted",
                "telemetry_contract_shaped"
            ]
        );
    }
}
