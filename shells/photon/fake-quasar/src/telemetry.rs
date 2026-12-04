//! The telemetry the app posts, recorded and checked against the contract.
//!
//! `POST /v1/sessions/{id}/stats`, `.../trace/events` and `.../trace/clock` are answered `202` as
//! the real server does (a malformed sample is dropped there, never refused), and each post is
//! kept here with what is wrong with it, so a test or the e2e runner can ask afterwards whether
//! everything the app sent was contract-shaped (`GET /__fake/telemetry`).
//!
//! The rules are `protocol/control-api.md` §`POST /v1/sessions/{id}/stats` and §Session trace,
//! with the key dictionary, the `client_health` classes and the trace allow-list read from the
//! pinned `protocol/openapi.yaml` (`BrowserMetrics`, `StatsRequest`, `TraceEventsRequest`), so the
//! fake checks against the same revision core is generated from:
//!
//! - every body is at most 32 KB and tagged `client: "native"`;
//! - a stats body holds 1 to 64 samples, each with an integer `ts_unix_ms`, a `metrics` object
//!   whose keys are all `BrowserMetrics` keys with finite numeric values, a `client_health` from
//!   the AS10-11 classes, and no sibling field the contract does not name;
//! - no `wt_*` key: those are a WebTransport client's (amendments 63, 66, 68 and 85's
//!   `wt_fec_repaired`), and Photon plays WebRTC;
//! - a trace body holds 1 to 64 events, each with an integer `ts_unix_ms`, a `type` from the
//!   client allow-list and an object `payload`;
//! - a clock body has a finite `client_offset_ms` and a finite, non-negative `uncertainty_ms`.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde_json::{json, Map, Value};

/// The pinned contract the rules are read from.
const OPENAPI: &str = include_str!("../../../../protocol/openapi.yaml");
/// The contract's per-request body bound (stats and trace events alike).
pub const MAX_BODY_BYTES: usize = 32 * 1024;
/// The contract's per-request bound on samples, and on events.
pub const MAX_ITEMS: usize = 64;
/// The sibling string fields a stats sample may carry beside `metrics`.
const SAMPLE_FIELDS: &[&str] = &[
    "ts_unix_ms",
    "metrics",
    "client_health",
    "client_health_reason",
    "device_key",
    "codec_mime_type",
];

/// What was posted, in order.
#[derive(Debug, Default)]
pub struct Telemetry {
    pub stats: Vec<StatsPost>,
    pub events: Vec<EventsPost>,
    pub clock: Vec<ClockPost>,
}

