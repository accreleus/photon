//! `quasar-harness trace` — the CONNECT-SPEC Step 0 headless tracer.
//!
//! Runs the full login -> probe -> library -> profiles -> launch -> signaling -> media -> input
//! -> stop sequence and prints exactly one line per transition, in the order CONNECT-SPEC Step 0
//! lists. It drives [`quasar_client_core::player::Player`] — the same policy object a native
//! shell drives through `FfiPlayer` (`core/src/ffi_player.rs`): construct with a trust policy,
//! sign in, report device capabilities, load the library, load profiles, launch with a profile,
//! then a `Synchronize` tick cadence carries the launch through signaling and media attach and,
//! at the end, `Stop`. This module is not a second implementation of that sequence; it is the
//! same [`quasar_client_core::control::Client`] and the same [`Player`] dispatch loop a shell
//! uses, wired to a headless media candidate instead of a `CAMetalLayer`.
//!
//! ## Deriving the transition log from `Player`
//!
//! The account/library/launch transitions (`login_ok` … `session_created`) are read straight off
//! the [`quasar_client_core::player::PlayerState`] snapshot each `dispatch` returns — no second
//! bookkeeping. The nine media transitions (`ws_open` … `first_pong`) are not in that snapshot at
//! all: `Player` consumes the engine's [`quasar_client_core::media_candidate::CandidateEvent`]
//! stream internally and never republished it. [`Player::set_event_observer`] is the (new, small)
//! seam this module needed and none of `Player`'s other callers did: a callback fed the raw
//! [`quasar_client_core::media_candidate::CandidateOutput`] of every drain, behind the same
//! `drain_media_events` this module used to duplicate. `run` registers one, accumulates what it
//! sees, and `wait_for_event`/`wait_for_metric` search that accumulation while pumping the
//! `Synchronize` heartbeat that is what actually causes `Player` to drain the candidate.
//!
//! ## Fake vs. real
//!
//! Every function in this module is generic over [`quasar_client_core::control::HttpTransport`]
//! and takes an owned `Box<dyn MediaCandidate>` (the same ownership `Player` itself requires).
//! The dry-run test (`harness/tests/trace_transitions.rs`) drives it with a scripted
//! [`HttpTransport`] and [`crate::fake::FakeCandidate`]; a real run (gated on
//! `candidate-gstreamer`, wired from `main.rs`) drives it with [`crate::live::PinnedTransport`]
//! and the real GStreamer candidate. Neither path is a different implementation of the sequence
//! below — only the two seams differ.

use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quasar_client_core::capability::{Capabilities, Measurements, OsInfo};
use quasar_client_core::control::{
    Client, ClientConfig, CredentialTransport, HttpTransport, SessionState,
};
use quasar_client_core::input::InputEvent;
use quasar_client_core::media_candidate::{
    CandidateConfig, CandidateEvent, CandidateOutput, CandidateRuntime, MeasurementClock,
    MeasurementSource, MediaCandidate, MetricName, NativeSurface, PeerConnection, SdpRole,
    ServerPin, TrustPolicy,
};
use quasar_client_core::player::{
    AuthenticationState, LibraryState, PlaybackPhase, Player, PlayerAction, PlayerCodec,
    PlayerState, ProfilesState,
};
use uuid::Uuid;

use crate::runner::HarnessFailure;

/// The device key the tracer reports itself under, both at login and on the capability probe
/// (`control-api.md` §B.6 requires the two to match). A CLI process has no per-install identity
/// store to persist a real one in, unlike the shipped shell (Keychain-backed); this is a fixed,
/// clearly-synthetic value so a rig operator reading the device list can tell a tracer run from a
/// real client at a glance.
pub const DEVICE_KEY: &str = "photon-harness-trace";

/// Default hold after "first pong", before DELETE (CONNECT-SPEC Step 0).
const DEFAULT_HOLD_SECS: u64 = 20;

/// How often the tracer dispatches `Synchronize` while it waits for the next media transition or
/// holds the session open. This is what actually causes `Player` to drain the candidate
/// (`Player::synchronize` calls `drain_media_events` internally) and to poll `GET
/// /v1/sessions/{id}` — CONNECT-SPEC step 10's own cadence is coarser ("every 1s"), and this
/// tracer errs faster because its whole run is meant to finish in well under a minute.
const SYNC_INTERVAL: Duration = Duration::from_millis(200);

/// How long to wait for any single media transition (WS open, an offer, ICE, first frame, ...)
/// before giving up on that one and failing the run.
const TRANSITION_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the final `GET /v1/sessions/{id}` is repeated while the server walks the session
/// through `stopping` to a terminal state after `DELETE`. Distinct from [`SYNC_INTERVAL`]: this
/// loop drives a plain `Client::get_session` read, not `Player::dispatch`, and CONNECT-SPEC calls
/// for this exact cadence for the final line.
const FINAL_STATE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Cap on the total time spent polling for a terminal final state. A real run has observed
/// `stopping` outlive one poll; this bounds how long the tracer will wait before it reports
/// whatever state it last observed instead of hanging.
const FINAL_STATE_POLL_CAP: Duration = Duration::from_secs(15);

