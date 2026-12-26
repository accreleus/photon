//! The inspectable diagnostic bundle (NCR-15).
//!
//! A user reporting "it was stuttering" hands over a screenshot of a HUD and a guess. This module
//! assembles what the client actually observed (the launch ladder it walked, the health windows it
//! measured, the engine it used, the problems it raised, the lines it logged for the purpose) into
//! one JSON document that a shell can show and then, on an explicit action of the user's, export.
//!
//! **No shell does that today:** none sends [`crate::player::PlayerAction::BuildDiagnostics`], and
//! no screen shows or exports a bundle (`docs/legacy-shell-parity.md`).
//!
//! ## What is in it is chosen, not filtered
//!
//! The bundle is built by *selecting* values, never by dumping state, and no text from outside this
//! program is one of them. A bearer token, a signaling token, a pin and a device key have no field.
//! The text of an error has none either: the socket, the TLS stack, a media library, the browser or
//! the server wrote it, and it can name an address, a certificate or a device.
//!
//! - A problem is recorded by its kind and its [`ProblemCause`], and a refused launch by which
//!   refusal it was, not by the message on the screen. A refused launch that waits for its next try
//!   is no problem: the session says what it waits out, and which attempt was refused.
//! - A line of the log is a [`LogText`], which an error's text cannot become: that does not compile.
//! - A value that is an open string on the wire (a session state, a codec, a version, a code) is
//!   recorded when this build knows it. Any other is recorded as "other", with its length.
//!
//! [`redact`] stands behind the log all the same, for text that has the shape of a credential, and
//! the bundle reports how often it fired.
//!
//! ## Which address is in it, and which is not
//!
//! The **host and port of the signaling address** are in the bundle: without them nobody can tell
//! which server a report is about. Many servers do their own signalling, and then this is the
//! address the person typed. The rest of that address (its path, its query with the token, a user
//! name) is not. An address that is malformed gives no host.
//!
//! When the server's own address is another one, it is not in the bundle. Core does know it (the
//! HTTP transport and its errors carry it), and records it nowhere here: `control_plane_host` is
//! always null.
//!
//! The **session's id** and the app's id are in it, to find the session in the server's own records.
//! The account, the device's key, the addresses of peers and relays, and the pinned certificate's
//! fingerprint are not.
//!
//! ## The app's log is something else
//!
//! What the app writes to stderr, or to the browser's console, is not cleaned by any of this. It
//! holds addresses and the full text of errors, for the player and whoever helps them. A screen
//! that exports it needs more than this module (#435).

use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::failure_cause::{ProblemCause, RequestCause, StreamCause};
use crate::launch_outcome::{HomeInUseReason, LaunchOutcomeKind};
use crate::log_text::LogText;
use crate::media_candidate::{
    CandidateIdentity, FailureKind, MetricName, PeerConnection, TrustPolicy,
};
use crate::player::{
    LaunchStage, PlaybackEvent, PlaybackPhase, PlayerProblem, PlayerState, ProblemKind,
    ServerSessionState,
};
use crate::stream_health::StreamHealth;

/// What replaces a secret. One constant so a test can assert on it without copying the spelling.
pub const REDACTED: &str = "[REDACTED]";

/// Engine log lines retained. The engine keeps its own ring of the same size, so the two together
/// hold at most one drain's worth more than this.
pub const LOG_RING_CAPACITY: usize = 500;
/// Phase transitions retained — comfortably more than a launch plus several recovery cycles.
pub const TRANSITION_RING_CAPACITY: usize = 256;
/// Health windows retained. Each is a whole [`StreamHealth`], so this is deliberately small.
pub const HEALTH_RING_CAPACITY: usize = 32;
/// Problems retained.
pub const PROBLEM_RING_CAPACITY: usize = 32;
/// Recovery attempts retained.
pub const RECOVERY_RING_CAPACITY: usize = 64;

// --- redaction ------------------------------------------------------------------------

/// The result of scrubbing one string: what to keep, and how much was taken out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redaction {
    pub text: String,
    /// How many secrets were replaced. Reported per section so a reader can see that the scrubber
    /// fired at all — a bundle claiming zero redactions over a thousand log lines is either clean
    /// or broken, and the count is the only thing that distinguishes those.
    pub count: usize,
}

