//! The `catalogue-perf` scenario: how the app behaves with a large library (offline, against
//! fake-quasar's catalogue mode, which the supervisor starts with `apps` titles).
//!
//! From Home (cold start to Home and to the library are in `timings.json`): opens the library and
//! waits for its art to settle (the first visit's art paint times, hit and miss); walks the whole
//! grid with the d-pad (the pilot's pad), a row a press every `step_ms` (`stride` is the expected
//! row width, for the criterion only), and reads the pilot's frame log over the walk (each press
//! to its painted frame, frame intervals, slow frames) and the art painted on the way; then types `search` into the ⌘K palette a letter at a time (each letter's act to its
//! painted results). The app's resident memory is sampled at each stage (`ps`), and the app's art
//! cache measured at the end. Everything goes to `catalogue_perf.json` and `observed.perf`: the
//! numbers are a baseline, so the criteria only say each stage was measured.

use super::*;

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted.get(rank.min(sorted.len()) - 1).copied()
}

fn round(ms: f64) -> f64 {
    (ms * 10.0).round() / 10.0
}

/// `{n, p50, p95, p99, max}` of `values` (ms).
fn summary(values: &[f64]) -> Value {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    json!({
        "n": sorted.len(),
        "p50": percentile(&sorted, 50.0).map(round),
        "p95": percentile(&sorted, 95.0).map(round),
        "p99": percentile(&sorted, 99.0).map(round),
        "max": sorted.last().copied().map(round),
    })
}

/// Frame intervals within `[from, to]` (ms on the app's clock) and how many were slow: over 1.5
/// and over 3 refresh periods (a dropped frame, and a visible hitch).
pub fn frame_report(times: &[f64], from: f64, to: f64, refresh_hz: f64) -> Value {
    let inside: Vec<f64> = times
        .iter()
        .copied()
        .filter(|t| *t >= from && *t <= to)
        .collect();
    let intervals: Vec<f64> = inside.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let period = 1000.0 / refresh_hz.max(1.0);
    let over = |factor: f64| intervals.iter().filter(|i| **i > period * factor).count();
    let span_s = (to - from).max(1.0) / 1000.0;
    let mut out = summary(&intervals);
    out["frames"] = json!(inside.len());
    out["fps"] = json!(round(inside.len() as f64 / span_s));
    out["slow_over_1_5_periods"] = json!(over(1.5));
    out["hitches_over_3_periods"] = json!(over(3.0));
    out["refresh_hz"] = json!(refresh_hz);
    out
}

/// The longest gap between two of the pilot's main-thread turns (`PILOT_TURN` is 16 ms) that
/// still counts as the main thread free: room for the timer's lateness, never a frame's worth
/// of work.
pub const FREE_TURN_GAP_MS: f64 = 25.0;

/// The painted intervals within `[from, to]` the app was drawing through, reported as
/// [`frame_report`] does, and how many it sat idle through (`idle_gaps`, left out).
///
/// Frames are drawn on demand: after a press's glide the app draws nothing until the next press,
/// and that wait shows as a long painted interval (council round 2 read five of them as hitches
/// in the 500-title walk; per-frame profiling showed every one was the app with nothing to draw).
/// An interval over 1.5 refreshes is idle only when all of these hold:
/// - no frame was rendered inside it before its last refresh (none was held back from the
///   panel);
/// - the main thread was provably free through it: the pilot's turns (`turns`) came no more than
///   [`FREE_TURN_GAP_MS`] apart from its start to its end, so no stall (a decode, an upload, a
///   lock) hid in it;
/// - it is no longer than `max_idle_ms` (the walk's press interval and two refreshes: a press
///   always draws);
/// - fewer than `max_idle` intervals were idle before it (two a press: the press and its
///   release).
///
/// Any other interval is kept. `raw_max` is the longest painted interval, idle or not.
pub fn drawing_report(
    painted: &[f64],
    rendered: &[f64],
    turns: &[f64],
    window: (f64, f64),
    refresh_hz: f64,
    max_idle_ms: f64,
    max_idle: usize,
) -> Value {
    let (from, to) = window;
    let period = 1000.0 / refresh_hz.max(1.0);
    let inside: Vec<f64> = painted
        .iter()
        .copied()
        .filter(|t| *t >= from && *t <= to)
        .collect();
    let free = |start: f64, end: f64| {
        let mut last = start;
        for turn in turns.iter().copied().filter(|t| *t > start && *t < end) {
            if turn - last > FREE_TURN_GAP_MS {
                return false;
            }
            last = turn;
        }
        end - last <= FREE_TURN_GAP_MS
    };
    let mut intervals = Vec::new();
    let mut raw_max: f64 = 0.0;
    let mut idle = 0;
    for pair in inside.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let interval = end - start;
        raw_max = raw_max.max(interval);
        let held = rendered.iter().any(|r| *r > start && *r < end - period);
        let waited = interval > 1.5 * period
            && !held
            && interval <= max_idle_ms
            && idle < max_idle
            && free(start, end);
        if waited {
            idle += 1;
        } else {
            intervals.push(interval);
        }
    }
    let over = |factor: f64| intervals.iter().filter(|i| **i > period * factor).count();
    let mut out = summary(&intervals);
    out["idle_gaps"] = json!(idle);
    out["raw_max"] = json!(round(raw_max));
    out["slow_over_1_5_periods"] = json!(over(1.5));
    out["over_2_periods"] = json!(over(2.0));
    out["hitches_over_3_periods"] = json!(over(3.0));
    out["refresh_hz"] = json!(refresh_hz);
    out
}