#[derive(Debug, Clone)]
pub struct StatsPost {
    /// Milliseconds since the fake started.
    pub t_ms: u64,
    pub session: String,
    pub samples: usize,
    /// Each sample's `ts_unix_ms`.
    pub sample_ts: Vec<i64>,
    /// Each sample's `client_health`.
    pub health: Vec<Option<String>>,
    /// Every metric key any sample carried.
    pub keys: BTreeSet<String>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EventsPost {
    pub t_ms: u64,
    pub session: String,
    pub types: Vec<String>,
    /// The `bench.window` payloads, kept whole (they are small and the runner reads them).
    pub bench_windows: Vec<Value>,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ClockPost {
    pub t_ms: u64,
    pub session: String,
    pub offset_ms: Option<f64>,
    pub uncertainty_ms: Option<f64>,
    pub violations: Vec<String>,
}

impl Telemetry {
    pub fn clear(&mut self) {
        *self = Telemetry::default();
    }

    /// The `GET /__fake/telemetry` body.
    pub fn to_json(&self) -> Value {
        let violations: Vec<Value> = self
            .stats
            .iter()
            .flat_map(|post| {
                post.violations
                    .iter()
                    .map(|v| json!({"kind": "stats", "t_ms": post.t_ms, "violation": v}))
            })
            .chain(self.events.iter().flat_map(|post| {
                post.violations
                    .iter()
                    .map(|v| json!({"kind": "events", "t_ms": post.t_ms, "violation": v}))
            }))
            .chain(self.clock.iter().flat_map(|post| {
                post.violations
                    .iter()
                    .map(|v| json!({"kind": "clock", "t_ms": post.t_ms, "violation": v}))
            }))
            .collect();
        json!({
            "stats": self.stats.iter().map(|post| json!({
                "t_ms": post.t_ms,
                "session_id": post.session,
                "samples": post.samples,
                "sample_ts_unix_ms": post.sample_ts,
                "client_health": post.health,
                "keys": post.keys,
                "violations": post.violations,
            })).collect::<Vec<_>>(),
            "events": self.events.iter().map(|post| json!({
                "t_ms": post.t_ms,
                "session_id": post.session,
                "types": post.types,
                "bench_windows": post.bench_windows,
                "violations": post.violations,
            })).collect::<Vec<_>>(),
            "clock": self.clock.iter().map(|post| json!({
                "t_ms": post.t_ms,
                "session_id": post.session,
                "client_offset_ms": post.offset_ms,
                "uncertainty_ms": post.uncertainty_ms,
                "violations": post.violations,
            })).collect::<Vec<_>>(),
            "violations": violations,
        })
    }
}

/// The contract's vocabularies, read once from the pinned `openapi.yaml`.
pub struct Vocabulary {
    /// Each `BrowserMetrics` key and its declared `type` (`number` or `integer`).
    pub metrics: std::collections::BTreeMap<String, String>,
    pub health: BTreeSet<String>,
    pub event_types: BTreeSet<String>,
}

pub fn vocabulary() -> &'static Vocabulary {
    static VOCABULARY: OnceLock<Vocabulary> = OnceLock::new();
    VOCABULARY.get_or_init(|| Vocabulary {
        metrics: schema_properties("BrowserMetrics"),
        health: inline_enum("StatsRequest", "client_health:"),
        event_types: inline_enum("TraceEventsRequest", "type: {"),
    })
}

/// The lines of the component schema `name` (`    Name:` at four spaces, to the next one).
fn schema_lines(name: &str) -> impl Iterator<Item = &'static str> {
    let header = format!("    {name}:");
    let mut lines = OPENAPI.lines().skip_while(move |line| *line != header);
    lines.next();
    lines.take_while(|line| {
        let indent = line.len() - line.trim_start().len();
        line.trim().is_empty() || indent > 4
    })
}

/// The `properties` of a flat schema (`BrowserMetrics`), each with its declared `type`
/// (`key: { type: integer, ... }`).
fn schema_properties(name: &str) -> std::collections::BTreeMap<String, String> {
    let mut in_properties = false;
    let mut keys = std::collections::BTreeMap::new();
    for line in schema_lines(name) {
        let indent = line.len() - line.trim_start().len();
        if indent == 6 {
            in_properties = line.trim() == "properties:";
            continue;
        }
        if in_properties && indent == 8 {
            if let Some((key, rest)) = line.trim().split_once(':') {
                let declared = rest
                    .split_once("type:")
                    .map(|(_, after)| {
                        after
                            .trim()
                            .split(|c: char| !c.is_ascii_alphanumeric())
                            .next()
                            .unwrap_or("")
                            .to_owned()
                    })
                    .unwrap_or_default();
                keys.insert(key.trim().to_owned(), declared);
            }
        }
    }
    keys
}

/// The inline `enum: [a, b]` that follows the property line `field` inside schema `name`.
fn inline_enum(name: &str, field: &str) -> BTreeSet<String> {
    let mut seen_field = false;
    for line in schema_lines(name) {
        let trimmed = line.trim();
        if trimmed.starts_with(field) {
            seen_field = true;
            // `type: { type: string, enum: [...] }` on one line.
            if let Some(list) = enum_list(trimmed) {
                return list;
            }
            continue;
        }
        if seen_field {
            if let Some(list) = enum_list(trimmed) {
                return list;
            }
        }
    }
    BTreeSet::new()
}

