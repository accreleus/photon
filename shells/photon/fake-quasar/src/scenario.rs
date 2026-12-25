//! The launch scenarios and the fake's live state: sessions, favourites, preferences, the log.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;
use uuid::Uuid;

use crate::{Fixtures, LoggedRequest};

/// Every launch scenario, by the name `POST /__fake/scenario` takes.
pub const LAUNCH_SCENARIOS: &[&str] = &[
    "ok",
    "capacity_exhausted_then_ok",
    "capacity_exhausted",
    "no_host_available",
    "no_host_available.compat_tool_missing",
    "no_host_available.home_host_unavailable",
    "host_not_ready",
    "session_quota_exceeded",
    "home_in_use",
    "home_in_use_stopping_then_ok",
    "client_too_old",
    "app_quit_early",
    "host_lost",
    "tolerance.host_lost_while_running",
    "start_failed",
    "stall_in_starting",
    "slow_steps",
    "paced_steps",
    "stall_after_signaling",
    "stall_after_pc",
    "app_booting",
    "app_never_presented",
    "taken_over",
    "rejoin_in_grace",
    "rejoin_grace_expired",
    "pyrowave",
    "pyrowave_pin_mismatch",
];

/// Every account failure, by the name the `account` key of `POST /__fake/scenario` takes.
pub const ACCOUNT_SCENARIOS: &[&str] = &["preferences_fail", "devices_fail"];

/// Every named Home layout scenario the `home_layout` key of `POST /__fake/scenario` takes.
pub const HOME_LAYOUT_SCENARIOS: &[&str] = &["custom"];

/// What `GET /v1/me/home` answers (amendment 101). Default is [`HomeLayoutScenario::NotFound`]
/// (`404`, as an older server answers), so every existing e2e and snapshot path stays unchanged.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum HomeLayoutScenario {
    #[default]
    NotFound,
    /// A custom server layout exercising custom order (`favourites` then `highlights`), custom
    /// titles, one disabled section (`jump_back_in`) and one unknown kind (`curated_collection`).
    Custom,
    /// An explicit layout JSON body supplied directly via `POST /__fake/scenario`.
    Body(Value),
}

impl HomeLayoutScenario {
    /// The `home_layout` key of a scenario body: `None` when absent (leave unchanged);
    /// `Some(NotFound)` for `null` or `"none"`; `Some(Custom)` for `"custom"`; `Some(Body)` for an
    /// explicit JSON object.
    pub fn from_body(body: &Value) -> Result<Option<HomeLayoutScenario>, String> {
        let Some(value) = body.get("home_layout") else {
            return Ok(None);
        };
        match value {
            Value::Null => Ok(Some(HomeLayoutScenario::NotFound)),
            Value::String(name) => match name.as_str() {
                "none" => Ok(Some(HomeLayoutScenario::NotFound)),
                "custom" => Ok(Some(HomeLayoutScenario::Custom)),
                other => Err(format!(
                    "unknown home_layout scenario `{other}`; one of: none, {}",
                    HOME_LAYOUT_SCENARIOS.join(", ")
                )),
            },
            Value::Object(_) => Ok(Some(HomeLayoutScenario::Body(value.clone()))),
            _ => Err("home_layout must be a string, an object, or null".to_owned()),
        }
    }

    /// The `200` JSON body to serve for `GET /v1/me/home`, or `None` for `404`.
    pub fn body(&self) -> Option<Value> {
        match self {
            HomeLayoutScenario::NotFound => None,
            HomeLayoutScenario::Custom => Some(Self::custom_body()),
            HomeLayoutScenario::Body(body) => Some(body.clone()),
        }
    }

    pub fn custom_body() -> Value {
        serde_json::json!({
            "source": "admin",
            "sections": [
                {
                    "id": "pinned_favs",
                    "kind": "favourites",
                    "title": "Pinned favourites",
                    "enabled": true,
                    "params": {}
                },
                {
                    "id": "disabled_recent",
                    "kind": "jump_back_in",
                    "title": "Hidden recent",
                    "enabled": false,
                    "params": {}
                },
                {
                    "id": "future_curated",
                    "kind": "curated_collection",
                    "title": "Curated",
                    "enabled": true,
                    "params": { "limit": 5 }
                },
                {
                    "id": "featured_picks",
                    "kind": "highlights",
                    "title": "Staff picks",
                    "enabled": true,
                    "params": {}
                }
            ]
        })
    }

