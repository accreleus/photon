//! The fake, in-process, through core's real HTTPS transport (pinned to the fake's leaf), core's
//! control client and core's player with the fake engine: sign-in, the paged library, artwork,
//! the trust flow, and every launch scenario classified the way core classifies a real server.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fake_quasar::{FakeQuasar, Options};
use quasar_client_core::capability::{Capabilities, Measurements, OsInfo};
use quasar_client_core::control::{Client, ClientConfig, CredentialTransport};
use quasar_client_core::control_http::{review_certificate, ControlTransport};
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::media_fake::{FakeEngine, FakeEngineConfig};
use quasar_client_core::player::{
    LaunchStage, LibraryState, PlaybackPhase, Player, PlayerAction, PlayerState, ProblemKind,
};
use quasar_client_core::server_player::{build_player, PlayerSetup};
use quasar_client_core::tls_pin;
use serde_json::json;

fn fake() -> FakeQuasar {
    FakeQuasar::start(Options::default()).expect("the fake starts")
}

fn trust(fake: &FakeQuasar) -> TrustPolicy {
    TrustPolicy {
        pin: ServerPin::Leaf {
            sha256: tls_pin::parse_pin(fake.tls_sha256()).unwrap(),
        },
        allow_insecure_http: false,
    }
}

fn transport(fake: &FakeQuasar) -> Arc<ControlTransport> {
    Arc::new(ControlTransport::new(fake.api(), &trust(fake)).expect("a transport"))
}

/// A plain client that accepts the fake's certificate, for what core does not fetch (artwork) and
/// for the control API.
fn raw() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
}

#[test]
fn the_certificate_review_offers_the_leaf_the_fake_announces() {
    let fake = fake();
    let review = review_certificate(fake.api()).expect("a review");
    assert!(!review.system_trusted);
    let offer = review.offer.expect("an offer");
    assert_eq!(tls_pin::hex_lower(&offer.sha256), fake.tls_sha256());
    let line: serde_json::Value = serde_json::from_str(&fake.announcement()).unwrap();
    assert_eq!(line["api"], json!(fake.api()));
    assert_eq!(line["tls_sha256"], json!(fake.tls_sha256()));
    assert_eq!(line["token"], json!(fake.token()));
}

#[test]
fn sign_in_reads_every_page_of_the_library_and_the_account() {
    let fake = fake();
    let mut client = Client::new(
        transport(&fake),
        ClientConfig::new(),
        CredentialTransport::from_base_url(fake.api()),
    );
    assert!(client.login(fake_quasar::EMAIL, "wrong").is_err());
    let login = client
        .login(fake_quasar::EMAIL, fake_quasar::PASSWORD)
        .expect("sign-in");
    assert_eq!(login.access_token, fake.token());
    assert_eq!(client.me().unwrap().email, fake_quasar::EMAIL);
    let apps = client.list_apps().expect("the library");
    assert!(apps.len() >= 12, "{} apps", apps.len());
    assert_eq!(
        apps.iter()
            .map(|app| app.id.to_string())
            .collect::<Vec<_>>(),
        fake.app_ids()
    );
    let first = client.get_app(&apps[0].id.to_string()).unwrap();
    assert_eq!(first.name, apps[0].name);
    client.favourite_app(&apps[1].id.to_string()).unwrap();
    assert!(client.get_app(&apps[1].id.to_string()).unwrap().favourite);
    client.unfavourite_app(&apps[1].id.to_string()).unwrap();
    assert!(!client.get_app(&apps[1].id.to_string()).unwrap().favourite);
    assert!(!client.profiles().unwrap().profiles.is_empty());
    // One app's menu (UI-P5): the whole catalogue for most, narrower for Signal Lost, 404 for
    // an app the library does not hold.
    assert_eq!(
        client.app_profiles(apps[0].id).unwrap().profiles.len(),
        client.profiles().unwrap().profiles.len()
    );
    let narrow = client
        .app_profiles(uuid::Uuid::from_u128(
            0xa0000000_0000_4000_8000_000000000006,
        ))
        .unwrap();
    assert_eq!(
        narrow
            .profiles
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["smooth-1080p120"]
    );
    assert!(client.app_profiles(uuid::Uuid::from_u128(1)).is_err());
    assert!(!client.highlights().unwrap().items.is_empty());
    assert!(!client.play_history().unwrap().items.is_empty());
    assert!(!client.list_devices().unwrap().is_empty());
    client.ui_preferences().unwrap();
    client.region_input().unwrap();
    client.profile_preferences().unwrap();
    // The launch options' menu: every kind of row the panel shows, across codecs, rates and sizes.
    let menu = client.profiles().unwrap();
    let verdicts: Vec<String> = menu
        .profiles
        .iter()
        .map(|p| p.eligibility.to_string())
        .collect();
    for verdict in ["eligible", "risky", "ineligible"] {
        assert!(verdicts.iter().any(|v| v == verdict), "{verdicts:?}");
    }
    assert!(menu.profiles.iter().any(|p| p.id == menu.recommended_id));
    let rates: std::collections::BTreeSet<i64> = menu
        .profiles
        .iter()
        .flat_map(|p| p.rungs.iter().map(|r| r.fps))
        .collect();
    assert_eq!(rates.into_iter().collect::<Vec<_>>(), [30, 60, 120]);
    client
        .update_profile_preferences(&json!({"default_profile_id": "lite-720p60"}))
        .unwrap();
    assert_eq!(
        client
            .profile_preferences()
            .unwrap()
            .default_profile_id
            .as_deref(),
        Some("lite-720p60")
    );
    let patch = fake
        .requests()
        .into_iter()
        .find(|request| request.method == "PATCH")
        .expect("the PATCH is logged");
    assert_eq!(
        patch.body,
        Some(json!({"default_profile_id": "lite-720p60"})),
        "a default change keeps its body in the log"
    );
    client.keep_steam_warm().unwrap();
    client.list_sessions(None, None).unwrap();
    client.logout().unwrap();

    assert!(
        fake.requests()
            .iter()
            .filter(|request| request.path == "/v1/auth/login")
            .all(|request| request.body.is_none()),
        "a sign-in's body (the password) is never logged"
    );
    let pages: Vec<String> = fake
        .requests()
        .into_iter()
        .filter(|request| request.method == "GET" && request.path.starts_with("/v1/apps?"))
        .map(|request| request.path)
        .collect();
    assert!(
        pages.iter().any(|path| path.contains("cursor=")),
        "{pages:?}"
    );
}