/// Remove credentials from free text.
///
/// Three shapes, because three shapes are what actually appear in this client's logs:
///
/// 1. **JWT-shaped runs** — `eyJ…`, three dot-separated base64url segments. Matched on shape, so
///    an access token pasted into a log line with no surrounding key still goes.
/// 2. **Authorization schemes** — `Bearer …`, `Basic …`. The scheme is kept, the credential is
///    not, because knowing *which* scheme failed is diagnostic and the credential never is.
/// 3. **Named values** — `name=value`, `name: value`, `"name":"value"`, for a name that reads as a
///    secret: exactly `token`/`key`/`secret`/`password`/`authorization`/`cookie`…, or ending in
///    `_token`/`-key`/`_secret`/`password` and friends. This is what catches `?token=`,
///    `X-Quasar-Dev-Key: …` and a JSON `"access_token"`.
///
/// Deliberately over-broad on rule 3: a bare `key=` is redacted even when it was innocuous. In a
/// document assembled for a user to hand to someone else, a lost diagnostic beats a leaked
/// credential. Matching is on the **whole** identifier, so `keyframe=17` and `monotonic=4` survive.
///
/// No regex crate: this is three small scanners over ASCII shapes, and the dependency would buy
/// nothing but a second way to express the same rules.
pub fn redact(input: &str) -> Redaction {
    let mut count = 0;
    let text = redact_named(
        &redact_schemes(&redact_jwts(input, &mut count), &mut count),
        &mut count,
    );
    Redaction { text, count }
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// A run that could be a JWT: identifier characters plus the dots that separate the segments.
fn is_jwt_run_char(byte: u8) -> bool {
    is_ident_char(byte) || byte == b'.'
}

/// Whether a value starting at `index` is a marker an earlier pass already wrote.
///
/// Needed because `]` terminates a value, so a naive scan reads `[REDACTED]` back as `[REDACTED`,
/// fails to recognise it, and replaces it again — leaving `[REDACTED]]` and a redaction count that
/// grows every time the line is scrubbed. Both the engine ring and the recorder scrub, so every
/// engine line goes through twice and this is the ordinary case, not an edge one.
fn already_redacted(input: &str, index: usize) -> bool {
    input[index..].starts_with(REDACTED)
}

fn is_value_terminator(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t' | b'\n' | b'\r' | b',' | b';' | b'&' | b'}' | b']' | b')' | b'"' | b'\''
    )
}

/// Where the value starting at `index` ends.
fn value_end(bytes: &[u8], index: usize) -> usize {
    let mut end = index;
    while end < bytes.len() && !is_value_terminator(bytes[end]) {
        end += 1;
    }
    end
}

/// A scrubbing pass: copies untouched input in slices, replacing only the spans it decides to.
///
/// Slices rather than characters because a byte-at-a-time `out.push(byte as char)` turns every
/// multi-byte UTF-8 sequence into mojibake — a decoder name or a GStreamer message with a non-ASCII
/// character would come out corrupted, silently, in the one document that exists to be read. Every
/// span this scanner cuts on is an ASCII byte it matched, and an ASCII byte is always a character
/// boundary, so slicing here can never split a character.
struct Pass<'a> {
    input: &'a str,
    bytes: &'a [u8],
    out: String,
    /// Everything before this index is already in `out`.
    copied: usize,
    index: usize,
}

impl<'a> Pass<'a> {
    fn new(input: &'a str) -> Self {
        Pass {
            input,
            bytes: input.as_bytes(),
            out: String::with_capacity(input.len()),
            copied: 0,
            index: 0,
        }
    }

    /// Replace `[start, end)` with the redaction marker.
    fn redact_span(&mut self, start: usize, end: usize, count: &mut usize) {
        self.out.push_str(&self.input[self.copied..start]);
        self.out.push_str(REDACTED);
        self.copied = end;
        *count += 1;
    }

    /// Drop `[start, end)` entirely — for text glued to a marker an earlier pass already wrote,
    /// where emitting a second marker would say one secret was two.
    fn drop_span(&mut self, start: usize, end: usize, count: &mut usize) {
        self.out.push_str(&self.input[self.copied..start]);
        self.copied = end;
        *count += 1;
    }

    fn finish(mut self) -> String {
        self.out.push_str(&self.input[self.copied..]);
        self.out
    }
}

/// Handle a value that begins with a marker an earlier pass wrote.
///
/// Matching the marker is not enough on its own. `already_redacted` says the value *starts* with
/// one, but `]` is a value terminator, so resuming the scan just past the marker lands on whatever
/// was glued to it — and `token=[REDACTED]realsecret` would emit the marker and then copy
/// `realsecret` out verbatim, because it matches no rule of its own. Everything up to the value's
/// real terminator belongs to the same value and goes with it.
fn consume_marked_value(pass: &mut Pass, count: &mut usize) {
    let after_marker = pass.index + REDACTED.len();
    let end = value_end(pass.bytes, after_marker);
    if end > after_marker {
        pass.drop_span(after_marker, end, count);
    }
    pass.index = end;
}

fn redact_jwts(input: &str, count: &mut usize) -> String {
    let mut pass = Pass::new(input);
    while pass.index < pass.bytes.len() {
        if !is_jwt_run_char(pass.bytes[pass.index]) {
            pass.index += 1;
            continue;
        }
        let start = pass.index;
        while pass.index < pass.bytes.len() && is_jwt_run_char(pass.bytes[pass.index]) {
            pass.index += 1;
        }
        if looks_like_jwt(&input[start..pass.index]) {
            let end = pass.index;
            pass.redact_span(start, end, count);
        }
    }
    pass.finish()
}

fn looks_like_jwt(run: &str) -> bool {
    // A JWT header is a base64url-encoded object, so it always begins `eyJ`. Requiring that (plus
    // three non-empty segments) keeps ordinary dotted text — a version, a hostname, an element
    // path — out of the match.
    let segments: Vec<&str> = run.split('.').collect();
    segments.len() == 3
        && segments[0].starts_with("eyJ")
        && segments.iter().all(|segment| segment.len() >= 4)
}

const SCHEMES: [&str; 2] = ["bearer", "basic"];