fn enum_list(line: &str) -> Option<BTreeSet<String>> {
    let (_, rest) = line.split_once("enum:")?;
    let (inside, _) = rest.trim().strip_prefix('[')?.split_once(']')?;
    Some(
        inside
            .split(',')
            .map(|item| item.trim().trim_matches('"').to_owned())
            .filter(|item| !item.is_empty())
            .collect(),
    )
}

/// The earliest a client timestamp may be (2020-01-01), and how far ahead of this clock: anything
/// outside is a clock or unit mistake (seconds, nanoseconds, the monotonic clock).
const TS_FLOOR_MS: i64 = 1_577_836_800_000;
const TS_AHEAD_MS: i64 = 24 * 3_600 * 1_000;

/// `ts_unix_ms` is an integer in the sane range, or the violation.
fn check_ts(value: Option<&Value>, what: &str) -> Result<i64, String> {
    let Some(ts) = value.and_then(Value::as_i64) else {
        return Err(format!("{what} has no integer ts_unix_ms"));
    };
    let now = chrono::Utc::now().timestamp_millis();
    if ts < TS_FLOOR_MS || ts > now + TS_AHEAD_MS {
        return Err(format!(
            "{what} ts_unix_ms {ts} is not a plausible wall-clock time"
        ));
    }
    Ok(ts)
}

/// Keys of `object` that are not in `known`.
fn unknown_keys(
    object: &Map<String, Value>,
    known: &[&str],
    what: &str,
    violations: &mut Vec<String>,
) {
    for key in object.keys() {
        if !known.contains(&key.as_str()) {
            violations.push(format!("{what} has unknown field {key}"));
        }
    }
}

/// The per-type payload rules (`control-api.md` §Session trace, the web client's emitter).
fn check_payload(
    kind: &str,
    payload: &Map<String, Value>,
    what: &str,
    violations: &mut Vec<String>,
) {
    let number = |key: &str| {
        payload
            .get(key)
            .is_some_and(|v| v.as_f64().is_some_and(f64::is_finite))
    };
    let text = |key: &str| payload.get(key).is_some_and(Value::is_string);
    let boolean = |key: &str| payload.get(key).is_some_and(Value::is_boolean);
    let mut fail = |rule: &str| violations.push(format!("{what} ({kind}) {rule}"));
    match kind {
        "webrtc.state_changed" => {
            if !matches!(
                payload.get("kind").and_then(Value::as_str),
                Some("ice" | "connection")
            ) {
                fail("kind is not ice or connection");
            }
            if !text("from") || !text("to") {
                fail("needs string from and to");
            }
        }
        "client.freeze_detected" => {
            if payload.contains_key("gap_ms") && !number("gap_ms") {
                fail("gap_ms is not a finite number");
            }
            if payload.contains_key("is_hidden") && !boolean("is_hidden") {
                fail("is_hidden is not a boolean");
            }
        }
        "client.visibility_changed" => {
            if !boolean("hidden") {
                fail("hidden is not a boolean");
            }
        }
        "playout.changed" => {
            if !number("from_ms") || !number("to_ms") {
                fail("needs numeric from_ms and to_ms");
            }
            if payload.contains_key("reason") && !text("reason") {
                fail("reason is not a string");
            }
        }
        "bench.window" if !number("t_start_ms") || !number("t_end_ms") || !number("n") => {
            fail("needs numeric t_start_ms, t_end_ms and n");
        }
        _ => {}
    }
}

fn common(body: &[u8], violations: &mut Vec<String>) -> Option<Map<String, Value>> {
    if body.len() > MAX_BODY_BYTES {
        violations.push(format!(
            "body is {} bytes, over {MAX_BODY_BYTES}",
            body.len()
        ));
    }
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(body) else {
        violations.push("body is not a JSON object".into());
        return None;
    };
    if object.get("client") != Some(&json!("native")) {
        violations.push(format!(
            "client is {}, not \"native\"",
            object
                .get("client")
                .map_or("absent".into(), Value::to_string)
        ));
    }
    Some(object)
}

