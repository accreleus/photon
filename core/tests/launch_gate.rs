//! ADR-0007's gate, `server_driven_wait` (D9), over the real control client: what a player sends
//! and shows with it off is what it sent and showed before the gate existed.
//!
//! The golden below was recorded on the commit before the gate (slice 1's last), from this same
//! scenario, so it is the wire of 0.6.8's launch path and not a copy of whatever the code does.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use quasar_client_core::control::{
    ApiError, HttpRequest, HttpResponse, HttpTransport, TransportBaseUrl,
};
use quasar_client_core::media_candidate::{
    CandidateCommand, CandidateConfig, CandidateEvent, CandidateFailure, CandidateIdentity,
    CandidateKind, CandidateOutput, CandidateRuntime, MediaCandidate, PeerConnection, TrustPolicy,
};
use quasar_client_core::player::{
    AuthenticationState, LaunchPolicy, PlaybackPhase, Player, PlayerAction, PlayerState,
};
use quasar_client_core::server_player::{build_player, PlayerSetup};
use serde_json::{json, Value};

const APP: &str = "22222222-2222-2222-2222-222222222222";
const SESSION: &str = "33333333-3333-3333-3333-333333333333";
const USER: &str = "11111111-1111-1111-1111-111111111111";
const BASE: &str = "https://quasar.invalid";

// --- a server that answers from one table --------------------------------------------------

/// Answers the routes a launch uses, and keeps every request as the text a socket would carry.
#[derive(Clone, Default)]
struct Server(Arc<Mutex<Answers>>);

#[derive(Default)]
struct Answers {
    requests: Vec<String>,
    /// `GET /v1/sessions/{id}` answers, in order; the last one repeats.
    reads: VecDeque<HttpResponse>,
}

impl Server {
    fn reading(reads: impl IntoIterator<Item = HttpResponse>) -> Server {
        let server = Server::default();
        server.0.lock().unwrap().reads = reads.into_iter().collect();
        server
    }

    fn requests(&self) -> Vec<String> {
        self.0.lock().unwrap().requests.clone()
    }
}

/// One request as text: the method, the path, every header in order, the JSON body.
fn wire(request: &HttpRequest) -> String {
    let mut text = format!("{} {}", request.method.as_str(), request.path);
    for (name, value) in &request.headers {
        text.push_str(&format!("\n{name}: {value}"));
    }
    if let Some(body) = &request.body {
        text.push_str(&format!("\n\n{body}"));
    }
    text
}

fn answer(status: u16, body: Value) -> HttpResponse {
    HttpResponse::new(status, serde_json::to_vec(&body).unwrap())
}

fn session(state: &str) -> Value {
    json!({
        "id": SESSION, "user_id": USER, "app_id": APP, "host_id": null,
        "state": state, "state_detail": null, "error_message": null, "failure_code": null,
        "app_log_tail": null, "codec_decision": null, "home_seed": null,
        "negotiated_codec": null, "stop_reason": null, "stream_profile_id": null,
        "kind": "play", "launch_progress": null, "shared_home_app_id": null,
        "profile_id": "1080p60",
        "stream": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000,
                    "h264_profile": "main", "codec": "h264", "mic": false },
        "created_at": "2026-06-01T00:00:00Z", "started_at": null, "ended_at": null
    })
}

fn read(state: &str) -> HttpResponse {
    answer(200, json!({ "session": session(state) }))
}

fn signaling() -> Value {
    json!({ "url": "wss://quasar.invalid/v1/signal", "token": "one-shot",
            "expires_at": "2026-06-01T00:01:00Z", "ice_servers": [] })
}