fn redact_schemes(input: &str, count: &mut usize) -> String {
    let mut pass = Pass::new(input);
    while pass.index < pass.bytes.len() {
        let boundary = pass.index == 0 || !is_ident_char(pass.bytes[pass.index - 1]);
        let Some(scheme_len) = boundary.then(|| scheme_at(input, pass.index)).flatten() else {
            pass.index += 1;
            continue;
        };
        pass.index += scheme_len;

        // The credential is whatever follows the whitespace after the scheme.
        let space_start = pass.index;
        while pass.index < pass.bytes.len()
            && (pass.bytes[pass.index] == b' ' || pass.bytes[pass.index] == b'\t')
        {
            pass.index += 1;
        }
        if pass.index == space_start {
            continue;
        }
        if already_redacted(input, pass.index) {
            consume_marked_value(&mut pass, count);
            continue;
        }
        let start = pass.index;
        pass.index = value_end(pass.bytes, start);
        if pass.index > start {
            let end = pass.index;
            pass.redact_span(start, end, count);
        }
    }
    pass.finish()
}

fn scheme_at(input: &str, index: usize) -> Option<usize> {
    SCHEMES.iter().find_map(|scheme| {
        let end = index + scheme.len();
        let candidate = input.get(index..end)?;
        let ends_cleanly = input
            .as_bytes()
            .get(end)
            .is_none_or(|byte| !is_ident_char(*byte));
        (candidate.eq_ignore_ascii_case(scheme) && ends_cleanly).then_some(scheme.len())
    })
}

fn redact_named(input: &str, count: &mut usize) -> String {
    let mut pass = Pass::new(input);
    while pass.index < pass.bytes.len() {
        if pass.bytes[pass.index] != b':' && pass.bytes[pass.index] != b'=' {
            pass.index += 1;
            continue;
        }
        // The name is the identifier immediately to the left, through an optional closing quote so
        // a JSON `"access_token":` is matched as well as a bare `access_token=`.
        let mut name_end = pass.index;
        if name_end > 0 && pass.bytes[name_end - 1] == b'"' {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > 0 && is_ident_char(pass.bytes[name_start - 1]) {
            name_start -= 1;
        }
        pass.index += 1;
        if name_start == name_end || !is_secret_name(&input[name_start..name_end]) {
            continue;
        }

        while pass.index < pass.bytes.len()
            && (pass.bytes[pass.index] == b' ' || pass.bytes[pass.index] == b'\t')
        {
            pass.index += 1;
        }
        if pass.bytes.get(pass.index) == Some(&b'"') {
            pass.index += 1;
        }
        if already_redacted(input, pass.index) {
            consume_marked_value(&mut pass, count);
            continue;
        }
        let start = pass.index;
        pass.index = value_end(pass.bytes, start);
        let value = &input[start..pass.index];
        // An empty value has nothing to hide, and a scheme is rule 2's to take — counting it here
        // as well would report one secret as two.
        if value.is_empty() || SCHEMES.iter().any(|s| value.eq_ignore_ascii_case(s)) {
            continue;
        }
        let end = pass.index;
        pass.redact_span(start, end, count);
    }
    pass.finish()
}

fn is_secret_name(name: &str) -> bool {
    const EXACT: [&str; 12] = [
        "authorization",
        "auth",
        "token",
        "key",
        "secret",
        "password",
        "passwd",
        "pwd",
        "credential",
        "credentials",
        "cookie",
        "apikey",
    ];
    const SUFFIX: [&str; 9] = [
        "_token",
        "-token",
        "_key",
        "-key",
        "_secret",
        "-secret",
        "_password",
        "-password",
        "password",
    ];
    let lowered = name.to_ascii_lowercase();
    EXACT.contains(&lowered.as_str()) || SUFFIX.iter().any(|suffix| lowered.ends_with(suffix))
}

// --- bounded rings --------------------------------------------------------------------

/// A fixed-capacity FIFO that reports what it threw away.
///
/// The eviction count is not bookkeeping: a bundle showing 256 transitions is ambiguous between "a
/// short session" and "the first hour of a long one, discarded". `dropped` settles it.
#[derive(Debug, Clone)]
pub struct Ring<T> {
    items: VecDeque<T>,
    capacity: usize,
    dropped: u64,
}

impl<T> Ring<T> {
    pub fn new(capacity: usize) -> Self {
        Ring {
            items: VecDeque::new(),
            capacity: capacity.max(1),
            dropped: 0,
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() == self.capacity {
            self.items.pop_front();
            self.dropped += 1;
        }
        self.items.push_back(item);
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// How many entries were evicted to stay inside the capacity.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

// --- what the rings hold --------------------------------------------------------------

/// Severity of an engine log line, as the engine classified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Debug,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warning => "warning",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }
}

/// One engine log line, already scrubbed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineLogLine {
    pub level: LogLevel,
    pub line: String,
}

/// One step of the launch/recovery ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseTransition {
    pub at_monotonic_ms: u64,
    pub from: PlaybackPhase,
    pub to: PlaybackPhase,
    pub event: PlaybackEvent,
}

/// One problem the player raised, as it was raised: its values, and none of its text.
#[derive(Debug, Clone, PartialEq)]
pub struct ProblemRecord {
    pub at_monotonic_ms: u64,
    pub kind: ProblemKind,
    /// Why, where the kind does not say it all. The problem's `message` is for the screen: it can
    /// be a transport's, an engine's or the server's own text, and is not recorded.
    pub cause: Option<ProblemCause>,
    pub retryable: bool,
    /// Which refusal of a launch it is, when it is one. The status alone does not say: a server
    /// with no free GPU and one whose hosts are not ready both answer 503.
    pub launch_refusal: Option<LaunchOutcomeKind>,
    /// What holds the home, on a refusal for that, when the server said it.
    pub home_in_use_reason: Option<HomeInUseReason>,
    pub launch_stage: Option<LaunchStage>,
    /// The engine's typed verdict (#119), when the failure carried one.
    pub failure_kind: Option<StreamCause>,
    /// The codec a [`FailureKind::DecodeUnsupported`] named.
    ///
    /// A field of its own: the whole point of typing the failure was that nobody downstream should
    /// have to parse a sentence to learn which codec was unplayable, and a bundle read by a person
    /// or a script is downstream.
    pub failure_codec: Option<LogText>,
}

/// One mechanical recovery attempt the engine reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRecord {
    pub at_monotonic_ms: u64,
    pub peer: PeerConnection,
    pub attempt: u32,
    /// `true` when this record is the engine giving up on `peer` rather than trying again.
    pub exhausted: bool,
}