#[test]
fn artwork_is_served_unauthenticated_immutable_and_404_for_anything_else() {
    let fake = fake();
    let client = raw();
    let mut client_api = Client::new(
        transport(&fake),
        ClientConfig::new(),
        CredentialTransport::from_base_url(fake.api()),
    );
    client_api
        .login(fake_quasar::EMAIL, fake_quasar::PASSWORD)
        .unwrap();
    let apps = client_api.list_apps().unwrap();
    let cover = apps
        .iter()
        .find_map(|app| app.cover_url.clone())
        .expect("an app with a cover");
    let get = |path: &str| client.get(format!("{}{path}", fake.api())).send().unwrap();
    for path in [
        cover.clone(),
        format!("{cover}?w=320"),
        format!("{cover}?w=96"),
    ] {
        let response = get(&path);
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(
            response.headers()["cache-control"],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(response.headers()["content-type"], "image/png");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        let bytes = response.bytes().unwrap();
        let name = cover.rsplit('/').next().unwrap();
        assert_eq!(
            format!("{}.png", fake_quasar::artwork::sha256_hex(&bytes)),
            name
        );
    }
    for path in [
        format!("{cover}?w=300"),
        format!("{cover}?w=0320"),
        format!("{cover}?w=96&w=320"),
        "/v1/artwork/not-a-hash.png".to_owned(),
        format!("/v1/artwork/{}.png", "0".repeat(64)),
        cover.replace(".png", ".gif"),
    ] {
        assert_eq!(get(&path).status(), 404, "{path}");
    }
    // Everything else needs the token.
    assert_eq!(get("/v1/me").status(), 401);
    assert_eq!(get("/health").status(), 200);
}

#[test]
fn the_control_api_sets_scenarios_and_returns_the_request_log() {
    let fake = fake();
    let client = raw();
    let url = |path: &str| format!("{}{path}", fake.api());

    // Without `X-Fake: 1` or the token, every control route is refused and changes nothing.
    for (method, path) in [
        (reqwest::Method::POST, "/__fake/scenario"),
        (reqwest::Method::GET, "/__fake/scenario"),
        (reqwest::Method::GET, "/__fake/requests"),
        (reqwest::Method::DELETE, "/__fake/requests"),
    ] {
        let response = client
            .request(method.clone(), url(path))
            .body(r#"{"launch": "client_too_old"}"#)
            .send()
            .unwrap();
        assert_eq!(response.status(), 403, "{method} {path}");
    }
    let control = |method: reqwest::Method, path: &str| {
        client.request(method, url(path)).header("X-Fake", "1")
    };
    let current: serde_json::Value = control(reqwest::Method::GET, "/__fake/scenario")
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(
        current["scenario"]["launch"],
        json!("ok"),
        "nothing changed"
    );

    let answer: serde_json::Value = control(reqwest::Method::POST, "/__fake/scenario")
        .body(r#"{"launch": "host_lost", "fail_after_ms": 250}"#)
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(answer["scenario"]["launch"], json!("host_lost"));
    assert_eq!(answer["scenario"]["fail_after_ms"], json!(250));
    let refused = control(reqwest::Method::POST, "/__fake/scenario")
        .body(r#"{"launch": "nonsense"}"#)
        .send()
        .unwrap();
    assert_eq!(refused.status(), 400);
    // The bearer token works too.
    let with_token = client
        .get(url("/__fake/scenario"))
        .bearer_auth(fake.token())
        .send()
        .unwrap();
    assert_eq!(with_token.status(), 200);

    let _ = client.get(url("/health")).send().unwrap();
    let log: serde_json::Value = control(reqwest::Method::GET, "/__fake/requests")
        .send()
        .unwrap()
        .json()
        .unwrap();
    let entries = log["requests"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{log}");
    assert_eq!(entries[0]["method"], json!("GET"));
    assert_eq!(entries[0]["path"], json!("/health"));
    assert_eq!(entries[0]["status"], json!(200));
    assert!(entries[0]["t_ms"].is_u64());
    assert_eq!(
        control(reqwest::Method::DELETE, "/__fake/requests")
            .send()
            .unwrap()
            .status(),
        204
    );
    assert!(fake.requests().is_empty());
}

#[test]
fn a_session_has_a_canned_verdict_in_the_contract_shape() {
    let fake = fake();
    let client = raw();
    let url = |path: &str| format!("{}{path}", fake.api());
    let unknown = client
        .get(url(&format!(
            "/v1/sessions/{}/verdict",
            uuid::Uuid::new_v4()
        )))
        .bearer_auth(fake.token())
        .send()
        .unwrap();
    assert_eq!(unknown.status(), 404);
    let launched: serde_json::Value = client
        .post(url("/v1/sessions"))
        .bearer_auth(fake.token())
        .body(json!({ "app_id": fake.app_ids()[0] }).to_string())
        .send()
        .unwrap()
        .json()
        .unwrap();
    let id = launched["session"]["id"].as_str().expect("a session id");
    let path = format!("/v1/sessions/{id}/verdict");
    assert_eq!(client.get(url(&path)).send().unwrap().status(), 401);
    let answer = client
        .get(url(&path))
        .bearer_auth(fake.token())
        .send()
        .unwrap();
    assert_eq!(answer.status(), 200);
    let verdict: quasar_client_core::api::generated::Verdict =
        answer.json().expect("a contract Verdict");
    assert_eq!(
        serde_json::to_value(&verdict.verdict).unwrap(),
        json!("nominal")
    );
    assert!(verdict.window.to_ms - verdict.window.from_ms == 300_000);
}

// --- launch scenarios, through core's player -------------------------------------------------

struct Run {
    fake: FakeQuasar,
    player: Player,
    started: Instant,
    /// Every phase the session went through, in order, without repeats.
    phases: Vec<PlaybackPhase>,
    /// Every problem kind seen, in order, without repeats.
    problems: Vec<ProblemKind>,
    /// Added to the player's monotonic clock: lets a test run core's watchdog past a stage
    /// deadline without waiting it out (the fake's own timeline stays on real time).
    skew_ms: u64,
}

fn probe() -> Capabilities {
    Capabilities::macos_videotoolbox(
        "fake-quasar-tests",
        OsInfo {
            name: "macOS".into(),
            version: "26.0".into(),
            arch: "arm64".into(),
        },
        None,
        Measurements::new(Some(5), Some(200_000)),
        Vec::new(),
    )
}

impl Run {
    /// Sign in, report capabilities, load the library, then launch the first app under `scenario`.
    fn launch(scenario: serde_json::Value) -> Run {
        let (mut run, app_id) = Run::signed_in(scenario, |_| {});
        run.dispatch(PlayerAction::Launch {
            app_id,
            profile_id: None,
            microphone: false,
        });
        run
    }

    /// Sign in, report capabilities and load the library under `scenario`, after `before` has
    /// had the fake (a session left live): the run and the first app.
    fn signed_in(
        scenario: serde_json::Value,
        before: impl FnOnce(&FakeQuasar),
    ) -> (Run, uuid::Uuid) {
        let fake = fake();
        fake.set_scenario(&scenario).unwrap();
        before(&fake);
        let player = build_player(
            transport(&fake),
            PlayerSetup {
                server_url: fake.api().to_owned(),
                device_key: Some("fake-quasar-test-device".into()),
                trust: trust(&fake),
                expect_shell_surface: false,
            },
            Box::new(FakeEngine::with_config(FakeEngineConfig::shell(
                Duration::from_millis(40),
            ))),
        );
        let mut run = Run {
            fake,
            player,
            started: Instant::now(),
            phases: Vec::new(),
            problems: Vec::new(),
            skew_ms: 0,
        };
        run.dispatch(PlayerAction::SignIn {
            email: fake_quasar::EMAIL.into(),
            password: fake_quasar::PASSWORD.into(),
        });
        run.dispatch(PlayerAction::ReportCapabilities(Box::new(probe())));
        let state = run.dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
        let LibraryState::Ready { items, .. } = &state.library else {
            panic!("no library: {:?}", state.library);
        };
        let app_id = items[0].id;
        (run, app_id)
    }

    /// The mints the fake answered, by status.
    fn mints(&self) -> Vec<u16> {
        self.fake
            .requests()
            .into_iter()
            .filter(|request| {
                request.method == "POST" && request.path.ends_with("/signaling-token")
            })
            .map(|request| request.status)
            .collect()
    }

    fn dispatch(&mut self, action: PlayerAction) -> PlayerState {
        let state = self.player.dispatch(action);
        self.observe(&state);
        state
    }

    fn observe(&mut self, state: &PlayerState) {
        if let Some(phase) = state.session.as_ref().map(|session| session.phase) {
            if self.phases.last() != Some(&phase) {
                self.phases.push(phase);
            }
        }
        if let Some(kind) = state.problem.as_ref().map(|problem| problem.kind.clone()) {
            if self.problems.last() != Some(&kind) {
                self.problems.push(kind);
            }
        }
    }

    /// Heartbeat every 100 ms of real time until `done` holds, or panic after `limit`.
    fn until(&mut self, limit: Duration, what: &str, done: impl Fn(&Run, &PlayerState) -> bool) {
        let deadline = Instant::now() + limit;
        loop {
            let elapsed = self.started.elapsed().as_millis() as u64 + self.skew_ms;
            let state = self.dispatch(PlayerAction::Synchronize {
                now_monotonic_ms: elapsed,
                now_unix_ms: chrono_now_ms(),
            });
            if done(self, &state) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: phases {:?}, problems {:?}, problem {:?}, requests {:?}",
                self.phases,
                self.problems,
                state.problem,
                self.fake
                    .requests()
                    .iter()
                    .map(|r| format!("{} {} {}", r.method, r.path, r.status))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn launches(&self) -> Vec<u16> {
        self.fake
            .requests()
            .into_iter()
            .filter(|request| request.method == "POST" && request.path == "/v1/sessions")
            .map(|request| request.status)
            .collect()
    }

    fn phase(state: &PlayerState) -> Option<PlaybackPhase> {
        state.session.as_ref().map(|session| session.phase)
    }

    fn stop(&mut self) {
        self.dispatch(PlayerAction::Stop);
        self.until(Duration::from_secs(5), "the session ends", |_, state| {
            matches!(Run::phase(state), None | Some(PlaybackPhase::Stopped))
        });
        assert!(
            self.fake
                .requests()
                .iter()
                .any(|request| request.method == "DELETE"
                    && request.path.starts_with("/v1/sessions/"))
        );
    }
}

fn chrono_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

fn refusal(state: &PlayerState) -> Option<(ProblemKind, Option<LaunchOutcomeKind>, bool)> {
    state.problem.as_ref().map(|problem| {
        (
            problem.kind.clone(),
            problem.launch_refusal,
            problem.retryable,
        )
    })
}

#[test]
fn ok_plays_with_frames_and_ends() {
    let mut run = Run::launch(json!({"launch": "ok"}));
    run.until(Duration::from_secs(10), "playing", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    // Frames keep flowing into stream health.
    run.until(Duration::from_secs(5), "frames", |_, state| {
        state
            .session
            .as_ref()
            .and_then(|session| session.stream_health.present_interval_ms.as_ref())
            .is_some_and(|window| window.samples >= 30)
    });
    assert_eq!(run.launches(), [201]);
    let posted = run
        .fake
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == "/v1/sessions")
        .and_then(|request| request.body)
        .expect("the launch keeps its body in the log");
    assert!(posted["app_id"].is_string(), "{posted}");
    assert!(posted.get("profile_id").is_none(), "Auto sends no profile");
    assert!(run.problems.is_empty(), "{:?}", run.problems);
    run.stop();
}

#[test]
fn capacity_exhausted_then_ok_is_retried_after_the_servers_delay() {
    let mut run = Run::launch(json!({"launch": "capacity_exhausted_then_ok"}));
    run.until(Duration::from_secs(12), "playing", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    assert_eq!(run.launches(), [503, 201]);
    let log = run.fake.requests();
    let at: Vec<u64> = log
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/v1/sessions")
        .map(|request| request.t_ms)
        .collect();
    assert!(at[1] - at[0] >= 1900, "Retry-After: 2 honoured: {at:?}");
    run.stop();
}

#[test]
fn capacity_exhausted_is_retried_on_the_servers_retry_after() {
    // 3 s, which core's own backoff (2 s, then 4 s, each plus or minus 20%) never lands on, so the
    // gaps prove core waited the `Retry-After` it parsed.
    let mut run = Run::launch(json!({"launch": "capacity_exhausted", "retry_after_secs": 3}));
    run.until(Duration::from_secs(12), "a third refusal", |run, _| {
        run.launches().len() >= 3
    });
    assert!(run.launches().iter().all(|status| *status == 503));
    assert!(!run.phases.contains(&PlaybackPhase::Playing));
    let at: Vec<u64> = run
        .fake
        .requests()
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/v1/sessions")
        .map(|request| request.t_ms)
        .collect();
    for gap in at.windows(2).map(|pair| pair[1] - pair[0]) {
        assert!(
            (2900..3500).contains(&gap),
            "Retry-After: 3 honoured: {at:?}"
        );
    }
}

#[test]
fn host_not_ready_is_retried_on_the_clients_backoff() {
    let mut run = Run::launch(json!({"launch": "host_not_ready"}));
    run.until(Duration::from_secs(8), "a second refusal", |run, _| {
        run.launches().len() >= 2
    });
    assert!(run.launches().iter().all(|status| *status == 503));
}

#[test]
fn refusals_the_user_must_see_are_classified() {
    let cases: [(&str, ProblemKind, Option<LaunchOutcomeKind>, bool); 5] = [
        (
            "no_host_available",
            ProblemKind::NoHost,
            Some(LaunchOutcomeKind::NoHostAvailable),
            true,
        ),
        (
            "no_host_available.compat_tool_missing",
            ProblemKind::NoHost,
            Some(LaunchOutcomeKind::CompatToolMissing),
            true,
        ),
        (
            "no_host_available.home_host_unavailable",
            ProblemKind::NoHost,
            Some(LaunchOutcomeKind::HomeHostUnavailable),
            false,
        ),
        (
            "session_quota_exceeded",
            ProblemKind::QuotaExceeded,
            Some(LaunchOutcomeKind::SessionQuotaExceeded),
            true,
        ),
        (
            "home_in_use",
            ProblemKind::SessionInUse,
            Some(LaunchOutcomeKind::HomeInUse),
            false,
        ),
    ];
    for (scenario, kind, outcome, retryable) in cases {
        let mut run = Run::launch(json!({ "launch": scenario }));
        run.until(Duration::from_secs(5), scenario, |_, state| {
            state.problem.is_some()
        });
        let state = run.player.state().clone();
        assert_eq!(
            refusal(&state),
            Some((kind, outcome, retryable)),
            "{scenario}: {:?}",
            state.problem
        );
        if scenario == "home_in_use" {
            let holder = state.problem.as_ref().unwrap().session_id;
            assert!(holder.is_some(), "the holder is named");
        }
        assert_eq!(run.launches().len(), 1, "{scenario}: not retried");
    }
}

#[test]
fn home_in_use_by_a_closing_session_waits_then_plays() {
    let mut run = Run::launch(json!({"launch": "home_in_use_stopping_then_ok"}));
    run.until(Duration::from_secs(12), "playing", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    assert_eq!(run.launches(), [409, 201]);
    run.stop();
}

#[test]
fn client_too_old_is_a_compatibility_problem_with_the_floor() {
    let mut run = Run::launch(json!({"launch": "client_too_old"}));
    run.until(Duration::from_secs(5), "a problem", |_, state| {
        state.problem.is_some()
    });
    let problem = run.player.state().problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::Compatibility);
    assert_eq!(problem.min_client_version.as_deref(), Some("99.0.0"));
}

#[test]
fn an_app_that_quits_early_fails_with_the_servers_words() {
    let mut run = Run::launch(json!({"launch": "app_quit_early", "fail_after_ms": 500}));
    run.until(Duration::from_secs(12), "a failure", |_, state| {
        state.problem.is_some()
    });
    assert!(
        run.phases.contains(&PlaybackPhase::Playing),
        "{:?}",
        run.phases
    );
    let problem = run.player.state().problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::Control);
    assert!(problem.message.contains("closed"), "{}", problem.message);
}

/// The contract: the reaper fails the session with `state_detail: host_lost` (no `failure_code`).
/// Core reports it as a lost host with the server's words, so the shell shows its host-lost card;
/// it does not enter its own host-lost recovery for a session that has already ended.
#[test]
fn a_lost_host_fails_the_session_with_the_servers_words() {
    let mut run = Run::launch(json!({"launch": "host_lost", "fail_after_ms": 500}));
    run.until(Duration::from_secs(12), "a failure", |_, state| {
        state.problem.is_some()
    });
    assert!(
        run.phases.contains(&PlaybackPhase::Playing),
        "{:?}",
        run.phases
    );
    let state = run.player.state().clone();
    let problem = state.problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::HostLost, "{problem:?}");
    assert_eq!(
        problem.message,
        "The host running this session stopped responding."
    );
    assert!(
        problem.launch_failure.is_none(),
        "it had played: {problem:?}"
    );
    let server = problem
        .server_failure
        .as_ref()
        .expect("the server's record");
    assert_eq!(server.failure_code, None, "{problem:?}");
    assert_eq!(server.state_detail.as_deref(), Some("host_lost"));
    assert!(
        !run.phases.contains(&PlaybackPhase::HostLost),
        "no recovery for an ended session: {:?}",
        run.phases
    );
    assert_eq!(
        Run::phase(&state),
        Some(PlaybackPhase::Failed),
        "{:?}",
        run.phases
    );
}

/// Not the contract: `running` with `state_detail: host_lost` first. Core enters its host-lost
/// recovery (`HostLost`), then the session fails.
#[test]
fn tolerance_a_host_lost_while_running_is_host_lost_then_fails() {
    let mut run =
        Run::launch(json!({"launch": "tolerance.host_lost_while_running", "fail_after_ms": 500}));
    run.until(Duration::from_secs(12), "host lost", |run, _| {
        run.problems.contains(&ProblemKind::HostLost)
    });
    assert!(
        run.phases.contains(&PlaybackPhase::Playing),
        "{:?}",
        run.phases
    );
    assert!(
        run.phases.contains(&PlaybackPhase::HostLost),
        "{:?}",
        run.phases
    );
    run.until(Duration::from_secs(12), "the session fails", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Failed)
    });
    let problem = run.player.state().problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::HostLost, "{problem:?}");
}

#[test]
fn a_start_failure_is_a_launch_failure_and_never_plays() {
    let mut run = Run::launch(json!({"launch": "start_failed"}));
    run.until(Duration::from_secs(8), "a failure", |_, state| {
        state.problem.is_some()
    });
    let state = run.player.state().clone();
    let problem = state.problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::Control, "{problem:?}");
    assert!(
        problem.message.contains("could not be started"),
        "{}",
        problem.message
    );
    assert!(!run.phases.contains(&PlaybackPhase::Playing));
    assert_eq!(
        Run::phase(&state),
        Some(PlaybackPhase::Failed),
        "{:?}",
        run.phases
    );
}

/// The host never offers. Core waits on the signaling stage (with its boot grace while the server
/// says `starting`) and, once that deadline passes, fails the launch at the signaling rung. The
/// player's clock is run forward to get there; the fake stays `starting` throughout.
#[test]
fn a_launch_that_stalls_in_starting_fails_at_the_signaling_deadline() {
    let mut run = Run::launch(json!({"launch": "stall_in_starting"}));
    run.until(
        Duration::from_secs(6),
        "waiting on signaling",
        |_, state| {
            state
                .session
                .as_ref()
                .and_then(|session| session.server_state.clone())
                .is_some_and(|state| format!("{state:?}") == "Starting")
                && matches!(
                    Run::phase(state),
                    Some(PlaybackPhase::Connecting | PlaybackPhase::Signaling)
                )
        },
    );
    // Nothing is wrong yet, however long a real host takes inside the budget.
    assert!(run.problems.is_empty(), "{:?}", run.problems);
    for _ in 0..40 {
        run.skew_ms += 10_000;
        run.until(Duration::from_secs(2), "a heartbeat", |_, _| true);
        if run.player.state().problem.is_some() {
            break;
        }
    }
    let state = run.player.state().clone();
    let problem = state.problem.clone().expect("the watchdog fired");
    let failure = problem.launch_failure.clone().expect("a launch failure");
    assert_eq!(failure.stage, LaunchStage::Signaling, "{problem:?}");
    assert!(
        run.skew_ms >= 90_000,
        "not before the boot grace: fired after {} s",
        run.skew_ms / 1000
    );
    assert!(!run.phases.contains(&PlaybackPhase::Playing));
}

/// Every scenario name the README lists is one the fake takes.
#[test]
fn every_scenario_name_is_accepted() {
    let fake = fake();
    for name in fake_quasar::LAUNCH_SCENARIOS {
        fake.set_scenario(&json!({ "launch": name })).unwrap();
    }
    assert!(fake.set_scenario(&json!({"launch": "nope"})).is_err());
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"))
        .expect("the README");
    for name in fake_quasar::LAUNCH_SCENARIOS {
        assert!(readme.contains(&format!("`{name}`")), "README lacks {name}");
    }
}

/// Concurrent display changes to one session all land: each is applied under the one world lock.
#[test]
fn concurrent_session_updates_are_not_lost() {
    let fake = fake();
    let client = raw();
    let url = |path: &str| format!("{}{path}", fake.api());
    let app = fake.app_ids()[0].clone();
    let launched: serde_json::Value = client
        .post(url("/v1/sessions"))
        .bearer_auth(fake.token())
        .body(json!({ "app_id": app }).to_string())
        .send()
        .unwrap()
        .json()
        .unwrap();
    let id = launched["session"]["id"].as_str().unwrap().to_owned();
    // `running` from 1.5 s; a display change needs a running session.
    std::thread::sleep(Duration::from_millis(1700));
    std::thread::scope(|scope| {
        for index in 0..16 {
            let (client, url, id, token) = (&client, &url, &id, fake.token());
            scope.spawn(move || {
                let response = client
                    .patch(url(&format!("/v1/sessions/{id}/display")))
                    .bearer_auth(token)
                    .body(json!({ format!("field_{index}"): index }).to_string())
                    .send()
                    .unwrap();
                assert_eq!(response.status(), 202);
            });
        }
    });
    let session: serde_json::Value = client
        .get(url(&format!("/v1/sessions/{id}")))
        .bearer_auth(fake.token())
        .send()
        .unwrap()
        .json()
        .unwrap();
    for index in 0..16 {
        assert_eq!(
            session["session"]["stream"][format!("field_{index}")],
            json!(index),
            "update {index} lost"
        );
    }
}

#[test]
fn a_logged_launch_body_keeps_only_the_launch_fields() {
    let fake = fake();
    let app = fake.app_ids()[0].clone();
    let answer = raw()
        .post(format!("{}/v1/sessions", fake.api()))
        .bearer_auth(fake.token())
        .json(&json!({
            "app_id": app,
            "profile_id": "crisp-1440p60",
            "stream": {"codec": "h265"},
            "device_key": "secret-device-key",
            "capabilities": {"codecs": ["h264"]}
        }))
        .send()
        .unwrap();
    assert!(answer.status().is_success(), "{}", answer.status());
    let body = fake
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == "/v1/sessions")
        .and_then(|request| request.body)
        .expect("logged");
    assert_eq!(body["profile_id"], json!("crisp-1440p60"));
    assert_eq!(body["stream"], json!({"codec": "h265"}));
    assert!(body.get("device_key").is_none(), "{body}");
    assert!(body.get("capabilities").is_none(), "{body}");
}

/// U8: the HUD's changes are logged with only their contract fields: a display change, a switch
/// of game and the synced presentation, each with its own path's id.
#[test]
fn the_hud_s_changes_are_logged_with_their_contract_fields() {
    let fake = fake();
    let client = raw();
    let url = |path: &str| format!("{}{path}", fake.api());
    let apps = fake.app_ids();
    let launched: serde_json::Value = client
        .post(url("/v1/sessions"))
        .bearer_auth(fake.token())
        .body(json!({ "app_id": apps[0] }).to_string())
        .send()
        .unwrap()
        .json()
        .unwrap();
    let id = launched["session"]["id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(1700));
    let display = client
        .patch(url(&format!("/v1/sessions/{id}/display")))
        .bearer_auth(fake.token())
        .json(&json!({"render_width": 1600, "render_height": 900, "secret": "x"}))
        .send()
        .unwrap();
    assert_eq!(display.status(), 202);
    let swap = client
        .post(url(&format!("/v1/sessions/{id}/swap")))
        .bearer_auth(fake.token())
        .json(&json!({"app_id": apps[1]}))
        .send()
        .unwrap();
    assert_eq!(swap.status(), 202);
    let prefs = client
        .patch(url("/v1/me/ui-preferences"))
        .bearer_auth(fake.token())
        .json(&json!({"session_overlay": {"strip_position": "left"}}))
        .send()
        .unwrap();
    assert_eq!(prefs.status(), 200);
    let merged: quasar_client_core::api::generated::UiPreferences =
        prefs.json().expect("a contract UIPreferences");
    assert!(merged.session_overlay.is_some());
    let logged = |method: &str, suffix: &str| {
        fake.requests()
            .into_iter()
            .find(|request| request.method == method && request.path.ends_with(suffix))
            .and_then(|request| request.body)
            .unwrap_or_else(|| panic!("{method} {suffix} not logged with a body"))
    };
    assert_eq!(
        logged("PATCH", "/display"),
        json!({"render_width": 1600, "render_height": 900})
    );
    assert_eq!(logged("POST", "/swap"), json!({"app_id": apps[1]}));
    assert_eq!(
        logged("PATCH", "/v1/me/ui-preferences"),
        json!({"session_overlay": {"strip_position": "left"}})
    );
}

/// An in-place swap keeps the encode tail (`signaling.md`, P2-02): the session's `stream` is the
/// launch's, whatever the new app's defaults. Big Picture streams at 60; Rally Forever's default
/// is 120, and the swapped session still reports 60 (#107: the HUD's retry read 120 here).
#[test]
fn a_swap_keeps_the_launch_s_stream() {
    const BIG_PICTURE: &str = "a0000000-0000-4000-8000-000000000014";
    const RALLY_FOREVER: &str = "a0000000-0000-4000-8000-000000000001";
    let fake = fake();
    let client = raw();
    let url = |path: &str| format!("{}{path}", fake.api());
    let launched: serde_json::Value = client
        .post(url("/v1/sessions"))
        .bearer_auth(fake.token())
        .json(&json!({ "app_id": BIG_PICTURE }))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let stream = launched["session"]["stream"].clone();
    assert_eq!(stream["fps"], json!(60), "{launched}");
    let id = launched["session"]["id"].as_str().unwrap().to_owned();
    let session = || -> serde_json::Value {
        client
            .get(url(&format!("/v1/sessions/{id}")))
            .bearer_auth(fake.token())
            .send()
            .unwrap()
            .json::<serde_json::Value>()
            .unwrap()["session"]
            .clone()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while session()["state"] != json!("running") {
        assert!(Instant::now() < deadline, "never running: {}", session());
        std::thread::sleep(Duration::from_millis(100));
    }
    let swap = client
        .post(url(&format!("/v1/sessions/{id}/swap")))
        .bearer_auth(fake.token())
        .json(&json!({ "app_id": RALLY_FOREVER }))
        .send()
        .unwrap();
    assert_eq!(swap.status(), 202);
    std::thread::sleep(Duration::from_millis(1200));
    let swapped = session();
    assert_eq!(swapped["app_id"], json!(RALLY_FOREVER), "{swapped}");
    // The whole stream, codec included, is the launch's.
    assert_eq!(swapped["stream"], stream, "{swapped}");
}

// --- the Account page (U10) ---------------------------------------------------------------------

const CURRENT_DEVICE: &str = "d0000000-0000-4000-8000-000000000003";
const LIVING_ROOM: &str = "d0000000-0000-4000-8000-000000000001";
const BROWSER: &str = "d0000000-0000-4000-8000-000000000002";

fn authed(
    fake: &FakeQuasar,
    method: reqwest::Method,
    path: &str,
) -> reqwest::blocking::RequestBuilder {
    raw()
        .request(method, format!("{}{path}", fake.api()))
        .bearer_auth(fake.token())
}

fn get_json(fake: &FakeQuasar, path: &str) -> (u16, serde_json::Value) {
    let response = authed(fake, reqwest::Method::GET, path).send().unwrap();
    (
        response.status().as_u16(),
        response.json().unwrap_or(serde_json::Value::Null),
    )
}

fn change_password(fake: &FakeQuasar, current: &str, new: &str) -> (u16, serde_json::Value) {
    let response = authed(fake, reqwest::Method::POST, "/v1/me/password")
        .json(&json!({"current_password": current, "new_password": new}))
        .send()
        .unwrap();
    (
        response.status().as_u16(),
        response.json().unwrap_or(serde_json::Value::Null),
    )
}

fn set_scenario(fake: &FakeQuasar, body: &serde_json::Value) -> reqwest::blocking::Response {
    raw()
        .post(format!("{}/__fake/scenario", fake.api()))
        .header("X-Fake", "1")
        .json(body)
        .send()
        .unwrap()
}

#[test]
fn storage_lists_the_apps_with_their_sizes_and_one_never_used() {
    let fake = fake();
    let (status, body) = get_json(&fake, "/v1/me/storage");
    assert_eq!(status, 200);
    let items = body["items"].as_array().unwrap();
    assert!(items.len() >= 3, "{body}");
    let apps = fake.app_ids();
    assert!(items
        .iter()
        .all(|item| apps.contains(&item["app_id"].as_str().unwrap().to_owned())));
    assert!(items.iter().any(|item| item["last_used_at"].is_null()));
    let sizes: std::collections::BTreeSet<u64> = items
        .iter()
        .map(|item| item["bytes_used"].as_u64().unwrap())
        .collect();
    assert_eq!(sizes.len(), items.len(), "different sizes");
    let unauthorized = raw()
        .get(format!("{}/v1/me/storage", fake.api()))
        .send()
        .unwrap();
    assert_eq!(unauthorized.status(), 401);
}

/// #188: /play plays with the token the React page signed in with (`photon-web/src/seed.rs` reads
/// it from the shared browser storage), so signing out of /play signs the React page out: the
/// server refuses that token from then on. `web/routes.test.mjs` pins the storage half.
#[test]
fn signing_out_of_play_revokes_the_token_it_shares_with_the_web_app() {
    let fake = fake();
    let client = || {
        Client::new(
            transport(&fake),
            ClientConfig::new(),
            CredentialTransport::from_base_url(fake.api()),
        )
    };
    // The React page signs in and keeps the token in the browser's storage.
    let mut web_app = client();
    let token = web_app
        .login(fake_quasar::EMAIL, fake_quasar::PASSWORD)
        .expect("the web app signs in")
        .access_token;
    let me = |token: &str| {
        raw()
            .get(format!("{}/v1/me", fake.api()))
            .bearer_auth(token)
            .send()
            .unwrap()
            .status()
    };
    // /play restores that token: no sign-in of its own.
    let mut play = build_player(
        transport(&fake),
        PlayerSetup {
            server_url: fake.api().to_owned(),
            device_key: Some("fake-quasar-play-test".into()),
            trust: trust(&fake),
            expect_shell_surface: false,
        },
        Box::new(FakeEngine::with_config(FakeEngineConfig::shell(
            Duration::from_millis(40),
        ))),
    );
    let state = play.dispatch(PlayerAction::RestoreSession {
        access_token: token.clone(),
        expires_at_unix_ms: None,
    });
    assert!(state.authentication.account().is_some(), "{state:?}");
    assert_eq!(me(&token), 200);

    let state = play.dispatch(PlayerAction::SignOut);
    assert!(state.authentication.account().is_none());
    assert!(play.session_token().is_none(), "/play holds no token");
    assert_eq!(me(&token), 401, "the shared token is revoked");
    assert!(web_app.me().is_err(), "so the web app's next request fails");
    // Signing out again with the dead token (the React page's own sign-out) is no error.
    let again = raw()
        .post(format!("{}/v1/auth/logout", fake.api()))
        .bearer_auth(&token)
        .send()
        .unwrap();
    assert_eq!(again.status(), 204);
}

#[test]
fn a_password_change_checks_both_passwords_rotates_and_revokes_every_token() {
    let fake = fake();
    // A wrong current password is `invalid_credentials`, and nothing changes.
    let (status, body) = change_password(&fake, "not-the-password", "a-new-long-password");
    assert_eq!(
        (status, &body["error"]["code"]),
        (401, &json!("invalid_credentials"))
    );
    // A new one under 12 characters is `validation_failed`.
    let (status, body) = change_password(&fake, fake_quasar::PASSWORD, "elevenchars");
    assert_eq!(
        (status, &body["error"]["code"]),
        (400, &json!("validation_failed"))
    );
    let (status, _) = change_password(&fake, fake_quasar::PASSWORD, "twelve chars");
    assert_eq!(status, 204, "twelve characters is enough");
    // Every token is revoked.
    assert_eq!(get_json(&fake, "/v1/me").0, 401);
    assert_eq!(get_json(&fake, "/v1/me/storage").0, 401);
    // The old password no longer signs in; the new one does, and gets a working token.
    let login = |password: &str| {
        raw()
            .post(format!("{}/v1/auth/login", fake.api()))
            .json(&json!({"email": fake_quasar::EMAIL, "password": password}))
            .send()
            .unwrap()
            .status()
    };
    assert_eq!(login(fake_quasar::PASSWORD), 401);
    assert_eq!(login("twelve chars"), 200);
    assert_eq!(get_json(&fake, "/v1/me").0, 200);
    // The old password is not the current one any more.
    let (status, _) = change_password(&fake, fake_quasar::PASSWORD, "another long one");
    assert_eq!(status, 401);
}

#[test]
fn a_password_change_is_logged_by_path_only() {
    let fake = fake();
    let (current, new) = (fake_quasar::PASSWORD, "brand-new-secret-phrase");
    assert_eq!(change_password(&fake, current, new).0, 204);
    assert_eq!(change_password(&fake, "wrong-current-secret", new).0, 401);
    let log = fake.requests();
    let changes: Vec<_> = log
        .iter()
        .filter(|request| request.path == "/v1/me/password")
        .collect();
    assert_eq!(changes.len(), 2);
    assert!(changes.iter().all(|request| request.body.is_none()));
    assert_eq!(changes[0].status, 204);
    // Nothing in the log, in memory or as the control API serves it, carries a password.
    let served = raw()
        .get(format!("{}/__fake/requests", fake.api()))
        .header("X-Fake", "1")
        .send()
        .unwrap()
        .text()
        .unwrap();
    let in_memory = format!("{log:?}");
    for text in [&served, &in_memory] {
        for secret in [current, new, "wrong-current-secret"] {
            assert!(!text.contains(secret), "{secret} in the log");
        }
    }
}

#[test]
fn the_devices_include_this_mac_and_a_device_in_a_session() {
    let fake = fake();
    let (status, body) = get_json(&fake, "/v1/me/devices");
    assert_eq!(status, 200);
    let devices = body["devices"].as_array().unwrap();
    let current: Vec<_> = devices
        .iter()
        .filter(|device| device["current"] == json!(true))
        .collect();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["id"], json!(CURRENT_DEVICE));
    assert_eq!(current[0]["name"], json!("This Mac (made up)"));
    assert!(devices
        .iter()
        .any(|device| device["active_session_id"].is_string()));
}

#[test]
fn a_device_is_renamed_and_trusted_and_the_change_is_logged_with_its_fields() {
    let fake = fake();
    let path = format!("/v1/me/devices/{LIVING_ROOM}");
    let response = authed(&fake, reqwest::Method::PATCH, &path)
        .json(&json!({"name": "Den Mac", "trusted": false, "device_key": "x"}))
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    let device: quasar_client_core::api::generated::Device = response.json().expect("a Device");
    assert_eq!(device.name.as_deref(), Some("Den Mac"));
    assert_eq!(device.trusted, Some(false));
    // Either field alone leaves the other.
    let response = authed(&fake, reqwest::Method::PATCH, &path)
        .json(&json!({"trusted": true}))
        .send()
        .unwrap();
    let device: serde_json::Value = response.json().unwrap();
    assert_eq!(
        (&device["name"], &device["trusted"]),
        (&json!("Den Mac"), &json!(true))
    );
    let (_, listed) = get_json(&fake, "/v1/me/devices");
    assert!(listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|device| device["name"] == json!("Den Mac")));
    let logged: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|request| request.method == "PATCH")
        .filter_map(|request| request.body)
        .collect();
    assert_eq!(
        logged,
        [
            json!({"name": "Den Mac", "trusted": false}),
            json!({"trusted": true})
        ]
    );
    let unknown = authed(
        &fake,
        reqwest::Method::PATCH,
        "/v1/me/devices/d0000000-0000-4000-8000-0000000000ff",
    )
    .json(&json!({"name": "x"}))
    .send()
    .unwrap();
    assert_eq!(unknown.status(), 404);
    let wrong_type = authed(&fake, reqwest::Method::PATCH, &path)
        .json(&json!({"trusted": "yes"}))
        .send()
        .unwrap();
    assert_eq!(wrong_type.status(), 400);
}