    pub fn reported(&self) -> Value {
        match self {
            HomeLayoutScenario::NotFound => Value::Null,
            HomeLayoutScenario::Custom => Value::from("custom"),
            HomeLayoutScenario::Body(body) => body.clone(),
        }
    }
}

/// What the account writes and the device list do, beside the launch scenario. Not part of
/// [`Scenario`]: a launch scenario set without an `account` key leaves it as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountFailure {
    #[default]
    None,
    /// Every `PATCH` of `/v1/me/ui-preferences`, `/v1/me/region-input` and
    /// `/v1/me/profile-preferences` is `500 internal`, and nothing is stored.
    PreferencesFail,
    /// `GET /v1/me/devices` is `500 internal`.
    DevicesFail,
}

impl AccountFailure {
    /// The `account` key of a scenario body: `None` when the body has none (leave the failure in
    /// force); `Some(AccountFailure::None)` for `null` or `"none"` (clear it).
    pub fn from_body(body: &Value) -> Result<Option<AccountFailure>, String> {
        let Some(value) = body.get("account") else {
            return Ok(None);
        };
        match value {
            Value::Null => Ok(Some(AccountFailure::None)),
            Value::String(name) => match name.as_str() {
                "none" => Ok(Some(AccountFailure::None)),
                "preferences_fail" => Ok(Some(AccountFailure::PreferencesFail)),
                "devices_fail" => Ok(Some(AccountFailure::DevicesFail)),
                other => Err(format!(
                    "unknown account scenario `{other}`; one of: {}",
                    ACCOUNT_SCENARIOS.join(", ")
                )),
            },
            _ => Err("account must be a string or null".to_owned()),
        }
    }

    pub fn name(self) -> Value {
        match self {
            AccountFailure::None => Value::Null,
            AccountFailure::PreferencesFail => Value::from("preferences_fail"),
            AccountFailure::DevicesFail => Value::from("devices_fail"),
        }
    }
}