/// A window's health summary, kept with the clock reading that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthWindow {
    pub at_monotonic_ms: u64,
    pub health: StreamHealth,
}

/// Running reduction of one metric series. Cheap enough to keep for every metric the engine ever
/// emits, which is the point — a bundle should not have to guess which series mattered.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MetricDigest {
    pub count: u64,
    pub last: f64,
    pub min: f64,
    pub max: f64,
}

// --- the recorder ---------------------------------------------------------------------

/// Everything the bundle is built from, recorded as it happens.
///
/// Owned by the player. Recording is unconditional — a bundle is worthless if it only starts
/// collecting once someone asks for one, because by then the interesting minute is over.
#[derive(Debug)]
pub struct DiagnosticsRecorder {
    transitions: Ring<PhaseTransition>,
    health: Ring<HealthWindow>,
    problems: Ring<ProblemRecord>,
    recovery: Ring<RecoveryRecord>,
    logs: Ring<EngineLogLine>,
    metrics: BTreeMap<MetricName, MetricDigest>,
    engine: Option<CandidateIdentity>,
    /// Scheme and host of the signaling URL — never its path, query, or token.
    server_host: Option<(&'static str, Option<String>)>,
    trust: Option<TrustPolicy>,
    /// Redactions performed while recording free text, by section name.
    redactions: BTreeMap<&'static str, usize>,
    /// The problem as last recorded, so an amended one is recognised as the same problem settling
    /// rather than as a second one.
    last_problem: Option<PlayerProblem>,
}

impl Default for DiagnosticsRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsRecorder {
    pub fn new() -> Self {
        DiagnosticsRecorder {
            transitions: Ring::new(TRANSITION_RING_CAPACITY),
            health: Ring::new(HEALTH_RING_CAPACITY),
            problems: Ring::new(PROBLEM_RING_CAPACITY),
            recovery: Ring::new(RECOVERY_RING_CAPACITY),
            logs: Ring::new(LOG_RING_CAPACITY),
            metrics: BTreeMap::new(),
            engine: None,
            server_host: None,
            trust: None,
            redactions: BTreeMap::new(),
            last_problem: None,
        }
    }

    pub fn record_transition(&mut self, transition: PhaseTransition) {
        self.transitions.push(transition);
    }

    pub fn record_health(&mut self, at_monotonic_ms: u64, health: StreamHealth) {
        // Only distinct windows are worth keeping: `Synchronize` runs at heartbeat rate and would
        // otherwise fill the ring with copies of one window, evicting the history it exists for.
        if self
            .health
            .items
            .back()
            .is_some_and(|last| last.health == health)
        {
            return;
        }
        self.health.push(HealthWindow {
            at_monotonic_ms,
            health,
        });
    }

    /// Record the current problem, once it has stopped changing.
    ///
    /// Called with whatever `PlayerState::problem` holds at the end of a dispatch rather than at
    /// the moment it is set, because a problem is *assembled* across several steps: teardown
    /// publishes the media failure, `fail_launch` then attaches the stage and the engine's verdict,
    /// and an unacknowledged release merges a note into the same problem afterwards. Recording at
    /// the first `set_problem` captured the bare version and missed every one of those — the
    /// bundle's `launch_stage` was reliably null on exactly the failures it exists to explain.
    ///
    /// Comparing against the last recorded problem is what makes this once-per-problem rather than
    /// once-per-dispatch: a problem is sticky, so it is still there on the next heartbeat, and an
    /// unchanged one is not news.
    pub fn record_problem_if_changed(
        &mut self,
        at_monotonic_ms: u64,
        problem: Option<&PlayerProblem>,
    ) {
        if self.last_problem.as_ref() == problem {
            return;
        }
        self.last_problem = problem.cloned();
        let Some(problem) = problem else {
            return;
        };
        let kind = problem
            .launch_failure
            .as_ref()
            .and_then(|failure| failure.failure_kind.as_ref());
        self.problems.push(ProblemRecord {
            at_monotonic_ms,
            kind: problem.kind.clone(),
            cause: Some(problem.cause).filter(|cause| {
                !matches!(
                    cause,
                    ProblemCause::Unspecified | ProblemCause::Request(RequestCause::Unspecified)
                )
            }),
            retryable: problem.retryable,
            launch_refusal: problem.launch_refusal,
            home_in_use_reason: problem.home_in_use_reason,
            launch_stage: problem.launch_failure.as_ref().map(|failure| failure.stage),
            failure_kind: kind.map(StreamCause::from),
            failure_codec: match kind {
                Some(FailureKind::DecodeUnsupported { codec }) => Some(known_codec(codec)),
                _ => None,
            },
        });
    }