/// Environment configuration for `quasar-harness trace` (CONNECT-SPEC Step 0).
///
/// Deliberately not [`crate::live::LiveConfig`]: that struct assumes a pre-minted `QUASAR_TOKEN`
/// (`scripts/dev/rig-dev-login.sh`) and does substring matching on `QUASAR_APP` for other harness
/// modes that pick "any app roughly named X". CONNECT-SPEC Step 0 performs the actual
/// `POST /v1/auth/login` (Step 2) and requires an **exact** match on `QUASAR_APP` — a substring
/// match here would launch a different app than the one the operator named, silently, which is
/// the wrong failure mode for a tracer whose whole job is proving the sequence against a named
/// target.
pub struct TraceConfig {
    pub api_base: String,
    pub email: String,
    /// Never logged, never `Debug`-formatted (see the manual `Debug` impl below), never written
    /// to evidence.
    password: String,
    /// Exact app name or id, matched exactly — see the struct's module docs.
    pub app: String,
    pub profile: Option<String>,
    /// `QUASAR_CODEC` (`h264`, `h265`/`hevc`, `av1`): launch that rung explicitly through
    /// `PlayerAction::LaunchWithCodec` instead of the server's auto pick. Needs a profile.
    pub codec: Option<PlayerCodec>,
    pub hold: Duration,
    /// `None` when `QUASAR_TLS_SHA256` was not set: the run derives one instead
    /// (CONNECT-SPEC Step 1, [`crate::live::bootstrap_tls_pin`]).
    pub tls_pin: Option<[u8; 32]>,
}

impl std::fmt::Debug for TraceConfig {
    /// Hand-rolled so a stray `{:?}` (a `dbg!`, a panic payload, a derived error) can never print
    /// the password. Every other field is either non-secret or already redacted at the type
    /// boundary (`tls_pin` prints only whether one is set).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceConfig")
            .field("api_base", &self.api_base)
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("app", &self.app)
            .field("profile", &self.profile)
            .field("codec", &self.codec)
            .field("hold", &self.hold)
            .field("tls_pin", &self.tls_pin.map(|_| "<pinned>"))
            .finish()
    }
}

impl TraceConfig {
    /// Read `QUASAR_URL`, `QUASAR_EMAIL`, `QUASAR_PASSWORD`, `QUASAR_APP` (all required),
    /// `QUASAR_PROFILE`, `QUASAR_CODEC`, `QUASAR_HOLD_SECS` (default 20) and `QUASAR_TLS_SHA256`
    /// (all optional).
    ///
    /// First tries [`maybe_load_tracer_env_file`], so an operator with
    /// `~/.config/quasar-harness/tracer.env` in place can run a bare `quasar-harness trace`.
    pub fn from_env() -> Result<Self, HarnessFailure> {
        maybe_load_tracer_env_file()?;
        let api_base = required_env("QUASAR_URL")?.trim_end_matches('/').to_owned();
        let email = required_env("QUASAR_EMAIL")?;
        let password = required_env("QUASAR_PASSWORD")?;
        let app = required_env("QUASAR_APP")?;
        let profile = env::var("QUASAR_PROFILE")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let codec = match env::var("QUASAR_CODEC") {
            Ok(value) if !value.trim().is_empty() => Some(parse_codec(value.trim())?),
            _ => None,
        };
        if codec.is_some() && profile.is_none() {
            return Err(HarnessFailure::Control(
                "QUASAR_CODEC needs QUASAR_PROFILE: an explicit rung is launched against a named profile"
                    .into(),
            ));
        }
        let hold = match env::var("QUASAR_HOLD_SECS") {
            Ok(value) if !value.trim().is_empty() => {
                let secs: u64 = value.trim().parse().map_err(|_| {
                    HarnessFailure::Control(
                        "QUASAR_HOLD_SECS must be a whole number of seconds".into(),
                    )
                })?;
                Duration::from_secs(secs)
            }
            _ => Duration::from_secs(DEFAULT_HOLD_SECS),
        };
        let tls_pin = match env::var("QUASAR_TLS_SHA256") {
            Ok(pin) if !pin.trim().is_empty() => Some(
                quasar_client_core::tls_pin::parse_pin(pin.trim()).map_err(|error| {
                    HarnessFailure::Control(format!("QUASAR_TLS_SHA256: {error}"))
                })?,
            ),
            _ => None,
        };
        Ok(Self {
            api_base,
            email,
            password,
            app,
            profile,
            codec,
            hold,
            tls_pin,
        })
    }
}