/// What `POST /v1/sessions` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// Created; pending, assigned, starting, running over about 1.5 s.
    Ok,
    /// The first launch after the scenario is set is `503 capacity_exhausted` with
    /// `Retry-After: 2`; the next is [`Launch::Ok`].
    CapacityExhaustedThenOk,
    CapacityExhausted,
    /// `503 no_host_available` with this `reason`.
    NoHostAvailable(Option<&'static str>),
    HostNotReady,
    SessionQuotaExceeded,
    /// `409 home_in_use` naming a running session of another app, reason `steam_game_running`.
    HomeInUse,
    /// The first launch is `409 home_in_use` naming a session that is `stopping`, with no reason;
    /// the next is [`Launch::Ok`].
    HomeInUseStoppingThenOk,
    /// `426 client_too_old`.
    ClientTooOld,
    /// Runs, then `failed` with the server's words (`app_exited_early`).
    AppQuitEarly,
    /// Runs, then `failed` with `state_detail: host_lost`: what the offline reaper does
    /// (`protocol/schema.md`, P3-01).
    HostLost,
    /// Not the contract: a core-tolerance case. Runs, then reports `state_detail: host_lost` while
    /// still `running` (for [`HOST_LOST_FOR`]), then `failed`, `host_lost`. Exercises core's
    /// host-lost recovery path, which the contract's reaper never triggers on its own.
    HostLostWhileRunning,
    /// `failed` while starting. Its signaling URL tells the fake engine to stall.
    StartFailed,
    /// Stays `starting`. Its signaling URL tells the fake engine to stall (no offer ever comes).
    StallInStarting,
    /// Runs as `ok`, and its signaling URL spaces the fake engine's loader steps
    /// [`Scenario::step_ms`] apart: each of the loader's four steps on screen long enough to see.
    SlowSteps,
    /// Runs as `ok`, and its signaling URL places each of the fake engine's four loader signals at
    /// its own time after the attach ([`PACED_SIGNALS_MS`]): after the server says `running`, and
    /// more than one of core's 500 ms heartbeats apart, so each of the loader's steps lights on
    /// its own and a shell's signal-to-paint time can be measured step by step.
    PacedSteps,
    /// Runs, and the fake engine stops once the signaling socket is open (no peer ever connects):
    /// the loader's transport stall after 12 s.
    StallAfterSignaling,
    /// Runs, and the fake engine stops once both peers are connected (no frame ever comes): the
    /// loader's stream stall after 45 s.
    StallAfterPeers,
    /// Runs with the app booting (`app_launch_state: starting`, `state_detail: app booting`) for
    /// `fail_after_ms`, Steam's shader progress rising to 100 % over that time, then presents.
    AppBooting,
    /// Boots for `fail_after_ms`, then `failed` with `failure_code: app_never_presented` and the
    /// app's log tail: the boot watchdog's verdict.
    AppNeverPresented,
    /// Runs; `fail_after_ms` after the first frame the fake engine sees the signaling socket closed
    /// with `4410`: another device took the session over (U9). The session keeps running for that
    /// device, and a mint (Take back) answers as for `ok`.
    TakenOver,
    /// Runs; `fail_after_ms` after the first frame the signaling socket drops (`1006`) with the
    /// media path intact. The mint answers `503 agent_not_connected` for `rejoin_after_ms` from the
    /// first try (the host agent reconnecting), then `201`: a rejoin within the grace.
    RejoinInGrace,
    /// As [`Launch::RejoinInGrace`], but after `rejoin_after_ms` the agent's grace has run out: the
    /// mint answers `409 session_not_reconnectable` and the session is over.
    RejoinGraceExpired,
    /// Runs as `ok` over WebTransport (OF2-P): profiles offer Ultra-low latency (PyroWave), and a
    /// launch gets `transport: webtransport` with `transport_options` naming a real agent on
    /// loopback that streams PyroWave (`webtransport.rs`).
    PyroWave,
    /// As [`Launch::PyroWave`], but the launch's `cert_hashes` name a certificate the agent does
    /// not present, so the client's pinned handshake fails: core's engine falls back to WebRTC
    /// (`connect_failed`), which the shell's `fake-engine` build plays on the fake engine (OF2-P
    /// §9, the fallback path).
    PyroWavePinMismatch,
}

impl Launch {
    /// A launch onto fake-quasar's WebTransport agent (`webtransport.rs`).
    pub fn webtransport(self) -> bool {
        matches!(self, Launch::PyroWave | Launch::PyroWavePinMismatch)
    }
}