#[test]
fn a_revoked_device_is_gone_and_revoking_this_one_expires_the_token() {
    let fake = fake();
    let delete = |id: &str| {
        authed(
            &fake,
            reqwest::Method::DELETE,
            &format!("/v1/me/devices/{id}"),
        )
        .send()
        .unwrap()
    };
    assert_eq!(delete(BROWSER).status(), 204);
    assert_eq!(
        get_json(&fake, "/v1/me").0,
        200,
        "another device's token is not ours"
    );
    let (_, listed) = get_json(&fake, "/v1/me/devices");
    assert!(listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .all(|device| device["id"] != json!(BROWSER)));
    let unknown = delete("d0000000-0000-4000-8000-0000000000ff");
    assert_eq!(unknown.status(), 404);
    let body: serde_json::Value = unknown.json().unwrap();
    assert_eq!(body["error"]["code"], json!("not_found"));
    // Deleting is in the log by path.
    assert!(fake
        .requests()
        .iter()
        .any(|request| request.method == "DELETE"
            && request.path == format!("/v1/me/devices/{BROWSER}")
            && request.status == 204
            && request.body.is_none()));
    // This device: `204`, then this token is dead.
    assert_eq!(delete(CURRENT_DEVICE).status(), 204);
    assert_eq!(get_json(&fake, "/v1/me").0, 401);
    assert_eq!(get_json(&fake, "/v1/me/devices").0, 401);
}

