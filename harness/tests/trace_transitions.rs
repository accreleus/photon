//! CONNECT-SPEC Step 0 dry run: the tracer's 17-line transition log, in order, against a
//! scripted control plane and the fake media candidate.
//!
//! This is deliverable #2/#3 from the tracer task: proof that `quasar_harness::trace::run`
//! produces exactly the sequence CONNECT-SPEC Step 0 lists, with monotonic timestamps, and that
//! neither the password nor the minted bearer token ever appears in anything the run prints.
//!
//! The control plane is a scripted [`HttpTransport`] rather than a second protocol
//! implementation: every request still goes through the real
//! [`quasar_client_core::control::Client`], driven by the real
//! [`quasar_client_core::player::Player`] — `quasar_harness::trace::run` builds a `Player` over
//! this transport and dispatches the same actions a shell would, so this test
//! exercises the same request-building, response-decoding, and lifecycle-policy code a live run
//! does. Only the wire itself is faked.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use quasar_client_core::control::{
    ApiError, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
use quasar_client_core::media_candidate::{
    CandidateKind, MeasurementClock, ServerPin, SystemMeasurementClock, TrustPolicy,
};
use quasar_harness::expectations::{FixturePack, WireSignature};
use quasar_harness::fake::{FakeCandidate, FakeCandidateExt as _, FakeControlState};
use quasar_harness::trace::{TraceConfig, TRANSITION_KINDS};

const FAKE_PASSWORD: &str = "correct-horse-battery-staple-not-real";
const FAKE_TOKEN: &str = "tok-not-a-real-bearer-abc123";
const APP_ID: &str = "22222222-2222-2222-2222-222222222222";
const SESSION_ID: &str = "33333333-3333-3333-3333-333333333333";
const USER_ID: &str = "11111111-1111-1111-1111-111111111111";

/// Routes on path (ignoring the query string) + method, matching the real control plane closely
/// enough for [`Client`]'s request-building and response-decoding to run for real. Not a second
/// protocol implementation — it never encodes or interprets `control-api.md` itself, only serves
/// the fixed bodies this one test needs.
///
/// Interior state is `Mutex`, not `RefCell`: `quasar_harness::trace::run` takes the transport as
/// an `Arc` and builds *two* [`Client`]s over clones of it (one inside the `Player` that drives
/// the whole sequence, one for the post-teardown verification `GET`), which requires `Sync` —
/// `RefCell` is not. `deleted` is what lets the single `GET /v1/sessions/{id}` handler serve
/// three different truths honestly: `assigned` while `Player` is still polling a live session,
/// `stopping` on the first GET after the `DELETE` this test scripts has been observed, `stopped`
/// from the second GET after that — mirroring the real run this follow-up was written against
/// (its first post-DELETE GET read back `stopping`), and exercising the tracer's poll-until-
/// terminal loop rather than a single GET that happens to already be terminal.
struct ScriptedTransport {
    requests: Mutex<Vec<HttpRequest>>,
    deleted: Mutex<bool>,
    gets_after_delete: Mutex<u32>,
}

impl ScriptedTransport {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            deleted: Mutex::new(false),
            gets_after_delete: Mutex::new(0),
        }
    }
}

fn ok(status: u16, body: serde_json::Value) -> HttpResponse {
    HttpResponse::new(
        status,
        serde_json::to_vec(&body).expect("serialize fixture"),
    )
}

fn session_fixture(state: &str) -> serde_json::Value {
    match state {
        "stopped" => serde_json::json!({
            "session": {
                "id": SESSION_ID, "user_id": USER_ID, "app_id": APP_ID, "host_id": null,
                "state": "stopped", "state_detail": "game exited", "error_message": null,
                "kind": "play", "launch_progress": null, "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": { "width": 1920, "height": 1080, "fps": 60,
                            "bitrate_kbps": 15000, "h264_profile": "main", "codec": "h264",
                            "mic": true },
                "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
                "ended_at": "2026-06-01T00:00:30Z"
            }
        }),
        "stopping" => serde_json::json!({
            "session": {
                "id": SESSION_ID, "user_id": USER_ID, "app_id": APP_ID, "host_id": null,
                "state": "stopping", "state_detail": "tearing down", "error_message": null,
                "kind": "play", "launch_progress": null, "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": { "width": 1920, "height": 1080, "fps": 60,
                            "bitrate_kbps": 15000, "h264_profile": "main", "codec": "h264",
                            "mic": true },
                "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
                "ended_at": null
            }
        }),
        _ => serde_json::json!({
            "session": {
                "id": SESSION_ID, "user_id": USER_ID, "app_id": APP_ID, "host_id": null,
                "state": "assigned", "state_detail": "admitted", "error_message": null,
                "kind": "play", "launch_progress": null, "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": { "width": 1920, "height": 1080, "fps": 60,
                            "bitrate_kbps": 15000, "h264_profile": "main", "codec": "h264",
                            "mic": true },
                "created_at": "2026-06-01T00:00:00Z", "started_at": null, "ended_at": null
            }
        }),
    }
}