fn items<'a>(
    object: &'a Map<String, Value>,
    field: &str,
    violations: &mut Vec<String>,
) -> &'a [Value] {
    match object.get(field).and_then(Value::as_array) {
        Some(items) => {
            if items.is_empty() || items.len() > MAX_ITEMS {
                violations.push(format!("{} {field}, not 1 to {MAX_ITEMS}", items.len()));
            }
            items
        }
        None => {
            violations.push(format!("no {field} array"));
            &[]
        }
    }
}

/// Check and record one stats body.
pub fn stats(t_ms: u64, session: &str, body: &[u8]) -> StatsPost {
    let vocabulary = vocabulary();
    let mut violations = Vec::new();
    let mut post = StatsPost {
        t_ms,
        session: session.to_owned(),
        samples: 0,
        sample_ts: Vec::new(),
        health: Vec::new(),
        keys: BTreeSet::new(),
        violations: Vec::new(),
    };
    if let Some(object) = common(body, &mut violations) {
        unknown_keys(&object, &["client", "samples"], "the body", &mut violations);
        let samples = items(&object, "samples", &mut violations);
        post.samples = samples.len();
        for (index, sample) in samples.iter().enumerate() {
            let Some(sample) = sample.as_object() else {
                violations.push(format!("sample {index} is not an object"));
                continue;
            };
            for field in sample.keys() {
                if !SAMPLE_FIELDS.contains(&field.as_str()) {
                    violations.push(format!("sample {index} has unknown field {field}"));
                }
            }
            match check_ts(sample.get("ts_unix_ms"), &format!("sample {index}")) {
                Ok(ts) => post.sample_ts.push(ts),
                Err(violation) => violations.push(violation),
            }
            let health = sample
                .get("client_health")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match &health {
                Some(class) if !vocabulary.health.contains(class) => violations.push(format!(
                    "sample {index} client_health {class} is not a class"
                )),
                None => violations.push(format!("sample {index} has no client_health")),
                _ => {}
            }
            post.health.push(health);
            for field in ["client_health_reason", "device_key", "codec_mime_type"] {
                if sample.get(field).is_some_and(|value| !value.is_string()) {
                    violations.push(format!("sample {index} {field} is not a string"));
                }
            }
            let Some(metrics) = sample.get("metrics").and_then(Value::as_object) else {
                violations.push(format!("sample {index} has no metrics object"));
                continue;
            };
            for (key, value) in metrics {
                post.keys.insert(key.clone());
                match vocabulary.metrics.get(key).map(String::as_str) {
                    None => violations.push(format!(
                        "sample {index} metric {key} is not in BrowserMetrics"
                    )),
                    // Declared integer: a JSON integer, never `14710.0`.
                    Some("integer") if !(value.is_i64() || value.is_u64()) => violations.push(
                        format!("sample {index} metric {key} is not an integer ({value})"),
                    ),
                    _ => {}
                }
                if key.starts_with("wt_") {
                    violations.push(format!(
                        "sample {index} metric {key} is a WebTransport key on a WebRTC session"
                    ));
                }
                if !value.as_f64().is_some_and(f64::is_finite) {
                    violations.push(format!(
                        "sample {index} metric {key} is not a finite number"
                    ));
                }
            }
        }
    }
    post.violations = violations;
    post
}