fn parse_codec(value: &str) -> Result<PlayerCodec, HarnessFailure> {
    match value.to_ascii_lowercase().as_str() {
        "h264" | "avc" => Ok(PlayerCodec::H264),
        "h265" | "hevc" => Ok(PlayerCodec::H265),
        "av1" => Ok(PlayerCodec::Av1),
        other => Err(HarnessFailure::Control(format!(
            "QUASAR_CODEC must be h264, h265 (hevc) or av1; got {other:?}"
        ))),
    }
}

fn required_env(key: &str) -> Result<String, HarnessFailure> {
    env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| HarnessFailure::Control(format!("{key} is not set")))
}

/// Load `~/.config/quasar-harness/tracer.env` into the process environment, when the three
/// primary variables (`QUASAR_URL`/`QUASAR_EMAIL`/`QUASAR_PASSWORD`) are not already set — so an
/// operator who keeps a tracer config file runs a bare `quasar-harness trace` instead of
/// re-exporting four or five variables by hand every time.
///
/// Skipped entirely (no filesystem access at all) when the three are already in the environment,
/// and silently a no-op when the file does not exist or `HOME` is unset — both are "use the
/// environment as given", not errors.
///
/// **Refuses to read a file that is not mode `0600`** (owner read/write only). A file holding a
/// plaintext password is exactly the file a lenient permission check would leak to every other
/// local account; a wrong mode is a configuration mistake to report, not a hint to loosen.
fn maybe_load_tracer_env_file() -> Result<(), HarnessFailure> {
    let primary_vars_set = ["QUASAR_URL", "QUASAR_EMAIL", "QUASAR_PASSWORD"]
        .iter()
        .all(|key| env::var_os(key).is_some());
    if primary_vars_set {
        return Ok(());
    }
    let Some(home) = env::var_os("HOME") else {
        return Ok(());
    };
    let path = std::path::PathBuf::from(home)
        .join(".config")
        .join("quasar-harness")
        .join("tracer.env");
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .map_err(|error| HarnessFailure::Control(format!("{}: {error}", path.display())))?
            .permissions()
            .mode()
            & 0o777;
        if mode != 0o600 {
            return Err(HarnessFailure::Control(format!(
                "{} must be mode 0600 (found {mode:o}); refusing to read a config file that may \
                 hold a password with looser permissions -- run `chmod 600 {}`",
                path.display(),
                path.display()
            )));
        }
    }
    let contents = std::fs::read_to_string(&path)
        .map_err(|error| HarnessFailure::Control(format!("{}: {error}", path.display())))?;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        // Never override a variable the operator already exported for this run.
        if env::var_os(key).is_none() {
            env::set_var(key, value);
        }
    }
    Ok(())
}

/// One printed line of the transition log. `kind` is the stable, machine-checkable identifier
/// (used by the ordering test); `line` is the human-readable text CONNECT-SPEC asks for, which
/// carries the run's own values (app name, session id, codec, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub kind: &'static str,
    pub line: String,
    /// Milliseconds since the run started — the same monotonic convention as
    /// [`crate::runner::Milestone::at_ms`].
    pub at_ms: f64,
}

/// The 17 transition kinds, in the order CONNECT-SPEC Step 0 requires. A test asserts the tracer
/// emits exactly these, in exactly this order, with non-decreasing timestamps.
pub const TRANSITION_KINDS: [&str; 17] = [
    "login_ok",
    "probe_posted",
    "n_apps",
    "profiles_for_app",
    "session_created",
    "ws_open",
    "video_offer_received",
    "video_answer_sent",
    "audio_offer_received",
    "audio_answer_sent",
    "ice_connected_video",
    "ice_connected_audio",
    "first_decoded_frame",
    "input_channel_open",
    "first_pong",
    "delete_acknowledged",
    "final_get_state",
];

/// What the run learned along the way, for a caller that wants more than the transition log
/// (the PR body's "session id, codec resolved by server and codec decoded by the engine").
#[derive(Debug, Clone)]
pub struct TraceOutcome {
    pub session_id: Uuid,
    pub transitions: Vec<Transition>,
    /// One `POST /v1/sessions/{id}/stats` sent while the session was live: `Ok` on 202, the
    /// error text otherwise. Not a transition (the 17 lines are fixed) and not fatal — the run
    /// still stops the session — but conformance evidence records it.
    pub stats: Result<(), String>,
}

/// Ensures `Player::dispatch(PlayerAction::Stop)` runs on every exit path — success, an early
/// `?` return, and panic unwind alike — the same guarantee [`crate::runner`]'s `SessionLease`
/// gives the certification and live-observation runs, now expressed as a `Stop` action rather
/// than a raw `DELETE`: `Player::dispatch(PlayerAction::Stop)` is itself what issues the
/// `DELETE /v1/sessions/{id}` (`Player::finish_stop` -> `attempt_server_release`), so routing
/// cleanup through the same action a shell's "leave stream" button dispatches is what keeps this
/// the one implementation of teardown rather than a second one bolted on beside it.
struct StopGuard<'p> {
    player: &'p mut Player,
    done: bool,
}