impl Launch {
    pub fn from_name(name: &str) -> Option<Launch> {
        Some(match name {
            "ok" => Launch::Ok,
            "capacity_exhausted_then_ok" => Launch::CapacityExhaustedThenOk,
            "capacity_exhausted" => Launch::CapacityExhausted,
            "no_host_available" => Launch::NoHostAvailable(None),
            "no_host_available.compat_tool_missing" => {
                Launch::NoHostAvailable(Some("compat_tool_missing"))
            }
            "no_host_available.home_host_unavailable" => {
                Launch::NoHostAvailable(Some("home_host_unavailable"))
            }
            "host_not_ready" => Launch::HostNotReady,
            "session_quota_exceeded" => Launch::SessionQuotaExceeded,
            "home_in_use" => Launch::HomeInUse,
            "home_in_use_stopping_then_ok" => Launch::HomeInUseStoppingThenOk,
            "client_too_old" => Launch::ClientTooOld,
            "app_quit_early" => Launch::AppQuitEarly,
            "host_lost" => Launch::HostLost,
            "tolerance.host_lost_while_running" => Launch::HostLostWhileRunning,
            "start_failed" => Launch::StartFailed,
            "stall_in_starting" => Launch::StallInStarting,
            "slow_steps" => Launch::SlowSteps,
            "paced_steps" => Launch::PacedSteps,
            "stall_after_signaling" => Launch::StallAfterSignaling,
            "stall_after_pc" => Launch::StallAfterPeers,
            "app_booting" => Launch::AppBooting,
            "app_never_presented" => Launch::AppNeverPresented,
            "taken_over" => Launch::TakenOver,
            "rejoin_in_grace" => Launch::RejoinInGrace,
            "rejoin_grace_expired" => Launch::RejoinGraceExpired,
            "pyrowave" => Launch::PyroWave,
            "pyrowave_pin_mismatch" => Launch::PyroWavePinMismatch,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Launch::Ok => "ok",
            Launch::CapacityExhaustedThenOk => "capacity_exhausted_then_ok",
            Launch::CapacityExhausted => "capacity_exhausted",
            Launch::NoHostAvailable(None) => "no_host_available",
            Launch::NoHostAvailable(Some("compat_tool_missing")) => {
                "no_host_available.compat_tool_missing"
            }
            Launch::NoHostAvailable(Some(_)) => "no_host_available.home_host_unavailable",
            Launch::HostNotReady => "host_not_ready",
            Launch::SessionQuotaExceeded => "session_quota_exceeded",
            Launch::HomeInUse => "home_in_use",
            Launch::HomeInUseStoppingThenOk => "home_in_use_stopping_then_ok",
            Launch::ClientTooOld => "client_too_old",
            Launch::AppQuitEarly => "app_quit_early",
            Launch::HostLost => "host_lost",
            Launch::HostLostWhileRunning => "tolerance.host_lost_while_running",
            Launch::StartFailed => "start_failed",
            Launch::StallInStarting => "stall_in_starting",
            Launch::SlowSteps => "slow_steps",
            Launch::PacedSteps => "paced_steps",
            Launch::StallAfterSignaling => "stall_after_signaling",
            Launch::StallAfterPeers => "stall_after_pc",
            Launch::AppBooting => "app_booting",
            Launch::AppNeverPresented => "app_never_presented",
            Launch::TakenOver => "taken_over",
            Launch::RejoinInGrace => "rejoin_in_grace",
            Launch::RejoinGraceExpired => "rejoin_grace_expired",
            Launch::PyroWave => "pyrowave",
            Launch::PyroWavePinMismatch => "pyrowave_pin_mismatch",
        }
    }

    /// What the fake engine is told through this launch's signaling URL (core's `media_fake`).
    /// `close_after_ms`: for the lifecycle scenarios, when the socket closes after the first
    /// frame.
    pub fn engine_marker(self, step_ms: u64, close_after_ms: u64) -> Option<String> {
        match self {
            Launch::TakenOver => Some(format!("fake_close=4410@{close_after_ms}")),
            Launch::RejoinInGrace | Launch::RejoinGraceExpired => {
                Some(format!("fake_close=1006@{close_after_ms}"))
            }
            Launch::StallInStarting | Launch::StartFailed | Launch::StallAfterSignaling => {
                Some("fake_engine=stall".to_owned())
            }
            Launch::StallAfterPeers => Some("fake_engine=stall_after_pc".to_owned()),
            Launch::SlowSteps => Some(format!("fake_step_ms={step_ms}")),
            Launch::PacedSteps => {
                let [a, b, c, d] = PACED_SIGNALS_MS;
                Some(format!("fake_signals_ms={a},{b},{c},{d}"))
            }
            _ => None,
        }
    }

    /// What a mint (`POST /v1/sessions/{id}/signaling-token`) tells the fake engine: the launch's
    /// marker, without the close (it happened once; a rejoin or a take-back plays on).
    pub fn mint_marker(self, step_ms: u64) -> Option<String> {
        match self {
            Launch::TakenOver | Launch::RejoinInGrace | Launch::RejoinGraceExpired => None,
            other => other.engine_marker(step_ms, 0),
        }
    }

    /// How this launch's session answers a mint.
    pub fn mint_rule(self, rejoin_after: Duration) -> MintRule {
        match self {
            Launch::RejoinInGrace => MintRule::Reconnecting {
                for_: rejoin_after,
                then_expire: false,
            },
            Launch::RejoinGraceExpired => MintRule::Reconnecting {
                for_: rejoin_after,
                then_expire: true,
            },
            _ => MintRule::Ok,
        }
    }
}

/// How a session answers `POST /v1/sessions/{id}/signaling-token` while it is live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MintRule {
    /// `201`.
    Ok,
    /// `503 agent_not_connected` for this long from the first mint (the host agent reconnecting),
    /// then `201`, or, `then_expire`, `409 session_not_reconnectable` and the session is over (the
    /// agent's grace ran out).
    Reconnecting { for_: Duration, then_expire: bool },
    /// `409 session_not_reconnectable` at once, and the session is over: a session left live whose
    /// grace has already run out by the time it is resumed.
    Expired,
}