/// The app's resident memory in MiB: the process started with `--automation <socket>`.
fn app_rss_mib(socket: &Path) -> Option<f64> {
    let listing = std::process::Command::new("ps")
        .args(["-axo", "pid=,rss=,command="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&listing.stdout);
    let socket = socket.display().to_string();
    text.lines()
        .filter(|line| line.contains("--automation") && line.contains(&socket))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let _pid = parts.next()?;
            parts.next()?.parse::<f64>().ok()
        })
        .map(|kib| round(kib / 1024.0))
        .next()
}

/// Bytes and files under `dir`.
fn dir_size(dir: &Path) -> (u64, u64) {
    let mut total = (0, 0);
    let Ok(entries) = fs::read_dir(dir) else {
        return total;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            let (bytes, files) = dir_size(&entry.path());
            total = (total.0 + bytes, total.1 + files);
        } else {
            total = (total.0 + meta.len(), total.1 + 1);
        }
    }
    total
}

/// The synthetic pad's id, and how long a press holds the button.
const PAD: u64 = 0xc0_c5;
const PRESS_MS: u64 = 40;

/// The real scrolls `catalogue-perf` makes, in order (down, then back up, so the page stays
/// inside the grid): a trackpad fling with momentum at 120 and at 60 events a second (the rates
/// trackpads report at), a slow trackpad drag with no momentum (the finger tracking the page,
/// where uneven motion shows most), and a mouse wheel's notches. A wheel scroll down comes first
/// and is not judged: it leaves room above the page, so a scroll back up is not cut short by the
/// top (measured: a 60 Hz fling up from 18 pt short of the top lost those 18 pt of momentum).
/// A long wheel scroll up comes last, also not judged: it takes the page back to the top, where
/// the walk's first tile is drawn (left lower, the walk could not focus it and stopped at once).
pub const SCROLL_VARIANTS: [(&str, &str); 10] = [
    (
        "lead_in_wheel_down",
        r#"{"device":"wheel","notches":10,"lines":3,"notch_ms":60,"down":true}"#,
    ),
    (
        "fling_120hz_down",
        r#"{"device":"trackpad","event_hz":120,"down":true}"#,
    ),
    (
        "fling_120hz_up",
        r#"{"device":"trackpad","event_hz":120,"down":false}"#,
    ),
    (
        "fling_60hz_down",
        r#"{"device":"trackpad","event_hz":60,"down":true}"#,
    ),
    (
        "fling_60hz_up",
        r#"{"device":"trackpad","event_hz":60,"down":false}"#,
    ),
    (
        "drag_120hz_down",
        r#"{"device":"trackpad","event_hz":120,"distance":400,"gesture_ms":800,"momentum":false,"down":true}"#,
    ),
    (
        "drag_120hz_up",
        r#"{"device":"trackpad","event_hz":120,"distance":400,"gesture_ms":800,"momentum":false,"down":false}"#,
    ),
    (
        "wheel_down",
        r#"{"device":"wheel","notches":12,"lines":3,"notch_ms":60,"down":true}"#,
    ),
    (
        "wheel_up",
        r#"{"device":"wheel","notches":12,"lines":3,"notch_ms":60,"down":false}"#,
    ),
    (
        "lead_out_wheel_up",
        r#"{"device":"wheel","notches":40,"lines":3,"notch_ms":30,"down":false}"#,
    ),
];

/// `trackpad_scroll_smooth`'s bars (owner review 2026-11-26). Measured on the 165 Hz panel: before
/// the page was drawn at the panel's rate it moved on 0.32 to 0.71 of the refreshes, judder 0.7
/// to 2.5, with 11 to 130 frames over 2 refreshes a scroll; after, 0.86 to 0.98, judder 0.25 to
/// 0.66, at most 5 (about 1 %). The lead-in wheel scroll is not judged.
/// No frame over 2 refreshes (§6, council round 3; it was at most 2 % of a scroll's frames): an
/// idle wait at the end of a momentum tail is not counted (`scroll_trace`'s `idle_over_2x`), but
/// at most [`MAX_IDLE_OVER_2X`] a scroll: the exclusion must not excuse real drops.
pub const MIN_COVERAGE: f64 = 0.8;
pub const MAX_JUDDER: f64 = 0.8;
pub const MAX_OVER_2X: f64 = 0.0;
/// Idle waits over 2 refreshes a trackpad scroll may have (review of council round 3: a momentum
/// tail ends once, so it waits for its last whole point once).
pub const MAX_IDLE_OVER_2X: f64 = 1.0;