/// Check and record one trace-events body.
pub fn events(t_ms: u64, session: &str, body: &[u8]) -> EventsPost {
    let vocabulary = vocabulary();
    let mut violations = Vec::new();
    let mut post = EventsPost {
        t_ms,
        session: session.to_owned(),
        types: Vec::new(),
        bench_windows: Vec::new(),
        violations: Vec::new(),
    };
    if let Some(object) = common(body, &mut violations) {
        unknown_keys(&object, &["client", "events"], "the body", &mut violations);
        for (index, event) in items(&object, "events", &mut violations).iter().enumerate() {
            let Some(item) = event.as_object() else {
                violations.push(format!("event {index} is not an object"));
                continue;
            };
            unknown_keys(
                item,
                &["ts_unix_ms", "type", "payload"],
                &format!("event {index}"),
                &mut violations,
            );
            if let Err(violation) = check_ts(event.get("ts_unix_ms"), &format!("event {index}")) {
                violations.push(violation);
            }
            let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
            if !vocabulary.event_types.contains(kind) {
                violations.push(format!(
                    "event {index} type {kind:?} is not in the allow-list"
                ));
            }
            match event.get("payload") {
                Some(Value::Object(payload)) => {
                    check_payload(kind, payload, &format!("event {index}"), &mut violations)
                }
                None => check_payload(
                    kind,
                    &Map::new(),
                    &format!("event {index}"),
                    &mut violations,
                ),
                Some(_) => violations.push(format!("event {index} payload is not an object")),
            }
            if kind == "bench.window" {
                post.bench_windows
                    .push(event.get("payload").cloned().unwrap_or(Value::Null));
            }
            post.types.push(kind.to_owned());
        }
    }
    post.violations = violations;
    post
}