/// The launch scenario in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scenario {
    pub launch: Launch,
    /// For `app_quit_early` and the `host_lost` scenarios: how long the session runs before it fails.
    pub fail_after_ms: u64,
    /// The `Retry-After` (seconds) the capacity refusals carry.
    pub retry_after_secs: u32,
    /// For `slow_steps`: the time between two of the fake engine's loader steps.
    pub step_ms: u64,
    /// For `rejoin_in_grace` and `rejoin_grace_expired`: how long the mint answers `503
    /// agent_not_connected` from its first try.
    pub rejoin_after_ms: u64,
}

impl Default for Scenario {
    fn default() -> Self {
        Scenario {
            launch: Launch::Ok,
            fail_after_ms: 4000,
            retry_after_secs: 2,
            step_ms: 1200,
            rejoin_after_ms: 4000,
        }
    }
}

impl Scenario {
    /// `{"launch": "<name>", "fail_after_ms": n?, "retry_after_secs": n?, "step_ms": n?}`.
    pub fn from_json(body: &Value) -> Result<Scenario, String> {
        let name = body["launch"].as_str().unwrap_or("ok");
        let launch = Launch::from_name(name).ok_or_else(|| {
            format!(
                "unknown launch scenario `{name}`; one of: {}",
                LAUNCH_SCENARIOS.join(", ")
            )
        })?;
        let fail_after_ms = match &body["fail_after_ms"] {
            Value::Null => Scenario::default().fail_after_ms,
            value => value
                .as_u64()
                .ok_or_else(|| "fail_after_ms must be a whole number".to_owned())?,
        };
        let retry_after_secs = match &body["retry_after_secs"] {
            Value::Null => Scenario::default().retry_after_secs,
            value => value
                .as_u64()
                .and_then(|secs| u32::try_from(secs).ok())
                .ok_or_else(|| "retry_after_secs must be a whole number".to_owned())?,
        };
        let step_ms = match &body["step_ms"] {
            Value::Null => Scenario::default().step_ms,
            value => value
                .as_u64()
                .ok_or_else(|| "step_ms must be a whole number".to_owned())?,
        };
        let rejoin_after_ms = match &body["rejoin_after_ms"] {
            Value::Null => Scenario::default().rejoin_after_ms,
            value => value
                .as_u64()
                .ok_or_else(|| "rejoin_after_ms must be a whole number".to_owned())?,
        };
        Ok(Scenario {
            launch,
            fail_after_ms,
            retry_after_secs,
            step_ms,
            rejoin_after_ms,
        })
    }

    pub fn to_json(self) -> Value {
        serde_json::json!({
            "launch": self.launch.name(),
            "fail_after_ms": self.fail_after_ms,
            "retry_after_secs": self.retry_after_secs,
            "step_ms": self.step_ms,
            "rejoin_after_ms": self.rejoin_after_ms,
        })
    }
}

/// For `paced_steps`: when the fake engine's four loader signals (the socket, the video peer, the
/// first frame, the input channel) fall due, in milliseconds after core attaches it. Core attaches
/// at its first heartbeat after `assigned` (about 0.5 s after the launch), so the socket opens
/// after [`RUNNING_AT`]; the 600 ms between two signals is more than core's 500 ms heartbeat, the
/// only time it drains the engine, so no two signals reach the player together.
pub const PACED_SIGNALS_MS: [u64; 4] = [1200, 1800, 2400, 3000];