    pub fn record_recovery(&mut self, record: RecoveryRecord) {
        self.recovery.push(record);
    }

    /// Take one log line. It cannot hold a text from outside this program ([`LogText`]), and is
    /// scrubbed here all the same, on the way in.
    pub fn record_log(&mut self, level: LogLevel, line: impl Into<LogText>) {
        let scrubbed = redact(line.into().as_str());
        *self.redactions.entry("engine_log").or_default() += scrubbed.count;
        self.logs.push(EngineLogLine {
            level,
            line: scrubbed.text,
        });
    }

    pub fn record_metric(&mut self, name: MetricName, value: f64) {
        // A non-finite sample would poison min/max for the rest of the session.
        if !value.is_finite() {
            return;
        }
        self.metrics
            .entry(name)
            .and_modify(|digest| {
                digest.count += 1;
                digest.last = value;
                digest.min = digest.min.min(value);
                digest.max = digest.max.max(value);
            })
            .or_insert(MetricDigest {
                count: 1,
                last: value,
                min: value,
                max: value,
            });
    }

    pub fn record_engine(&mut self, identity: CandidateIdentity) {
        self.engine = Some(identity);
    }

    /// Record the server the session is being played on, from its signaling URL.
    ///
    /// Only the scheme and host survive. The token rides that URL's query on some deployments, so
    /// storing the URL and trimming it later would put a live credential in memory for the sake of
    /// a field nobody reads.
    pub fn record_server(&mut self, signaling_url: &str, trust: &TrustPolicy) {
        self.server_host = split_scheme_host(signaling_url);
        self.trust = Some(trust.clone());
    }

    pub fn logs(&self) -> &Ring<EngineLogLine> {
        &self.logs
    }

    pub fn transitions(&self) -> &Ring<PhaseTransition> {
        &self.transitions
    }