/// Whether every trackpad scroll in `scroll` (the `fling_*` and `drag_*` reports) met the bars,
/// and what each one that did not missed.
pub fn trackpad_smooth(scroll: &Value) -> (bool, Vec<Value>) {
    let mut failures = Vec::new();
    let mut seen = 0;
    for (name, _) in SCROLL_VARIANTS {
        if !(name.starts_with("fling") || name.starts_with("drag")) {
            continue;
        }
        seen += 1;
        let report = &scroll[name];
        let frames = &report["frames"];
        let coverage = frames["coverage"].as_f64().unwrap_or(0.0);
        let judder = frames["judder"].as_f64().unwrap_or(f64::MAX);
        let n = frames["n"].as_f64().unwrap_or(0.0);
        let over = frames["over_2x"].as_f64().unwrap_or(f64::MAX);
        let idle = frames["idle_over_2x"].as_f64().unwrap_or(0.0);
        let momentum = report["events"]["momentum_dy"].as_f64().unwrap_or(0.0);
        let coasted = frames["coasted_pt"].as_f64().unwrap_or(0.0);
        // Momentum's travel is the content's, sign and all (the events say how far it should go),
        // within 2 % (the smoothed tail rounds).
        let coasted_in_full =
            momentum == 0.0 || (coasted + momentum).abs() <= 2.0_f64.max(0.02 * momentum.abs());
        let mut missed = Vec::new();
        if coverage < MIN_COVERAGE {
            missed.push(format!("coverage {coverage}"));
        }
        if judder > MAX_JUDDER {
            missed.push(format!("judder {judder}"));
        }
        if n == 0.0 || over > MAX_OVER_2X {
            missed.push(format!("{over} of {n} frames over 2 refreshes"));
        }
        if idle > MAX_IDLE_OVER_2X {
            missed.push(format!("{idle} idle waits over 2 refreshes"));
        }
        if !coasted_in_full {
            missed.push(format!("coasted {coasted} pt of {}", -momentum));
        }
        if !missed.is_empty() {
            failures.push(json!({"scroll": name, "missed": missed}));
        }
    }
    (seen > 0 && failures.is_empty(), failures)
}

/// `wheel_scroll_smooth`'s bars (council round 2): a wheel's notches 60 ms apart, each gliding in
/// on its own, moved the page on 0.88 to 0.95 of the refreshes with judder 0.96 to 1.22 (60 Hz).
/// With the glide following the notches' cadence (`model::scroll_smooth`), 0.95 to 1.0 and
/// 0.31 to 0.34. A wheel scroll is about 40 frames, so its frames over 2 refreshes are counted,
/// at most [`WHEEL_MAX_OVER_2X`], not a share. The lead-in and lead-out are not judged.
pub const WHEEL_MIN_COVERAGE: f64 = 0.9;
pub const WHEEL_MAX_JUDDER: f64 = 0.6;
pub const WHEEL_MAX_OVER_2X: f64 = 1.0;
/// Each notch drawn within two refreshes at 60 Hz (council round 3: the p95 of `event_to_drawn_ms`,
/// each notch to the end of the draw of the first frame after it).
pub const WHEEL_MAX_EVENT_TO_DRAWN_MS: f64 = 33.0;

/// Times the scrolls are run when one misses its bars: once more, only when the miss was a single
/// dropped frame ([`retry_allowed`]), and the second run must be clean. A shared display (another
/// app's frame, a window server hiccup) can put one frame over 2 refreshes in a run; two drops
/// across the runs fail.
pub const SCROLL_ATTEMPTS: usize = 2;

/// Whether a run of the scrolls that missed may be run again: its only miss is one frame over 2
/// refreshes in one trackpad scroll. The rerun must then be clean, so the two runs together drop
/// at most one frame; anything else (two drops, coverage, judder, a late notch) fails at once.
pub fn retry_allowed(scroll: &Value) -> bool {
    let mut without_drops = scroll.clone();
    let mut drops = 0.0;
    for (name, _) in SCROLL_VARIANTS {
        if !(name.starts_with("fling") || name.starts_with("drag")) {
            continue;
        }
        if let Some(over) = without_drops[name]["frames"].get_mut("over_2x") {
            drops += over.as_f64().unwrap_or(f64::MAX);
            *over = json!(0);
        }
    }
    drops <= 1.0 && trackpad_smooth(&without_drops).0 && wheel_smooth(&without_drops).0
}

/// Whether every judged wheel scroll in `scroll` (`wheel_down`, `wheel_up`) met the bars, and
/// what each one that did not missed.
pub fn wheel_smooth(scroll: &Value) -> (bool, Vec<Value>) {
    let mut failures = Vec::new();
    let mut seen = 0;
    for (name, _) in SCROLL_VARIANTS {
        if !name.starts_with("wheel") {
            continue;
        }
        seen += 1;
        let frames = &scroll[name]["frames"];
        let coverage = frames["coverage"].as_f64().unwrap_or(0.0);
        let judder = frames["judder"].as_f64().unwrap_or(f64::MAX);
        let n = frames["n"].as_f64().unwrap_or(0.0);
        let over = frames["over_2x"].as_f64().unwrap_or(f64::MAX);
        let latency = scroll[name]["event_to_drawn_ms"]["p95"]
            .as_f64()
            .unwrap_or(f64::MAX);
        let mut missed = Vec::new();
        if coverage < WHEEL_MIN_COVERAGE {
            missed.push(format!("coverage {coverage}"));
        }
        if judder > WHEEL_MAX_JUDDER {
            missed.push(format!("judder {judder}"));
        }
        if n == 0.0 || over > WHEEL_MAX_OVER_2X {
            missed.push(format!("{over} of {n} frames over 2 refreshes"));
        }
        if latency > WHEEL_MAX_EVENT_TO_DRAWN_MS {
            missed.push(format!("event to drawn p95 {latency} ms"));
        }
        if !missed.is_empty() {
            failures.push(json!({"scroll": name, "missed": missed}));
        }
    }
    (seen > 0 && failures.is_empty(), failures)
}