/// When the `ok` timeline moves on, from the launch.
pub const ASSIGNED_AT: Duration = Duration::from_millis(300);
pub const STARTING_AT: Duration = Duration::from_millis(800);
pub const RUNNING_AT: Duration = Duration::from_millis(1500);
/// `start_failed` fails here, while starting.
pub const START_FAILED_AT: Duration = Duration::from_millis(1200);
/// A session asked to stop is `stopping` this long, then `stopped`.
pub const STOPPING_FOR: Duration = Duration::from_millis(500);
/// The `home_in_use_stopping_then_ok` holder is `stopping` this long.
pub const HOLDER_STOPPING_FOR: Duration = Duration::from_millis(3000);

/// One session the fake knows.
#[derive(Debug, Clone)]
pub struct Sess {
    pub id: Uuid,
    pub app_id: Uuid,
    pub created: Instant,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// The timeline this session follows: the scenario in force when it was launched, or
    /// [`Launch::Ok`] for a holder.
    pub script: Launch,
    pub fail_after: Duration,
    /// For `slow_steps`: the fake engine's step delay, carried in the signaling URL.
    pub step_ms: u64,
    /// When a stop was asked for, and how long `stopping` lasts.
    pub stop: Option<(Instant, Duration)>,
    /// An app swap in flight: the target and when it was asked for.
    pub swap: Option<(Uuid, Instant)>,
    /// A display PATCH's fields, merged into `stream`.
    pub display: serde_json::Map<String, Value>,
    /// The launch asked for a microphone (`mic: true`), so the session grants one
    /// (`stream.mic`), as the server does when its policy allows it (U12).
    pub mic: bool,
    /// How a mint answers while the session is live, and when the first mint came.
    pub mint: MintRule,
    pub first_mint: Option<Instant>,
}

/// What a session looks like at a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub state: &'static str,
    pub state_detail: Option<&'static str>,
    pub error_message: Option<&'static str>,
    pub failure_code: Option<&'static str>,
    /// `app_launch_state`, when the scenario says one.
    pub app_launch_state: Option<&'static str>,
    /// `launch_progress` at step `shaders`: the percent.
    pub shader_percent: Option<i64>,
    /// `app_log_tail`.
    pub app_log_tail: Option<&'static str>,
    pub app_id: Uuid,
    /// Since when it has been running, for `started_at`.
    pub running_since: Option<Duration>,
    /// When it ended, after the launch.
    pub ended_after: Option<Duration>,
}

/// The app container's last lines, as the agent captures them (`app_log_tail`): long enough that
/// the failure card starts it collapsed.
pub const APP_LOG_TAIL: &str = "steam: launching app 0000000\n\
     proton: wine prefix ready\n\
     game: loading config\n\
     game: renderer vulkan\n\
     game: device lost (VK_ERROR_DEVICE_LOST)\n\
     game: writing crash dump\n\
     game: crash dump written\n\
     proton: process exited with code 1\n\
     steam: app exited\n\
     agent: container stopped";

/// `tolerance.host_lost_while_running`: how long the session reports `running` with `state_detail: host_lost` before
/// it fails.
pub const HOST_LOST_FOR: Duration = Duration::from_millis(3000);

/// How long a swap shows `state_detail: swapping`.
pub const SWAP_FOR: Duration = Duration::from_millis(1000);

