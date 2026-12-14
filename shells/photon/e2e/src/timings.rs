//! `timings.json`: the UX council's timings (plan §6a), derived from the pilot's events alone.
//!
//! Every time is the app's own clock (`t_ms`, milliseconds since the app's `main`); an event that
//! carries `source_t_ms` (an act, stamped when the socket thread read it) is placed at that time.
//! A step that did not happen is `null`, never `0`.

use std::collections::{BTreeMap, VecDeque};

use serde_json::{json, Map, Value};

fn name(event: &Value) -> &str {
    event["event"].as_str().unwrap_or("")
}

/// When the event happened: its own time when the stream had to send it later.
fn at(event: &Value) -> Option<f64> {
    event
        .get("source_t_ms")
        .and_then(Value::as_f64)
        .or_else(|| event["t_ms"].as_f64())
}

fn round(ms: f64) -> f64 {
    (ms * 10.0).round() / 10.0
}

/// The nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted.get(rank.min(sorted.len()) - 1).copied()
}

/// The loader's steps, in order.
pub const STEPS: [&str; 4] = [
    "signaling_open",
    "pc_connected",
    "first_frame",
    "input_open",
];

/// Derive the timings from every event of a run, in the order they were sent. `via` is how the
/// app signed in (`dev` or `form`): through the form, the cold start to the library includes the
/// runner's own typing, so it is marked and the part after the submit is given apart.
pub fn derive(events: &[Value], via: Option<&str>) -> Value {
    // Cold start: `app_started` is 0 on the app's clock.
    let first = |wanted: &str| events.iter().find(|event| name(event) == wanted);
    let started = first("app_started").and_then(at).unwrap_or(0.0);
    let since_start = |wanted: &str| first(wanted).and_then(at).map(|t| round(t - started));
    let library = first("library_visible");
    let first_screen = first("screen");
    let submit = events
        .iter()
        .find(|event| name(event) == "act" && event["target"] == json!("sign-in.submit"))
        .and_then(at);
    let form = via == Some("form");
    // The landing page: the first painted Home with every section answered (a sign-in lands
    // there since U3) or, from a build that landed on the library, its first painted rows. The
    // `landing_*` fields compare across both.
    let landing = events
        .iter()
        .find(|event| matches!(name(event), "home_visible" | "library_visible"));
    let cold_start = json!({
        "window_shown_ms": since_start("window_shown"),
        "first_screen": first_screen.map(|event| event["kind"].clone()),
        "first_screen_ms": first_screen.and_then(at).map(|t| round(t - started)),
        "landing": landing.map(|event| match name(event) {
            "home_visible" => "home",
            _ => "library",
        }),
        "landing_visible_ms": landing.and_then(at).map(|t| round(t - started)),
        "home_visible_ms": since_start("home_visible"),
        "library_visible_ms": since_start("library_visible"),
        "apps": library.and_then(|event| event["apps"].as_u64()),
        "sign_in_via": via,
        // Through the form, the runner typed the address, the e-mail and the password in between.
        "landing_includes_runner_typing": form,
        // Sign in to the landing page painted: what `sign_in_submit_to_library_ms` measured while
        // the library was the landing page.
        "sign_in_submit_to_landing_ms": submit
            .zip(landing.and_then(at))
            .map(|(s, l)| round(l - s)),
    });

    // Every act and what it led to: the first screen change after it, or "no change".
    // An act answered while the window was hidden (covered, minimized, another Space, the display
    // asleep) waited for the window, not the app: GPUI draws nothing then. It is marked and kept
    // out of the summary.
    let mut pending: BTreeMap<String, VecDeque<usize>> = BTreeMap::new();
    let mut acts: Vec<Map<String, Value>> = Vec::new();
    let mut visible = true;
    for event in events {
        match name(event) {
            "window_visibility" => {
                visible = event["visible"] != json!(false);
                if !visible {
                    for index in pending.values().flatten() {
                        acts[*index].insert("window_hidden".into(), json!(true));
                    }
                }
            }
            "act" => {
                let target = event["target"].as_str().unwrap_or("").to_owned();
                pending
                    .entry(target.clone())
                    .or_default()
                    .push_back(acts.len());
                let mut act = Map::new();
                act.insert("target".into(), json!(target));
                act.insert("kind".into(), event["kind"].clone());
                act.insert("t_ms".into(), json!(at(event)));
                act.insert("latency_ms".into(), Value::Null);
                act.insert("screen_changed".into(), Value::Null);
                act.insert("window_hidden".into(), json!(!visible));
                acts.push(act);
            }
            "screen_changed_after_act" | "act_no_change" => {
                let target = event["target"].as_str().unwrap_or("");
                let Some(index) = pending.get_mut(target).and_then(VecDeque::pop_front) else {
                    continue;
                };
                let act = &mut acts[index];
                if name(event) == "screen_changed_after_act" {
                    act.insert(
                        "latency_ms".into(),
                        json!(event["latency_ms"].as_f64().map(round)),
                    );
                    act.insert("screen_changed".into(), json!(true));
                    act.insert("to".into(), event["kind"].clone());
                    // A launch: whether the loader's first frame had the game's art.
                    if let Some(stage) = event.get("stage_art") {
                        act.insert("stage_art".into(), stage.clone());
                    }
                } else {
                    act.insert("screen_changed".into(), json!(false));
                }
            }
            _ => {}
        }
    }
    let mut latencies: Vec<f64> = acts
        .iter()
        .filter(|act| act["window_hidden"] != json!(true))
        .filter_map(|act| act["latency_ms"].as_f64())
        .collect();
    latencies.sort_by(f64::total_cmp);
    let act_summary = json!({
        "n": latencies.len(),
        "window_hidden": acts.iter().filter(|act| act["window_hidden"] == json!(true)).count(),
        "no_change": acts.iter().filter(|act| act["screen_changed"] == json!(false)).count(),
        "p50_ms": percentile(&latencies, 50.0),
        "p95_ms": percentile(&latencies, 95.0),
        "max_ms": latencies.last(),
    });
    // Opening and closing the palette (⌘K), the council's own probe of input to paint.
    let palette: Vec<Value> = acts
        .iter()
        .filter(|act| act["target"] == json!("palette.toggle"))
        .map(|act| act["latency_ms"].clone())
        .collect();
    let palette_toggle = json!({
        "n": palette.len(),
        "latencies_ms": palette,
        "max_ms": palette.iter().filter_map(Value::as_f64).reduce(f64::max),
    });

    // Launches: Play (a `play` act, or a Launch click) to each loader step of the session that
    // followed. A session the runner did not launch starts at its first phase event.
    let mut launches: Vec<Map<String, Value>> = Vec::new();
    let mut open: Option<usize> = None;
    for event in events {
        let event_name = name(event);
        let is_launch_act = event_name == "act"
            && (event["kind"] == json!("play")
                || (event["kind"] == json!("click")
                    && event["target"]
                        .as_str()
                        .is_some_and(|target| target.ends_with(".launch"))));
        if is_launch_act {
            let mut launch = Map::new();
            launch.insert("play_t_ms".into(), json!(at(event)));
            launch.insert("target".into(), event["target"].clone());
            launch.insert("session_id".into(), Value::Null);
            launch.insert("app_id".into(), Value::Null);
            launch.insert("steps_ms".into(), json!({}));
            launch.insert("signals_ms".into(), json!({}));
            launch.insert("inferred".into(), json!([]));
            launch.insert("step_flags".into(), json!({}));
            launch.insert("problem".into(), Value::Null);
            launches.push(launch);
            open = Some(launches.len() - 1);
            continue;
        }
        let Some(index) = open else {
            if event_name == "phase" && event["phase"] != json!("none") {
                let mut launch = Map::new();
                launch.insert("play_t_ms".into(), json!(at(event)));
                launch.insert("target".into(), Value::Null);
                launch.insert("session_id".into(), event["session_id"].clone());
                launch.insert("app_id".into(), event["app_id"].clone());
                launch.insert("steps_ms".into(), json!({}));
                launch.insert("signals_ms".into(), json!({}));
                launch.insert("inferred".into(), json!([]));
                launch.insert("step_flags".into(), json!({}));
                launch.insert("problem".into(), Value::Null);
                launches.push(launch);
                open = Some(launches.len() - 1);
            }
            continue;
        };
        let launch = &mut launches[index];
        let play = launch["play_t_ms"].as_f64().unwrap_or(0.0);
        if event_name == "phase" {
            if launch["session_id"].is_null() && !event["session_id"].is_null() {
                launch.insert("session_id".into(), event["session_id"].clone());
            }
            if launch["app_id"].is_null() && !event["app_id"].is_null() {
                launch.insert("app_id".into(), event["app_id"].clone());
            }
            if event["phase"] == json!("none") {
                open = None;
            }
        } else if let Some(step) = event_name.strip_prefix("signal.") {
            // The player's published state said the step was done (the driver's `signal.*`).
            let signals = launch["signals_ms"].as_object_mut().expect("an object");
            if !signals.contains_key(step) {
                signals.insert(step.to_owned(), json!(at(event).map(|t| round(t - play))));
            }
        } else if let Some(step) = event_name.strip_prefix("loader.") {
            let steps = launch["steps_ms"].as_object_mut().expect("an object");
            if !steps.contains_key(step) {
                steps.insert(step.to_owned(), json!(at(event).map(|t| round(t - play))));
                if event["inferred"] == json!(true) {
                    launch["inferred"]
                        .as_array_mut()
                        .expect("an array")
                        .push(json!(step));
                }
                // The pilot's own qualifiers, as it sent them: `inferred` (stamped with a later
                // step) and `proxy` (what stands in for an event core does not publish).
                let mut flags = Map::new();
                for key in ["inferred", "proxy"] {
                    if let Some(value) = event.get(key).filter(|v| !v.is_null()) {
                        flags.insert(key.into(), value.clone());
                    }
                }
                launch["step_flags"]
                    .as_object_mut()
                    .expect("an object")
                    .insert(step.to_owned(), Value::Object(flags));
            }
        } else if event_name == "problem"
            && event["kind"] != json!("none")
            && launch["problem"].is_null()
        {
            launch.insert(
                "problem".into(),
                json!({
                    "kind": event["kind"],
                    "launch_refusal": event["launch_refusal"],
                    "after_ms": at(event).map(|t| round(t - play)),
                }),
            );
        }
    }
    for launch in &mut launches {
        let steps = launch["steps_ms"].clone();
        for step in STEPS {
            if steps.get(step).is_none() {
                launch["steps_ms"]
                    .as_object_mut()
                    .expect("an object")
                    .insert(step.into(), Value::Null);
            }
        }
        launch.insert(
            "play_to_first_frame_ms".into(),
            launch["steps_ms"]["first_frame"].clone(),
        );
        // Each step's signal to the paint that lit it (spec §6: within 100 ms).
        let mut to_paint = Map::new();
        for step in STEPS {
            let lit = launch["steps_ms"][step].as_f64();
            let signal = launch["signals_ms"][step].as_f64();
            to_paint.insert(
                step.into(),
                json!(lit.zip(signal).map(|(lit, signal)| round(lit - signal))),
            );
        }
        launch.insert("signal_to_paint_ms".into(), Value::Object(to_paint));
    }
    let mut lit: Vec<f64> = launches
        .iter()
        .flat_map(|launch| {
            STEPS
                .iter()
                .filter_map(|step| launch["signal_to_paint_ms"][*step].as_f64())
                .collect::<Vec<_>>()
        })
        .collect();
    lit.sort_by(f64::total_cmp);
    let signal_to_paint = json!({
        "n": lit.len(),
        "p50_ms": percentile(&lit, 50.0),
        "p95_ms": percentile(&lit, 95.0),
        "max_ms": lit.last(),
        "budget_ms": 100.0,
    });

    // Artwork: the first paint of each tile's art, after the library was first visible.
    let library_at = library.and_then(at);
    let mut art: BTreeMap<String, Value> = BTreeMap::new();
    for event in events.iter().filter(|event| name(event) == "art_paint") {
        let app = event["app_id"].as_str().unwrap_or("").to_owned();
        art.entry(app.clone()).or_insert_with(|| {
            json!({
                "app_id": app,
                "t_ms": at(event),
                "after_library_ms": library_at.zip(at(event)).map(|(l, t)| round(t - l)),
                "cache": event["cache"],
            })
        });
    }

    // Artwork per visit to the library: each painted library screen (a `screen` event of kind
    // `library`) begins one, and the art painted until the next screen change belongs to it.
    let mut visits: Vec<Value> = Vec::new();
    let mut open: Option<(f64, Vec<(f64, bool)>)> = None;
    let close = |open: Option<(f64, Vec<(f64, bool)>)>, visits: &mut Vec<Value>| {
        let Some((shown, paints)) = open else {
            return;
        };
        if paints.is_empty() {
            return;
        }
        let mut after: Vec<f64> = paints.iter().map(|(t, _)| t - shown).collect();
        after.sort_by(f64::total_cmp);
        let hits = paints.iter().filter(|(_, hit)| *hit).count();
        visits.push(json!({
            "library_painted_t_ms": shown,
            "paints": paints.len(),
            "hits": hits,
            "misses": paints.len() - hits,
            "p50_after_library_ms": round(after[after.len() / 2]),
            "max_after_library_ms": round(after[after.len() - 1]),
        }));
    };
    for event in events {
        match name(event) {
            "screen" => {
                close(open.take(), &mut visits);
                if event["kind"] == json!("library") {
                    open = at(event).map(|t| (t, Vec::new()));
                }
            }
            "art_paint" => {
                if let (Some((_, paints)), Some(t)) = (open.as_mut(), at(event)) {
                    paints.push((t, event["cache"] == json!("hit")));
                }
            }
            _ => {}
        }
    }
    close(open.take(), &mut visits);

    json!({
        "clock": "the app's t_ms: milliseconds since its main; latencies in ms",
        "cold_start": cold_start,
        "acts": acts,
        "act_latency": act_summary,
        "palette_toggle": palette_toggle,
        "launches": launches,
        "loader_signal_to_paint": signal_to_paint,
        "art_first_paint": art.into_values().collect::<Vec<_>>(),
        "art_visits": visits,
    })
}