impl Worker {
    /// Each of [`SCROLL_VARIANTS`] through the pilot's `scroll_trace`, its report by name.
    fn scroll_traces(&mut self, run: &mut Run) -> Value {
        let mut out = Map::new();
        for (name, spec) in SCROLL_VARIANTS {
            let Ok(Value::Object(mut request)) = serde_json::from_str::<Value>(spec) else {
                continue;
            };
            request.insert("cmd".into(), json!("scroll_trace"));
            self.pump(run);
            run.cursor = run.seen.len();
            let report = match self
                .pilot
                .request(Value::Object(request), Duration::from_secs(5))
            {
                Ok(_) => self
                    .wait_event(run, Duration::from_secs(20), |event| {
                        (event["event"] == json!("scroll_trace")).then(|| event.clone())
                    })
                    .unwrap_or_else(|| json!({"error": "no scroll_trace report within 20 s"})),
                Err(error) => json!({"error": short(&error)}),
            };
            out.insert(name.into(), report);
        }
        Value::Object(out)
    }

    /// The synthetic pad's state now: `buttons` held, the rest at rest.
    fn perf_pad(&mut self, run: &mut Run, buttons: Value) -> Result<Value, String> {
        let answer = self
            .pilot
            .request(
                json!({"cmd": "input", "gamepad": {"id": PAD, "buttons": buttons}}),
                Duration::from_secs(5),
            )
            .map_err(|error| format!("pad input: {}", short(&error)));
        self.pump(run);
        answer
    }