    /// Build the bundle.
    ///
    /// Takes the live state rather than a copy recorded earlier: the session block should describe
    /// the player as it is when the user asks, not as it was at some arbitrary earlier sample.
    pub fn bundle(&self, state: &PlayerState, now_monotonic_ms: u64) -> DiagnosticBundle {
        let mut sections = Vec::new();
        let mut root = Map::new();

        root.insert("schema".into(), json!(BUNDLE_SCHEMA));
        root.insert("generated_at_monotonic_ms".into(), json!(now_monotonic_ms));

        let client = json!({
            "client_version": crate::CLIENT_BUILD_VERSION,
            "target_os": std::env::consts::OS,
            "target_arch": std::env::consts::ARCH,
        });
        sections.push(section("client", count_fields(&client), 0));
        root.insert("client".into(), client);

        let protocol = json!({ "contract_version": crate::CONTRACT_VERSION });
        sections.push(section("protocol", count_fields(&protocol), 0));
        root.insert("protocol".into(), protocol);

        let server = match (&self.server_host, &self.trust) {
            (Some((scheme, host)), trust) => json!({
                "signaling_scheme": scheme,
                "signaling_host": host,
                "certificate_pinned": trust.as_ref().is_some_and(|t| t.pin.is_pinned()),
                // The *kind* of pin, which is diagnostic. Not the pin: a certificate's fingerprint
                // finds the server that presents it.
                "pin_kind": trust.as_ref().map(|t| t.pin.kind()),
                "insecure_http_acknowledged": trust.as_ref().is_some_and(|t| t.allow_insecure_http),
                // Said rather than left absent: the server's own address is not recorded.
                "control_plane_host": Value::Null,
            }),
            (None, _) => {
                json!({ "signaling_host": Value::Null, "control_plane_host": Value::Null })
            }
        };
        sections.push(section("server", count_fields(&server), 0));
        root.insert("server".into(), server);

        let compatibility = json!({
            // Whether there is one: its text quotes the server.
            "warning": state.compatibility_warning.is_some(),
            "min_client_version": state
                .problem
                .as_ref()
                .and_then(|problem| problem.min_client_version.as_deref())
                .map(|version| known_version(version).to_string()),
            "latest_client_version": state
                .problem
                .as_ref()
                .and_then(|problem| problem.latest_client_version.as_deref())
                .map(|version| known_version(version).to_string()),
        });
        sections.push(section("compatibility", count_fields(&compatibility), 0));
        root.insert("compatibility".into(), compatibility);

        let session = match state.session.as_ref() {
            // Without `state_detail`, which is a sentence of the server's.
            Some(active) => {
                json!({
                    "session_id": active.id.map(|id| id.to_string()),
                    "app_id": active.app_id.to_string(),
                    "phase": active.phase.name(),
                    "server_state": active
                        .server_state
                        .as_ref()
                        .map(|state| known_state(state).to_string()),
                    "reconnect_attempt": active.reconnect_attempt,
                    // Why a refused launch has not been sent again yet, which is no problem while
                    // it waits.
                    "launch_retry": active.progress.retry.map(|wait| json!({
                        "kind": format!("{:?}", wait.kind),
                        "attempt": wait.attempt,
                    })),
                    "microphone": active.microphone,
                    // A device's id can hold its hardware address.
                    "audio_output": if active.audio_output.is_some() { "chosen" } else { "default" },
                    "stream": active.stream.as_ref().map(|stream| json!({
                        "width": stream.width,
                        "height": stream.height,
                        "fps": stream.fps,
                        "bitrate_kbps": stream.bitrate_kbps,
                        "codec": stream.codec.as_ref().map(|codec| format!("{codec:?}")),
                        "microphone_granted": stream.microphone_granted,
                    })),
                })
            }
            None => json!({ "session_id": Value::Null, "phase": Value::Null }),
        };
        sections.push(section("session", count_fields(&session), 0));
        root.insert("session".into(), session);

        let transitions: Vec<Value> = self
            .transitions
            .iter()
            .map(|step| {
                json!({
                    "at_monotonic_ms": step.at_monotonic_ms,
                    "from": step.from.name(),
                    "event": step.event.name(),
                    "to": step.to.name(),
                })
            })
            .collect();
        sections.push(section("transitions", transitions.len(), 0));
        root.insert(
            "transitions".into(),
            list(transitions, self.transitions.dropped()),
        );

        let health: Vec<Value> = self
            .health
            .iter()
            .map(|window| {
                json!({
                    "at_monotonic_ms": window.at_monotonic_ms,
                    "health": window.health,
                })
            })
            .collect();
        sections.push(section("stream_health", health.len(), 0));
        root.insert("stream_health".into(), list(health, self.health.dropped()));

        let metrics: Vec<Value> = self
            .metrics
            .iter()
            .map(|(name, digest)| {
                json!({
                    "name": format!("{name:?}"),
                    "count": digest.count,
                    "last": digest.last,
                    "min": digest.min,
                    "max": digest.max,
                })
            })
            .collect();
        let engine = json!({
            "identity": self.engine.as_ref().map(describe_engine),
            "metrics": metrics,
        });
        // One item per measured series, plus the identity when there is one: an engine section
        // whose count is zero is a session that never attached.
        let engine_items = self.metrics.len() + usize::from(self.engine.is_some());
        sections.push(section("engine", engine_items, 0));
        root.insert("engine".into(), engine);

        let problems: Vec<Value> = self
            .problems
            .iter()
            .map(|problem| {
                json!({
                    "at_monotonic_ms": problem.at_monotonic_ms,
                    "kind": format!("{:?}", problem.kind),
                    "cause": problem.cause.map(|cause| cause.to_string()),
                    "retryable": problem.retryable,
                    // By their names in the code, as the kind: neither holds a text.
                    "launch_refusal": problem.launch_refusal.map(|kind| format!("{kind:?}")),
                    "home_in_use_reason": problem
                        .home_in_use_reason
                        .map(|reason| format!("{reason:?}")),
                    "launch_stage": problem.launch_stage.map(|stage| stage.as_str()),
                    "failure_kind": problem.failure_kind.map(|kind| kind.words()),
                    "failure_codec": problem.failure_codec.as_ref().map(LogText::as_str),
                })
            })
            .collect();
        sections.push(section("problems", problems.len(), 0));
        root.insert("problems".into(), list(problems, self.problems.dropped()));

        let recovery: Vec<Value> = self
            .recovery
            .iter()
            .map(|record| {
                json!({
                    "at_monotonic_ms": record.at_monotonic_ms,
                    "peer": format!("{:?}", record.peer),
                    "attempt": record.attempt,
                    "exhausted": record.exhausted,
                })
            })
            .collect();
        sections.push(section("recovery", recovery.len(), 0));
        root.insert("recovery".into(), list(recovery, self.recovery.dropped()));

        let logs: Vec<Value> = self
            .logs
            .iter()
            .map(|entry| json!({ "level": entry.level.as_str(), "line": entry.line }))
            .collect();
        sections.push(section(
            "engine_log",
            logs.len(),
            self.redactions.get("engine_log").copied().unwrap_or(0),
        ));
        root.insert("engine_log".into(), list(logs, self.logs.dropped()));

        let json = serde_json::to_string_pretty(&Value::Object(root))
            // `Value` is always serializable; this branch is unreachable rather than merely
            // unlikely, and a bundle is not worth a panic in any case.
            .unwrap_or_else(|error| format!("{{\"error\":\"{error}\"}}"));

        DiagnosticBundle { json, sections }
    }
}

/// Bumped when the bundle's shape changes, so a reader never has to guess which layout it has.
///
/// 2: a problem has a `cause` in place of its `message`; the session's `state_detail` and the
/// server's `pinned_leaf_sha256` are gone; `compatibility.warning` is yes or no, and
/// `session.audio_output` is `default` or `chosen`; `session.launch_retry` and a problem's
/// `launch_refusal` and `home_in_use_reason` are new; a value this build does not know is given by
/// its length.
pub const BUNDLE_SCHEMA: u32 = 2;

/// The assembled document plus a manifest of what is in it.
///
/// The manifest exists so a shell can show the user what they are about to export *before* they
/// export it. "Trust me, it's redacted" is not a claim a user can check; a section list with item
/// counts and a redaction count is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticBundle {
    pub json: String,
    pub sections: Vec<DiagnosticSection>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSection {
    pub name: String,
    /// Entries for a list section; fields carrying a value for a record section.
    pub item_count: u64,
    /// Secrets removed from this section's free text.
    pub redactions: u64,
}

fn section(name: &str, item_count: usize, redactions: usize) -> DiagnosticSection {
    DiagnosticSection {
        name: name.to_string(),
        item_count: item_count as u64,
        redactions: redactions as u64,
    }
}

/// A list section, carried with what its ring evicted.
fn list(items: Vec<Value>, dropped: u64) -> Value {
    json!({ "dropped": dropped, "items": items })
}

/// Fields actually carrying a value. A record section of eight fields, six of them null, has six
/// things to say — reporting eight would overstate the bundle.
fn count_fields(value: &Value) -> usize {
    value.as_object().map_or(0, |object| {
        object.values().filter(|field| !field.is_null()).count()
    })
}

fn describe_engine(identity: &CandidateIdentity) -> Value {
    match identity {
        CandidateIdentity::Live {
            kind,
            dependency_revision,
            presentation_path,
        } => json!({
            "live": true,
            "kind": format!("{kind:?}"),
            "dependency_revision": dependency_revision,
            "presentation_path": presentation_path,
        }),
        CandidateIdentity::Synthetic {
            simulated_kind,
            dependency_revision,
            presentation_path,
        } => json!({
            "live": false,
            "kind": format!("{simulated_kind:?}"),
            "dependency_revision": dependency_revision,
            "presentation_path": presentation_path,
        }),
    }
}

// --- values that are open strings on the wire -----------------------------------------
//
// One this build knows is recorded as it is. Any other could be anything, so it is recorded as
// that, with its length and no part of it.

fn unknown(value: &str) -> LogText {
    LogText::of(&[&"other, ", &value.chars().count(), &" characters"])
}

fn known_codec(codec: &str) -> LogText {
    ["h264", "h265", "av1", "vp8", "vp9"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(codec))
        .map_or_else(|| unknown(codec), LogText::from)
}

fn known_state(state: &ServerSessionState) -> LogText {
    LogText::from(match state {
        ServerSessionState::Pending => "Pending",
        ServerSessionState::Assigned => "Assigned",
        ServerSessionState::Starting => "Starting",
        ServerSessionState::Running => "Running",
        ServerSessionState::Stopping => "Stopping",
        ServerSessionState::Stopped => "Stopped",
        ServerSessionState::Failed => "Failed",
        ServerSessionState::Unknown(other) => return unknown(other),
    })
}

/// The longest a number of a version may be, in digits.
const VERSION_DIGITS: usize = 5;

/// A version as Photon's are written: `1.22.333`, with `-alpha`, `-beta` or `-rc` after it and one
/// more number after that (`0.6.0-alpha.1`), or without. It is put together from the numbers read,
/// so nothing else in the server's text can come along. Four numbers are an address and no version.
fn known_version(version: &str) -> LogText {
    fn number(digits: &str) -> Option<u32> {
        let ascii = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
        (ascii && digits.len() <= VERSION_DIGITS)
            .then(|| digits.parse().ok())
            .flatten()
    }
    fn read(version: &str) -> Option<LogText> {
        let (core, stage) = match version.split_once('-') {
            Some((core, stage)) => (core, Some(stage)),
            None => (version, None),
        };
        let mut numbers = core.split('.').map(number);
        let (major, minor, patch) = (numbers.next()??, numbers.next()??, numbers.next()??);
        if numbers.next().is_some() {
            return None;
        }
        let Some(stage) = stage else {
            return Some(LogText::of(&[&major, &".", &minor, &".", &patch]));
        };
        let (name, count) = match stage.split_once('.') {
            Some((name, count)) => (name, Some(number(count)?)),
            None => (stage, None),
        };
        let name = ["alpha", "beta", "rc"]
            .into_iter()
            .find(|known| *known == name)?;
        Some(match count {
            Some(count) => LogText::of(&[
                &major, &".", &minor, &".", &patch, &"-", &name, &".", &count,
            ]),
            None => LogText::of(&[&major, &".", &minor, &".", &patch, &"-", &name]),
        })
    }
    read(version).unwrap_or_else(|| unknown(version))
}

/// Split `wss://host:443/v1/signal?token=…` into `("wss", Some("host:443"))`.
///
/// An address with any other scheme than the four is malformed: what stands before its `://` can be
/// a host, a path and a token, and what stands after it a part of the query. Neither is recorded.
///
/// Hand-rolled rather than parsed with a URL crate because the only two components wanted are the
/// two before the first `/`, and a parser would additionally hold the query — the part with the
/// credential in it — in memory on the way to being discarded.
fn split_scheme_host(url: &str) -> Option<(&'static str, Option<String>)> {
    let (scheme, rest) = url.split_once("://")?;
    let Some(scheme) = ["ws", "wss", "http", "https"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(scheme))
    else {
        return Some(("other", None));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.is_empty() {
        return None;
    }
    // Userinfo is a credential; drop it rather than reporting it as part of the host.
    let host = authority.rsplit('@').next().unwrap_or(authority);
    Some((scheme, Some(host.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_keeps_the_newest_and_says_how_many_it_lost() {
        let mut ring = Ring::new(3);
        for value in 0..10 {
            ring.push(value);
        }
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![7, 8, 9]);
        assert_eq!(ring.dropped(), 7);
    }

    #[test]
    fn a_signaling_url_yields_only_its_host() {
        assert_eq!(
            split_scheme_host("wss://rig-01.example:8443/v1/signal?token=abc123"),
            Some(("wss", Some("rig-01.example:8443".into())))
        );
        assert_eq!(
            split_scheme_host("wss://user:pass@rig.example/v1/signal"),
            Some(("wss", Some("rig.example".into())))
        );
        assert_eq!(split_scheme_host("not-a-url"), None);
    }

    /// The first `://` of an address without a scheme can stand in its query: what is before it
    /// is then the host, the path and the token.
    #[test]
    fn a_malformed_signaling_address_puts_nothing_of_itself_into_the_bundle() {
        let trust = TrustPolicy::system_roots_only();
        for address in [
            "nas.example/v1/signal?token=one-shot&next=https://x.example",
            "nas.example/v1/signal?next=wss://x.example/v1?token=one-shot",
            "nas.example://token=one-shot",
        ] {
            let mut recorder = DiagnosticsRecorder::new();
            recorder.record_server(address, &trust);
            let json = recorder.bundle(&PlayerState::default(), 0).json;
            for outside in ["nas.example", "x.example", "/v1", "one-shot"] {
                assert!(!json.contains(outside), "{address}, {outside}: {json}");
            }
            assert!(json.contains(r#""signaling_scheme": "other""#), "{json}");
        }
        assert_eq!(
            split_scheme_host("WSS://nas.example"),
            Some(("wss", Some("nas.example".into())))
        );
    }

    /// The server names both versions. One that is written like a version is recorded, and of any
    /// other text only the length.
    #[test]
    fn a_version_is_recorded_only_when_it_is_one() {
        for version in [
            "0.6.0",
            "1.22.33333",
            "0.6.0-alpha.1",
            "2.0.0-rc",
            "1.0.0-beta.12",
        ] {
            assert_eq!(known_version(version).as_str(), version);
        }
        for other in [
            "",
            "1.2",
            "10.0.0.4",
            "1.2.123456",
            "1.2.-3",
            "+1.2.3",
            "1..3",
            "1.2.3-nas.example",
            "1.2.3-alpha.nas",
            "1.2.3-alpha.1.2",
            "1.2.3-",
            "1.2.3+nas.example",
            "1.2.3 at nas.example",
            "nas.example",
            "\u{0661}.2.3",
        ] {
            let length = other.chars().count();
            assert_eq!(
                known_version(other).as_str(),
                format!("other, {length} characters")
            );
        }
    }

    #[test]
    fn a_codec_or_a_state_this_build_does_not_know_leaves_its_length() {
        assert_eq!(known_codec("AV1").as_str(), "av1");
        assert_eq!(known_codec("nas.lan").as_str(), "other, 7 characters");
        assert_eq!(
            known_state(&ServerSessionState::Running).as_str(),
            "Running"
        );
        assert_eq!(
            known_state(&ServerSessionState::Unknown("nas.lan".into())).as_str(),
            "other, 7 characters"
        );
    }

    #[test]
    fn ordinary_text_survives_redaction_untouched() {
        for line in [
            "keyframe=17 monotonic=4211 fps=60",
            "photon-gstreamer: video pipeline reached PLAYING",
            "decode_ms p50=3.1 p95=7.4",
            "https://docs.example/v1/guide#tokens",
        ] {
            let redacted = redact(line);
            assert_eq!(redacted.text, line, "redactor damaged {line:?}");
            assert_eq!(redacted.count, 0);
        }
    }

    /// NCR-15 item 5: a synthetic bearer-shaped secret (43 url-safe base64 characters, the shape a
    /// real minted token has) in the two places that once took free text, then through a full
    /// `bundle()`. A problem's message is not taken at all. A log line cannot hold a text from
    /// outside ([`LogText`]), so here the secret is a sentence of the test's own: the scrubber
    /// behind that type still removes it.
    #[test]
    fn a_bearer_shaped_secret_does_not_survive_into_the_bundle() {
        // Synthetic, not a real credential: 43 url-safe base64 characters (sha256 of a fixed test
        // string, base64url-encoded, unpadded) -- the same shape and entropy a real minted token
        // has, deterministic so this test never depends on anything generated at run time.
        const SYNTHETIC_BEARER: &str = "1VHMHpEdGNNRuuPJdbsLU6CMzkDAB8zKsY5dUQP1pIw";

        let mut recorder = DiagnosticsRecorder::new();
        recorder.record_log(
            LogLevel::Error,
            LogText::of(&[
                &"signaling handshake failed: Authorization: Bearer ",
                &SYNTHETIC_BEARER,
            ]),
        );
        recorder.record_problem_if_changed(
            1_000,
            Some(&PlayerProblem {
                kind: crate::player::ProblemKind::Control,
                message: format!(
                    "GET https://10.0.0.4:18443/v1/sessions?token={SYNTHETIC_BEARER} failed"
                ),
                retryable: false,
                session_id: None,
                retry_after_secs: None,
                min_client_version: None,
                latest_client_version: None,
                launch_failure: None,
                launch_refusal: None,
                server_failure: None,
                home_in_use_reason: None,
                cause: Default::default(),
            }),
        );

        let bundle = recorder.bundle(&PlayerState::default(), 2_000);

        assert!(
            !bundle.json.contains(SYNTHETIC_BEARER),
            "the bearer-shaped secret leaked into the diagnostic bundle:
{}",
            bundle.json
        );
        assert!(
            bundle.json.contains(REDACTED),
            "expected the redaction marker in place of the scrubbed bearer"
        );

        let problems_section = bundle
            .sections
            .iter()
            .find(|section| section.name == "problems")
            .expect("a problems section");
        assert_eq!(problems_section.item_count, 1);
        assert_eq!(problems_section.redactions, 0, "there was no text to scrub");
        let engine_log_section = bundle
            .sections
            .iter()
            .find(|section| section.name == "engine_log")
            .expect("an engine_log section");
        assert!(
            engine_log_section.redactions > 0,
            "the engine_log section must report the redaction it performed"
        );
    }
}