/// One `bench` scenario's numbers for `timings.json` `bench`, from its `bench.json` (the pilot's
/// report): glass-to-glass and input-to-photon as `{n, p50_ms, p95_ms, max_ms}` (`null` when not
/// measured), what was sent and missed, and whether a clock offset was applied.
pub fn bench_summary(scenario: &str, bench: &Value) -> Value {
    let report = &bench["report"];
    let figures = |key: &str| {
        let value = &report[key];
        if value["n"].as_u64().unwrap_or(0) == 0 {
            return Value::Null;
        }
        json!({
            "n": value["n"],
            "p50_ms": value["p50_ms"].as_f64().map(round),
            "p95_ms": value["p95_ms"].as_f64().map(round),
            "max_ms": value["max_ms"].as_f64().map(round),
        })
    };
    json!({
        "scenario": scenario,
        "source": bench["source"],
        "frames": report["frames"],
        "decoded": report["decoded"],
        "glass_to_glass_ms": figures("g2g"),
        "input_to_photon_ms": figures("i2p"),
        "i2p_sent": report["i2p_sent"],
        "i2p_missed": report["i2p_missed"],
        "missing_indices": report["missing_indices"],
        "offset_ms": report["offset_ms"],
        "offset_unknown": report["offset_unknown"],
        "windows": report["windows"],
    })
}