impl Sess {
    pub fn view(&self, now: Instant) -> View {
        let age = now.saturating_duration_since(self.created);
        let mut view = View {
            state: "pending",
            state_detail: None,
            error_message: None,
            failure_code: None,
            app_launch_state: None,
            shader_percent: None,
            app_log_tail: None,
            app_id: self.app_id,
            running_since: None,
            ended_after: None,
        };
        if let Some((asked, stopping_for)) = self.stop {
            let since = asked.saturating_duration_since(self.created);
            if now.saturating_duration_since(asked) < stopping_for {
                view.state = "stopping";
            } else {
                view.state = "stopped";
                view.ended_after = Some(since + stopping_for);
            }
            return view;
        }
        if age >= ASSIGNED_AT {
            view.state = "assigned";
        }
        if age >= STARTING_AT {
            view.state = "starting";
        }
        match self.script {
            Launch::StallInStarting => return view,
            Launch::StartFailed if age >= START_FAILED_AT => {
                view.state = "failed";
                view.state_detail = Some("start_failed");
                view.failure_code = Some("start_failed");
                view.error_message =
                    Some("The game could not be started on the host. Try launching it again.");
                view.ended_after = Some(START_FAILED_AT);
                return view;
            }
            Launch::StartFailed => return view,
            _ => {}
        }
        if age < RUNNING_AT {
            return view;
        }
        view.state = "running";
        view.running_since = Some(RUNNING_AT);
        let fail_at = RUNNING_AT + self.fail_after;
        match self.script {
            Launch::AppQuitEarly if age >= fail_at => {
                view.state = "failed";
                view.state_detail = Some("app_exited_early");
                view.failure_code = Some("app_exited_early");
                view.error_message =
                    Some("The game closed a few seconds after it started (exit code 1).");
                view.app_log_tail = Some(APP_LOG_TAIL);
                view.ended_after = Some(fail_at);
            }
            Launch::AppNeverPresented if age >= fail_at => {
                view.state = "failed";
                view.state_detail = Some("app_never_presented");
                view.failure_code = Some("app_never_presented");
                view.error_message = Some(
                    "The app produced no video within the boot time limit. Nothing is running, \
                     so it is safe to launch again.",
                );
                view.app_log_tail = Some(APP_LOG_TAIL);
                view.ended_after = Some(fail_at);
            }
            Launch::AppBooting | Launch::AppNeverPresented => {
                view.state_detail = Some("app booting");
                view.app_launch_state = Some("starting");
                let booted = age.saturating_sub(RUNNING_AT).as_millis() as i64;
                let total = self.fail_after.as_millis().max(1) as i64;
                view.shader_percent = Some((booted * 100 / total).clamp(0, 100));
                if self.script == Launch::AppBooting && age >= fail_at {
                    view.state_detail = Some("app presented");
                    view.app_launch_state = Some("game_running");
                    view.shader_percent = None;
                }
            }
            // The contract: the reaper fails the session outright. It writes `state_detail` and
            // `error_message` only, never a `failure_code` (control-plane `store.go` reap).
            Launch::HostLost if age >= fail_at => {
                view.state = "failed";
                view.state_detail = Some("host_lost");
                view.error_message = Some("The host running this session stopped responding.");
                view.ended_after = Some(fail_at);
            }
            // Tolerance: the host goes first (`running`, `state_detail: host_lost`), and the
            // session fails after [`HOST_LOST_FOR`].
            Launch::HostLostWhileRunning if age >= fail_at + HOST_LOST_FOR => {
                view.state = "failed";
                view.state_detail = Some("host_lost");
                view.error_message = Some("The host running this session stopped responding.");
                view.ended_after = Some(fail_at + HOST_LOST_FOR);
            }
            Launch::HostLostWhileRunning if age >= fail_at => {
                view.state_detail = Some("host_lost");
            }
            _ => {}
        }
        if let Some((target, asked)) = self.swap {
            if now.saturating_duration_since(asked) < SWAP_FOR {
                view.state_detail = Some("swapping");
            } else {
                view.app_id = target;
            }
        }
        view
    }

    pub fn is_live(&self, now: Instant) -> bool {
        !matches!(self.view(now).state, "stopped" | "failed")
    }
}

/// The fake's mutable state.
/// The fixtures' library's favourites.
pub fn fixture_favourites(fixtures: &Fixtures) -> HashSet<String> {
    fixtures
        .apps_pages
        .iter()
        .flat_map(|page| page["items"].as_array().cloned().unwrap_or_default())
        .filter(|item| item["favourite"] == Value::Bool(true))
        .filter_map(|item| item["id"].as_str().map(str::to_owned))
        .collect()
}