impl<'p> StopGuard<'p> {
    fn new(player: &'p mut Player) -> Self {
        Self {
            player,
            done: false,
        }
    }

    /// Dispatch `Stop` once and mark cleanup done, so `Drop` does not repeat it.
    fn stop(&mut self) -> PlayerState {
        let state = self.player.dispatch(PlayerAction::Stop);
        self.done = true;
        state
    }
}

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.player.dispatch(PlayerAction::Stop);
        }
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Fail the run if the last dispatch left a fresh problem behind. Every dispatch below is
/// immediately followed by this check, so a problem here is always attributable to the action
/// that was just taken, never a stale one left over from an earlier step (`PlayerProblem` is
/// sticky and would otherwise read as "the current step failed" forever).
fn ensure_no_problem(state: &PlayerState, context: &str) -> Result<(), HarnessFailure> {
    if let Some(problem) = &state.problem {
        return Err(HarnessFailure::Control(format!(
            "{context}: {} ({:?})",
            problem.message, problem.kind
        )));
    }
    Ok(())
}

fn codec_name(codec: &PlayerCodec) -> &'static str {
    match codec {
        PlayerCodec::H264 => "h264",
        PlayerCodec::H265 => "h265",
        PlayerCodec::Av1 => "av1",
    }
}

/// Run the whole CONNECT-SPEC Step 0 sequence and call `on_transition` once per line, in order,
/// as each is reached.
///
/// `transport` is an `Arc`, not a plain value: this function builds three [`Client`]s over it (the third posts one stats batch) —
/// one moved into a `Box<dyn ControlPlane>` inside the [`Player`] that drives the whole sequence
/// (which requires `'static`, hence the `Arc` rather than a borrow), and a second, signed in with
/// the same bearer token ([`Player::session_token`]), for the "final GET" verification read after
/// `Player` has already torn the session down. Both are real, ordinary `Client` uses; the second
/// is not a parallel implementation of anything above it, only the one independent read
/// CONNECT-SPEC's 17th line asks for.
#[allow(clippy::too_many_arguments)]
pub fn run<T: HttpTransport + Send + Sync + 'static>(
    transport: Arc<T>,
    candidate: Box<dyn MediaCandidate>,
    clock: Arc<dyn MeasurementClock>,
    config: &TraceConfig,
    trust: TrustPolicy,
    interrupt: Arc<AtomicBool>,
    mut on_transition: impl FnMut(&Transition),
) -> Result<TraceOutcome, HarnessFailure> {
    let start = Instant::now();
    let mut transitions = Vec::with_capacity(TRANSITION_KINDS.len());
    let mut emit = |kind: &'static str, line: String| {
        let transition = Transition {
            kind,
            line,
            at_ms: start.elapsed().as_secs_f64() * 1000.0,
        };
        on_transition(&transition);
        transitions.push(transition);
    };

    let control = Client::new(
        Arc::clone(&transport),
        ClientConfig {
            send_version_handshake: true,
            device_key: Some(DEVICE_KEY.into()),
        },
        CredentialTransport::from_base_url(&config.api_base),
    );
    let runtime = CandidateRuntime {
        surface: NativeSurface::headless(1920, 1080),
        clock: Arc::clone(&clock),
        config: CandidateConfig {
            trust: trust.clone(),
            ..CandidateConfig::default()
        },
    };
    let mut player = Player::new(Box::new(control), candidate, runtime);

    // The seam this module needed and none of `Player`'s other callers do: a callback fed every
    // drain's raw `CandidateOutput`, accumulated here so `wait_for_event`/`wait_for_metric` can
    // search it. See the module docs.
    let collected: Arc<Mutex<CandidateOutput>> = Arc::new(Mutex::new(CandidateOutput::default()));
    {
        let sink = Arc::clone(&collected);
        player.set_event_observer(move |output: &CandidateOutput| {
            let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.events.extend(output.events.iter().cloned());
            guard.metrics.extend(output.metrics.iter().cloned());
        });
    }

    let mut guard = StopGuard::new(&mut player);

    // Step 2: sign in. `send_version_handshake` on by default (POL-07) is the client's own
    // default; nothing tracer-specific overrides it, so this negotiates exactly like the shell
    // will.
    let state = guard.player.dispatch(PlayerAction::SignIn {
        email: config.email.clone(),
        password: config.password.clone(),
    });
    ensure_no_problem(&state, "POST /v1/auth/login")?;
    let AuthenticationState::SignedIn { account, .. } = &state.authentication else {
        return Err(HarnessFailure::Control(
            "sign-in did not reach SignedIn".into(),
        ));
    };
    emit("login_ok", format!("login ok (user {})", account.username));

    // Step 3: device probe, before any launch, same device_key as login (control-api.md §B.6),
    // via `PlayerAction::ReportCapabilities` — the same action `FfiPlayer::report_capabilities`
    // dispatches.
    let report = Capabilities::macos_videotoolbox(
        "quasar-harness-trace",
        OsInfo {
            name: "macOS".into(),
            version: env::var("QUASAR_HARNESS_OS_VERSION").unwrap_or_else(|_| "26.6".into()),
            arch: std::env::consts::ARCH.into(),
        },
        None,
        Measurements::unmeasured(),
        Vec::new(),
    )
    .with_render_path("gstreamer+videotoolbox+headless-null-sink");
    let state = guard
        .player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(report)));
    ensure_no_problem(&state, "POST /v1/me/devices")?;
    emit("probe_posted", "probe posted".to_owned());

    // Step 4: library. Full catalogue, exact match on id or name — never a substring, and never
    // a silent fallback to the first app on offer (a run that asked for one app and measured
    // another is evidence about the wrong thing).
    let state = guard.player.dispatch(PlayerAction::LoadLibrary {
        now_unix_ms: now_unix_ms(),
    });
    ensure_no_problem(&state, "GET /v1/apps")?;
    let LibraryState::Ready { items, .. } = &state.library else {
        return Err(HarnessFailure::Control(
            "library did not reach Ready".into(),
        ));
    };
    emit("n_apps", format!("{} apps", items.len()));
    let app = items
        .iter()
        .find(|item| item.id.to_string() == config.app || item.name == config.app)
        .cloned()
        .ok_or_else(|| {
            HarnessFailure::Control(format!(
                "no app matches QUASAR_APP={:?} exactly (by id or name); the server offers [{}]",
                config.app,
                items
                    .iter()
                    .map(|item| item.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;

    // Step 4 continued: profiles, via `PlayerAction::LoadProfiles` — `Player`'s adapter calls the
    // unfiltered `GET /v1/me/profiles`. `app_id` is documented as "a convenience, never the gate"
    // (control-api.md §`GET /v1/me/profiles`): the enforcement is still `POST /v1/sessions`, and
    // the unfiltered view `Player` exposes is equally correct. Never filtered or re-ranked
    // client-side (CONNECT-SPEC's "likely-wrong" #5) — `app.name` below is for the human-readable
    // line only.
    let state = guard.player.dispatch(PlayerAction::LoadProfiles);
    ensure_no_problem(&state, "GET /v1/me/profiles")?;
    let ProfilesState::Ready(profiles) = &state.profiles else {
        return Err(HarnessFailure::Control(
            "profiles did not reach Ready".into(),
        ));
    };
    let recommended_id = profiles
        .iter()
        .find(|profile| profile.recommended)
        .map(|profile| profile.id.clone());
    emit(
        "profiles_for_app",
        format!(
            "profiles for {:?} (recommended {})",
            app.name,
            recommended_id.as_deref().unwrap_or("none")
        ),
    );
    let profile_id = config.profile.clone().or(recommended_id);

    // Step 5 (existing-session check) is intentionally not run here: this is a fresh tracer run
    // against a dry/dedicated server, and CONNECT-SPEC's Step 0 sequence does not list it as one
    // of the 17 transitions. A shell built on `Player` still owes its user that check
    // (`PlayerAction::DiscoverSessions`); the tracer's job is proving the sequence below.

    // Step 6: launch. `PlayerAction::Launch` always negotiates a microphone offer (`microphone:
    // true`) and never sends a raw `stream` block — that is `Player`'s adapter's job, not this
    // module's (CONNECT-SPEC "likely-wrong" #6).
    let action = match (config.codec.clone(), profile_id) {
        (Some(codec), Some(profile_id)) => PlayerAction::LaunchWithCodec {
            app_id: app.id,
            profile_id,
            microphone: true,
            codec,
        },
        (Some(_), None) => {
            return Err(HarnessFailure::Control(
                "QUASAR_CODEC was set but no profile was named or recommended".into(),
            ))
        }
        (None, profile_id) => PlayerAction::Launch {
            app_id: app.id,
            profile_id,
            microphone: true,
        },
    };
    let state = guard.player.dispatch(action);
    ensure_no_problem(&state, "POST /v1/sessions")?;
    let session = state
        .session
        .clone()
        .ok_or_else(|| HarnessFailure::Control("launch did not leave a session behind".into()))?;
    let session_id = session
        .id
        .ok_or_else(|| HarnessFailure::Control("launch did not resolve a session id".into()))?;
    let codec = session
        .stream
        .as_ref()
        .and_then(|stream| stream.codec.as_ref())
        .map(codec_name)
        .unwrap_or("unreported");
    emit(
        "session_created",
        format!("session {session_id} codec={codec}"),
    );
    // An explicit rung is the point of QUASAR_CODEC: a server that streams a different codec
    // would make the run evidence for the wrong rung. Returning here still stops the session
    // (`StopGuard`).
    if let Some(requested) = config.codec.as_ref() {
        if codec_name(requested) != codec {
            return Err(HarnessFailure::Control(format!(
                "QUASAR_CODEC={} but the server streams codec={codec}",
                codec_name(requested)
            )));
        }
    }

    // From here on a real session exists server-side; `StopGuard` ensures `Stop` — and so the
    // server `DELETE` — is dispatched on every exit path from here down.
    let run_result = run_media(
        &mut guard,
        &collected,
        &interrupt,
        start,
        config.hold,
        &mut emit,
    );
    run_result?;

    // Conformance (P06-021): one native stats batch while the session is still live. `Player`
    // does not post stats itself yet, so this goes through a plain `Client` on the bearer
    // `Player` minted. Printed, recorded, never fatal: the stop below must still run, and the
    // transport's 30 s request timeout bounds how long it can delay that stop.
    let stats = post_one_stats_sample(
        Arc::clone(&transport),
        &config.api_base,
        guard.player.session_token(),
        &session_id.to_string(),
        codec,
    );
    match &stats {
        Ok(()) => eprintln!("trace: POST /v1/sessions/{{id}}/stats accepted (202)"),
        Err(error) => eprintln!("trace: POST /v1/sessions/{{id}}/stats failed: {error}"),
    }

    // Step 11: stop. `Player::dispatch(Stop)` shuts the candidate down and issues the `DELETE`
    // itself (`Player::finish_stop` -> `attempt_server_release`); the loop below only covers the
    // (normally never taken) case where the first attempt asked for a backoff retry.
    let mut state = guard.stop();
    let stop_deadline = Instant::now() + TRANSITION_TIMEOUT;
    while state
        .session
        .as_ref()
        .is_some_and(|session| session.phase == PlaybackPhase::Stopping)
    {
        if interrupt.load(Ordering::SeqCst) {
            return Err(HarnessFailure::Interrupted("delete_acknowledged".into()));
        }
        if Instant::now() >= stop_deadline {
            return Err(HarnessFailure::Timeout("delete_acknowledged".into()));
        }
        std::thread::sleep(SYNC_INTERVAL);
        state = guard.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: start.elapsed().as_millis() as u64,
            now_unix_ms: now_unix_ms(),
        });
    }
    ensure_no_problem(&state, "DELETE /v1/sessions/{id}")?;
    emit("delete_acknowledged", "DELETE acknowledged".to_owned());

    // Final GET, the last of the 17 lines: proves the session actually left `running`, read
    // independently of `Player`'s own (already-torn-down) view of it. A second `Client` over the
    // same transport instance (`Arc::clone`), signed in with the bearer `Player` minted — not a
    // second implementation of anything above, the one independent read this line asks for.
    let mut verify = Client::new(
        transport,
        ClientConfig {
            send_version_handshake: true,
            device_key: Some(DEVICE_KEY.into()),
        },
        CredentialTransport::from_base_url(&config.api_base),
    );
    if let Some(token) = guard.player.session_token() {
        let expires_at = token
            .expires_at_unix_ms
            .and_then(chrono::DateTime::from_timestamp_millis);
        verify.adopt_access_token(token.access_token, expires_at);
    }
    // The server walks the session through `stopping` on its own schedule after the `DELETE`
    // this tracer already sent; a single GET right after can (and on a real run did) still read
    // `stopping`. Poll until a terminal state (`stopped` or `failed`) or the cap, printing
    // whichever state was last observed either way — this line reports what happened, it does
    // not itself fail the run.
    let poll_deadline = Instant::now() + FINAL_STATE_POLL_CAP;
    let mut final_session = verify
        .get_session(&session_id.to_string())
        .map_err(|error| HarnessFailure::Control(format!("GET /v1/sessions/{{id}}: {error}")))?;
    while !matches!(
        final_session.state,
        SessionState::Stopped | SessionState::Failed
    ) && Instant::now() < poll_deadline
    {
        if interrupt.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(FINAL_STATE_POLL_INTERVAL);
        final_session = verify
            .get_session(&session_id.to_string())
            .map_err(|error| {
                HarnessFailure::Control(format!("GET /v1/sessions/{{id}}: {error}"))
            })?;
    }
    emit(
        "final_get_state",
        format!("final state {}", final_session.state),
    );

    Ok(TraceOutcome {
        session_id,
        transitions,
        stats,
    })
}

fn post_one_stats_sample<T: HttpTransport + Send + Sync + 'static>(
    transport: Arc<T>,
    api_base: &str,
    token: Option<quasar_client_core::player::SessionToken>,
    session_id: &str,
    codec: &str,
) -> Result<(), String> {
    let token = token.ok_or_else(|| "no bearer token to post stats with".to_owned())?;
    let mut client = Client::new(
        transport,
        ClientConfig {
            send_version_handshake: true,
            device_key: Some(DEVICE_KEY.into()),
        },
        CredentialTransport::from_base_url(api_base),
    );
    let expires_at = token
        .expires_at_unix_ms
        .and_then(chrono::DateTime::from_timestamp_millis);
    client.adopt_access_token(token.access_token, expires_at);
    let mime = match codec {
        "h264" => Some("video/H264"),
        "h265" => Some("video/H265"),
        "av1" => Some("video/AV1"),
        _ => None,
    };
    let sample = quasar_client_core::api::StatsRequestSamplesItem {
        ts_unix_ms: now_unix_ms(),
        metrics: quasar_client_core::api::BrowserMetrics::default(),
        client_health: None,
        client_health_reason: None,
        codec_mime_type: mime.map(str::to_owned),
        device_key: Some(DEVICE_KEY.into()),
    };
    client
        .post_session_stats(
            session_id,
            &quasar_client_core::control::StatsRequest::native(vec![sample]),
        )
        .map_err(|error| error.to_string())
}

/// Steps 7-9: wait for every media transition through "first pong", then hold. Split out of
/// [`run`] so the borrow of `emit` (and its `Vec<Transition>`) does not have to cross
/// `StopGuard`'s lifetime — `run` still owns cleanup and the final two HTTP calls.
fn run_media(
    guard: &mut StopGuard,
    collected: &Mutex<CandidateOutput>,
    interrupt: &AtomicBool,
    start: Instant,
    hold: Duration,
    emit: &mut impl FnMut(&'static str, String),
) -> Result<(), HarnessFailure> {
    // Each of the nine media transitions below is a `(kind, human line, predicate)` triple,
    // waited for in the exact CONNECT-SPEC Step 0 order. Written as explicit calls rather than a
    // macro: a macro here would need to reach into this function's locals across a hygiene
    // boundary for no real gain over nine calls to the same helper.
    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "ws_open",
        |event| matches!(event, CandidateEvent::SignalingOpened),
    )?;
    emit("ws_open", "WS open".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "video_offer_received",
        |event| {
            matches!(
                event,
                CandidateEvent::SdpObserved {
                    peer: PeerConnection::Video,
                    role: SdpRole::HostOffer,
                    ..
                }
            )
        },
    )?;
    emit("video_offer_received", "video offer received".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "video_answer_sent",
        |event| {
            matches!(
                event,
                CandidateEvent::SdpObserved {
                    peer: PeerConnection::Video,
                    role: SdpRole::ClientAnswer,
                    ..
                }
            )
        },
    )?;
    emit("video_answer_sent", "video answer sent".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "audio_offer_received",
        |event| {
            matches!(
                event,
                CandidateEvent::SdpObserved {
                    peer: PeerConnection::Audio,
                    role: SdpRole::HostOffer,
                    ..
                }
            )
        },
    )?;
    emit("audio_offer_received", "audio offer received".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "audio_answer_sent",
        |event| {
            matches!(
                event,
                CandidateEvent::SdpObserved {
                    peer: PeerConnection::Audio,
                    role: SdpRole::ClientAnswer,
                    ..
                }
            )
        },
    )?;
    emit("audio_answer_sent", "audio answer sent".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "ice_connected_video",
        |event| {
            matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Video
                }
            )
        },
    )?;
    emit("ice_connected_video", "ICE connected (video)".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "ice_connected_audio",
        |event| {
            matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Audio
                }
            )
        },
    )?;
    emit("ice_connected_audio", "ICE connected (audio)".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "first_decoded_frame",
        |event| matches!(event, CandidateEvent::FirstFrame),
    )?;
    emit("first_decoded_frame", "first decoded frame".to_owned());

    wait_for_event(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "input_channel_open",
        |event| matches!(event, CandidateEvent::InputChannelReady { .. }),
    )?;
    emit("input_channel_open", "input channel open".to_owned());

    // The real GStreamer engine pings the host on its own every 500ms once the channel is open
    // (`round_trip_from_pong`, `core/src/media_gstreamer/mod.rs`) and needs no nudge from here at
    // all. The fake candidate has no such timer, so this sends one ordinary input event through
    // `Player::send_input` — the same call a shell's input path makes, not a second channel — to
    // produce a deterministic "first pong" in a dry run. By this point in the transition order
    // `first_decoded_frame` has already been confirmed, so `Player`'s phase is `Playing` and the
    // send is not dropped by the playing gate.
    //
    // It IS subject to the newer capture gate (`InputSink::send`'s `capture_active` — the
    // accreleus/photon capture-release fix): a real shell engages pointer-lock-equivalent capture
    // the moment the phase reaches `Playing` (macOS `PlayView`'s `onChange(of: phase)`), so mirror
    // that one call here rather than construct a gamepad event just to dodge the gate.
    guard.player.capture_sink().set_active(true);
    let _ = guard.player.send_input(&InputEvent::MouseMoveRelative {
        dx: 0.0,
        dy: 0.0,
        seq: None,
        tc: None,
    });

    let pong_ms = wait_for_metric(
        guard,
        collected,
        interrupt,
        start,
        TRANSITION_TIMEOUT,
        "first_pong",
    )?;
    emit("first_pong", format!("first pong (rtt {pong_ms:.1}ms)"));

    // CONNECT-SPEC Step 0: hold the session open after "first pong" so there is something to
    // observe/verify in a real run, still pumping the `Synchronize` heartbeat so the candidate's
    // bounded metric ring is never left to discard samples across the whole hold.
    let hold_deadline = Instant::now() + hold;
    while Instant::now() < hold_deadline {
        if interrupt.load(Ordering::SeqCst) {
            return Err(HarnessFailure::Interrupted("hold".into()));
        }
        let state = guard.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: start.elapsed().as_millis() as u64,
            now_unix_ms: now_unix_ms(),
        });
        ensure_no_problem(&state, "hold")?;
        std::thread::sleep(SYNC_INTERVAL);
    }
    Ok(())
}