impl HttpTransport for ScriptedTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let path = request.path.split('?').next().unwrap_or("").to_owned();
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request.clone());
        match (request.method, path.as_str()) {
            (HttpMethod::Post, "/v1/auth/login") => Ok(ok(
                200,
                serde_json::json!({
                    "access_token": FAKE_TOKEN,
                    "token_type": "Bearer",
                    "expires_at": "2026-06-02T12:00:00Z",
                    "user": { "id": USER_ID, "email": "trace@example.invalid", "username": "tracer", "role": "user" },
                }),
            )),
            (HttpMethod::Post, "/v1/me/devices") => Ok(ok(200, serde_json::json!(null))),
            (HttpMethod::Get, "/v1/apps") => Ok(ok(
                200,
                serde_json::json!({
                    "items": [{
                        "id": APP_ID, "name": "Quasar Bench: Ball", "description": "d",
                        "cover_url": null, "hero_url": null, "kind": "game", "parent_app_id": null,
                        "external_source": "", "external_id": "", "favourite": false,
                        "default_width": 1920, "default_height": 1080, "default_fps": 60,
                        "default_bitrate_kbps": 15000, "default_profile_id": "1080p60",
                        "profile_policy": "inherit", "enabled": true
                    }],
                    "next_cursor": null
                }),
            )),
            (HttpMethod::Get, "/v1/me/profiles") => Ok(ok(
                200,
                serde_json::json!({
                    "recommended_id": "1080p60",
                    "confidence": "high",
                    "notes": [],
                    "profiles": []
                }),
            )),
            (HttpMethod::Post, "/v1/sessions") => {
                let mut body = session_fixture("assigned");
                body["signaling"] = serde_json::json!({
                    "url": "wss://quasar.invalid/v1/signal",
                    "token": "sig-not-a-real-token",
                    "expires_at": "2026-06-01T00:01:00Z",
                    "ice_servers": []
                });
                Ok(ok(201, body))
            }
            (HttpMethod::Delete, path) if path == format!("/v1/sessions/{SESSION_ID}") => {
                *self
                    .deleted
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
                Ok(HttpResponse::new(202, Vec::new()))
            }
            (HttpMethod::Get, path) if path == format!("/v1/sessions/{SESSION_ID}") => {
                let deleted = *self
                    .deleted
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !deleted {
                    return Ok(ok(200, session_fixture("assigned")));
                }
                let mut gets_after_delete = self
                    .gets_after_delete
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *gets_after_delete += 1;
                // First GET after `DELETE` reads back `stopping` — matching the real run this
                // follow-up was written against — so the tracer's poll-until-terminal loop
                // (harness/src/trace.rs) actually has to loop at least once, not just pass
                // through a GET that already happens to be terminal.
                let state = if *gets_after_delete <= 1 {
                    "stopping"
                } else {
                    "stopped"
                };
                Ok(ok(200, session_fixture(state)))
            }
            (method, path) => Ok(ok(
                404,
                serde_json::json!({ "error": { "code": "not_found", "message": format!("no script for {method:?} {path}") } }),
            )),
        }
    }
    fn exchange(
        &self,
        request: quasar_client_core::control::HttpRequest,
    ) -> quasar_client_core::control::exchange::Exchange {
        quasar_client_core::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

/// Serializes access to the process environment: both tests in this file set overlapping
/// `QUASAR_*` variables, and the test harness runs tests on separate threads by default.
fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn config() -> TraceConfig {
    // `TraceConfig` has no public constructor (the password field is private on purpose — see
    // its doc comment), so the test drives it the same way the CLI does: environment variables.
    // Scoped to this process only; nothing here is a real credential.
    let _guard = env_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::env::set_var("QUASAR_URL", "https://quasar.invalid");
    std::env::set_var("QUASAR_EMAIL", "trace@example.invalid");
    std::env::set_var("QUASAR_PASSWORD", FAKE_PASSWORD);
    std::env::set_var("QUASAR_APP", "Quasar Bench: Ball");
    std::env::set_var("QUASAR_HOLD_SECS", "0");
    std::env::remove_var("QUASAR_PROFILE");
    std::env::remove_var("QUASAR_TLS_SHA256");
    TraceConfig::from_env().expect("fixture env is complete")
}

fn fake_candidate() -> Box<FakeCandidate> {
    Box::new(FakeCandidate::new(
        CandidateKind::Gstreamer,
        FixturePack::Current,
        WireSignature::H264Basic,
        Arc::new(Mutex::new(FakeControlState::default())),
    ))
}

#[test]
fn the_seventeen_transitions_appear_in_order_with_monotonic_timestamps() {
    let config = config();
    let transport = ScriptedTransport::new();
    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());
    let trust = TrustPolicy {
        pin: ServerPin::None,
        allow_insecure_http: false,
    };
    let interrupt = Arc::new(AtomicBool::new(false));

    let mut printed = Vec::new();
    let outcome = quasar_harness::trace::run(
        Arc::new(transport),
        fake_candidate(),
        clock,
        &config,
        trust,
        interrupt,
        |transition| {
            // `--nocapture` shows this as the real transition log a `quasar-harness trace` run
            // would print; asserted against below via `printed`/`outcome.transitions`.
            eprintln!("[{:>9.1}ms] {}", transition.at_ms, transition.line);
            printed.push(transition.clone());
        },
    )
    .expect("the fake-backed dry run must complete the whole sequence");

    assert_eq!(outcome.session_id.to_string(), SESSION_ID);

    let kinds: Vec<&str> = outcome.transitions.iter().map(|t| t.kind).collect();
    assert_eq!(
        kinds, TRANSITION_KINDS,
        "the tracer must emit exactly these 17 transitions, in exactly this order"
    );

    // The scripted transport reads back `stopping` on the first GET after DELETE and `stopped`
    // only from the second — the final line must reflect the terminal state the poll loop landed
    // on, not the transient one its first read saw.
    let final_line = &outcome
        .transitions
        .last()
        .expect("seventeen transitions were just asserted above")
        .line;
    assert_eq!(
        final_line, "final state stopped",
        "the tracer must poll past a transient `stopping` read to the terminal state"
    );
    // The callback sees the same sequence, in the same order, as it happens — not a replay
    // assembled afterward.
    assert_eq!(printed, outcome.transitions);

    let mut last_ms = f64::NEG_INFINITY;
    for transition in &outcome.transitions {
        assert!(
            transition.at_ms >= last_ms,
            "timestamps must be monotonic non-decreasing: {:?}",
            outcome.transitions
        );
        last_ms = transition.at_ms;
    }

    // Every printed line, and the Debug form of the config, must be free of the password and the
    // minted bearer token — CONNECT-SPEC's hard rule, checked here rather than only asserted in
    // prose.
    let rendered: String = outcome
        .transitions
        .iter()
        .map(|t| t.line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !rendered.contains(FAKE_PASSWORD),
        "password leaked into a transition line"
    );
    assert!(
        !rendered.contains(FAKE_TOKEN),
        "bearer token leaked into a transition line"
    );
    let debug_config = format!("{config:?}");
    assert!(
        !debug_config.contains(FAKE_PASSWORD),
        "password leaked through TraceConfig's Debug impl: {debug_config}"
    );
}