impl HttpTransport for Server {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let mut answers = self.0.lock().unwrap();
        answers.requests.push(wire(&request));
        let route = format!("{} {}", request.method.as_str(), request.path);
        let user =
            json!({ "id": USER, "email": "p@example.invalid", "username": "p", "role": "user" });
        Ok(match route.as_str() {
            "POST /v1/auth/login" => answer(
                200,
                json!({ "access_token": "token-1", "token_type": "Bearer",
                        "expires_at": "2099-06-02T12:00:00Z", "user": user }),
            ),
            "GET /v1/me" => answer(200, json!({ "user": user })),
            "GET /v1/apps" => answer(200, json!({ "items": [], "next_cursor": null })),
            "GET /v1/sessions" => answer(
                200,
                json!({ "items": [session("running")], "next_cursor": null }),
            ),
            "POST /v1/sessions" => answer(
                201,
                json!({ "session": session("assigned"), "signaling": signaling() }),
            ),
            route if route == format!("POST /v1/sessions/{SESSION}/signaling-token") => {
                answer(201, json!({ "signaling": signaling() }))
            }
            route if route == format!("DELETE /v1/sessions/{SESSION}") => {
                answer(202, json!({ "session": session("stopping") }))
            }
            route if route == format!("GET /v1/sessions/{SESSION}") => {
                if answers.reads.len() > 1 {
                    answers.reads.pop_front().unwrap()
                } else {
                    answers.reads.front().cloned().expect("a scripted read")
                }
            }
            "POST /v1/auth/logout" => HttpResponse::new(204, Vec::new()),
            _ => HttpResponse::new(202, b"{}".to_vec()),
        })
    }
    fn exchange(
        &self,
        request: quasar_client_core::control::HttpRequest,
    ) -> quasar_client_core::control::exchange::Exchange {
        quasar_client_core::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

impl TransportBaseUrl for Server {
    fn transport_base_url(&self) -> String {
        BASE.into()
    }
}

// --- an engine that does what it is told ----------------------------------------------------

#[derive(Clone, Default)]
struct Engine {
    events: Arc<Mutex<Vec<CandidateEvent>>>,
    configured: Arc<Mutex<Vec<CandidateConfig>>>,
}

impl MediaCandidate for Engine {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "test".into(),
            presentation_path: "test".into(),
        }
    }

    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        self.configured.lock().unwrap().push(runtime.config);
        Ok(())
    }

    fn execute(&mut self, _command: CandidateCommand) -> Result<(), CandidateFailure> {
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        CandidateOutput {
            events: self.events.lock().unwrap().drain(..).collect(),
            metrics: Vec::new(),
        }
    }
}

fn player(server: &Server, engine: &Engine) -> Player {
    build_player(
        server.clone(),
        PlayerSetup {
            server_url: BASE.into(),
            device_key: Some("device-1".into()),
            trust: TrustPolicy::system_roots_only(),
            expect_shell_surface: false,
        },
        Box::new(engine.clone()),
    )
}

fn tick(player: &mut Player, now_monotonic_ms: u64) {
    player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms,
        now_unix_ms: 1_780_272_000_000,
    });
}

/// Sign in, look at the sessions, launch, wait through the boot, lose the socket before the
/// first frame and mint, stop, sign out, come back with the kept token.
fn a_launch(player: &mut Player, engine: &Engine) {
    player.dispatch(PlayerAction::SignIn {
        email: "p@example.invalid".into(),
        password: "pw".into(),
    });
    player.dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    player.dispatch(PlayerAction::DiscoverSessions);
    player.dispatch(PlayerAction::Launch {
        app_id: APP.parse().unwrap(),
        profile_id: Some("1080p60".into()),
        microphone: true,
    });
    tick(player, 500);
    tick(player, 1_000);
    engine
        .events
        .lock()
        .unwrap()
        .push(CandidateEvent::CloseObserved { code: 1006 });
    for beat in 3..12 {
        tick(player, beat * 500);
    }
    player.dispatch(PlayerAction::Stop);
    player.dispatch(PlayerAction::SignOut);
    player.dispatch(PlayerAction::RestoreSession {
        access_token: "token-1".into(),
        expires_at_unix_ms: None,
    });
}

/// What [`a_launch`] put on the wire before the gate existed.
fn golden() -> Vec<String> {
    include_str!("fixtures/launch-wire-before-the-gate.txt")
        .replace("{CLIENT_VERSION}", quasar_client_core::CLIENT_VERSION)
        .replace("{CONTRACT_VERSION}", quasar_client_core::CONTRACT_VERSION)
        .split("\n----\n")
        .map(|request| request.trim_end_matches('\n').to_owned())
        .collect()
}

#[test]
fn the_wire_of_a_launch_is_byte_for_byte_what_it_was_before_the_gate() {
    let server = Server::reading([read("assigned"), read("starting"), read("running")]);
    let engine = Engine::default();
    let mut player = player(&server, &engine);
    a_launch(&mut player, &engine);
    assert_eq!(server.requests(), golden());
}

fn gated(on: bool) -> LaunchPolicy {
    LaunchPolicy {
        server_driven_wait: on,
        ..LaunchPolicy::default()
    }
}

/// D9: off unless a test turns it on, in every place that carries it.
#[test]
fn the_gate_is_off_by_default_everywhere() {
    assert!(!LaunchPolicy::default().server_driven_wait);
    assert!(!PlayerState::default().server_driven_wait);
    assert!(!CandidateConfig::default().server_driven_wait);
    let server = Server::reading([read("running")]);
    let engine = Engine::default();
    let mut player = player(&server, &engine);
    a_launch(&mut player, &engine);
    assert!(!player.state().server_driven_wait);
    let configured = engine.configured.lock().unwrap();
    assert!(!configured.is_empty());
    assert!(configured.iter().all(|config| !config.server_driven_wait));
}