#[test]
fn region_and_input_changes_are_logged_with_their_fields_only() {
    let fake = fake();
    let response = authed(&fake, reqwest::Method::PATCH, "/v1/me/region-input")
        .json(&json!({
            "region": {"language": "fr-FR"},
            "input": {"raw_mouse": false},
            "extra": "dropped"
        }))
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = fake
        .requests()
        .into_iter()
        .find(|request| request.path == "/v1/me/region-input")
        .and_then(|request| request.body)
        .expect("logged with a body");
    assert_eq!(
        body,
        json!({"region": {"language": "fr-FR"}, "input": {"raw_mouse": false}})
    );
}

#[test]
fn the_account_scenario_fails_preference_writes_and_the_device_list() {
    let fake = fake();
    let patch = |path: &str, body: serde_json::Value| {
        authed(&fake, reqwest::Method::PATCH, path)
            .json(&body)
            .send()
            .unwrap()
    };
    let before: serde_json::Value = get_json(&fake, "/v1/me/ui-preferences").1;

    let answer: serde_json::Value = set_scenario(&fake, &json!({"account": "preferences_fail"}))
        .json()
        .unwrap();
    assert_eq!(answer["scenario"]["account"], json!("preferences_fail"));
    for (path, body) in [
        (
            "/v1/me/ui-preferences",
            json!({"session_overlay": {"strip_position": "left"}}),
        ),
        (
            "/v1/me/region-input",
            json!({"region": {"language": "fr-FR"}}),
        ),
        ("/v1/me/profile-preferences", json!({"steam_dialogs": true})),
    ] {
        let response = patch(path, body);
        assert_eq!(response.status(), 500, "{path}");
        let body: serde_json::Value = response.json().unwrap();
        assert_eq!(body["error"]["code"], json!("internal"), "{path}");
    }
    // Reads still work, nothing was stored, and the device list is fine.
    assert_eq!(get_json(&fake, "/v1/me/ui-preferences").1, before);
    assert_eq!(
        get_json(&fake, "/v1/me/region-input").1["region"]["language"],
        json!("en-US")
    );
    assert_eq!(get_json(&fake, "/v1/me/devices").0, 200);

    // A launch scenario posted alone (what the e2e plans do) leaves the account failure in force,
    // and `GET` reports both.
    assert_eq!(
        set_scenario(&fake, &json!({"launch": "host_lost"})).status(),
        200
    );
    let reported: serde_json::Value = raw()
        .get(format!("{}/__fake/scenario", fake.api()))
        .header("X-Fake", "1")
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(reported["scenario"]["launch"], json!("host_lost"));
    assert_eq!(reported["scenario"]["account"], json!("preferences_fail"));
    assert_eq!(patch("/v1/me/ui-preferences", json!({})).status(), 500);

    // devices_fail replaces it: the list is `500`, the writes work again.
    set_scenario(&fake, &json!({"account": "devices_fail"}));
    assert_eq!(get_json(&fake, "/v1/me/devices").0, 500);
    assert_eq!(patch("/v1/me/ui-preferences", json!({})).status(), 200);

    // Naming no failure (`null`) clears it; an unknown one is refused and changes nothing.
    assert_eq!(
        set_scenario(&fake, &json!({"account": "nonsense"})).status(),
        400
    );
    assert_eq!(get_json(&fake, "/v1/me/devices").0, 500);
    let cleared: serde_json::Value = set_scenario(&fake, &json!({"account": null}))
        .json()
        .unwrap();
    assert_eq!(cleared["scenario"]["account"], json!(null));
    assert_eq!(get_json(&fake, "/v1/me/devices").0, 200);
}