/// Check and record one trace-clock body.
pub fn clock(t_ms: u64, session: &str, body: &[u8]) -> ClockPost {
    let mut violations = Vec::new();
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match value.as_object() {
        Some(object) => unknown_keys(
            object,
            &["client_offset_ms", "uncertainty_ms"],
            "the body",
            &mut violations,
        ),
        None => violations.push("body is not a JSON object".into()),
    }
    let offset = value.get("client_offset_ms").and_then(Value::as_f64);
    let uncertainty = value.get("uncertainty_ms").and_then(Value::as_f64);
    if !offset.is_some_and(f64::is_finite) {
        violations.push("client_offset_ms is not a finite number".into());
    }
    if !uncertainty.is_some_and(|u| u.is_finite() && u >= 0.0) {
        violations.push("uncertainty_ms is not a finite, non-negative number".into());
    }
    ClockPost {
        t_ms,
        session: session.to_owned(),
        offset_ms: offset,
        uncertainty_ms: uncertainty,
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vocabularies_come_from_the_pinned_contract() {
        let v = vocabulary();
        assert_eq!(v.metrics["present_fps_median"], "number");
        assert_eq!(v.metrics["bitrate_kbps"], "integer");
        assert!(
            v.metrics.contains_key("wt_fec_repaired"),
            "amendment 85 is in the pin"
        );
        assert!(
            !v.metrics.contains_key("abr_link_rate_kbps"),
            "an agent key"
        );
        assert_eq!(
            v.health,
            [
                "smooth",
                "decode_degrading",
                "presentation_degrading",
                "backgrounded_or_hidden",
                "client_unsupported"
            ]
            .map(str::to_owned)
            .into_iter()
            .collect()
        );
        assert!(v.event_types.contains("bench.window"));
        assert!(v.event_types.contains("webrtc.state_changed"));
        assert!(
            !v.event_types.contains("transport.rtp_mtu_shrunk"),
            "amendment 81 is the agent's"
        );
    }

    fn body(value: Value) -> Vec<u8> {
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn a_contract_shaped_stats_body_has_no_violation() {
        let post = stats(
            1,
            "s",
            &body(json!({"client": "native", "samples": [
                {"ts_unix_ms": 1_735_689_600_000_i64, "client_health": "smooth", "device_key": "k",
                 "metrics": {"fps": 60.0, "is_hidden": 0, "bitrate_kbps": 12000}}
            ]})),
        );
        assert!(post.violations.is_empty(), "{:?}", post.violations);
        assert_eq!(post.health, vec![Some("smooth".to_owned())]);
    }

    #[test]
    fn each_rule_is_reported() {
        let post = stats(
            1,
            "s",
            &body(json!({"samples": [
                {"ts_unix_ms": 1.5, "client_health": "fine", "extra": 1,
                 "metrics": {"wt_fec_repaired": 3, "abr_link_rate_kbps": 1, "fps": "x"}}
            ]})),
        );
        let text = post.violations.join("\n");
        for needle in [
            "not \"native\"",
            "unknown field extra",
            "no integer ts_unix_ms",
            "fine is not a class",
            "wt_fec_repaired is a WebTransport key",
            "abr_link_rate_kbps is not in BrowserMetrics",
            "fps is not a finite number",
        ] {
            assert!(text.contains(needle), "{needle} missing from {text}");
        }
        let post = events(
            1,
            "s",
            &body(json!({"client": "native", "events": [
                {"ts_unix_ms": 1, "type": "transport.rtp_mtu_shrunk", "payload": {}}
            ]})),
        );
        let text = post.violations.join(
            "
",
        );
        assert!(text.contains("allow-list"), "{text}");
        assert!(text.contains("not a plausible wall-clock time"), "{text}");
        let post = clock(
            1,
            "s",
            &body(json!({"client_offset_ms": 1.0, "uncertainty_ms": -1})),
        );
        assert_eq!(post.violations.len(), 1);
    }

    #[test]
    fn types_unknown_keys_and_payloads_are_checked() {
        const TS: i64 = 1_735_689_600_000;
        let post = stats(
            1,
            "s",
            &body(json!({"client": "native", "extra": true, "samples": [
                {"ts_unix_ms": TS, "client_health": "smooth",
                 "metrics": {"bitrate_kbps": 12000.0, "present_n": 59.5, "fps": 60}}
            ]})),
        );
        let text = post.violations.join(
            "
",
        );
        for needle in [
            "the body has unknown field extra",
            "bitrate_kbps is not an integer",
            "present_n is not an integer",
        ] {
            assert!(text.contains(needle), "{needle} missing from {text}");
        }
        assert!(!text.contains("fps"), "an integer is a number: {text}");
        let post = events(
            1,
            "s",
            &body(json!({"client": "native", "events": [
                {"ts_unix_ms": TS, "type": "webrtc.state_changed", "extra": 1,
                 "payload": {"kind": "peer", "from": "new"}},
                {"ts_unix_ms": TS, "type": "client.freeze_detected", "payload": {"gap_ms": "long"}},
                {"ts_unix_ms": TS, "type": "client.visibility_changed", "payload": {}},
                {"ts_unix_ms": TS, "type": "playout.changed", "payload": {"from_ms": 40}},
                {"ts_unix_ms": TS * 1000, "type": "bench.window", "payload": {"n": 1}}
            ]})),
        );
        let text = post.violations.join(
            "
",
        );
        for needle in [
            "event 0 has unknown field extra",
            "kind is not ice or connection",
            "needs string from and to",
            "gap_ms is not a finite number",
            "hidden is not a boolean",
            "needs numeric from_ms and to_ms",
            "needs numeric t_start_ms, t_end_ms and n",
            "event 4 ts_unix_ms",
        ] {
            assert!(text.contains(needle), "{needle} missing from {text}");
        }
        let post = events(
            1,
            "s",
            &body(json!({"client": "native", "events": [
                {"ts_unix_ms": TS, "type": "webrtc.state_changed",
                 "payload": {"kind": "connection", "from": "new", "to": "connected"}},
                {"ts_unix_ms": TS, "type": "client.freeze_detected", "payload": {"gap_ms": 240.0, "is_hidden": false}}
            ]})),
        );
        assert!(post.violations.is_empty(), "{:?}", post.violations);
        let post = clock(
            1,
            "s",
            &body(json!({"client": "native", "client_offset_ms": 1.0, "uncertainty_ms": 1.0})),
        );
        assert_eq!(
            post.violations,
            vec!["the body has unknown field client".to_owned()]
        );
    }
}