pub struct World {
    pub scenario: Scenario,
    /// Launch attempts since the scenario was set.
    pub launch_attempts: u32,
    pub sessions: HashMap<Uuid, Sess>,
    pub favourites: HashSet<String>,
    pub ui_preferences: Value,
    pub region_input: Value,
    pub profile_preferences: Value,
    pub devices: Value,
    /// The account failure in force.
    pub account: AccountFailure,
    /// What `GET /v1/me/home` answers (`NotFound` by default).
    pub home_layout: HomeLayoutScenario,
    /// The account's password: [`crate::PASSWORD`] until `POST /v1/me/password` changes it.
    pub password: String,
    /// Every token is revoked (a sign-out, a password change, or the current device revoked) until
    /// the next sign-in.
    pub token_revoked: bool,
    /// A WebTransport launch scenario (`pyrowave`, `pyrowave_pin_mismatch`) was set in this run:
    /// the profiles keep offering Ultra-low latency from then on, as a real host's do, even once
    /// the launch scenario is back to `ok` (the app may refetch them between launches).
    pub pyrowave_offered: bool,
    pub log: Vec<LoggedRequest>,
}

impl World {
    pub fn new(fixtures: &Fixtures) -> World {
        let favourites = fixture_favourites(fixtures);
        World {
            scenario: Scenario::default(),
            launch_attempts: 0,
            sessions: HashMap::new(),
            favourites,
            ui_preferences: fixtures.ui_preferences.clone(),
            region_input: fixtures.region_input.clone(),
            profile_preferences: fixtures.profile_preferences.clone(),
            devices: fixtures.devices.clone(),
            account: AccountFailure::None,
            home_layout: HomeLayoutScenario::NotFound,
            password: crate::PASSWORD.to_owned(),
            token_revoked: false,
            pyrowave_offered: false,
            log: Vec::new(),
        }
    }

    pub fn set_scenario(&mut self, scenario: Scenario) {
        self.pyrowave_offered |= scenario.launch.webtransport();
        self.scenario = scenario;
        self.launch_attempts = 0;
    }

    /// A session the fake made up to hold the home (`home_in_use*`), for another app.
    pub fn add_holder(&mut self, app_id: Uuid, stopping: bool) -> Uuid {
        let now = Instant::now();
        let id = Uuid::new_v4();
        self.sessions.insert(
            id,
            Sess {
                id,
                app_id,
                // Already running.
                created: now.checked_sub(RUNNING_AT).unwrap_or(now),
                created_at: chrono::Utc::now(),
                script: Launch::Ok,
                fail_after: Duration::ZERO,
                step_ms: 0,
                stop: stopping.then_some((now, HOLDER_STOPPING_FOR)),
                swap: None,
                display: serde_json::Map::new(),
                mic: false,
                mint: MintRule::Ok,
                first_mint: None,
            },
        );
        id
    }

    /// A session of `app_id` this account left running `running_for` ago (on another device, or
    /// on this Mac before a quit): what Continue playing finds (U9). `grace_expired`: its host
    /// agent's grace has already run out, so resuming it is refused (`409`) and it ends.
    pub fn add_live(&mut self, app_id: Uuid, running_for: Duration, grace_expired: bool) -> Uuid {
        let now = Instant::now();
        let id = Uuid::new_v4();
        let back = running_for + RUNNING_AT;
        self.sessions.insert(
            id,
            Sess {
                id,
                app_id,
                created: now.checked_sub(back).unwrap_or(now),
                created_at: chrono::Utc::now()
                    - chrono::Duration::from_std(back).unwrap_or_default(),
                script: Launch::Ok,
                fail_after: Duration::ZERO,
                step_ms: 0,
                stop: None,
                swap: None,
                display: serde_json::Map::new(),
                mic: false,
                mint: if grace_expired {
                    MintRule::Expired
                } else {
                    MintRule::Ok
                },
                first_mint: None,
            },
        );
        id
    }
}

/// What a mint answers now for a live session that follows `rule`, first tried at `first`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MintAnswer {
    Created,
    /// `503 agent_not_connected`: try again.
    Reconnecting,
    /// `409 session_not_reconnectable`: the session is over.
    Expired,
}

impl MintRule {
    pub fn answer(self, first: Instant, now: Instant) -> MintAnswer {
        match self {
            MintRule::Ok => MintAnswer::Created,
            MintRule::Expired => MintAnswer::Expired,
            MintRule::Reconnecting { for_, then_expire } => {
                if now.saturating_duration_since(first) < for_ {
                    MintAnswer::Reconnecting
                } else if then_expire {
                    MintAnswer::Expired
                } else {
                    MintAnswer::Created
                }
            }
        }
    }
}