/// The acts the act-latency gate judges: ones whose answer is a small change of the screen
/// (the palette, a HUD tab, the microphone, a page of the frame). A launch, an end of session or a
/// page that loads art is not among them: their first frame is the heavy one.
pub fn is_cheap_act(kind: &str, target: &str) -> bool {
    kind == "navigate"
        || target == "palette.toggle"
        || target == "hud.mic"
        || target.starts_with("hud.tab.")
}

/// The cheap acts of a run ([`is_cheap_act`]), act to its first painted frame. Left out of
/// `latencies`: an act answered while the window was hidden, one the app answered with no change,
/// and one sent while an earlier act of the same target was still unanswered (its answer cannot
/// be told from the earlier one's). `unanswered`: cheap acts no answer came for.
#[derive(Debug, Default, PartialEq)]
pub struct CheapActs {
    pub latencies: Vec<f64>,
    pub ambiguous: usize,
    pub unanswered: usize,
    pub no_change: usize,
    pub hidden: usize,
    /// App-clock `[start_ms, end_ms]` span covering all judged cheap acts (those in `latencies`).
    pub window_t_ms: Option<(i64, i64)>,
}

/// [`CheapActs`] from a run's events, in the order they were sent.
pub fn cheap_acts(events: &[Value]) -> CheapActs {
    struct Pending {
        hidden: bool,
        ambiguous: bool,
        start_ms: Option<i64>,
    }
    let mut pending: BTreeMap<String, VecDeque<Pending>> = BTreeMap::new();
    let mut out = CheapActs::default();
    let mut visible = true;
    for event in events {
        match name(event) {
            "window_visibility" => {
                visible = event["visible"] != json!(false);
                if !visible {
                    pending
                        .values_mut()
                        .flatten()
                        .for_each(|act| act.hidden = true);
                }
            }
            "act" => {
                let target = event["target"].as_str().unwrap_or("");
                if !is_cheap_act(event["kind"].as_str().unwrap_or(""), target) {
                    continue;
                }
                let queue = pending.entry(target.to_owned()).or_default();
                let ambiguous = !queue.is_empty();
                queue.iter_mut().for_each(|act| act.ambiguous = true);
                queue.push_back(Pending {
                    hidden: !visible,
                    ambiguous,
                    start_ms: at(event).map(|t| t.round() as i64),
                });
            }
            "screen_changed_after_act" | "act_no_change" => {
                let target = event["target"].as_str().unwrap_or("");
                let Some(act) = pending.get_mut(target).and_then(VecDeque::pop_front) else {
                    continue;
                };
                if act.hidden {
                    out.hidden += 1;
                } else if act.ambiguous {
                    out.ambiguous += 1;
                } else if name(event) == "act_no_change" {
                    out.no_change += 1;
                } else if let Some(ms) = event["latency_ms"].as_f64() {
                    out.latencies.push(round(ms));
                    let end_ms = event["t_ms"]
                        .as_f64()
                        .map(|t| t.round() as i64)
                        .or_else(|| act.start_ms.map(|s| s + ms.round() as i64));
                    let span = match (act.start_ms, end_ms) {
                        (Some(s), Some(e)) => Some((s.min(e), s.max(e))),
                        (Some(s), None) => Some((s, s)),
                        (None, Some(e)) => Some((e, e)),
                        (None, None) => None,
                    };
                    if let Some((s, e)) = span {
                        out.window_t_ms = Some(match out.window_t_ms {
                            Some((ws, we)) => (ws.min(s), we.max(e)),
                            None => (s, e),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out.unanswered = pending
        .values()
        .flatten()
        .filter(|act| !act.hidden && !act.ambiguous)
        .count();
    out.latencies.sort_by(f64::total_cmp);
    out
}

/// Host 1-minute load average per logical CPU at or above which `19-act-latency` may report a
/// modest p95 budget miss as a warning/skip rather than a product failure (#107). Normal
/// desktop/CI runs sit well below this (roughly 0.15–0.45); concurrent builds or parallel test
/// gates saturate cores and push it past 0.75. The 2.4-refresh (40 ms at 60 Hz) budget itself is
/// unchanged.
pub const HIGH_LOAD_PER_CPU: f64 = 0.75;

/// Minimum allowed `high_load_per_cpu` threshold: lower values would excuse latency misses on an
/// idle or lightly loaded machine (and tiny values would round to `0.00`).
pub const MIN_HIGH_LOAD_PER_CPU: f64 = 0.5;

/// Maximum multiple of the p95 budget that high host load may excuse as a warning/skip: 1.5×
/// (60 ms at 60 Hz against a 40 ms budget). Beyond this cap a miss fails regardless of load so a
/// real latency regression cannot pass the gate.
pub const HIGH_LOAD_MAX_BUDGET_FACTOR: f64 = 1.5;

/// Enforce [`MIN_HIGH_LOAD_PER_CPU`] (and fall back to [`HIGH_LOAD_PER_CPU`] on non-finite input).
pub fn effective_high_load_threshold(threshold_per_cpu: f64) -> f64 {
    if threshold_per_cpu.is_finite() {
        threshold_per_cpu.max(MIN_HIGH_LOAD_PER_CPU)
    } else {
        HIGH_LOAD_PER_CPU
    }
}

/// Host load observed during the measured acts window for load-aware timing checks.
#[derive(Debug, Clone, PartialEq)]
pub struct HostLoad {
    pub cpus: usize,
    /// Current 1-, 5-, and 15-minute load averages (`getloadavg`) when judged (informational).
    pub load_1m: f64,
    pub load_5m: f64,
    pub load_15m: f64,
    /// Peak 1-minute load average seen during the measured acts window (`None` when no sample fell
    /// inside that window).
    pub peak_load_1m: Option<f64>,
    /// Number of 1-minute load readings inside the measured acts window.
    pub samples: usize,
    /// Wall-clock `[start_unix_ms, end_unix_ms]` window of the measured cheap acts.
    pub window_unix_ms: Option<(i64, i64)>,
}

impl HostLoad {
    /// Filter timestamped `(ts_unix_ms, load_1m)` samples to those captured inside
    /// `window_unix_ms` (the measured acts window). Samples outside the window — including
    /// `current`, taken at judgement time after the acts finished — are not folded into
    /// `peak_load_1m`.
    pub fn from_window_samples(
        cpus: usize,
        current: [f64; 3],
        run_load_1m: &[(i64, f64)],
        window_unix_ms: Option<(i64, i64)>,
    ) -> Self {
        let cpus = cpus.max(1);
        let mut peak_load_1m: Option<f64> = None;
        let mut count = 0usize;
        if let Some((start, end)) = window_unix_ms {
            let (start, end) = (start.min(end), start.max(end));
            for &(ts, v) in run_load_1m {
                if ts >= start && ts <= end && v.is_finite() {
                    peak_load_1m = Some(peak_load_1m.map_or(v, |peak| peak.max(v)));
                    count += 1;
                }
            }
        }
        Self {
            cpus,
            load_1m: current[0],
            load_5m: current[1],
            load_15m: current[2],
            peak_load_1m,
            samples: count,
            window_unix_ms,
        }
    }

    pub fn peak_per_cpu(&self) -> Option<f64> {
        self.peak_load_1m.map(|peak| peak / self.cpus.max(1) as f64)
    }

    pub fn is_high(&self, threshold_per_cpu: f64) -> bool {
        let threshold = effective_high_load_threshold(threshold_per_cpu);
        self.peak_per_cpu().is_some_and(|peak| peak >= threshold)
    }

    pub fn to_json(&self, threshold_per_cpu: f64) -> Value {
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let threshold = effective_high_load_threshold(threshold_per_cpu);
        json!({
            "cpus": self.cpus,
            "load_1m": round2(self.load_1m),
            "load_5m": round2(self.load_5m),
            "load_15m": round2(self.load_15m),
            "peak_load_1m": self.peak_load_1m.map(round2),
            "peak_load_per_cpu": self.peak_per_cpu().map(round2),
            "threshold_per_cpu": round2(threshold),
            "high_load": self.is_high(threshold),
            "samples": self.samples,
            "window_unix_ms": self.window_unix_ms.map(|(s, e)| [s, e]),
        })
    }
}

/// Load-aware verdict for `19-act-latency` (`cheap_act_latency_p95_in_budget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActLatencyVerdict {
    /// Enough cheap acts, none unanswered, and p95 within budget.
    Pass,
    /// Too few acts, an unanswered act, p95 above the high-load cap, or p95 over budget under
    /// normal host load.
    Fail,
    /// Only the p95 budget missed, p95 is still within [`HIGH_LOAD_MAX_BUDGET_FACTOR`]× the
    /// budget, and host load during the measured acts window met or exceeded the high-load
    /// threshold: report as a warning/skip with the load recorded instead of failing.
    HighLoadSkip(String),
}

/// The act-latency gate's verdict on `acts`: at least `min_acts` judged, none unanswered, and the
/// 95th percentile within `refreshes` display refreshes at `refresh_hz` (2.4 at 60 Hz: 40 ms, two
/// frames and a margin). Too few acts is a failure, never a skip.
pub fn judge_cheap_acts(
    acts: &CheapActs,
    refresh_hz: f64,
    refreshes: f64,
    min_acts: usize,
) -> (bool, Value) {
    let budget_ms = round(refreshes * 1000.0 / refresh_hz.max(1.0));
    let p95 = percentile(&acts.latencies, 95.0);
    let n = acts.latencies.len();
    let pass = n >= min_acts && acts.unanswered == 0 && p95.is_some_and(|p95| p95 <= budget_ms);
    (
        pass,
        json!({
            "n": n,
            "min_acts": min_acts,
            "p95_ms": p95,
            "max_ms": acts.latencies.last(),
            "budget_ms": budget_ms,
            "refresh_hz": refresh_hz,
            "unanswered": acts.unanswered,
            "ambiguous": acts.ambiguous,
            "no_change": acts.no_change,
            "window_hidden": acts.hidden,
        }),
    )
}

/// Load-aware wrapper around [`judge_cheap_acts`]: keeps the 40 ms (2.4-refresh at 60 Hz) budget,
/// records `host_load` in the observed object, and turns a modest p95-only budget miss (at most
/// [`HIGH_LOAD_MAX_BUDGET_FACTOR`]× the budget, 60 ms at 60 Hz) into
/// [`ActLatencyVerdict::HighLoadSkip`] when host load during the measured acts window was at or
/// above `high_load_per_cpu`. Too few acts, unanswered acts, and misses above the cap always fail
/// regardless of host load.
pub fn judge_cheap_acts_with_load(
    acts: &CheapActs,
    refresh_hz: f64,
    refreshes: f64,
    min_acts: usize,
    host_load: Option<&HostLoad>,
    high_load_per_cpu: f64,
) -> (ActLatencyVerdict, Value) {
    let threshold = effective_high_load_threshold(high_load_per_cpu);
    let (pass, mut observed) = judge_cheap_acts(acts, refresh_hz, refreshes, min_acts);
    let high_load_cap_ms = observed["budget_ms"]
        .as_f64()
        .map(|budget_ms| round(budget_ms * HIGH_LOAD_MAX_BUDGET_FACTOR));
    if let Some(cap) = high_load_cap_ms {
        observed["high_load_cap_ms"] = json!(cap);
    }
    if let Some(load) = host_load {
        observed["host_load"] = load.to_json(threshold);
    }
    if pass {
        return (ActLatencyVerdict::Pass, observed);
    }
    if acts.latencies.len() < min_acts || acts.unanswered > 0 {
        return (ActLatencyVerdict::Fail, observed);
    }
    if let (Some(p95), Some(budget_ms), Some(cap_ms), Some(load)) = (
        observed["p95_ms"].as_f64(),
        observed["budget_ms"].as_f64(),
        high_load_cap_ms,
        host_load,
    ) {
        if let (Some(peak_load_1m), Some(peak_per_cpu)) = (load.peak_load_1m, load.peak_per_cpu()) {
            if peak_per_cpu >= threshold && p95 <= cap_ms {
                let reason = format!(
                    "warning: cheap act p95 {p95:.1} ms exceeded {budget_ms:.1} ms budget \
                     (within {cap_ms:.1} ms high-load cap) under high host load during measured \
                     acts (peak load1 {peak_load_1m:.2} / {} CPUs = {peak_per_cpu:.2} >= \
                     {threshold:.2}; current load {:.2} {:.2} {:.2})",
                    load.cpus, load.load_1m, load.load_5m, load.load_15m,
                );
                observed["high_load_warning"] = json!(reason);
                return (ActLatencyVerdict::HighLoadSkip(reason), observed);
            }
        }
    }
    (ActLatencyVerdict::Fail, observed)
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    fn act(target: &str, kind: &str) -> Value {
        json!({"event": "act", "target": target, "kind": kind, "t_ms": 1})
    }

    fn changed(target: &str, ms: f64) -> Value {
        json!({"event": "screen_changed_after_act", "target": target, "latency_ms": ms})
    }

    #[test]
    fn only_cheap_unambiguous_visible_answered_acts_are_judged() {
        let events = vec![
            act("nav.home", "navigate"),
            changed("nav.home", 12.0),
            // A launch is not cheap.
            act("library.app.a.launch", "play"),
            changed("library.app.a.launch", 90.0),
            // Two presses of one target before either answer: both left out.
            act("hud.mic", "click"),
            act("hud.mic", "click"),
            changed("hud.mic", 5.0),
            changed("hud.mic", 6.0),
            act("hud.tab.stats", "click"),
            json!({"event": "act_no_change", "target": "hud.tab.stats"}),
            json!({"event": "window_visibility", "visible": false}),
            act("palette.toggle", "palette"),
            changed("palette.toggle", 400.0),
            json!({"event": "window_visibility", "visible": true}),
            act("nav.library", "navigate"),
        ];
        assert_eq!(
            cheap_acts(&events),
            CheapActs {
                latencies: vec![12.0],
                ambiguous: 2,
                unanswered: 1,
                no_change: 1,
                hidden: 1,
                window_t_ms: Some((1, 13)),
            }
        );
    }

    fn of(latencies: Vec<f64>) -> CheapActs {
        CheapActs {
            latencies,
            ..CheapActs::default()
        }
    }

    #[test]
    fn no_acts_fail() {
        let (pass, observed) = judge_cheap_acts(&of(vec![]), 60.0, 2.4, 30);
        assert!(!pass);
        assert_eq!(observed["n"], json!(0));
        assert_eq!(observed["p95_ms"], Value::Null);
    }

    #[test]
    fn too_few_acts_fail_however_fast() {
        assert!(!judge_cheap_acts(&of(vec![10.0; 29]), 60.0, 2.4, 30).0);
        assert!(judge_cheap_acts(&of(vec![10.0; 30]), 60.0, 2.4, 30).0);
    }

    #[test]
    fn the_budget_follows_the_refresh_rate() {
        let mut slow = vec![20.0; 28];
        slow.extend([39.0, 39.0]);
        let (pass, observed) = judge_cheap_acts(&of(slow.clone()), 60.0, 2.4, 30);
        assert_eq!(observed["budget_ms"], json!(40.0));
        assert!(pass, "39 ms is within 2.4 refreshes at 60 Hz");
        let (pass, observed) = judge_cheap_acts(&of(slow), 120.0, 2.4, 30);
        assert_eq!(observed["budget_ms"], json!(20.0));
        assert!(!pass, "not at 120 Hz");
        let mut over = vec![20.0; 28];
        over.extend([41.0, 41.0]);
        assert!(!judge_cheap_acts(&of(over), 60.0, 2.4, 30).0);
    }

    #[test]
    fn an_unanswered_act_fails() {
        let mut acts = of(vec![10.0; 40]);
        acts.unanswered = 1;
        assert!(!judge_cheap_acts(&acts, 60.0, 2.4, 30).0);
    }

    fn over_budget() -> CheapActs {
        let mut latencies = vec![20.0; 28];
        latencies.extend([45.0, 48.0]);
        of(latencies)
    }

    fn with_p95(p95_ms: f64) -> CheapActs {
        let mut latencies = vec![20.0; 28];
        latencies.extend([p95_ms, p95_ms]);
        of(latencies)
    }

    fn window_load(cpus: usize, current: [f64; 3], in_window: &[f64]) -> HostLoad {
        let samples: Vec<(i64, f64)> = in_window
            .iter()
            .enumerate()
            .map(|(i, &v)| (10_000 + (i as i64) * 1000, v))
            .collect();
        HostLoad::from_window_samples(cpus, current, &samples, Some((10_000, 20_000)))
    }

    #[test]
    fn budget_miss_fails_under_normal_load_and_records_host_load() {
        let load = window_load(10, [3.2, 2.8, 2.5], &[3.0, 4.1, 3.5]);
        let (verdict, observed) = judge_cheap_acts_with_load(
            &over_budget(),
            60.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert_eq!(verdict, ActLatencyVerdict::Fail);
        assert_eq!(observed["budget_ms"], json!(40.0));
        assert_eq!(observed["high_load_cap_ms"], json!(60.0));
        assert_eq!(observed["host_load"]["high_load"], json!(false));
        assert_eq!(observed["host_load"]["peak_load_1m"], json!(4.1));
        assert_eq!(observed["host_load"]["peak_load_per_cpu"], json!(0.41));
        assert!(observed.get("high_load_warning").is_none());
    }

    #[test]
    fn budget_miss_under_high_load_is_a_warning_skip_with_load_recorded() {
        // Peak happened during the measured acts window even though current load has since dropped.
        let load = window_load(10, [4.0, 6.5, 5.0], &[6.0, 8.2, 7.1]);
        let (verdict, observed) = judge_cheap_acts_with_load(
            &over_budget(),
            60.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        match verdict {
            ActLatencyVerdict::HighLoadSkip(reason) => {
                assert!(reason.contains("45.0 ms"), "{reason}");
                assert!(reason.contains("40.0 ms"), "{reason}");
                assert!(reason.contains("60.0 ms"), "{reason}");
                assert!(reason.contains("8.20"), "{reason}");
                assert_eq!(observed["high_load_warning"], json!(reason));
            }
            other => panic!("expected HighLoadSkip, got {other:?}"),
        }
        assert_eq!(observed["host_load"]["high_load"], json!(true));
        assert_eq!(observed["host_load"]["peak_load_per_cpu"], json!(0.82));
        assert_eq!(observed["host_load"]["samples"], json!(3));
    }

    #[test]
    fn severe_budget_miss_fails_even_under_high_load() {
        let load = window_load(8, [16.0, 14.0, 12.0], &[16.0, 16.0]);
        // Exactly 1.5× the 40 ms budget at 60 Hz (60.0 ms) is still excused under high load.
        let (at_cap, observed) = judge_cheap_acts_with_load(
            &with_p95(60.0),
            60.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert!(matches!(at_cap, ActLatencyVerdict::HighLoadSkip(_)));
        assert_eq!(observed["high_load_cap_ms"], json!(60.0));

        // Anything above 1.5× (60.1 ms, 400.0 ms) must fail regardless of host load.
        for bad_p95 in [60.1, 400.0] {
            let (verdict, obs) = judge_cheap_acts_with_load(
                &with_p95(bad_p95),
                60.0,
                2.4,
                30,
                Some(&load),
                HIGH_LOAD_PER_CPU,
            );
            assert_eq!(
                verdict,
                ActLatencyVerdict::Fail,
                "p95 {bad_p95} ms must not be excused by high load"
            );
            assert!(obs.get("high_load_warning").is_none());
        }

        // The 1.5× cap scales with display refresh rate (120 Hz -> 20 ms budget -> 30 ms cap).
        let (at_120_cap, _) = judge_cheap_acts_with_load(
            &with_p95(30.0),
            120.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert!(matches!(at_120_cap, ActLatencyVerdict::HighLoadSkip(_)));
        let (over_120_cap, _) = judge_cheap_acts_with_load(
            &with_p95(30.1),
            120.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert_eq!(over_120_cap, ActLatencyVerdict::Fail);
    }

    #[test]
    fn host_load_judges_only_samples_in_measured_acts_window() {
        let mut events = vec![
            // Non-cheap act before the window must not widen it.
            json!({"event": "act", "target": "library.app.a.launch", "kind": "play", "t_ms": 1_000}),
            json!({"event": "screen_changed_after_act", "target": "library.app.a.launch", "t_ms": 1_050, "latency_ms": 50.0}),
        ];
        // 30 judged cheap acts inside [10_000, 15_000], with p95 over budget (45 ms).
        for i in 0..30 {
            let t = 10_000 + i * 160;
            let latency = if i >= 28 { 45.0 } else { 20.0 };
            events
                .push(json!({"event": "act", "target": "nav.home", "kind": "navigate", "t_ms": t}));
            events.push(json!({"event": "screen_changed_after_act", "target": "nav.home", "t_ms": t + latency as i64, "latency_ms": latency}));
        }
        // Hidden cheap act after the window must not widen it.
        events.push(json!({"event": "window_visibility", "visible": false, "t_ms": 20_000}));
        events.push(
            json!({"event": "act", "target": "nav.library", "kind": "navigate", "t_ms": 25_000}),
        );
        events.push(json!({"event": "screen_changed_after_act", "target": "nav.library", "t_ms": 25_400, "latency_ms": 400.0}));

        let acts = cheap_acts(&events);
        assert_eq!(acts.window_t_ms, Some((10_000, 14_685)));

        // Huge load spikes BEFORE and AFTER the window (and in `current`), but normal load during it.
        let offset = 1_700_000_000_000i64;
        let window = acts.window_t_ms.map(|(s, e)| (offset + s, offset + e));
        let samples = vec![
            (offset + 2_000, 16.0),  // before measured acts
            (offset + 11_000, 3.0),  // inside measured acts
            (offset + 13_000, 3.5),  // inside measured acts
            (offset + 20_000, 18.0), // after measured acts
        ];
        let load = HostLoad::from_window_samples(10, [18.0, 12.0, 9.0], &samples, window);
        assert_eq!(load.samples, 2);
        assert_eq!(load.peak_load_1m, Some(3.5));
        assert!(!load.is_high(HIGH_LOAD_PER_CPU));

        let (verdict, observed) =
            judge_cheap_acts_with_load(&acts, 60.0, 2.4, 30, Some(&load), HIGH_LOAD_PER_CPU);
        assert_eq!(verdict, ActLatencyVerdict::Fail);
        assert_eq!(observed["host_load"]["peak_load_1m"], json!(3.5));
        assert_eq!(observed["host_load"]["high_load"], json!(false));

        // If no samples fell inside the window at all, do not excuse a miss even if `current` is high.
        let empty = HostLoad::from_window_samples(
            10,
            [18.0, 12.0, 9.0],
            &[(offset + 2_000, 16.0), (offset + 20_000, 18.0)],
            window,
        );
        assert_eq!(empty.samples, 0);
        assert_eq!(empty.peak_load_1m, None);
        let (verdict_empty, _) =
            judge_cheap_acts_with_load(&acts, 60.0, 2.4, 30, Some(&empty), HIGH_LOAD_PER_CPU);
        assert_eq!(verdict_empty, ActLatencyVerdict::Fail);
    }

    #[test]
    fn threshold_boundary_distinguishes_normal_and_high_load() {
        let below = window_load(10, [2.0, 2.0, 2.0], &[7.49]);
        let (v_below, _) = judge_cheap_acts_with_load(
            &over_budget(),
            60.0,
            2.4,
            30,
            Some(&below),
            HIGH_LOAD_PER_CPU,
        );
        assert_eq!(v_below, ActLatencyVerdict::Fail);

        let at = window_load(10, [2.0, 2.0, 2.0], &[7.50]);
        let (v_at, _) =
            judge_cheap_acts_with_load(&over_budget(), 60.0, 2.4, 30, Some(&at), HIGH_LOAD_PER_CPU);
        assert!(matches!(v_at, ActLatencyVerdict::HighLoadSkip(_)));
    }

    #[test]
    fn threshold_below_minimum_is_clamped_and_cannot_excuse_idle_host() {
        // 0.20 load/CPU on an idle host must still fail even if a caller passes 0.0001.
        let idle = window_load(10, [2.0, 2.0, 2.0], &[2.0]);
        let (verdict, observed) =
            judge_cheap_acts_with_load(&over_budget(), 60.0, 2.4, 30, Some(&idle), 0.0001);
        assert_eq!(verdict, ActLatencyVerdict::Fail);
        assert_eq!(observed["host_load"]["threshold_per_cpu"], json!(0.5));
        assert_eq!(observed["host_load"]["high_load"], json!(false));
    }

    #[test]
    fn in_budget_passes_even_under_high_load() {
        let load = window_load(8, [12.0, 10.0, 9.0], &[12.0]);
        let (verdict, observed) = judge_cheap_acts_with_load(
            &of(vec![25.0; 30]),
            60.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert_eq!(verdict, ActLatencyVerdict::Pass);
        assert_eq!(observed["host_load"]["high_load"], json!(true));
    }

    #[test]
    fn high_load_never_excuses_too_few_or_unanswered_acts() {
        let load = window_load(8, [16.0, 14.0, 12.0], &[16.0]);
        let (few, _) = judge_cheap_acts_with_load(
            &of(vec![45.0; 29]),
            60.0,
            2.4,
            30,
            Some(&load),
            HIGH_LOAD_PER_CPU,
        );
        assert_eq!(few, ActLatencyVerdict::Fail);

        let mut unanswered = over_budget();
        unanswered.unanswered = 1;
        let (unans, _) =
            judge_cheap_acts_with_load(&unanswered, 60.0, 2.4, 30, Some(&load), HIGH_LOAD_PER_CPU);
        assert_eq!(unans, ActLatencyVerdict::Fail);
    }

    #[test]
    fn missing_host_load_falls_back_to_failing_on_budget_miss() {
        let (verdict, observed) =
            judge_cheap_acts_with_load(&over_budget(), 60.0, 2.4, 30, None, HIGH_LOAD_PER_CPU);
        assert_eq!(verdict, ActLatencyVerdict::Fail);
        assert!(observed.get("host_load").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bench_report_is_summarised_and_an_unmeasured_figure_is_null() {
        let bench = json!({"source": "fake-engine", "report": {
            "frames": 600, "decoded": 598,
            "g2g": {"n": 598, "p50_ms": 41.04, "p95_ms": 43.96, "max_ms": 44.0},
            "i2p": null, "i2p_sent": 0, "i2p_missed": 0, "missing_indices": 0,
            "offset_ms": null, "offset_unknown": true, "windows": 10}});
        let summary = bench_summary("16-bench", &bench);
        assert_eq!(summary["glass_to_glass_ms"]["p50_ms"], json!(41.0));
        assert_eq!(summary["input_to_photon_ms"], Value::Null);
        assert_eq!(summary["source"], json!("fake-engine"));
    }

    fn events() -> Vec<Value> {
        [
            json!({"event": "app_started", "t_ms": 0}),
            json!({"event": "window_shown", "t_ms": 180}),
            json!({"event": "screen", "t_ms": 180, "kind": "library"}),
            json!({"event": "library_visible", "t_ms": 420, "apps": 14}),
            json!({"event": "act", "t_ms": 1000, "target": "library.app.a.launch", "kind": "play"}),
            json!({"event": "screen_changed_after_act", "t_ms": 1020, "target": "library.app.a.launch", "latency_ms": 19.96, "kind": "session", "stage_art": "image"}),
            json!({"event": "phase", "t_ms": 1030, "phase": "launching", "session_id": null, "app_id": "a"}),
            json!({"event": "phase", "t_ms": 1300, "phase": "signaling", "session_id": "s1", "app_id": "a"}),
            json!({"event": "loader.signaling_open", "t_ms": 1300, "session_id": "s1", "inferred": false}),
            json!({"event": "signal.signaling_open", "t_ms": 1305, "source_t_ms": 1290, "session_id": "s1", "index": 0}),
            json!({"event": "signal.first_frame", "t_ms": 1590, "session_id": "s1", "index": 2}),
            json!({"event": "loader.pc_connected", "t_ms": 1450, "session_id": "s1", "inferred": true}),
            json!({"event": "loader.first_frame", "t_ms": 1600, "session_id": "s1", "inferred": false}),
            json!({"event": "loader.input_open", "t_ms": 1700, "session_id": "s1", "proxy": "first_input_round_trip"}),
            json!({"event": "act", "t_ms": 5000, "source_t_ms": 4990, "target": "session.end", "kind": "click"}),
            json!({"event": "act_no_change", "t_ms": 7000, "target": "session.end", "waited_ms": 2000}),
            json!({"event": "phase", "t_ms": 7100, "phase": "none", "session_id": "s1"}),
            json!({"event": "act", "t_ms": 8000, "target": "library.app.b.launch", "kind": "play"}),
            json!({"event": "problem", "t_ms": 8200, "kind": "no_host", "launch_refusal": "no_host_available"}),
        ]
        .to_vec()
    }

    #[test]
    fn cold_start_acts_and_loader_steps_are_derived() {
        let timings = derive(&events(), Some("dev"));
        assert_eq!(
            timings["cold_start"]["landing_includes_runner_typing"],
            json!(false)
        );
        assert_eq!(timings["cold_start"]["first_screen"], json!("library"));
        assert_eq!(timings["cold_start"]["first_screen_ms"], json!(180.0));
        assert_eq!(timings["cold_start"]["window_shown_ms"], json!(180.0));
        assert_eq!(timings["cold_start"]["library_visible_ms"], json!(420.0));
        assert_eq!(timings["cold_start"]["landing"], json!("library"));
        assert_eq!(timings["cold_start"]["landing_visible_ms"], json!(420.0));
        assert_eq!(timings["cold_start"]["apps"], json!(14));

        let acts = timings["acts"].as_array().unwrap();
        assert_eq!(acts.len(), 3);
        assert_eq!(acts[0]["latency_ms"], json!(20.0));
        assert_eq!(acts[0]["to"], json!("session"));
        assert_eq!(acts[0]["stage_art"], json!("image"));
        assert_eq!(acts[1].get("stage_art"), None);
        assert_eq!(
            acts[1]["t_ms"],
            json!(4990.0),
            "an act is placed at its own time"
        );
        assert_eq!(acts[1]["screen_changed"], json!(false));
        assert_eq!(acts[1]["latency_ms"], Value::Null);
        assert_eq!(acts[2]["screen_changed"], Value::Null, "not yet known");
        assert_eq!(timings["act_latency"]["n"], json!(1));
        assert_eq!(timings["act_latency"]["no_change"], json!(1));
        assert_eq!(timings["act_latency"]["p95_ms"], json!(20.0));
        assert_eq!(timings["palette_toggle"]["n"], json!(0));
        assert_eq!(timings["act_latency"]["window_hidden"], json!(0));

        let launches = timings["launches"].as_array().unwrap();
        assert_eq!(launches.len(), 2);
        let first = &launches[0];
        assert_eq!(first["session_id"], json!("s1"));
        assert_eq!(first["app_id"], json!("a"));
        assert_eq!(first["steps_ms"]["signaling_open"], json!(300.0));
        assert_eq!(first["steps_ms"]["pc_connected"], json!(450.0));
        assert_eq!(first["steps_ms"]["first_frame"], json!(600.0));
        assert_eq!(first["steps_ms"]["input_open"], json!(700.0));
        assert_eq!(first["play_to_first_frame_ms"], json!(600.0));
        assert_eq!(first["signals_ms"]["signaling_open"], json!(290.0));
        assert_eq!(first["signal_to_paint_ms"]["signaling_open"], json!(10.0));
        assert_eq!(first["signal_to_paint_ms"]["first_frame"], json!(10.0));
        assert_eq!(first["signal_to_paint_ms"]["pc_connected"], Value::Null);
        assert_eq!(timings["loader_signal_to_paint"]["n"], json!(2));
        assert_eq!(timings["loader_signal_to_paint"]["max_ms"], json!(10.0));
        assert_eq!(first["inferred"], json!(["pc_connected"]));
        assert_eq!(
            first["step_flags"]["pc_connected"],
            json!({"inferred": true})
        );
        assert_eq!(
            first["step_flags"]["signaling_open"],
            json!({"inferred": false})
        );
        assert_eq!(
            first["step_flags"]["input_open"],
            json!({"proxy": "first_input_round_trip"})
        );
        let refused = &launches[1];
        assert_eq!(refused["steps_ms"]["first_frame"], Value::Null, "not 0");
        assert_eq!(refused["problem"]["kind"], json!("no_host"));
        assert_eq!(refused["problem"]["after_ms"], json!(200.0));

        assert_eq!(
            timings["art_first_paint"],
            json!([]),
            "present, empty until U2"
        );
    }

    #[test]
    fn a_form_sign_in_marks_the_cold_start_and_times_the_submit() {
        let events = [
            json!({"event": "app_started", "t_ms": 0}),
            json!({"event": "screen", "t_ms": 150, "kind": "add-server"}),
            json!({"event": "act", "t_ms": 900, "target": "sign-in.submit", "kind": "click"}),
            json!({"event": "library_visible", "t_ms": 1300, "apps": 2}),
        ];
        let cold = derive(&events, Some("form"))["cold_start"].clone();
        assert_eq!(cold["landing_includes_runner_typing"], json!(true));
        assert_eq!(cold["first_screen"], json!("add-server"));
        assert_eq!(cold["first_screen_ms"], json!(150.0));
        assert_eq!(cold["sign_in_submit_to_landing_ms"], json!(400.0));
    }

    /// Since U3 a sign-in lands on Home: the landing is Home, the library a later visit.
    #[test]
    fn a_sign_in_landing_on_home_is_the_landing_page() {
        let events = [
            json!({"event": "app_started", "t_ms": 0}),
            json!({"event": "act", "t_ms": 900, "target": "sign-in.submit", "kind": "click"}),
            json!({"event": "home_visible", "t_ms": 1250}),
            json!({"event": "library_visible", "t_ms": 3000, "apps": 2}),
        ];
        let cold = derive(&events, Some("form"))["cold_start"].clone();
        assert_eq!(cold["landing"], json!("home"));
        assert_eq!(cold["landing_visible_ms"], json!(1250.0));
        assert_eq!(cold["home_visible_ms"], json!(1250.0));
        assert_eq!(cold["library_visible_ms"], json!(3000.0));
        assert_eq!(cold["sign_in_submit_to_landing_ms"], json!(350.0));
    }

    #[test]
    fn art_first_paint_is_per_tile_after_the_library() {
        let mut events = events();
        events.push(json!({"event": "art_paint", "t_ms": 600, "app_id": "a", "cache": "miss"}));
        events.push(json!({"event": "art_paint", "t_ms": 900, "app_id": "a", "cache": "hit"}));
        events.push(json!({"event": "art_paint", "t_ms": 700, "app_id": "b", "cache": "hit"}));
        let art = derive(&events, None)["art_first_paint"].clone();
        assert_eq!(art.as_array().unwrap().len(), 2);
        assert_eq!(art[0]["after_library_ms"], json!(180.0));
        assert_eq!(art[0]["cache"], json!("miss"));
    }

    #[test]
    fn art_is_summarised_per_visit_to_the_library() {
        let mut events = events();
        events.push(json!({"event": "art_paint", "t_ms": 600, "app_id": "a", "cache": "miss"}));
        events.push(json!({"event": "art_paint", "t_ms": 640, "app_id": "b", "cache": "hit"}));
        events.push(json!({"event": "screen", "t_ms": 9000, "kind": "home"}));
        events.push(json!({"event": "screen", "t_ms": 9500, "kind": "library"}));
        events.push(json!({"event": "art_paint", "t_ms": 9517, "app_id": "a", "cache": "hit"}));
        events.push(json!({"event": "art_paint", "t_ms": 9517, "app_id": "b", "cache": "hit"}));
        let visits = derive(&events, None)["art_visits"].clone();
        assert_eq!(visits.as_array().unwrap().len(), 2);
        // The first visit began at the library's first screen (180 ms).
        assert_eq!(visits[0]["misses"], json!(1));
        assert_eq!(visits[0]["max_after_library_ms"], json!(460.0));
        assert_eq!(visits[1]["hits"], json!(2));
        assert_eq!(visits[1]["max_after_library_ms"], json!(17.0));
    }

    #[test]
    fn an_act_answered_while_the_window_was_hidden_is_marked_and_left_out() {
        let events = [
            json!({"event": "act", "t_ms": 100, "target": "nav.home", "kind": "navigate"}),
            json!({"event": "screen_changed_after_act", "t_ms": 112, "target": "nav.home", "latency_ms": 12.0, "kind": "home"}),
            json!({"event": "act", "t_ms": 200, "target": "nav.library", "kind": "navigate"}),
            json!({"event": "window_visibility", "t_ms": 205, "visible": false}),
            json!({"event": "screen_changed_after_act", "t_ms": 600, "target": "nav.library", "latency_ms": 400.0, "kind": "library"}),
        ];
        let timings = derive(&events, None);
        assert_eq!(timings["acts"][1]["window_hidden"], json!(true));
        assert_eq!(timings["acts"][0]["window_hidden"], json!(false));
        assert_eq!(timings["act_latency"]["n"], json!(1));
        assert_eq!(timings["act_latency"]["max_ms"], json!(12.0));
        assert_eq!(timings["act_latency"]["window_hidden"], json!(1));
    }

    #[test]
    fn nothing_measured_is_null() {
        let timings = derive(&[], None);
        assert_eq!(timings["cold_start"]["library_visible_ms"], Value::Null);
        assert_eq!(timings["act_latency"]["p50_ms"], Value::Null);
        assert_eq!(timings["launches"], json!([]));
    }
}