/// Wait until an accumulated event matches `predicate`, or time out. Advances time by dispatching
/// `Synchronize` — the heartbeat that actually causes `Player` to drain the candidate — on
/// [`SYNC_INTERVAL`], and searches the *whole* accumulation on every call, not just what arrived
/// since this call started: a fake candidate (and, in principle, a real one under favourable
/// timing) can deliver several of these transitions in one drain, and the order this function
/// prints them in is this loop's call order, not their arrival order. A per-call cursor would
/// make every transition after the first in such a batch time out, having already seen the event
/// it wants just outside its own window.
#[allow(clippy::too_many_arguments)]
fn wait_for_event(
    guard: &mut StopGuard,
    collected: &Mutex<CandidateOutput>,
    interrupt: &AtomicBool,
    start: Instant,
    timeout: Duration,
    description: &'static str,
    predicate: impl Fn(&CandidateEvent) -> bool,
) -> Result<(), HarnessFailure> {
    let deadline = Instant::now() + timeout;
    let mut last_close_code: Option<u16> = None;
    loop {
        if interrupt.load(Ordering::SeqCst) {
            return Err(HarnessFailure::Interrupted(description.into()));
        }
        let state = guard.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: start.elapsed().as_millis() as u64,
            now_unix_ms: now_unix_ms(),
        });
        ensure_no_problem(&state, description)?;
        {
            let output = collected
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for event in &output.events {
                if let CandidateEvent::CloseObserved { code } = event {
                    last_close_code = Some(*code);
                }
            }
            if output.events.iter().any(&predicate) {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            eprintln!(
                "trace: timed out waiting for '{description}'; last WS close code = {last_close_code:?}"
            );
            return Err(HarnessFailure::Timeout(description.into()));
        }
        std::thread::sleep(SYNC_INTERVAL);
    }
}