#[path = "server/loader.rs"]
mod loader;

// --- the session lifecycle (U9), through core's player -------------------------------------------

/// Another device takes the session (`4410` from the fake engine): core ends it here as taken
/// over, not failed; a resume (Take back) mints a fresh token and plays again.
#[test]
fn a_takeover_ends_it_here_and_taking_it_back_plays_again() {
    let mut run = Run::launch(json!({"launch": "taken_over", "fail_after_ms": 300}));
    run.until(Duration::from_secs(12), "taken over", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::TakenOver)
    });
    assert!(
        run.phases.contains(&PlaybackPhase::Playing),
        "{:?}",
        run.phases
    );
    let state = run.player.state().clone();
    assert_eq!(state.problem.as_ref().unwrap().kind, ProblemKind::TakenOver);
    let session_id = state.session.as_ref().and_then(|s| s.id).unwrap();
    // The session is still live on the server (the other device has it).
    let listed = run.dispatch(PlayerAction::DiscoverSessions);
    assert!(listed.resumable_sessions.iter().any(|s| s.id == session_id));
    run.dispatch(PlayerAction::ReattachTo(session_id));
    run.until(Duration::from_secs(12), "playing again", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    assert_eq!(run.mints(), [201]);
    run.stop();
}

/// The socket drops with the media path intact; the host agent is reconnecting (`503
/// agent_not_connected`) for a while, then the mint answers and the stream carries on.
#[test]
fn a_drop_within_the_grace_is_rejoined_in_place() {
    let mut run = Run::launch(json!({
        "launch": "rejoin_in_grace", "fail_after_ms": 300, "rejoin_after_ms": 1500
    }));
    run.until(Duration::from_secs(12), "rejoining", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Reattaching)
    });
    run.until(Duration::from_secs(15), "playing again", |run, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing) && run.mints().contains(&201)
    });
    let mints = run.mints();
    assert!(
        mints.contains(&503),
        "the agent was reconnecting: {mints:?}"
    );
    assert_eq!(mints.last(), Some(&201));
    run.stop();
}