#[test]
fn a_control_plane_failure_names_which_transition_it_was_waiting_for() {
    // A transport that fails every request, so the run stops at "login ok" and the error message
    // is legible about what it was doing when it failed — CONNECT-SPEC's failure-reporting
    // requirement.
    struct AlwaysFails;
    impl HttpTransport for AlwaysFails {
        fn execute(&self, _request: HttpRequest) -> Result<HttpResponse, ApiError> {
            Err(ApiError::Transport(TransportError::words_only(
                "connection refused (fixture)",
            )))
        }
        fn exchange(
            &self,
            request: quasar_client_core::control::HttpRequest,
        ) -> quasar_client_core::control::exchange::Exchange {
            quasar_client_core::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    let config = config();
    let transport = AlwaysFails;
    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());
    let trust = TrustPolicy {
        pin: ServerPin::None,
        allow_insecure_http: false,
    };
    let interrupt = Arc::new(AtomicBool::new(false));

    let error = quasar_harness::trace::run(
        Arc::new(transport),
        fake_candidate(),
        clock,
        &config,
        trust,
        interrupt,
        |_| {},
    )
    .expect_err("a transport that fails every call must fail the run");
    let message = error.to_string();
    assert!(
        message.contains("/v1/auth/login"),
        "the failure must name the call it was making: {message}"
    );
    assert!(
        !message.contains(FAKE_PASSWORD),
        "the failure message must never carry the password: {message}"
    );
}

#[test]
fn transition_kinds_constant_has_no_duplicates_and_matches_the_documented_count() {
    assert_eq!(TRANSITION_KINDS.len(), 17);
    let mut sorted = TRANSITION_KINDS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 17, "every transition kind must be distinct");
}