/// Wait for a `MetricName::InputRttMs` sample from `CandidateInternal` — the engine's own
/// ping/pong round trip (`input.md`), and this tracer's "first pong" observation. Returns the
/// measured round-trip in milliseconds.
fn wait_for_metric(
    guard: &mut StopGuard,
    collected: &Mutex<CandidateOutput>,
    interrupt: &AtomicBool,
    start: Instant,
    timeout: Duration,
    description: &'static str,
) -> Result<f64, HarnessFailure> {
    let deadline = Instant::now() + timeout;
    loop {
        if interrupt.load(Ordering::SeqCst) {
            return Err(HarnessFailure::Interrupted(description.into()));
        }
        let state = guard.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms: start.elapsed().as_millis() as u64,
            now_unix_ms: now_unix_ms(),
        });
        ensure_no_problem(&state, description)?;
        {
            let output = collected
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(sample) = output.metrics.iter().find(|sample| {
                sample.name == MetricName::InputRttMs
                    && sample.source == MeasurementSource::CandidateInternal
            }) {
                return Ok(sample.value);
            }
        }
        if Instant::now() >= deadline {
            return Err(HarnessFailure::Timeout(description.into()));
        }
        std::thread::sleep(SYNC_INTERVAL);
    }
}

/// The trust policy a run should use: the configured pin if one was given, else `None` — the
/// caller (`main.rs`) is the one that runs [`crate::live::bootstrap_tls_pin`] (or
/// [`crate::live::verifies_against_public_roots`]) when a pin is needed, because that is a
/// network call with its own failure mode to report as its own transition-adjacent line, not
/// something this module's pure sequencing logic should hide.
pub fn trust_policy(pin: [u8; 32]) -> TrustPolicy {
    TrustPolicy {
        pin: ServerPin::Leaf { sha256: pin },
        allow_insecure_http: false,
    }
}