    pub(super) fn catalogue_perf(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 60.0));
        let stride = entry.whole("stride", 6).max(1) as usize;
        let step = Duration::from_millis(entry.whole("step_ms", 100).max(PRESS_MS + 16));
        let search = entry.text("search").unwrap_or("lantern").to_owned();
        let socket = self.args.socket.clone();
        let mut memory = Map::new();
        let mut sample = |name: &str| {
            memory.insert(name.into(), json!(app_rss_mib(&socket)));
        };
        sample("start");
        let state = self.state(run)?;
        let refresh_hz = state["window"]["refresh_hz"].as_f64().unwrap_or(60.0);

        // The library, from Home: the act to its painted rows, then until no tile is a skeleton.
        // (A retried scenario can begin on the library: Home first.)
        if self.state(run)?["route"]["name"] != json!("home") {
            let _ = self.act(run, json!({"kind": "navigate", "to": "home"}));
            let _ = self.wait_for(run, json!({"screen": "home"}), timeout)?;
        }
        self.pump(run);
        run.cursor = run.seen.len();
        let mark = run.seen.len();
        let opened_at = Instant::now();
        self.act(run, json!({"kind": "navigate", "to": "library"}))?;
        let opened = self.wait_for(run, json!({"screen": "library"}), timeout)?;
        let open_ms = opened.then(|| round(opened_at.elapsed().as_secs_f64() * 1000.0));
        let settled = self.wait_for(run, json!({"art_settled": true}), timeout)?;
        let settle_ms = round(opened_at.elapsed().as_secs_f64() * 1000.0);
        // The first visit's paints keep coming a frame after: until none for 300 ms (at most 3 s).
        let _ = self.wait_event(run, Duration::from_millis(300), |_| None::<()>);
        let library_t = run.seen[mark..]
            .iter()
            .find(|event| event["event"] == json!("screen") && event["kind"] == json!("library"))
            .and_then(|event| event["t_ms"].as_f64());
        let act_latency = run.seen[mark..]
            .iter()
            .find(|event| event["event"] == json!("screen_changed_after_act"))
            .and_then(|event| event["latency_ms"].as_f64());
        let state = self.state(run)?;
        let items: Vec<String> = state["screen"]["props"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect();
        let paints = |seen: &[Value], from: Option<f64>| -> Value {
            let mut by = Map::new();
            for cache in ["hit", "miss"] {
                let after: Vec<f64> = seen
                    .iter()
                    .filter(|e| e["event"] == json!("art_paint") && e["cache"] == json!(cache))
                    .filter_map(|e| Some(e["t_ms"].as_f64()? - from?))
                    .collect();
                let count = seen
                    .iter()
                    .filter(|e| e["event"] == json!("art_paint") && e["cache"] == json!(cache))
                    .count();
                let mut s = summary(&after);
                s["count"] = json!(count);
                by.insert(cache.into(), s);
            }
            Value::Object(by)
        };
        let first_visit = json!({
            "apps_listed": items.len(),
            "act_to_painted_library_ms": act_latency,
            "act_to_library_screen_ms": open_ms,
            "settled": settled,
            "act_to_art_settled_ms": settled.then_some(settle_ms),
            "art_paint_after_library_ms": paints(&run.seen[mark..], library_t),
            "shown": Self::art_counts(&state),
        });
        sample("library");
        self.settled_shot(run, "library-top");
        run.criterion(
            "library_opened",
            Some(opened && !items.is_empty()),
            json!(items.len()),
            json!(">= 1 app on a painted library"),
        );

        // Real scrolls (owner review 2026-11-26): a trackpad's flings and drags and a mouse
        // wheel's notches, posted through the window server, from the top of the grid.
        let mut scroll_retry = Value::Null;
        let scroll = if entry.flag("scroll", true) {
            let mut scroll = self.scroll_traces(run);
            for attempt in 2..=SCROLL_ATTEMPTS {
                let (trackpad, missed_trackpad) = trackpad_smooth(&scroll);
                let (wheel, missed_wheel) = wheel_smooth(&scroll);
                if trackpad && wheel {
                    break;
                }
                // Said in the result and in `catalogue_perf.json` (`scroll_retry`): what the
                // first run missed, and whether that earned a rerun ([`retry_allowed`]).
                let allowed = retry_allowed(&scroll);
                run.notes.push(format!(
                    "the scrolls missed (attempt {}): {}; {}",
                    attempt - 1,
                    json!([missed_trackpad, missed_wheel]),
                    if allowed {
                        "one dropped frame: run once more, which must be clean"
                    } else {
                        "more than one dropped frame: no rerun"
                    }
                ));
                scroll_retry = json!({"attempt": attempt, "allowed": allowed, "first_missed": {
                    "trackpad": missed_trackpad, "wheel": missed_wheel}});
                if !allowed {
                    break;
                }
                scroll = self.scroll_traces(run);
            }
            let (pass, failures) = trackpad_smooth(&scroll);
            run.criterion(
                "trackpad_scroll_smooth",
                Some(pass),
                json!(failures),
                json!(format!(
                    "every trackpad scroll: the page moves on >= {MIN_COVERAGE} of the refreshes, \
                     judder <= {MAX_JUDDER}, frames over 2 refreshes <= {MAX_OVER_2X}, the \
                     momentum travelled in full, idle waits over 2 refreshes <= {MAX_IDLE_OVER_2X} (one \
                     rerun when the only miss is one dropped frame, which must then be clean)"
                )),
            );
            let (pass, failures) = wheel_smooth(&scroll);
            run.criterion(
                "wheel_scroll_smooth",
                Some(pass),
                json!(failures),
                json!(format!(
                    "every judged wheel scroll: the page moves on >= {WHEEL_MIN_COVERAGE} of the \
                     refreshes, judder <= {WHEEL_MAX_JUDDER}, at most {WHEEL_MAX_OVER_2X} frame \
                     over 2 refreshes, event to drawn p95 <= {WHEEL_MAX_EVENT_TO_DRAWN_MS} ms (one \
                     rerun when the only miss is one trackpad frame dropped)"
                )),
            );
            scroll
        } else {
            Value::Null
        };
        // `walk: false`: the scrolls alone (a quicker measure while working on them).
        if !entry.flag("walk", true) {
            let report = json!({"apps": items.len(), "refresh_hz": refresh_hz, "library": first_visit, "scroll": scroll, "scroll_retry": scroll_retry});
            if let Err(error) = write_json(&run.dir.join("catalogue_perf.json"), &report) {
                run.notes.push(format!("catalogue_perf.json: {error}"));
            }
            run.observed.insert("perf".into(), report);
            return Ok(());
        }

        // The walk: the d-pad down, a row a press, from the first tile to the last row, as a
        // person with a controller scrolls (the pilot's pad, which outside a session the UI's
        // poll reads as a real one).
        // `items` is in the grid's order: the first is the top-left tile.
        let first_tile = items.first().cloned().unwrap_or_default();
        let _ = self.act(
            run,
            json!({"kind": "focus", "target": format!("library.app.{first_tile}.open")}),
        );
        self.pump(run);
        let walk_mark = run.seen.len();
        let begin = self
            .pilot
            .request(
                json!({"cmd": "frames", "reset": true}),
                Duration::from_secs(5),
            )
            .ok()
            .and_then(|answer| answer["t_ms"].as_f64());
        let walk_started = Instant::now();
        let mut presses: Vec<f64> = Vec::new();
        let mut failed = None;
        let mut last_focus = String::new();
        let mut unchanged = 0;
        let limit = items.len() + 10;
        while presses.len() < limit {
            let step_started = Instant::now();
            match self.perf_pad(run, json!({"dpad_down": 1.0})) {
                Ok(answer) => presses.extend(answer["t_ms"].as_f64()),
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
            let _ = self.wait_event(run, Duration::from_millis(PRESS_MS), |_| None::<()>);
            if let Err(error) = self.perf_pad(run, json!({})) {
                failed = Some(error);
                break;
            }
            let _ = self.wait_event(run, step.saturating_sub(step_started.elapsed()), |_| {
                None::<()>
            });
            // At the last row focus stops moving: three presses without a change end the walk.
            if presses.len().is_multiple_of(4) {
                let focused = self.state(run)?["focused"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if focused == last_focus {
                    unchanged += 1;
                    if unchanged >= 2 {
                        break;
                    }
                } else {
                    unchanged = 0;
                    last_focus = focused;
                }
            }
        }
        let _ = self.pilot.request(
            json!({"cmd": "input", "gamepad_removed": {"id": PAD}}),
            Duration::from_secs(5),
        );
        let walk_s = walk_started.elapsed().as_secs_f64();
        let walk_settled = self.wait_for(run, json!({"art_settled": true}), timeout)?;
        let end_state = self.state(run)?;
        let frames = self
            .pilot
            .request(
                json!({"cmd": "frames", "reset": true}),
                Duration::from_secs(5),
            )
            .unwrap_or(Value::Null);
        self.pump(run);
        let times = |key: &str| -> Vec<f64> {
            frames[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .collect()
        };
        let from = begin.unwrap_or(0.0);
        let walk_to = presses
            .last()
            .map_or(from, |last| last + step.as_millis() as f64);
        // Each press to the first frame painted after it. While the page draws frame after frame
        // (a glide) that frame need not show the press yet.
        let painted = times("painted_ms");
        let press_to_paint: Vec<f64> = presses
            .iter()
            .filter_map(|press| painted.iter().find(|t| **t >= *press).map(|t| t - press))
            .collect();
        // Each press to the paint of the first frame that drew its focus move (the pilot's
        // `pad_moved_ms`): the person's press-to-motion, whatever else is drawing.
        let moved = times("pad_moved_ms");
        let press_to_motion: Vec<f64> = presses
            .iter()
            .enumerate()
            .filter_map(|(index, press)| {
                let next = presses.get(index + 1).copied().unwrap_or(f64::INFINITY);
                let drew = moved.iter().find(|t| **t >= *press && **t < next)?;
                painted.iter().find(|t| **t >= *drew).map(|t| t - press)
            })
            .collect();
        let walk = json!({
            "how": "d-pad down, a row a press",
            "press_ms": PRESS_MS,
            "step_ms": step.as_millis() as u64,
            "presses": presses.len(),
            "walk_s": round(walk_s * 1000.0) / 1000.0,
            "press_to_paint_ms": summary(&press_to_paint),
            "press_to_motion_ms": summary(&press_to_motion),
            // How many presses drew a focus move (timed above), and how many did not (the end of
            // a column, or a move never painted): a press_to_motion over few presses says so.
            "presses_with_motion": press_to_motion.len(),
            "presses_without_motion": presses.len().saturating_sub(press_to_motion.len()),
            "rendered": frame_report(&times("rendered_ms"), from, walk_to, refresh_hz),
            "painted": frame_report(&painted, from, walk_to, refresh_hz),
            "painted_drawing": drawing_report(
                &painted,
                &times("rendered_ms"),
                &times("turns_ms"),
                (from, walk_to),
                refresh_hz,
                step.as_millis() as f64 + 2000.0 / refresh_hz.max(1.0),
                2 * presses.len(),
            ),
            "art_paint": paints(&run.seen[walk_mark..], presses.first().copied()),
            "art_settled_after_walk": walk_settled,
            "focused_at_end": end_state["focused"],
            "shown_at_end": Self::art_counts(&end_state),
            "error": failed,
        });
        sample("after_walk");
        self.settled_shot(run, "library-bottom");
        let rows = items.len().div_ceil(stride);
        run.criterion(
            "walked_the_whole_grid",
            Some(failed.is_none() && presses.len() + 2 >= rows.saturating_sub(items.len() / 50)),
            json!(presses.len()),
            json!(format!("about {rows} presses (one a row of {stride})")),
        );
        run.criterion(
            "frames_recorded",
            Some(!times("rendered_ms").is_empty()),
            json!(times("rendered_ms").len()),
            json!(">= 1 frame in the walk"),
        );

        // The palette: a letter at a time, each act to its painted results.
        let mut typing = Vec::new();
        let palette = self
            .library_act(run, json!({"kind": "palette", "command": "toggle"}))
            .is_ok();
        if palette {
            for end in 1..=search.chars().count() {
                let text: String = search.chars().take(end).collect();
                self.pump(run);
                run.cursor = run.seen.len();
                self.act(
                    run,
                    json!({"kind": "type", "target": "palette.search", "text": text}),
                )?;
                let latency = self.wait_event(run, Duration::from_secs(3), |event| {
                    match event["event"].as_str() {
                        Some("screen_changed_after_act") => event["latency_ms"].as_f64(),
                        Some("act_no_change") => Some(f64::NAN),
                        _ => None,
                    }
                });
                typing.push(latency.filter(|ms| ms.is_finite()));
            }
            self.settled_shot(run, "palette");
            let _ = self.library_act(run, json!({"kind": "palette", "command": "toggle"}));
        }
        let answered: Vec<f64> = typing.iter().flatten().copied().collect();
        let mut palette_report = summary(&answered);
        palette_report["letters"] = json!(typing.len());
        palette_report["unanswered"] = json!(typing.iter().filter(|t| t.is_none()).count());
        palette_report["latency_ms"] = json!(typing);
        sample("after_palette");
        run.criterion(
            "palette_answered",
            Some(palette && !answered.is_empty()),
            json!(answered.len()),
            json!(format!("{} letters answered", search.chars().count())),
        );

        let cache = std::env::var_os("PHOTON_E2E_RUN_ART_CACHE")
            .map(std::path::PathBuf::from)
            .map(|dir| {
                let (bytes, files) = dir_size(&dir);
                json!({"bytes": bytes, "mib": round(bytes as f64 / 1048576.0), "files": files})
            });
        run.criterion(
            "memory_sampled",
            Some(memory.values().any(|v| !v.is_null())),
            Value::Object(memory.clone()),
            json!("the app's RSS at each stage"),
        );
        let report = json!({
            "apps": items.len(),
            "refresh_hz": refresh_hz,
            "library": first_visit,
            "scroll": scroll,
            "scroll_retry": scroll_retry,
            "walk": walk,
            "palette": palette_report,
            "rss_mib": Value::Object(memory),
            "art_cache": cache,
        });
        if let Err(error) = write_json(&run.dir.join("catalogue_perf.json"), &report) {
            run.notes.push(format!("catalogue_perf.json: {error}"));
        }
        run.observed.insert("perf".into(), report);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(coverage: f64, judder: f64, n: u64, over: u64, momentum: f64, coasted: f64) -> Value {
        json!({
            "frames": {"coverage": coverage, "judder": judder, "n": n, "over_2x": over,
                       "coasted_pt": coasted},
            "events": {"momentum_dy": momentum},
            "event_to_drawn_ms": {"p95": 18.0},
        })
    }

    #[test]
    fn idle_waits_are_capped_and_a_rerun_is_earned_by_one_drop_only() {
        let mut scroll = Map::new();
        for (name, _) in SCROLL_VARIANTS {
            scroll.insert(name.into(), trace(0.9, 0.4, 172, 0, -1504.0, 1504.0));
        }
        assert!(trackpad_smooth(&Value::Object(scroll.clone())).0);
        // One idle wait a scroll is the momentum tail's; two excuse too much.
        scroll["fling_60hz_down"]["frames"]["idle_over_2x"] = json!(1);
        assert!(trackpad_smooth(&Value::Object(scroll.clone())).0);
        scroll["fling_60hz_down"]["frames"]["idle_over_2x"] = json!(2);
        let (pass, failures) = trackpad_smooth(&Value::Object(scroll.clone()));
        assert!(!pass);
        assert_eq!(failures[0]["missed"][0], "2 idle waits over 2 refreshes");
        assert!(!retry_allowed(&Value::Object(scroll.clone())));
        scroll["fling_60hz_down"]["frames"]["idle_over_2x"] = json!(0);

        // One dropped frame: a rerun, which must then be clean.
        scroll["fling_60hz_down"]["frames"]["over_2x"] = json!(1);
        assert!(retry_allowed(&Value::Object(scroll.clone())));
        // Two, in one scroll or across two: no rerun.
        scroll["drag_120hz_up"]["frames"]["over_2x"] = json!(1);
        assert!(!retry_allowed(&Value::Object(scroll.clone())));
        scroll["drag_120hz_up"]["frames"]["over_2x"] = json!(0);
        scroll["fling_60hz_down"]["frames"]["over_2x"] = json!(2);
        assert!(!retry_allowed(&Value::Object(scroll.clone())));
        // One drop and another miss (a late notch): no rerun.
        scroll["fling_60hz_down"]["frames"]["over_2x"] = json!(1);
        scroll["wheel_down"]["event_to_drawn_ms"]["p95"] = json!(40.0);
        assert!(!retry_allowed(&Value::Object(scroll)));
    }

    #[test]
    fn trackpad_smoothness_is_judged_on_every_fling_and_drag() {
        // As measured at 165 Hz after the fix, and the 60 Hz fling before it.
        let mut scroll = Map::new();
        for (name, _) in SCROLL_VARIANTS {
            scroll.insert(name.into(), trace(0.86, 0.65, 459, 0, -1516.0, 1516.0));
        }
        let (pass, failures) = trackpad_smooth(&Value::Object(scroll.clone()));
        assert!(pass, "{failures:?}");
        // One frame over 2 refreshes is a miss now (§6; it was 2 % of the frames).
        scroll.insert(
            "fling_120hz_up".into(),
            trace(0.94, 0.3, 172, 1, -1504.0, 1504.0),
        );
        let (pass, failures) = trackpad_smooth(&Value::Object(scroll.clone()));
        assert!(!pass);
        assert_eq!(failures[0]["scroll"], "fling_120hz_up");
        scroll.insert(
            "fling_120hz_up".into(),
            trace(0.94, 0.3, 172, 0, -1504.0, 1504.0),
        );
        scroll.insert(
            "fling_60hz_down".into(),
            trace(0.32, 2.54, 160, 130, -1516.0, 1516.0),
        );
        let (pass, failures) = trackpad_smooth(&Value::Object(scroll.clone()));
        assert!(!pass);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["missed"].as_array().map(Vec::len), Some(3));
        // Momentum that did not carry the page is a failure too; a wheel is not judged here.
        scroll.insert(
            "fling_60hz_down".into(),
            trace(0.9, 0.3, 400, 0, -1516.0, 0.0),
        );
        scroll.insert("wheel_down".into(), trace(0.1, 3.0, 10, 9, 0.0, 0.0));
        let (_, failures) = trackpad_smooth(&Value::Object(scroll));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["scroll"], "fling_60hz_down");
        assert!(!trackpad_smooth(&json!({})).0, "no report is not a pass");
    }

    #[test]
    fn wheel_smoothness_is_judged_on_the_wheel_scrolls_only() {
        let mut scroll = Map::new();
        for (name, _) in SCROLL_VARIANTS {
            scroll.insert(name.into(), trace(0.97, 0.4, 43, 0, 0.0, 0.0));
        }
        let (pass, failures) = wheel_smooth(&Value::Object(scroll.clone()));
        assert!(pass, "{failures:?}");
        // As measured before the fix; the lead-in's judder is not judged.
        scroll.insert("wheel_up".into(), trace(0.88, 1.18, 43, 0, 0.0, 0.0));
        scroll.insert(
            "lead_in_wheel_down".into(),
            trace(0.9, 1.5, 43, 0, 0.0, 0.0),
        );
        let (pass, failures) = wheel_smooth(&Value::Object(scroll.clone()));
        assert!(!pass);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["scroll"], "wheel_up");
        assert!(!wheel_smooth(&json!({})).0, "no report is not a pass");
        // A notch drawn late misses too (council round 3); the lead-out's latency is not judged.
        scroll.insert("wheel_up".into(), trace(0.97, 0.4, 43, 0, 0.0, 0.0));
        let mut late = trace(0.97, 0.4, 43, 0, 0.0, 0.0);
        late["event_to_drawn_ms"]["p95"] = json!(40.0);
        scroll.insert("lead_out_wheel_up".into(), late.clone());
        assert!(wheel_smooth(&Value::Object(scroll.clone())).0);
        scroll.insert("wheel_down".into(), late);
        let (pass, failures) = wheel_smooth(&Value::Object(scroll));
        assert!(!pass);
        assert_eq!(failures[0]["missed"][0], "event to drawn p95 40 ms");
    }

    #[test]
    fn idle_gaps_are_told_from_frames_held_back_and_from_stalls() {
        // Painted every refresh, then idle 50 ms (the next change rendered in the refresh
        // before it showed, the main thread taking its turns), then a frame rendered at 125
        // held back to 150.
        let painted = [0.0, 16.7, 33.3, 83.3, 100.0, 150.0, 166.7];
        let rendered = [-5.0, 11.0, 28.0, 78.0, 95.0, 125.0, 145.0, 161.0];
        let turns: Vec<f64> = (0..14).map(|n| n as f64 * 16.0).collect();
        let report = drawing_report(&painted, &rendered, &turns, (0.0, 200.0), 60.0, 120.0, 10);
        assert_eq!(report["idle_gaps"], 1);
        assert_eq!(report["n"], 5);
        assert_eq!(report["max"], 50.0);
        assert_eq!(report["raw_max"], 50.0);
        assert_eq!(report["slow_over_1_5_periods"], 1);
        assert_eq!(report["over_2_periods"], 1);
        assert_eq!(report["hitches_over_3_periods"], 0);
        // The plain report counts the idle wait as a hitch.
        assert_eq!(
            frame_report(&painted, 0.0, 200.0, 60.0)["slow_over_1_5_periods"],
            2
        );
        // The same wait with the main thread stalled 40 ms inside it (no turn from 36 to 76):
        // not idle, a hitch.
        let stalled: Vec<f64> = turns
            .iter()
            .copied()
            .filter(|t| !(*t > 33.0 && *t < 76.0))
            .collect();
        let report = drawing_report(&painted, &rendered, &stalled, (0.0, 200.0), 60.0, 120.0, 10);
        assert_eq!(report["idle_gaps"], 0);
        assert_eq!(report["slow_over_1_5_periods"], 2);
        // No turns at all (an app that does not log them): nothing is idle.
        let report = drawing_report(&painted, &rendered, &[], (0.0, 200.0), 60.0, 120.0, 10);
        assert_eq!(report["idle_gaps"], 0);
        // Longer than a press interval, or past the cap: kept.
        let report = drawing_report(&painted, &rendered, &turns, (0.0, 200.0), 60.0, 40.0, 10);
        assert_eq!(report["idle_gaps"], 0);
        let report = drawing_report(&painted, &rendered, &turns, (0.0, 200.0), 60.0, 120.0, 0);
        assert_eq!(report["idle_gaps"], 0);
    }

    #[test]
    fn frame_reports_count_slow_frames_against_the_refresh() {
        let times = [0.0, 16.7, 33.3, 50.0, 100.0, 116.7, 300.0];
        let report = frame_report(&times, 0.0, 200.0, 60.0);
        assert_eq!(report["frames"], 6);
        assert_eq!(report["n"], 5);
        assert_eq!(report["slow_over_1_5_periods"], 1);
        assert_eq!(report["hitches_over_3_periods"], 0);
        assert_eq!(report["max"], 50.0);
    }
}