/// One switch, in `LaunchPolicy`; the engine and the snapshot carry copies of it, and a change of
/// trust keeps the engine's.
#[test]
fn the_gate_reaches_the_engine_and_the_snapshot() {
    let server = Server::reading([read("running")]);
    let engine = Engine::default();
    let mut player = player(&server, &engine).with_launch_policy(gated(true));
    assert!(player.state().server_driven_wait);
    player.update_trust(TrustPolicy {
        allow_insecure_http: true,
        ..TrustPolicy::system_roots_only()
    });
    a_launch(&mut player, &engine);
    assert!(player.state().server_driven_wait, "sign-out keeps it");
    let configured = engine.configured.lock().unwrap();
    assert!(!configured.is_empty());
    assert!(configured.iter().all(|config| config.server_driven_wait));
}

/// The phase, and the problem's retryability, after a read of a playing session came back `200`
/// with half a body, and then again after a good read.
fn a_lost_body_while_playing(gate: bool) -> [(PlaybackPhase, Option<bool>); 2] {
    let lost = HttpResponse::new(200, b"{\"session\":{\"id\":".to_vec());
    let server = Server::reading([read("running"), read("running"), lost, read("running")]);
    let engine = Engine::default();
    let mut player = player(&server, &engine).with_launch_policy(gated(gate));
    player.dispatch(PlayerAction::SignIn {
        email: "p@example.invalid".into(),
        password: "pw".into(),
    });
    player.dispatch(PlayerAction::Launch {
        app_id: APP.parse().unwrap(),
        profile_id: None,
        microphone: false,
    });
    engine.events.lock().unwrap().extend([
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::InputChannelReady {
            ordered: true,
            reliable: true,
        },
        CandidateEvent::FirstFrame,
    ]);
    let seen = |player: &Player| {
        let state = player.state();
        (
            state.session.as_ref().expect("a session").phase,
            state.problem.as_ref().map(|problem| problem.retryable),
        )
    };
    tick(&mut player, 500);
    tick(&mut player, 1_000);
    assert_eq!(seen(&player), (PlaybackPhase::Playing, None), "sanity");
    tick(&mut player, 1_500);
    let after = seen(&player);
    tick(&mut player, 2_000);
    [after, seen(&player)]
}

/// C5: an answer that says nothing is not a dead end, after the first frame either. The next
/// good read withdraws it.
#[test]
fn a_lost_body_while_playing_is_not_a_dead_end() {
    assert_eq!(
        a_lost_body_while_playing(true),
        [
            (PlaybackPhase::Playing, Some(true)),
            (PlaybackPhase::Playing, None)
        ]
    );
}

/// C5's limits: a `403` with the gate on is as final as it was, and an answer that says nothing
/// keeps the server's own pacing.
#[test]
fn a_refused_read_stays_final_and_a_paced_one_keeps_its_pace() {
    let problem = |answer: HttpResponse| {
        let server = Server::reading([read("running"), answer]);
        let mut player = player(&server, &Engine::default()).with_launch_policy(gated(true));
        player.dispatch(PlayerAction::SignIn {
            email: "p@example.invalid".into(),
            password: "pw".into(),
        });
        player.dispatch(PlayerAction::Launch {
            app_id: APP.parse().unwrap(),
            profile_id: None,
            microphone: false,
        });
        tick(&mut player, 500);
        tick(&mut player, 1_000);
        let problem = player.state().problem.clone().expect("a problem");
        (problem.retryable, problem.retry_after_secs)
    };
    let error = |status: u16, code: &str| {
        answer(status, json!({ "error": { "code": code, "message": "m" } }))
    };
    assert_eq!(problem(error(403, "forbidden")), (false, None));
    let mut paced = error(409, "conflict");
    paced.headers.push(("Retry-After".into(), "7".into()));
    assert_eq!(problem(paced), (true, Some(7)));
}

/// With the gate off it stays what it was: a problem nothing withdraws.
#[test]
fn with_the_gate_off_a_lost_body_is_what_it_was() {
    assert_eq!(
        a_lost_body_while_playing(false),
        [
            (PlaybackPhase::Playing, Some(false)),
            (PlaybackPhase::Playing, Some(false))
        ]
    );
}

/// Amendment 120: with the gate on, a login is followed by the one read that says whether a
/// launch may be repeated. With it off the login is all that goes out, as the golden says.
#[test]
fn with_the_gate_on_a_login_reads_the_servers_capability() {
    let paths = |gate: bool| -> Vec<String> {
        let server = Server::reading([read("running")]);
        let mut player = player(&server, &Engine::default()).with_launch_policy(gated(gate));
        player.dispatch(PlayerAction::SignIn {
            email: "p@example.invalid".into(),
            password: "pw".into(),
        });
        assert!(matches!(
            player.state().authentication,
            AuthenticationState::SignedIn { .. }
        ));
        server
            .requests()
            .iter()
            .map(|request| request.lines().next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(paths(false), ["POST /v1/auth/login"]);
    assert_eq!(paths(true), ["POST /v1/auth/login", "GET /v1/me"]);
}