/// The agent's grace runs out while the client rejoins: the mint answers `409`, and the session
/// ends here (no two-minute wait for a refusal no retry can change).
#[test]
fn a_drop_past_the_grace_ends_the_session() {
    let mut run = Run::launch(json!({
        "launch": "rejoin_grace_expired", "fail_after_ms": 300, "rejoin_after_ms": 1000
    }));
    run.until(Duration::from_secs(12), "rejoining", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Reattaching)
    });
    run.until(Duration::from_secs(15), "the session ends", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Failed)
    });
    assert_eq!(run.mints().last(), Some(&409));
    assert!(run.player.state().problem.is_some());
}

/// A session left running is found by `GET /v1/sessions` and resumed with a fresh token, with no
/// second launch; one whose grace ran out is refused and ends.
#[test]
fn a_session_left_running_is_resumed_and_one_past_its_grace_is_refused() {
    let mut left = None;
    let (mut run, app_id) = Run::signed_in(json!({"launch": "ok"}), |fake| {
        let app = uuid::Uuid::parse_str(&fake.app_ids()[0]).unwrap();
        left = Some(fake.add_live_session(app, Duration::from_secs(60), false));
    });
    let left = left.unwrap();
    let state = run.dispatch(PlayerAction::DiscoverSessions);
    let found = state
        .resumable_sessions
        .iter()
        .find(|s| s.id == left)
        .expect("the session left running is offered");
    assert_eq!(found.app_id, app_id);
    assert!(found.started_at_unix_ms.is_some());
    run.dispatch(PlayerAction::ReattachTo(left));
    run.until(Duration::from_secs(12), "playing", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    assert!(run.launches().is_empty(), "no second launch");
    assert_eq!(run.mints(), [201]);
    run.stop();

    let mut expired = None;
    let (mut run, _) = Run::signed_in(json!({"launch": "ok"}), |fake| {
        let app = uuid::Uuid::parse_str(&fake.app_ids()[0]).unwrap();
        expired = Some(fake.add_live_session(app, Duration::from_secs(60), true));
    });
    let expired = expired.unwrap();
    run.dispatch(PlayerAction::DiscoverSessions);
    let state = run.dispatch(PlayerAction::ReattachTo(expired));
    assert_eq!(run.mints(), [409]);
    assert!(state.problem.is_some(), "{:?}", state.problem);
    assert!(!run.phases.contains(&PlaybackPhase::Playing));
    // Over now: no longer offered.
    let state = run.dispatch(PlayerAction::DiscoverSessions);
    assert!(!state.resumable_sessions.iter().any(|s| s.id == expired));
}

/// U12: a launch that asks for a microphone (`mic: true`) is granted one (`stream.mic`), in the
/// contract's `LaunchResponse` shape; one that does not ask is not.
#[test]
fn a_launch_asking_for_a_microphone_is_granted_one() {
    let fake = fake();
    let client = raw();
    let launch = |body: serde_json::Value| -> quasar_client_core::api::generated::LaunchResponse {
        client
            .post(format!("{}/v1/sessions", fake.api()))
            .bearer_auth(fake.token())
            .body(body.to_string())
            .send()
            .unwrap()
            .json()
            .expect("a contract LaunchResponse")
    };
    let app = fake.app_ids()[0].clone();
    let with = launch(json!({ "app_id": app, "mic": true }));
    assert_eq!(with.session.stream.mic, Some(true));
    let without = launch(json!({ "app_id": app }));
    assert_ne!(without.session.stream.mic, Some(true));
}

/// Phase 2 telemetry parity: a played session posts its stats every 5 s, its trace events on the
/// same cadence and its tail at the stop, and every post is contract-shaped
/// (`fake_quasar::telemetry`).
#[test]
fn a_played_session_posts_contract_shaped_telemetry_every_five_seconds() {
    use quasar_client_core::player::PresentationContext;
    let mut run = Run::launch(json!({"launch": "ok"}));
    run.until(Duration::from_secs(10), "playing", |_, state| {
        Run::phase(state) == Some(PlaybackPhase::Playing)
    });
    run.dispatch(PlayerAction::SetPresentationContext(PresentationContext {
        hidden: false,
        display_refresh_hz: Some(120.0),
    }));
    // Two stats posts are at least five seconds apart: wait for the third.
    run.until(Duration::from_secs(20), "three stats posts", |run, _| {
        run.fake.telemetry()["stats"].as_array().unwrap().len() >= 3
    });
    run.dispatch(PlayerAction::SetPresentationContext(PresentationContext {
        hidden: true,
        display_refresh_hz: Some(120.0),
    }));
    run.stop();

    let telemetry = run.fake.telemetry();
    assert_eq!(
        telemetry["violations"],
        json!([]),
        "every post is contract-shaped"
    );
    let stats = telemetry["stats"].as_array().unwrap();
    let times: Vec<u64> = stats
        .iter()
        .map(|post| post["t_ms"].as_u64().unwrap())
        .collect();
    // The cadence: a post every 5 s, on the player's heartbeat (100 ms here). The last post is
    // the stop's forced flush.
    for pair in times[..times.len() - 1].windows(2) {
        let gap = pair[1] - pair[0];
        assert!(
            (4_800..=5_600).contains(&gap),
            "posts {gap} ms apart: {times:?}"
        );
    }
    for post in stats {
        assert!(post["samples"].as_u64().unwrap() >= 1);
        for class in post["client_health"].as_array().unwrap() {
            assert!(class.is_string(), "every sample says its health: {post}");
        }
    }
    let keys: Vec<&str> = stats[1]["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| key.as_str().unwrap())
        .collect();
    for key in [
        "fps",
        "is_hidden",
        "display_refresh_hz",
        "present_fps_median",
    ] {
        assert!(keys.contains(&key), "{key} missing from {keys:?}");
    }
    let types: Vec<&str> = telemetry["events"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|post| post["types"].as_array().unwrap().iter())
        .map(|kind| kind.as_str().unwrap())
        .collect();
    assert_eq!(types.first(), Some(&"webrtc.state_changed"), "{types:?}");
    assert!(types.contains(&"client.visibility_changed"), "{types:?}");
}

#[test]
fn home_layout_defaults_to_404_and_serves_custom_scenario() {
    use quasar_client_core::api::HomeLayout as WireHomeLayout;
    use quasar_client_core::control::ApiError;
    use quasar_client_core::player::{HomeLayoutState, HomeSection, HomeSectionKind};

    let fake = fake();
    let mut client = Client::new(
        transport(&fake),
        ClientConfig::new(),
        CredentialTransport::from_base_url(fake.api()),
    );
    client
        .login(fake_quasar::EMAIL, fake_quasar::PASSWORD)
        .expect("sign-in");

    // Default: 404 (older server), so every existing e2e and snapshot path stays unchanged.
    assert_eq!(client.home_layout().unwrap_err(), ApiError::NotFound);

    // Player publishes Unavailable on default 404.
    let mut player = build_player(
        transport(&fake),
        PlayerSetup {
            server_url: fake.api().to_owned(),
            device_key: Some("fake-quasar-home-layout-test".into()),
            trust: trust(&fake),
            expect_shell_surface: false,
        },
        Box::new(FakeEngine::with_config(FakeEngineConfig::shell(
            Duration::from_millis(40),
        ))),
    );
    player.dispatch(PlayerAction::RestoreSession {
        access_token: fake.token().to_owned(),
        expires_at_unix_ms: None,
    });
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Unavailable);
    assert!(state.problem.is_none());

    // Invalid scenario name is refused with 400.
    assert!(fake
        .set_scenario(&json!({"home_layout": "not_a_layout"}))
        .is_err());

    // Custom scenario: custom order, custom titles, disabled section, unknown kind.
    fake.set_scenario(&json!({"home_layout": "custom"}))
        .expect("enable custom home_layout");
    let raw = client.home_layout().expect("200 layout");
    let wire: WireHomeLayout =
        serde_json::from_value(raw.clone()).expect("conforms to generated HomeLayout");
    assert_eq!(wire.source.to_string(), "admin");
    assert_eq!(wire.sections.len(), 4);
    assert_eq!(wire.sections[0].kind, "favourites");
    assert_eq!(*wire.sections[0].title, "Pinned favourites");
    assert_eq!(wire.sections[1].kind, "jump_back_in");
    assert!(!wire.sections[1].enabled);
    assert_eq!(wire.sections[2].kind, "curated_collection");
    assert_eq!(wire.sections[3].kind, "highlights");
    assert_eq!(*wire.sections[3].title, "Staff picks");

    // Player parses leniently: unknown kind skipped, known sections kept in server order.
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(
        state.home_layout,
        HomeLayoutState::Ready(vec![
            HomeSection {
                id: "pinned_favs".into(),
                kind: HomeSectionKind::Favourites,
                title: "Pinned favourites".into(),
                enabled: true,
            },
            HomeSection {
                id: "disabled_recent".into(),
                kind: HomeSectionKind::JumpBackIn,
                title: "Hidden recent".into(),
                enabled: false,
            },
            HomeSection {
                id: "featured_picks".into(),
                kind: HomeSectionKind::Highlights,
                title: "Staff picks".into(),
                enabled: true,
            },
        ])
    );

    // Clearing back to null restores the 404 default.
    fake.set_scenario(&json!({"home_layout": null}))
        .expect("clear home_layout");
    assert_eq!(client.home_layout().unwrap_err(), ApiError::NotFound);
}
