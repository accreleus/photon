//! Behavioural tests for the shared player policy.
//!
//! These drive a real [`Player`] over scripted control and media adapters and assert what a shell
//! would actually observe. They are deliberately *not* tests of `next_playback_phase` in
//! isolation: the previous suite proved that table exhaustively while a second, independent
//! mapping overwrote its result on every real dispatch, so the table was green and the policy was
//! wrong (POL-01).

use quasar_client_core::capability::{Capabilities, Measurements, OsInfo};
use quasar_client_core::control::{ApiError, ErrorDetails, LaunchError, TransportError};
use quasar_client_core::failure_cause::{RequestCause, TransportCause};
use quasar_client_core::health::HealthInputs;
use quasar_client_core::ice_recovery::{IceRecoveryAction, IceRecoveryLadder};
use quasar_client_core::input::{
    InputEvent, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, STANDARD_GAMEPAD_AXES, STANDARD_GAMEPAD_BUTTONS,
};
use quasar_client_core::input_capture::{CaptureEvent, CaptureState};
use quasar_client_core::launch_outcome::LaunchRefusal;
use quasar_client_core::log_text::LogText;
use quasar_client_core::media_candidate::{
    CandidateCommand, CandidateConfig, CandidateEvent, CandidateFailure, CandidateIdentity,
    CandidateKind, CandidateOutput, CandidateRuntime, FailureKind, MeasurementClock,
    MeasurementSource, MediaCandidate, MetricName, MetricSample, NativeSurface, NativeSurfaceKind,
    NoMediaEngine, PeerConnection, ReattachMode, SdpRole, ServerPin, SystemMeasurementClock,
    TrackKind, TrustPolicy, NATIVE_SURFACE_ABI_VERSION,
};
use quasar_client_core::media_silence::StallRecovery;
use quasar_client_core::player::{
    microphone_still_present, next_playback_phase, AuthenticationState, ControlFailure,
    ControlPlane, HealthSample, HighlightItem, HighlightReason, HighlightsState, HostHold,
    LaunchFailure, LaunchIntent, LaunchPolicy, LaunchResult, LaunchStage, LibraryItem,
    LibraryItemKind, LibraryState, PlaybackEvent, PlaybackPhase, Player, PlayerAction, PlayerCodec,
    ProblemKind, ProfileOption, ProfilesState, RecoveryStand, ServerSessionState, SessionEndReason,
    SessionRecord, SessionToken, SessionsList, SignInResult, SignOutFailure, SignalingCoordinates,
    StreamDescription, StreamTelemetry, TokenExpiry,
};
use quasar_client_core::signaling::PeerConnectionId;
use quasar_client_core::wire::{
    CodecSignature, Direction, MediaSignature, SdpSignature, SignalingErrorCode, SignalingFrame,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

// --- fixtures -------------------------------------------------------------------------

fn app_id() -> Uuid {
    Uuid::from_u128(0xA001)
}

fn session_id() -> Uuid {
    Uuid::from_u128(0x5E5510)
}

fn stream() -> StreamDescription {
    StreamDescription {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: Some(PlayerCodec::H264),
        microphone_granted: false,
        rungs: Vec::new(),
        external_resize_supported: None,
        external_width: None,
        external_height: None,
        external_owner: None,
        render_width: None,
        render_height: None,
        ui_scale: None,
        playout0_ms: None,
    }
}

fn record(state: ServerSessionState) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: session_id(),
        app_id: app_id(),
        state,
        state_detail: None,
        stream: stream(),
        started_at_unix_ms: None,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: Default::default(),
    }
}

fn signaling() -> SignalingCoordinates {
    SignalingCoordinates {
        url: "wss://quasar.example/v1/signal".into(),
        token: "one-shot".into(),
        ice_servers: Vec::new(),
    }
}

fn sign_in_result(expires_at_unix_ms: Option<i64>) -> SignInResult {
    SignInResult {
        account: quasar_client_core::player::Account {
            id: Uuid::from_u128(7),
            email: "player@example.com".into(),
            username: "player".into(),
        },
        minimum_client_version: None,
        latest_client_version: None,
        expires_at_unix_ms,
    }
}

/// A real (non-headless) surface, the shape `attach_metal_layer` produces on macOS.
fn real_surface() -> NativeSurface {
    NativeSurface {
        abi_version: NATIVE_SURFACE_ABI_VERSION,
        kind: NativeSurfaceKind::MetalLayer,
        handle: 0xDEAD_BEEF,
        generation: 0,
        width_px: 1920,
        height_px: 1080,
    }
}

fn capabilities() -> Capabilities {
    Capabilities::macos_videotoolbox(
        "quasar-native-macos",
        OsInfo {
            name: "macOS".into(),
            version: "15.5".into(),
            arch: "arm64".into(),
        },
        None,
        Measurements::unmeasured(),
        Vec::new(),
    )
    // A client that decodes HEVC, whichever applemedia this machine loads (#116).
    .with_hevc(true)
}

// --- scripted control plane -----------------------------------------------------------

#[derive(Default)]
struct ControlLog {
    launches: Vec<LaunchIntent>,
    stops: Vec<Uuid>,
    mints: usize,
    swaps: Vec<(Uuid, Uuid)>,
    /// One entry per posted batch, recording how many samples it carried.
    health_batches: Vec<usize>,
    health_samples: Vec<HealthSample>,
    /// One entry per `trace/clock` post: `(client_offset_ms, uncertainty_ms)`.
    clock_posts: Vec<(f64, f64)>,
    /// One entry per `trace/events` post, the events it carried.
    trace_posts: Vec<Vec<quasar_client_core::trace_events::TraceEvent>>,
    last_capabilities: Option<serde_json::Value>,
    capability_reports: usize,
    capability_attempts_failed: usize,
    /// Report attempts the adapter refused because the device has no key.
    capability_attempts_without_key: usize,
    sign_outs: usize,
    /// What reached the server of a session's end and of a sign-out, in the order it was sent:
    /// `"health"`, `"trace"`, `"stop"` (the release) and `"sign_out"` (the revoke).
    calls: Vec<&'static str>,
    /// One entry per `set_favourite` call, in order.
    favourite_calls: Vec<(Uuid, bool)>,
    /// Tokens handed back by a restore, in order.
    restored_tokens: Vec<String>,
    list_sessions_calls: usize,
    profile_loads: usize,
    /// For each profile load, in order, how many capability reports the server had stored when
    /// it answered: the stored probe it computed eligibility and the PyroWave offer from.
    profiles_answered_against: Vec<usize>,
    /// `GET /v1/sessions/{id}` calls, whatever answered them.
    session_reads: usize,
}

/// A barrier pair a test arms after the rig is built: the fake signals `entered` once it is inside
/// a blocking control call, then waits on `release`.
type Gate = Arc<Mutex<Option<(Arc<Barrier>, Arc<Barrier>)>>>;

#[derive(Default)]
struct FakeControl {
    log: Arc<Mutex<ControlLog>>,
    sign_in: Option<Result<SignInResult, ControlFailure>>,
    /// The scripted answer to a token restore; `None` accepts the token.
    restore: Option<Result<SignInResult, ControlFailure>>,
    /// What the adapter would hand a shell to persist — set by a successful sign-in or restore,
    /// cleared by a rejected one, exactly as the real client's token handling does.
    token: Option<SessionToken>,
    launches: VecDeque<Result<LaunchResult, ControlFailure>>,
    sessions: VecDeque<Result<SessionRecord, ControlFailure>>,
    mints: VecDeque<Result<SignalingCoordinates, ControlFailure>>,
    swap: Option<Result<(), ControlFailure>>,
    listed: Vec<SessionRecord>,
    /// When set, `GET /v1/sessions` fails with this.
    list_error: Option<ControlFailure>,
    stop_failures: usize,
    /// When set, every release attempt fails with this instead of succeeding.
    stop_reply: Option<ControlFailure>,
    /// When set, every release attempt hangs this long (or until the request limit, whichever is
    /// shorter) and then fails, as a server that never answers does.
    stop_hang: Option<Duration>,
    /// When set, a capability report hangs this long (or until the request limit, whichever is
    /// shorter) and then fails. The wait is added to `report_wait` rather than slept.
    report_hang: Option<Duration>,
    /// Total time the hung reports would have spent, bounded by the limit the player set.
    report_wait: Arc<Mutex<Duration>>,
    /// The request limit the player last set ([`ControlPlane::set_request_limit`]); shared so the
    /// test can read what the player asked for after it moved the control plane into itself.
    request_limit: Arc<Mutex<Option<Duration>>>,
    /// Every limit the player set, in order (`None` is the limit being lifted).
    request_limits: Arc<Mutex<Vec<Option<Duration>>>>,
    /// When set, the revoke fails with this; the token is forgotten anyway, as the real client
    /// does (`ControlClient::sign_out`).
    sign_out_reply: Option<SignOutFailure>,
    /// Tripped from "another thread" the moment a launch is issued, to model a user pressing
    /// cancel while the request is in flight. Shared so a test can arm it *after* building the
    /// player it belongs to.
    cancel_on_launch: Arc<Mutex<Option<quasar_client_core::player::CancellationToken>>>,
    /// Parks inside the session poll until the test releases it, modelling a real blocking HTTP
    /// call made while the stream is up. `(entered, release)`: the fake signals the first once it
    /// is inside the call, then waits on the second.
    ///
    /// The poll, not the launch: a launch while a stream is live is refused by policy before it
    /// reaches the control plane, whereas the heartbeat poll runs on every tick of a live session
    /// — so it is the call that actually overlaps the input hot path.
    session_gate: Gate,
    /// Scripted answers for `report_health`, popped in order; `None` remaining means "succeed".
    health_failures: VecDeque<ControlFailure>,
    /// When set, every `set_favourite` call fails with this instead of succeeding.
    favourite_reply: Option<ControlFailure>,
    /// Set by a successful `DELETE`, holding the end reason the server had cached before it.
    /// From then on every read says `stopping` with that reason and nothing else: the release
    /// moves the row to `stopping` (`control-api.md`), and the server drops every later
    /// `session_metrics` sample, the only source of `app_launch_state` (`agent-api.md`). Cleared
    /// by a launch.
    released_with: Option<Option<SessionEndReason>>,
    /// The end reason on the last record a read served: what the server has cached so far.
    cached_end_reason: Option<SessionEndReason>,
    /// When set, the `DELETE`'s `202` body instead of the default (the `stopping` record above).
    stop_body: Option<Option<SessionRecord>>,
    /// Scripted answer for `load_highlights`; `None` returns an empty list.
    highlights: Option<Result<Vec<HighlightItem>, ControlFailure>>,
    profiles_reply: Option<Result<Vec<ProfileOption>, ControlFailure>>,
    /// One-shot failures, one slot per control method, so a test aims a failure at exactly the
    /// call it means to (the session poll runs before signaling recovery in the same tick, so a
    /// shared slot would hand the failure to the wrong one). Shared so a test arms it *after* the
    /// player is built and playing.
    armed: Arc<Mutex<Armed>>,
    /// See [`FakeControl::echoing_session_ids`].
    echo_session_ids: bool,
}

#[derive(Default)]
struct Armed {
    /// Run at the start of every session read, signaling mint and stats post: a request that takes time
    /// moves the test's clock on here.
    on_request: Option<Box<dyn FnMut() + Send>>,
    library: Option<ControlFailure>,
    app_profiles: Option<ControlFailure>,
    session: Option<ControlFailure>,
    mint: Option<ControlFailure>,
    stats: Option<ControlFailure>,
    capabilities: Option<ControlFailure>,
    profiles: Option<ControlFailure>,
    /// The vault could not hand this device a key (ACC-140): a capability report has no address.
    /// Shared, so a test can flip it once the player exists (the key "appears later").
    no_device_key: bool,
    /// Session reads answered, in order, before anything else the fake would answer.
    session_reads: VecDeque<Result<SessionRecord, ControlFailure>>,
}

impl Armed {
    fn request_made(&mut self) {
        if let Some(run) = self.on_request.as_mut() {
            run();
        }
    }
}

impl FakeControl {
    fn new() -> Self {
        FakeControl {
            sign_in: Some(Ok(sign_in_result(None))),
            ..FakeControl::default()
        }
    }

    /// Model a device whose key is unreadable, so a capability report cannot be addressed.
    fn without_device_key(self) -> Self {
        self.armed.lock().unwrap().no_device_key = true;
        self
    }

    fn with_launch(mut self, result: Result<LaunchResult, ControlFailure>) -> Self {
        self.launches.push_back(result);
        self
    }

    fn with_sessions(mut self, states: impl IntoIterator<Item = ServerSessionState>) -> Self {
        for state in states {
            self.sessions.push_back(Ok(record(state)));
        }
        self
    }

    /// Fail the next `count` session polls. The launch stays alive and keeps polling, which is
    /// the path a `Retry-After` can actually buy time on.
    fn with_session_failures(mut self, count: usize, failure: ControlFailure) -> Self {
        for _ in 0..count {
            self.sessions.push_back(Err(failure.clone()));
        }
        self
    }

    /// Reply to the session release (`DELETE`) with `failure` instead of succeeding.
    fn with_stop_reply(mut self, failure: ControlFailure) -> Self {
        self.stop_reply = Some(failure);
        self
    }

    /// Fail the revoke with `failure`; the token is still forgotten.
    fn with_sign_out_reply(mut self, failure: SignOutFailure) -> Self {
        self.sign_out_reply = Some(failure);
        self
    }

    /// Fail the next `count` `report_health` calls with `failure` before succeeding.
    fn with_health_failures(mut self, count: usize, failure: ControlFailure) -> Self {
        for _ in 0..count {
            self.health_failures.push_back(failure.clone());
        }
        self
    }

    /// Every `set_favourite` call fails with `failure` instead of succeeding.
    fn with_favourite_reply(mut self, failure: ControlFailure) -> Self {
        self.favourite_reply = Some(failure);
        self
    }

    /// Script the answer `load_highlights` returns.
    fn with_highlights(mut self, result: Result<Vec<HighlightItem>, ControlFailure>) -> Self {
        self.highlights = Some(result);
        self
    }

    /// Serve every session read and release body under the id it was asked for, as a real server
    /// does, so a test can run two sessions with different ids.
    fn echoing_session_ids(mut self) -> Self {
        self.echo_session_ids = true;
        self
    }
}

impl ControlPlane for FakeControl {
    fn sign_in(&mut self, _email: &str, _password: &str) -> Result<SignInResult, ControlFailure> {
        let result = self
            .sign_in
            .take()
            .unwrap_or_else(|| Ok(sign_in_result(None)));
        if let Ok(session) = &result {
            self.token = Some(SessionToken {
                access_token: "minted-token".into(),
                expires_at_unix_ms: session.expires_at_unix_ms,
            });
        }
        result
    }

    fn restore_session(
        &mut self,
        access_token: &str,
        expires_at_unix_ms: Option<i64>,
    ) -> Result<SignInResult, ControlFailure> {
        self.log
            .lock()
            .unwrap()
            .restored_tokens
            .push(access_token.to_string());
        let result = self
            .restore
            .take()
            .unwrap_or_else(|| Ok(sign_in_result(expires_at_unix_ms)));
        match &result {
            Ok(_) => {
                self.token = Some(SessionToken {
                    access_token: access_token.to_string(),
                    expires_at_unix_ms,
                });
            }
            // A token the server rejected must not survive in the adapter, or the next call goes
            // out with a credential already known to be dead.
            Err(_) => self.token = None,
        }
        result
    }

    fn session_token(&self) -> Option<SessionToken> {
        self.token.clone()
    }

    fn sign_out(&mut self) -> Result<(), SignOutFailure> {
        self.log.lock().unwrap().sign_outs += 1;
        self.log.lock().unwrap().calls.push("sign_out");
        self.token = None;
        match &self.sign_out_reply {
            Some(failure) => Err(failure.clone()),
            None => Ok(()),
        }
    }

    fn report_capabilities(&mut self, capabilities: &Capabilities) -> Result<(), ControlFailure> {
        if let Some(hang) = self.report_hang {
            let limit = *self.request_limit.lock().unwrap();
            *self.report_wait.lock().unwrap() += limit.map_or(hang, |limit| limit.min(hang));
            return Err(ControlFailure::other("timed out", true));
        }
        if self.armed.lock().unwrap().no_device_key {
            self.log.lock().unwrap().capability_attempts_without_key += 1;
            return Err(ControlFailure::NoDeviceKey);
        }
        if let Some(failure) = self.armed.lock().unwrap().capabilities.take() {
            self.log.lock().unwrap().capability_attempts_failed += 1;
            return Err(failure);
        }
        self.log.lock().unwrap().capability_reports += 1;
        self.log.lock().unwrap().last_capabilities = Some(capabilities.to_value());
        Ok(())
    }

    fn load_library(&mut self) -> Result<Vec<LibraryItem>, ControlFailure> {
        if let Some(failure) = self.armed.lock().unwrap().library.take() {
            return Err(failure);
        }
        Ok(vec![LibraryItem {
            id: app_id(),
            name: "Test App".into(),
            description: String::new(),
            cover_url: None,
            hero_url: None,
            logo_url: None,
            advertised_stream: None,
            favourite: false,
            kind: LibraryItemKind::Game,
            genres: Vec::new(),
            added_at_unix_ms: None,
            external_source: String::new(),
            parent_app_id: None,
            details: Default::default(),
        }])
    }

    fn set_favourite(&mut self, app_id: Uuid, favourite: bool) -> Result<(), ControlFailure> {
        self.log
            .lock()
            .unwrap()
            .favourite_calls
            .push((app_id, favourite));
        match &self.favourite_reply {
            Some(failure) => Err(failure.clone()),
            None => Ok(()),
        }
    }

    fn load_highlights(&mut self) -> Result<Vec<HighlightItem>, ControlFailure> {
        self.highlights.clone().unwrap_or(Ok(Vec::new()))
    }

    fn load_app_profiles(&mut self, _app_id: Uuid) -> Result<Vec<ProfileOption>, ControlFailure> {
        if let Some(failure) = self.armed.lock().unwrap().app_profiles.take() {
            return Err(failure);
        }
        self.load_profiles()
    }

    fn load_profiles(&mut self) -> Result<Vec<ProfileOption>, ControlFailure> {
        {
            let mut log = self.log.lock().unwrap();
            log.profile_loads += 1;
            let stored = log.capability_reports;
            log.profiles_answered_against.push(stored);
        }
        if let Some(failure) = self.armed.lock().unwrap().profiles.take() {
            return Err(failure);
        }
        if let Some(reply) = &self.profiles_reply {
            return reply.clone();
        }
        Ok(vec![ProfileOption {
            id: "1080p60".into(),
            name: "1080p60".into(),
            eligible: true,
            risky: false,
            reasons: Vec::new(),
            reason_codes: vec![],
            nominal: Default::default(),
            recommended: true,
            rungs: Vec::new(),
            pyrowave: None,
        }])
    }

    fn list_sessions(&mut self) -> Result<Vec<SessionRecord>, ControlFailure> {
        self.log.lock().unwrap().list_sessions_calls += 1;
        match &self.list_error {
            Some(error) => Err(error.clone()),
            None => Ok(self.listed.clone()),
        }
    }

    fn launch(
        &mut self,
        intent: &LaunchIntent,
        cancel: &quasar_client_core::player::CancellationToken,
    ) -> Result<LaunchResult, ControlFailure> {
        self.log.lock().unwrap().launches.push(intent.clone());
        if let Some(token) = self.cancel_on_launch.lock().unwrap().take() {
            // The user pressed cancel while this request was outstanding.
            token.cancel();
        }
        let _ = cancel;
        self.released_with = None;
        self.cached_end_reason = None;
        self.launches.pop_front().unwrap_or(Ok(LaunchResult {
            session: record(ServerSessionState::Pending),
            signaling: signaling(),
            webtransport: None,
        }))
    }

    fn session(&mut self, session_id: Uuid) -> Result<SessionRecord, ControlFailure> {
        self.log.lock().unwrap().session_reads += 1;
        self.armed.lock().unwrap().request_made();
        let read = match self.released_with {
            Some(reason) => Ok(released_record(reason)),
            None => {
                let read = self.scripted_session_read();
                if let Ok(served) = &read {
                    self.cached_end_reason = served.end_reason;
                }
                read
            }
        };
        let echo = self.echo_session_ids;
        read.map(|record| {
            if echo {
                SessionRecord {
                    id: session_id,
                    ..record
                }
            } else {
                record
            }
        })
    }

    fn swap_app(&mut self, session_id: Uuid, app_id: Uuid) -> Result<(), ControlFailure> {
        self.log.lock().unwrap().swaps.push((session_id, app_id));
        self.swap.take().unwrap_or(Ok(()))
    }

    fn mint_signaling(
        &mut self,
        _session_id: Uuid,
    ) -> Result<SignalingCoordinates, ControlFailure> {
        self.log.lock().unwrap().mints += 1;
        self.armed.lock().unwrap().request_made();
        if let Some(failure) = self.armed.lock().unwrap().mint.take() {
            return Err(failure);
        }
        self.mints.pop_front().unwrap_or_else(|| Ok(signaling()))
    }

    fn report_health(
        &mut self,
        _session_id: Uuid,
        samples: &[HealthSample],
    ) -> Result<(), ControlFailure> {
        self.log.lock().unwrap().health_batches.push(samples.len());
        self.log.lock().unwrap().calls.push("health");
        self.armed.lock().unwrap().request_made();
        if let Some(failure) = self.armed.lock().unwrap().stats.take() {
            return Err(failure);
        }
        self.log
            .lock()
            .unwrap()
            .health_samples
            .extend_from_slice(samples);
        match self.health_failures.pop_front() {
            Some(failure) => Err(failure),
            None => Ok(()),
        }
    }

    fn report_clock_offset(
        &mut self,
        _session_id: Uuid,
        client_offset_ms: f64,
        uncertainty_ms: f64,
    ) -> Result<(), ControlFailure> {
        self.log
            .lock()
            .unwrap()
            .clock_posts
            .push((client_offset_ms, uncertainty_ms));
        Ok(())
    }

    fn report_trace_events(
        &mut self,
        _session_id: Uuid,
        events: &[quasar_client_core::trace_events::TraceEvent],
    ) -> Result<(), ControlFailure> {
        self.log.lock().unwrap().trace_posts.push(events.to_vec());
        self.log.lock().unwrap().calls.push("trace");
        Ok(())
    }

    fn set_credential_transport(
        &mut self,
        _transport: quasar_client_core::control::CredentialTransport,
    ) {
        // A scripted fake: there is no base URL and nothing reaches a wire.
    }

    fn set_request_limit(&mut self, limit: Option<Duration>) {
        *self.request_limit.lock().unwrap() = limit;
        self.request_limits.lock().unwrap().push(limit);
    }

    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure> {
        self.log.lock().unwrap().stops.push(session_id);
        self.log.lock().unwrap().calls.push("stop");
        if let Some(hang) = self.stop_hang {
            let limit = *self.request_limit.lock().unwrap();
            std::thread::sleep(limit.map_or(hang, |limit| limit.min(hang)));
            return Err(ControlFailure::other("the server never answered", true));
        }
        if self.stop_failures > 0 {
            self.stop_failures -= 1;
            return Err(ControlFailure::other("teardown refused", true));
        }
        if let Some(failure) = &self.stop_reply {
            return Err(failure.clone());
        }
        if self.released_with.is_none() {
            self.released_with = Some(self.cached_end_reason);
        }
        Ok(())
    }

    fn stop_returning_record(
        &mut self,
        session_id: Uuid,
    ) -> Result<Option<SessionRecord>, ControlFailure> {
        self.stop(session_id)?;
        let body = self
            .stop_body
            .clone()
            .unwrap_or_else(|| self.released_with.map(released_record));
        let echo = self.echo_session_ids;
        Ok(body.map(|record| {
            if echo {
                SessionRecord {
                    id: session_id,
                    ..record
                }
            } else {
                record
            }
        }))
    }
}

impl FakeControl {
    fn scripted_session_read(&mut self) -> Result<SessionRecord, ControlFailure> {
        if let Some(read) = self.armed.lock().unwrap().session_reads.pop_front() {
            return read;
        }
        if let Some(failure) = self.armed.lock().unwrap().session.take() {
            return Err(failure);
        }
        let gate = self.session_gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.wait();
            release.wait();
        }
        self.sessions
            .pop_front()
            .unwrap_or(Ok(record(ServerSessionState::Running)))
    }
}

/// The record after the client's `DELETE`: `stopping`, keeping the reason cached before it.
fn released_record(end_reason: Option<SessionEndReason>) -> SessionRecord {
    SessionRecord {
        end_reason,
        ..record(ServerSessionState::Stopping)
    }
}

// --- scripted media candidate ---------------------------------------------------------

#[derive(Default)]
struct CandidateLog {
    commands: Vec<CandidateCommand>,
    configures: usize,
    /// The trust policy handed to each `configure`, in order (#102). The engine reads this off
    /// the runtime, so it is the only place a test can see which policy the *next* signaling
    /// socket would be opened under.
    configured_trust: Vec<TrustPolicy>,
}

impl CandidateLog {
    /// The input events sent, decoded back from the wire payloads.
    fn sent_input(&self) -> Vec<InputEvent> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                CandidateCommand::SendInput(payload) => serde_json::from_slice(payload).ok(),
                _ => None,
            })
            .collect()
    }

    fn count(&self, matcher: impl Fn(&CandidateCommand) -> bool) -> usize {
        self.commands.iter().filter(|c| matcher(c)).count()
    }

    /// `MediaSession.reattach` on every `Attach` command, in order — the coordinates'
    /// provenance (CONNECT-SPEC step 7 vs step 8), not whether the engine had attached before.
    fn attach_reattach_flags(&self) -> Vec<bool> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                CandidateCommand::Attach(session) => Some(session.reattach),
                _ => None,
            })
            .collect()
    }

    /// The mode of every `Reattach` command, in order: what each replacement socket asks the host
    /// for when it opens.
    fn reattach_modes(&self) -> Vec<ReattachMode> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                CandidateCommand::Reattach { mode, .. } => Some(*mode),
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Default)]
struct CandidateHandle {
    log: Arc<Mutex<CandidateLog>>,
    queued: Arc<Mutex<VecDeque<CandidateEvent>>>,
    queued_metrics: Arc<Mutex<Vec<MetricSample>>>,
    stop_failures: Arc<Mutex<usize>>,
    fail_attach: Arc<Mutex<bool>>,
    fail_input: Arc<Mutex<bool>>,
    /// Refuse this many `HoldStreamAudio` commands before accepting one.
    hold_failures: Arc<Mutex<usize>>,
    /// Every `SendInput` that reached the engine, whether it went out or was refused: what
    /// "nothing was sent" is measured against, since a refused send leaves no log entry.
    input_attempts: Arc<Mutex<usize>>,
    /// `MediaCandidate::frame_sample_span_ns`: zero unless a test models an engine that reports
    /// frames in batches.
    frame_sample_span_ns: Arc<Mutex<u64>>,
}

impl CandidateHandle {
    /// Queue events the engine will report on the next drain.
    fn emit(&self, events: impl IntoIterator<Item = CandidateEvent>) {
        self.queued.lock().unwrap().extend(events);
    }

    /// Queue metric samples the engine will report on the next drain.
    fn emit_metrics(&self, samples: impl IntoIterator<Item = MetricSample>) {
        self.queued_metrics.lock().unwrap().extend(samples);
    }

    /// Queue the sequence a healthy attach produces, ending in a presentable frame.
    fn emit_playing(&self) {
        self.emit([
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Video,
            },
            CandidateEvent::InputChannelReady {
                ordered: true,
                reliable: true,
            },
            CandidateEvent::FirstFrame,
        ]);
    }
}

struct FakeCandidate(CandidateHandle);

impl MediaCandidate for FakeCandidate {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "test".into(),
            presentation_path: "test".into(),
        }
    }

    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        let mut log = self.0.log.lock().unwrap();
        log.configures += 1;
        log.configured_trust.push(runtime.config.trust);
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        if matches!(command, CandidateCommand::Attach(_)) && *self.0.fail_attach.lock().unwrap() {
            return Err(CandidateFailure::Media("attach refused".into()));
        }
        if matches!(command, CandidateCommand::SendInput(_)) {
            *self.0.input_attempts.lock().unwrap() += 1;
            if *self.0.fail_input.lock().unwrap() {
                return Err(CandidateFailure::Media("input channel closed".into()));
            }
        }
        if matches!(command, CandidateCommand::HoldStreamAudio(_)) {
            let mut remaining = self.0.hold_failures.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                return Err(CandidateFailure::Media("hold refused".into()));
            }
        }
        if matches!(command, CandidateCommand::Stop) {
            let mut remaining = self.0.stop_failures.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                return Err(CandidateFailure::Media("stop refused".into()));
            }
        }
        self.0.log.lock().unwrap().commands.push(command);
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        CandidateOutput {
            events: self.0.queued.lock().unwrap().drain(..).collect(),
            metrics: self.0.queued_metrics.lock().unwrap().drain(..).collect(),
        }
    }

    fn frame_sample_span_ns(&self) -> u64 {
        *self.0.frame_sample_span_ns.lock().unwrap()
    }
}

// --- harness --------------------------------------------------------------------------

struct Rig {
    player: Player,
    control: Arc<Mutex<ControlLog>>,
    media: CandidateHandle,
    cancel_on_launch: Arc<Mutex<Option<quasar_client_core::player::CancellationToken>>>,
    /// Arms `FakeControl::session_gate` after the rig is built.
    gate: Gate,
}

impl Rig {
    fn new(control: FakeControl) -> Rig {
        let media = CandidateHandle::default();
        let candidate = FakeCandidate(media.clone());
        Rig::with_candidate(control, Box::new(candidate), media)
    }

    /// Build a rig over an arbitrary candidate. `media` is the handle the returned rig reports;
    /// for a candidate that is not `FakeCandidate` it is inert, which is the point - the test is
    /// about what the *policy* does with what the engine returned.
    fn with_candidate(
        control: FakeControl,
        candidate: Box<dyn MediaCandidate>,
        media: CandidateHandle,
    ) -> Rig {
        let control_log = control.log.clone();
        let cancel_on_launch = control.cancel_on_launch.clone();
        let gate = control.session_gate.clone();
        let runtime = CandidateRuntime {
            surface: NativeSurface::headless(1920, 1080),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        };
        Rig {
            player: Player::new(Box::new(control), candidate, runtime),
            control: control_log,
            media,
            cancel_on_launch,
            gate,
        }
    }

    /// Override the per-stage launch deadlines for this rig.
    fn with_launch_policy(mut self, policy: LaunchPolicy) -> Rig {
        self.player = std::mem::replace(
            &mut self.player,
            Player::new(
                Box::new(FakeControl::new()),
                Box::new(FakeCandidate(CandidateHandle::default())),
                CandidateRuntime {
                    surface: NativeSurface::headless(16, 16),
                    clock: Arc::new(SystemMeasurementClock::new()),
                    config: CandidateConfig::default(),
                },
            ),
        )
        .with_launch_policy(policy);
        self
    }

    /// A signed-in rig whose engine and policy measure by `clock` instead of the system's, for
    /// the tests where a sample's time against policy's own reading matters.
    fn signed_in_on(control: FakeControl, clock: Arc<dyn MeasurementClock>) -> Rig {
        let media = CandidateHandle::default();
        let candidate = FakeCandidate(media.clone());
        let control_log = control.log.clone();
        let cancel_on_launch = control.cancel_on_launch.clone();
        let gate = control.session_gate.clone();
        let runtime = CandidateRuntime {
            surface: NativeSurface::headless(1920, 1080),
            clock,
            config: CandidateConfig::default(),
        };
        let mut rig = Rig {
            player: Player::new(Box::new(control), Box::new(candidate), runtime),
            control: control_log,
            media,
            cancel_on_launch,
            gate,
        };
        rig.player.dispatch(PlayerAction::SignIn {
            email: "player@example.com".into(),
            password: "hunter2".into(),
        });
        rig
    }

    fn signed_in(control: FakeControl) -> Rig {
        let mut rig = Rig::new(control);
        rig.player.dispatch(PlayerAction::SignIn {
            email: "player@example.com".into(),
            password: "hunter2".into(),
        });
        rig
    }

    /// Like `Rig::new`, but the `Player` is armed with `expect_shell_surface` — the real shell's
    /// own construction path, which waits for the shell to call
    /// `attach_surface` before ever issuing `Attach`. `Rig::new`'s plain construction instead
    /// matches every direct `Player::new` caller that is not a shell (`quasar-harness` included):
    /// an explicitly headless, already-final `NativeSurface`, attaching on the spot — see
    /// `launch_with_a_declared_headless_surface_attaches_immediately` below for that contrast.
    fn expecting_shell_surface(control: FakeControl) -> Rig {
        let media = CandidateHandle::default();
        let candidate = FakeCandidate(media.clone());
        let control_log = control.log.clone();
        let cancel_on_launch = control.cancel_on_launch.clone();
        let gate = control.session_gate.clone();
        let runtime = CandidateRuntime {
            // The real shell's placeholder (`NativeSurface::headless(1, 1)`)
            // rather than `with_candidate`'s deliberately-
            // sized one — distinguishing the two is the whole point of this rig.
            surface: NativeSurface::headless(1, 1),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        };
        Rig {
            player: Player::new(Box::new(control), Box::new(candidate), runtime)
                .expect_shell_surface(),
            control: control_log,
            media,
            cancel_on_launch,
            gate,
        }
    }

    fn signed_in_expecting_shell_surface(control: FakeControl) -> Rig {
        let mut rig = Rig::expecting_shell_surface(control);
        rig.player.dispatch(PlayerAction::SignIn {
            email: "player@example.com".into(),
            password: "hunter2".into(),
        });
        rig
    }

    fn tick(&mut self, now_monotonic_ms: u64) {
        self.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms,
            now_unix_ms: 0,
        });
    }

    fn tick_at(&mut self, now_monotonic_ms: u64, now_unix_ms: i64) {
        self.player.dispatch(PlayerAction::Synchronize {
            now_monotonic_ms,
            now_unix_ms,
        });
    }

    fn launch(&mut self) {
        self.player.dispatch(PlayerAction::Launch {
            app_id: app_id(),
            profile_id: None,
            microphone: false,
        });
    }

    fn phase(&self) -> PlaybackPhase {
        self.player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .phase
    }

    fn stream_health(&self) -> quasar_client_core::stream_health::StreamHealth {
        self.player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .stream_health
            .clone()
    }

    fn problem_kind(&self) -> Option<ProblemKind> {
        self.player
            .state()
            .problem
            .as_ref()
            .map(|problem| problem.kind.clone())
    }

    /// Drive a launch all the way to `Playing`.
    ///
    /// Also engages capture, mirroring the real shell (`PlayView` enters capture the moment the
    /// phase reaches `Playing`) — most send-input tests exercise keyboard/mouse events and expect
    /// them to reach the engine, which now additionally requires capture to be active (see
    /// `InputSink::send`'s capture gate). A test that specifically wants to exercise the
    /// *released* state calls `capture_sink().set_active(false)` after this.
    fn play(&mut self) {
        self.launch();
        self.media.emit_playing();
        self.tick(1_000);
        assert_eq!(self.phase(), PlaybackPhase::Playing, "expected playback");
        self.player.capture_sink().set_active(true);
    }
}

fn running_control() -> FakeControl {
    FakeControl::new()
        .with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Running),
            signaling: signaling(),
            webtransport: None,
        }))
        .with_sessions([
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
        ])
}

// --- account ---------------------------------------------------------------------------

#[test]
fn sign_in_populates_the_account_and_resets_derived_state() {
    let mut rig = Rig::new(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    assert!(matches!(
        state.authentication,
        AuthenticationState::SignedIn { .. }
    ));
    assert_eq!(state.library, LibraryState::Unloaded);
    assert_eq!(state.profiles, ProfilesState::Unloaded);
}

#[test]
fn a_client_too_old_rejection_carries_both_versions_to_the_problem() {
    // NCR-09 story 8: a 426 (surfaced to the policy as `ControlFailure::Incompatible`) must let a
    // shell render "you need at least X, the server also offers Y" without parsing `message` back
    // apart — the two versions ride the problem as their own fields.
    let mut rig = Rig::new(FakeControl {
        sign_in: Some(Err(ControlFailure::Incompatible {
            message: "client too old".into(),
            min_client_version: Some("9.9.0".into()),
            latest_client_version: Some("9.9.5".into()),
        })),
        ..FakeControl::new()
    });
    let state = rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });

    assert!(matches!(state.authentication, AuthenticationState::Failed));
    let problem = state.problem.expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Compatibility);
    assert!(!problem.retryable);
    assert_eq!(problem.min_client_version.as_deref(), Some("9.9.0"));
    assert_eq!(problem.latest_client_version.as_deref(), Some("9.9.5"));
}

// --- P06-017: a 426 on any bearer call is the same UpdateRequired state ------------------------

fn client_too_old() -> ControlFailure {
    ControlFailure::Incompatible {
        message: "client too old".into(),
        min_client_version: Some("9.9.0".into()),
        latest_client_version: Some("9.9.5".into()),
    }
}

fn assert_update_required(state: &quasar_client_core::player::PlayerState) {
    let problem = state.problem.as_ref().expect("an update-required problem");
    assert_eq!(problem.kind, ProblemKind::Compatibility);
    assert!(!problem.retryable);
    assert_eq!(problem.min_client_version.as_deref(), Some("9.9.0"));
    assert_eq!(problem.latest_client_version.as_deref(), Some("9.9.5"));
    assert!(
        !problem.message.contains("may still hold"),
        "a 426 must not be buried under a leaked-session warning: {}",
        problem.message
    );
}

/// The session was ended cleanly: media stopped, the server slot released (or refused by the same
/// gate) exactly once, and the update-required problem survived the teardown.
fn assert_stopped_cleanly(rig: &Rig) {
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1, "one DELETE");
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop)),
        1,
        "the engine was stopped"
    );
    assert_update_required(rig.player.state());
}

/// A playing rig whose DELETE is refused by the same gate (as a real server would), plus the
/// shared failure slots.
fn gated_rig() -> (Rig, Arc<Mutex<Armed>>) {
    let control = running_control().with_stop_reply(client_too_old());
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    (rig, armed)
}

#[test]
fn a_426_on_the_library_load_is_the_update_required_state() {
    let control = FakeControl::new();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    armed.lock().unwrap().library = Some(client_too_old());
    let state = rig
        .player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    assert!(
        armed.lock().unwrap().library.is_none(),
        "the load consumed it"
    );
    assert_eq!(state.library, LibraryState::Failed);
    assert_update_required(&state);
}

#[test]
fn a_426_on_launch_is_the_update_required_state() {
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(client_too_old())));
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().launches.len(), 1);
    assert_update_required(rig.player.state());
}

#[test]
fn a_426_on_the_session_poll_is_update_required_and_stops_the_session() {
    let (mut rig, armed) = gated_rig();
    armed.lock().unwrap().session = Some(client_too_old());
    rig.tick(2_000);
    assert!(
        armed.lock().unwrap().session.is_none(),
        "the poll consumed it"
    );
    assert_stopped_cleanly(&rig);
}

#[test]
fn a_426_on_the_stats_post_is_update_required_and_stops_the_session() {
    let (mut rig, armed) = gated_rig();
    armed.lock().unwrap().stats = Some(client_too_old());
    let batches_before = rig.control.lock().unwrap().health_batches.len();
    // `play()` queued one automatic sample; 63 more reach the 64-sample cap and force a flush.
    for i in 0..63 {
        rig.player.dispatch(PlayerAction::ReportHealth {
            observed_at_unix_ms: i,
            inputs: HealthInputs::default(),
            telemetry: StreamTelemetry::default(),
        });
    }
    assert!(
        armed.lock().unwrap().stats.is_none(),
        "the stats post consumed it"
    );
    assert!(rig.control.lock().unwrap().health_batches.len() > batches_before);
    assert_stopped_cleanly(&rig);
}

#[test]
fn a_426_on_the_signaling_token_mint_is_update_required_and_stops_the_session() {
    let (mut rig, armed) = gated_rig();
    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    let mints_before = rig.control.lock().unwrap().mints;
    armed.lock().unwrap().mint = Some(client_too_old());
    rig.tick(2_600);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 1,
        "the mint was attempted"
    );
    assert!(armed.lock().unwrap().mint.is_none(), "the mint consumed it");
    assert_stopped_cleanly(&rig);
}

#[test]
fn a_426_on_a_swap_is_update_required_and_stops_the_session() {
    let control = running_control().with_stop_reply(client_too_old());
    let mut control = control;
    control.swap = Some(Err(client_too_old()));
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: app_id() });
    assert_eq!(rig.control.lock().unwrap().swaps.len(), 1);
    assert_stopped_cleanly(&rig);
}

#[test]
fn a_426_on_a_favourite_toggle_is_update_required_and_stops_the_session() {
    let control = running_control()
        .with_stop_reply(client_too_old())
        .with_favourite_reply(client_too_old());
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    rig.player.dispatch(PlayerAction::SetFavourite {
        app_id: app_id(),
        favourite: true,
    });
    assert_stopped_cleanly(&rig);
}

#[test]
fn a_426_that_also_refuses_the_release_sends_no_further_delete() {
    let (mut rig, armed) = gated_rig();
    armed.lock().unwrap().session = Some(client_too_old());
    rig.tick(2_000);
    assert_stopped_cleanly(&rig);
    // Later heartbeats and a sign-out must not retry a DELETE the gate will keep refusing.
    rig.tick(10_000);
    rig.player.dispatch(PlayerAction::SignOut);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
}

/// ACC-125: the DELETE can be the first call the version gate refuses -- a user Stop whose final
/// stats flush is empty sends nothing else. The user still has to be told to update.
#[test]
fn a_user_stop_whose_delete_is_the_first_426_ends_with_the_update_required_problem() {
    let (mut rig, _armed) = gated_rig();
    assert!(rig.player.state().problem.is_none());
    rig.player.dispatch(PlayerAction::Stop);
    assert_stopped_cleanly(&rig);
}

/// A media failure ends the session and its DELETE is then refused by the version gate: the
/// update-required problem is the one the user can act on, so it is shown instead of the media one.
#[test]
fn a_426_on_the_release_after_a_media_failure_shows_update_required() {
    let (mut rig, _armed) = gated_rig();
    rig.media.emit([CandidateEvent::Failed {
        message: "pipeline broke".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(10);
    assert_update_required(rig.player.state());
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
}

/// A transient DELETE failure leaves the release owed (`Stopping`/failed with cleanup pending);
/// the sign-out then spends the last attempt, and the gate refuses it. That is an update-required
/// state, not a leak: no "after 10 attempts" note, no further DELETE. (Fails on the old code,
/// which exhausted `stop_attempts` and then wrote that note at sign-out.)
#[test]
fn a_426_on_the_sign_out_release_is_not_reported_as_a_leak_and_sends_no_third_delete() {
    let mut control = running_control().with_stop_reply(client_too_old());
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.media.emit([CandidateEvent::Failed {
        message: "pipeline broke".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(10);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Media));
    assert!(rig
        .player
        .state()
        .problem
        .as_ref()
        .unwrap()
        .message
        .contains("still being retried"));

    rig.player.dispatch(PlayerAction::SignOut);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        2,
        "sign-out spends the last attempt"
    );
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert!(
        !problem.message.contains("may still hold") && !problem.message.contains("attempts"),
        "a gated release is not a leak report: {}",
        problem.message
    );
    // The earlier "still being retried" suffix is now false and the user must be told to update.
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Compatibility));
    assert!(!problem.message.contains("still being retried"));
    assert_update_required(rig.player.state());
    rig.tick(10_000);
    rig.player.dispatch(PlayerAction::SignOut);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        2,
        "no third DELETE"
    );
}

/// The same, but the gate refuses the heartbeat retry instead of the sign-out.
#[test]
fn a_426_on_a_release_retry_replaces_the_still_being_retried_media_problem() {
    let mut control = running_control().with_stop_reply(client_too_old());
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.media.emit([CandidateEvent::Failed {
        message: "pipeline broke".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(10);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Media));
    rig.tick(1_000_000);
    assert_update_required(rig.player.state());
    assert_eq!(rig.control.lock().unwrap().stops.len(), 2);
}

/// A second teardown of a gate-refused session must not send another DELETE.
#[test]
fn a_stop_after_a_gated_failure_sends_no_second_delete() {
    let (mut rig, _armed) = gated_rig();
    rig.media.emit([CandidateEvent::Failed {
        message: "pipeline broke".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(10);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(1_000_000);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
}

/// A stalled launch whose release DELETE is gated ends as update-required: no launch-stage
/// attribution and no Retry offer, since the same build is refused again.
#[test]
fn a_stalled_launch_with_a_gated_release_is_update_required_not_retryable() {
    let control = running_control().with_stop_reply(client_too_old());
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    rig.tick(20_000);
    assert_update_required(rig.player.state());
    let problem = rig.player.state().problem.clone().unwrap();
    assert!(problem.launch_failure.is_none(), "no launch-stage blame");
    assert!(!problem.retryable);
}

/// An audio takeover outcome is informational, so a gated Stop may replace it.
#[test]
fn a_gated_stop_replaces_an_informational_audio_takeover_problem() {
    let (mut rig, _armed) = gated_rig();
    rig.media.emit([CandidateEvent::SignalingError {
        peer: PeerConnection::Audio,
        code: Some(SignalingErrorCode::TakeoverAbandoned),
        message: "no".into(),
    }]);
    rig.tick(2_000);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::TakeoverAbandoned));
    rig.player.dispatch(PlayerAction::Stop);
    assert_update_required(rig.player.state());
}

/// Neither a takeover nor an abandoned video handover releases the session, so a gated rig sees no
/// DELETE at all.
#[test]
fn taken_over_and_abandoned_video_send_no_delete_on_a_gated_rig() {
    let (mut rig, _armed) = gated_rig();
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4410 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
    assert!(rig.control.lock().unwrap().stops.is_empty());

    let (mut rig, _armed) = gated_rig();
    rig.media.emit([CandidateEvent::SignalingError {
        peer: PeerConnection::Video,
        code: Some(SignalingErrorCode::TakeoverAbandoned),
        message: "no".into(),
    }]);
    rig.tick(2_000);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::TakeoverAbandoned));
    assert!(rig.control.lock().unwrap().stops.is_empty());
}

#[test]
fn a_login_naming_a_minimum_above_this_build_is_treated_as_incompatible() {
    // The second compatibility path (POL-08): a `200` login response can still name a floor this
    // build is under, independent of any `426`. It must reach the problem the same way.
    let mut rig = Rig::new(FakeControl {
        sign_in: Some(Ok(SignInResult {
            minimum_client_version: Some("999.0.0".into()),
            latest_client_version: Some("999.1.0".into()),
            ..sign_in_result(None)
        })),
        ..FakeControl::new()
    });
    let state = rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });

    assert!(matches!(state.authentication, AuthenticationState::Failed));
    let problem = state.problem.expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Compatibility);
    assert_eq!(problem.min_client_version.as_deref(), Some("999.0.0"));
    assert_eq!(problem.latest_client_version.as_deref(), Some("999.1.0"));
}

#[test]
fn a_problem_with_no_compatibility_issue_carries_no_versions() {
    // The two new fields are Compatibility-only — an unrelated problem (e.g. a bad password) must
    // not carry stale/irrelevant version strings a shell could mistakenly render.
    let mut rig = Rig::new(FakeControl {
        sign_in: Some(Err(ControlFailure::Authentication)),
        ..FakeControl::new()
    });
    let state = rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "wrong".into(),
    });

    let problem = state.problem.expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Authentication);
    assert_eq!(problem.min_client_version, None);
    assert_eq!(problem.latest_client_version, None);
}

#[test]
fn a_plaintext_refusal_at_sign_in_is_its_own_problem_with_the_server_message() {
    // Amendment 50 (P06-010): a 403 over plain HTTP is not "wrong password". It must surface as
    // `HttpsRequired` carrying the server's text, and must not read as an authentication failure.
    let message = "Sign-in is only accepted over HTTPS. Use https://host:8443.";
    let mut rig = Rig::new(FakeControl {
        sign_in: Some(Err(ControlFailure::HttpsRequired {
            message: message.into(),
        })),
        ..FakeControl::new()
    });
    let state = rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "pw".into(),
    });

    assert!(matches!(state.authentication, AuthenticationState::Failed));
    let problem = state.problem.expect("a problem");
    assert_eq!(problem.kind, ProblemKind::HttpsRequired);
    assert_eq!(problem.message, message);
    assert!(!problem.retryable);
}

#[test]
fn token_expiry_is_tracked_and_warned_about_before_it_bites() {
    // POL-27: there is no refresh endpoint, so expiry is a hard cliff. Seeing it coming is the
    // whole mitigation, and `expires_at` used to be decoded and dropped.
    let deadline = 10_000_000i64;
    let control = FakeControl {
        sign_in: Some(Ok(sign_in_result(Some(deadline)))),
        ..FakeControl::new()
    };
    let mut rig = Rig::signed_in(control);

    for (now, expected) in [
        (deadline - 60 * 60 * 1_000, TokenExpiry::Fresh),
        (deadline - 60 * 1_000, TokenExpiry::Expiring),
        (deadline + 1, TokenExpiry::Expired),
    ] {
        rig.tick_at(1_000, now);
        match &rig.player.state().authentication {
            AuthenticationState::SignedIn { expiry, .. } => assert_eq!(*expiry, expected),
            other => panic!("expected a signed-in account, got {other:?}"),
        }
    }
}

#[test]
fn a_server_without_an_expiry_never_reports_one() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick_at(1_000, i64::MAX / 2);
    match &rig.player.state().authentication {
        AuthenticationState::SignedIn { expiry, .. } => assert_eq!(*expiry, TokenExpiry::Fresh),
        other => panic!("expected a signed-in account, got {other:?}"),
    }
}

#[test]
fn capabilities_are_posted_through_the_policy() {
    // POL-21: the report was built by `capability.rs` and never posted, so every native launch
    // resolved against a missing device probe and got floored to constrained-baseline.
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
}

#[test]
fn a_missing_device_key_skips_the_capability_report_without_a_problem() {
    // ACC-140: an unreadable Keychain item leaves the device without a key by design (ACC-127).
    // The report is advisory and has no address, so it is skipped quietly rather than raised as
    // a red banner on the library.
    let mut rig = Rig::signed_in(FakeControl::new().without_device_key());
    let state = rig
        .player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert!(state.problem.is_none(), "got {:?}", state.problem);
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_attempts_without_key, 1, "the post was tried");
    assert_eq!(log.capability_reports, 0, "and nothing was stored");
}

#[test]
fn a_skipped_capability_report_still_records_the_decode_floor() {
    let mut reference = Rig::signed_in(FakeControl::new());
    reference
        .player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    let mut rig = Rig::signed_in(FakeControl::new().without_device_key());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(
        rig.player.supported_launch_height(None),
        reference.player.supported_launch_height(None),
        "the floor comes from what the device decodes, not from whether the server heard it"
    );
}

#[test]
fn a_key_that_appears_later_is_reported_by_the_next_launch() {
    let control = FakeControl::new().without_device_key();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);

    armed.lock().unwrap().no_device_key = false;
    rig.launch();
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 1, "the pre-launch refresh posts it");
    assert_eq!(log.launches.len(), 1);
    drop(log);
    assert_ne!(rig.problem_kind(), Some(ProblemKind::Control));
}

#[test]
fn the_pre_launch_refresh_without_a_key_raises_no_problem_and_still_launches() {
    let control = FakeControl::new().without_device_key();
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    rig.launch();
    let log = rig.control.lock().unwrap();
    assert_eq!(
        log.capability_attempts_without_key, 2,
        "report, then refresh"
    );
    assert_eq!(log.capability_reports, 0);
    assert_eq!(log.launches.len(), 1);
    drop(log);
    assert!(rig.player.state().problem.is_none());
}

#[test]
fn a_capability_report_refreshes_profiles_the_shell_already_loaded() {
    // The server computes `recommended` and eligibility from the stored device probe. A profile
    // list fetched before this device's report landed (the report is a separate, slower task: an
    // RTT probe, then the POST) reflects an older probe or none, so it is fetched again.
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(
        rig.control.lock().unwrap().profile_loads,
        0,
        "profiles nobody asked for are not fetched"
    );

    rig.player.dispatch(PlayerAction::LoadProfiles);
    assert_eq!(rig.control.lock().unwrap().profile_loads, 1);
    let state = rig
        .player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().profile_loads, 2);
    assert!(matches!(state.profiles, ProfilesState::Ready(_)));
}

/// [`capabilities`] with this run's network figures.
fn measured_capabilities() -> Capabilities {
    Capabilities::macos_videotoolbox(
        "quasar-native-macos",
        OsInfo {
            name: "macOS".into(),
            version: "15.5".into(),
            arch: "arm64".into(),
        },
        None,
        Measurements::new(Some(6), Some(250_000)),
        Vec::new(),
    )
}

/// The launch options (`GET /v1/me/profiles?app_id=`) carry the PyroWave offer the server
/// computes from the stored report. A game page opened before this run's report was stored was
/// answered from the old probe (`device_no_webtransport` from an older build's report), and only
/// the account list used to be fetched again: the page kept the old answer.
#[test]
fn an_app_menu_loaded_before_the_report_is_fetched_again_against_it() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick_at(1_000, 5_000);
    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: Uuid::from_u128(77),
        now_unix_ms: 4_000,
    });
    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 5_000,
    });
    assert_eq!(
        rig.control.lock().unwrap().profiles_answered_against,
        [0, 0],
        "both menus were answered before any report was stored"
    );

    let state = rig
        .player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(
        rig.control.lock().unwrap().profiles_answered_against,
        [0, 0, 1],
        "the page on screen is fetched again against the stored report"
    );
    let entry = &state.app_profiles[&app_id()];
    assert_eq!(
        entry.status,
        quasar_client_core::player::AccountStatus::Ready
    );
    assert!(
        !state.app_profiles.contains_key(&Uuid::from_u128(77)),
        "an older page's menu is dropped, so it is fetched afresh when shown"
    );
}

/// `Player::dispatch` takes `&mut self` and every load is one blocking call inside it, so a
/// report can never land while the profiles are `Loading`: the state between actions is never
/// `Loading`, and a report after the answer fetches it again.
#[test]
fn profiles_are_never_left_loading_between_actions() {
    let mut rig = Rig::signed_in(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::LoadProfiles);
    assert!(matches!(state.profiles, ProfilesState::Ready(_)));
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(
        rig.control.lock().unwrap().profiles_answered_against,
        [0, 1]
    );
}

/// A report the server did not store (a failed POST) leaves it answering the launch options from
/// the old probe. Loading them posts the report first, once the retry interval has passed.
#[test]
fn a_report_that_did_not_store_is_posted_before_the_launch_options_load() {
    let control = FakeControl::new();
    let armed = Arc::clone(&control.armed);
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    armed.lock().unwrap().capabilities = Some(ControlFailure::other("server error 503", true));
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(
            measured_capabilities(),
        )));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);

    // Straight away: not asked again, so a failing server is not hammered page by page.
    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 1_000,
    });
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);

    rig.tick(20_000);
    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 20_000,
    });
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 1, "posted before the menu loaded");
    assert_eq!(log.profiles_answered_against, [0, 1]);
    assert_eq!(
        log.last_capabilities.as_ref().unwrap()["rtt_ms"],
        6,
        "this run's measurement is still this run's"
    );
    drop(log);

    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 60_000,
    });
    assert_eq!(
        rig.control.lock().unwrap().capability_reports,
        1,
        "stored once is enough"
    );
}

/// `UseCachedCapabilities` says an earlier run posted the report, perhaps an older build without
/// the WebTransport claims. It is posted once (with its cached network figures, as the server
/// replaces what it stores) before the launch options load, so they are answered from this
/// build's claims.
#[test]
fn cached_capabilities_are_posted_once_before_the_launch_options_load() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::UseCachedCapabilities(Box::new(
            measured_capabilities(),
        )));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
    rig.player.dispatch(PlayerAction::LoadProfiles);
    rig.player.dispatch(PlayerAction::LoadProfiles);
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 1);
    assert_eq!(log.profiles_answered_against, [1, 1]);
    assert_eq!(log.last_capabilities.as_ref().unwrap()["rtt_ms"], 6);
}

fn update(rig: &mut Rig, capabilities: Capabilities) {
    let action = PlayerAction::UpdateCapabilities(Box::new(capabilities));
    rig.player.dispatch(action);
}

/// Signed in on a device that found no decoder, with the account's list and a page's menu loaded.
fn rig_without_decoders(control: FakeControl) -> (Rig, Arc<Mutex<Armed>>) {
    let armed = Arc::clone(&control.armed);
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    let first = Box::new(capabilities().without_decoders());
    rig.player.dispatch(PlayerAction::ReportCapabilities(first));
    rig.player.dispatch(PlayerAction::LoadProfiles);
    rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 0,
    });
    assert_eq!(answered_against(&rig), [1, 1]);
    (rig, armed)
}

fn answered_against(rig: &Rig) -> Vec<usize> {
    let log = rig.control.lock().unwrap();
    log.profiles_answered_against.clone()
}

fn server_error() -> Option<ControlFailure> {
    Some(ControlFailure::other("server error 503", true))
}

/// It replaces the first report, with the measured figures of then, and what was loaded is loaded
/// again, once.
#[test]
fn an_updated_report_replaces_the_first_and_the_launch_options_follow() {
    let (mut rig, _) = rig_without_decoders(FakeControl::new());
    update(&mut rig, measured_capabilities());
    assert_eq!(rig.player.state().problem, None);
    rig.tick(60_000);
    assert_eq!(answered_against(&rig), [1, 1, 2, 2]);
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 2);
    let sent = log.last_capabilities.as_ref().unwrap();
    assert_eq!(sent["codecs"]["h264"], true);
    assert_eq!(sent["rtt_ms"], 6);
}

/// The page on screen heals by itself: nobody asked, so nobody hears that a post failed, and the
/// heartbeat posts again, not before 15 s are over.
#[test]
fn an_updated_report_that_was_not_stored_is_posted_again_by_the_heartbeat() {
    let (mut rig, armed) = rig_without_decoders(FakeControl::new());
    armed.lock().unwrap().capabilities = server_error();
    update(&mut rig, capabilities());
    assert_eq!(rig.player.state().problem, None);
    for at in (3_000..16_000).step_by(2_000) {
        rig.tick(at);
    }
    let reports = |rig: &Rig| rig.control.lock().unwrap().capability_reports;
    assert_eq!(reports(&rig), 1);
    assert_eq!(answered_against(&rig), [1, 1], "nothing new to be answered");
    for at in (16_000..60_000).step_by(2_000) {
        rig.tick(at);
    }
    assert_eq!(reports(&rig), 2, "and once is enough");
    assert_eq!(answered_against(&rig), [1, 1, 2, 2]);
    let log = rig.control.lock().unwrap();
    let sent = log.last_capabilities.as_ref().unwrap();
    assert_eq!(sent["codecs"]["h264"], true);
}

/// The session's end, and the heartbeats after it.
fn end_session(rig: &mut Rig, now_monotonic_ms: u64) {
    rig.player.dispatch(PlayerAction::Stop);
    for beat in 1..=5 {
        rig.tick(now_monotonic_ms + beat * 2_000);
    }
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
}

/// Whichever request stores it, what was loaded before is loaded again, once, and after the session.
#[test]
fn whatever_stores_an_updated_report_has_the_launch_options_loaded_again() {
    let launch = || PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: false,
    };
    let menu = PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 0,
    };
    // The launch posts what failed before it; a page opened during a session, what waits for its end.
    for (stores, loads) in [(launch(), 0), (PlayerAction::LoadProfiles, 1), (menu, 1)] {
        let what = format!("{stores:?}");
        let (mut rig, armed) = rig_without_decoders(running_control());
        if stores == launch() {
            armed.lock().unwrap().capabilities = server_error();
        } else {
            rig.launch();
        }
        let before = rig.control.lock().unwrap().capability_reports;
        update(&mut rig, capabilities());
        rig.tick(3_000);
        rig.player.dispatch(stores);
        let mut answers = vec![1, 1];
        answers.resize(2 + loads, before + 1);
        assert_eq!(answered_against(&rig), answers, "{what}");
        end_session(&mut rig, 3_000);
        answers.resize(4 + loads, before + 1);
        assert_eq!(answered_against(&rig), answers, "{what}");
        let log = rig.control.lock().unwrap();
        assert_eq!(log.capability_reports, before + 1, "{what}");
        assert_eq!(log.launches.len(), 1, "{what}");
    }
}

/// A request would hold up the session.
#[test]
fn an_updated_report_waits_for_the_end_of_the_session() {
    let (mut rig, _) = rig_without_decoders(running_control());
    rig.launch();
    let reports = |rig: &Rig| rig.control.lock().unwrap().capability_reports;
    let before = reports(&rig);
    update(&mut rig, measured_capabilities());
    rig.tick(20_000);
    assert_eq!(reports(&rig), before);
    end_session(&mut rig, 20_000);
    assert_eq!(reports(&rig), before + 1);
    assert_eq!(answered_against(&rig), [1, 1, before + 1, before + 1]);
}

/// An offer is checked against what the device decodes now, not against what the server has stored.
#[test]
fn an_updated_report_counts_for_offers_at_once() {
    let (mut rig, armed) = rig_without_decoders(running_control());
    armed.lock().unwrap().capabilities = server_error();
    update(&mut rig, capabilities());
    rig.launch();
    rig.tick(2_000);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(3_000);
    assert!(launch_failure(&rig).is_none());
}

/// The codecs of each attach.
fn attached_codecs(rig: &Rig) -> Vec<quasar_client_core::advertised_codecs::AdvertisedCodecs> {
    let log = rig.media.log.lock().unwrap();
    let attached = log.commands.iter().filter_map(|command| match command {
        CandidateCommand::Attach(session) => Some(session.advertised_codecs),
        _ => None,
    });
    attached.collect()
}

fn offer_h264(rig: &mut Rig, now_monotonic_ms: u64) {
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(now_monotonic_ms);
}

/// The host offers what the report of the launch said. One that comes later does not have the offer
/// refused, also when a page stores it during the session, and counts from the session's end.
#[test]
fn a_report_that_shrinks_during_a_launch_counts_after_the_session() {
    use quasar_client_core::advertised_codecs::AdvertisedCodecs;
    for page_opened in [false, true] {
        let mut rig = Rig::signed_in(running_control());
        rig.player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        rig.launch();
        let reports = |rig: &Rig| rig.control.lock().unwrap().capability_reports;
        let before = reports(&rig);
        // Before the first attach.
        update(&mut rig, capabilities().without_decoders());
        if page_opened {
            rig.player.dispatch(PlayerAction::LoadProfiles);
            assert_eq!(reports(&rig), before + 1);
        }
        rig.tick(100);
        let launched = AdvertisedCodecs::from_report(Some(capabilities().codecs()));
        assert_eq!(attached_codecs(&rig), [launched]);
        offer_h264(&mut rig, 200);
        assert!(launch_failure(&rig).is_none());
        assert_eq!(rig.phase(), PlaybackPhase::Signaling);
        assert_eq!(rig.player.supported_launch_codecs().len(), 2);

        rig.player.dispatch(PlayerAction::Stop);
        rig.media.emit([CandidateEvent::Stopped]);
        rig.tick(300);
        assert!(rig.phase().is_terminal());
        // The first action after it, whatever it is.
        rig.player.dispatch(PlayerAction::FocusLost);
        assert!(rig.player.supported_launch_codecs().is_empty());
    }
}

/// A resume that cannot be reached is launched again within one action (#487). The new launch posts the
/// report that came meanwhile, so its offers are checked against that one.
#[test]
fn a_report_that_grows_during_a_lost_resume_counts_for_the_launch_in_its_place() {
    use quasar_client_core::advertised_codecs::AdvertisedCodecs;
    let mut control = running_control();
    control.listed = vec![record(ServerSessionState::Running)];
    let (mut rig, _) = rig_without_decoders(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    update(&mut rig, capabilities());
    assert!(rig.player.supported_launch_codecs().is_empty(), "held");

    let mut now = 1_000;
    while rig.control.lock().unwrap().launches.is_empty() {
        now += 10_000;
        assert!(now < 2_000_000, "the resume is never given up");
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        rig.tick(now);
    }
    let sent = rig.control.lock().unwrap().last_capabilities.clone();
    assert_eq!(sent.unwrap()["codecs"]["h264"], true);
    assert_eq!(rig.player.supported_launch_codecs().len(), 2);
    rig.tick(now + 100);
    let grown = AdvertisedCodecs::from_report(Some(capabilities().codecs()));
    assert_eq!(attached_codecs(&rig).last(), Some(&grown));
    offer_h264(&mut rig, now + 200);
    assert!(launch_failure(&rig).is_none());
    assert_eq!(rig.phase(), PlaybackPhase::Signaling, "the offer is taken");
}

/// The same for the new attach on another host, and for a report that grows.
#[test]
fn a_report_that_changes_while_playing_does_not_reach_a_failover() {
    use quasar_client_core::advertised_codecs::AdvertisedCodecs;
    let all = capabilities();
    let h264 = capabilities().with_hevc(false);
    for (first, then) in [(all.clone(), all.clone().without_decoders()), (h264, all)] {
        let control = running_control();
        let armed = Arc::clone(&control.armed);
        let mut rig = Rig::signed_in(control);
        let launched = AdvertisedCodecs::from_report(Some(first.codecs()));
        let after = then.codecs();
        rig.player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(first)));
        rig.play();
        update(&mut rig, then);
        let mut lost = record(ServerSessionState::Running);
        lost.state_detail = Some("host_lost".into());
        armed.lock().unwrap().session_reads.push_back(Ok(lost));
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        let mut now = 2_000;
        while attached_codecs(&rig).len() < 2 {
            now += 500;
            assert!(now < 60_000, "never attached again");
            rig.tick(now);
        }
        assert_eq!(attached_codecs(&rig), [launched; 2]);
        offer_h264(&mut rig, now + 500);
        assert!(!rig.phase().is_terminal(), "{:?}", rig.phase());
        end_session(&mut rig, now + 500);
        let counted = rig.player.supported_launch_codecs();
        assert_eq!(counted.contains(&PlayerCodec::H265), after.hevc);
        assert_eq!(counted.contains(&PlayerCodec::H264), after.h264);
    }
}

/// The failure of the report before it does not hold an updated one back.
#[test]
fn an_updated_report_is_posted_at_once_after_another_one_failed() {
    let control = FakeControl::new();
    let armed = Arc::clone(&control.armed);
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    armed.lock().unwrap().capabilities = server_error();
    let first = Box::new(capabilities().without_decoders());
    rig.player.dispatch(PlayerAction::ReportCapabilities(first));
    update(&mut rig, capabilities());
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
}

/// An answer that will not change is not asked for every 15 s. A launch still posts the report.
#[test]
fn an_updated_report_the_server_refuses_is_not_repeated_by_the_heartbeat() {
    let api = quasar_client_core::control::ApiError::Validation("bad report".into());
    for (failure, again) in [
        (ControlFailure::from(api), 0),
        (ControlFailure::SessionGone, 0),
        (ControlFailure::other("server error 503", true), 1),
    ] {
        let (mut rig, armed) = rig_without_decoders(running_control());
        let what = format!("{failure:?}");
        armed.lock().unwrap().capabilities = Some(failure);
        update(&mut rig, capabilities());
        rig.tick(20_000);
        rig.tick(40_000);
        let reports = |rig: &Rig| rig.control.lock().unwrap().capability_reports;
        assert_eq!(reports(&rig), 1 + again, "{what}");
        assert_eq!(rig.player.state().problem, None);
        rig.launch();
        assert_eq!(reports(&rig), 2, "{what}");
        end_session(&mut rig, 40_000);
        assert_eq!(answered_against(&rig), [1, 1, 2, 2], "{what}");
    }
}

/// With no device key there is nothing to post it with. Once there is one, the launch does.
#[test]
fn an_updated_report_without_a_device_key_is_not_repeated_by_the_heartbeat() {
    let (mut rig, armed) = rig_without_decoders(running_control());
    armed.lock().unwrap().no_device_key = true;
    update(&mut rig, capabilities());
    rig.tick(20_000);
    rig.tick(40_000);
    let attempts = rig.control.lock().unwrap().capability_attempts_without_key;
    assert_eq!(attempts, 1);
    assert_eq!(rig.player.state().problem, None);
    armed.lock().unwrap().no_device_key = false;
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().capability_reports, 2);
}

/// A slow server does not hold up the end of a session, nor a launch that is refused: what a report
/// has to do waits for the next heartbeat.
#[test]
fn the_end_of_a_session_does_not_wait_for_an_updated_report() {
    let requests = |rig: &Rig| {
        let log = rig.control.lock().unwrap();
        (log.capability_reports, log.profile_loads)
    };
    // It ends by the person, and on a heartbeat.
    for by_heartbeat in [false, true] {
        let (mut rig, armed) = rig_without_decoders(running_control());
        rig.launch();
        update(&mut rig, capabilities());
        rig.tick(2_000);
        let before = requests(&rig);
        if by_heartbeat {
            let ended = Ok(record(ServerSessionState::Stopped));
            armed.lock().unwrap().session_reads.push_back(ended);
            rig.tick(4_000);
        } else {
            rig.player.dispatch(PlayerAction::Stop);
        }
        assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
        assert_eq!(requests(&rig), before);
        rig.tick(6_000);
        assert_eq!(requests(&rig), (before.0 + 1, before.1 + 2));
    }
    // The launch posts it and is refused.
    let refused = FakeControl::new().with_launch(Err(ControlFailure::QuotaExceeded));
    let (mut rig, armed) = rig_without_decoders(refused);
    armed.lock().unwrap().capabilities = server_error();
    update(&mut rig, capabilities());
    rig.launch();
    assert!(rig.phase().is_terminal());
    assert_eq!(requests(&rig), (2, 2));
    rig.tick(3_000);
    assert_eq!(requests(&rig), (2, 4));
}

/// What concerns the sign-in or the build is said, once.
#[test]
fn an_updated_report_that_is_refused_for_the_sign_in_or_the_build_says_so() {
    let too_old = ControlFailure::Incompatible {
        message: "too old".into(),
        min_client_version: None,
        latest_client_version: None,
    };
    for (failure, kind) in [
        (ControlFailure::Authentication, ProblemKind::Authentication),
        (too_old, ProblemKind::Compatibility),
    ] {
        let (mut rig, armed) = rig_without_decoders(FakeControl::new());
        let refused = failure.clone();
        armed.lock().unwrap().capabilities = Some(failure);
        update(&mut rig, capabilities());
        assert_eq!(rig.problem_kind(), Some(kind.clone()));
        rig.player.dispatch(PlayerAction::DismissProblem);
        rig.tick(60_000);
        assert_eq!(rig.player.state().problem, None);
        assert_eq!(rig.control.lock().unwrap().capability_reports, 1);

        // Also when it is the loading that is refused, after a report that was stored.
        let (mut rig, armed) = rig_without_decoders(FakeControl::new());
        armed.lock().unwrap().profiles = Some(refused);
        update(&mut rig, capabilities());
        assert_eq!(rig.problem_kind(), Some(kind));
    }
}

/// The list that is loaded again is resolved against the new report as any other.
#[test]
fn a_list_loaded_again_after_an_updated_report_knows_the_new_decoders() {
    let mut control = FakeControl::new();
    control.profiles_reply = Some(Ok(vec![ProfileOption {
        id: "risky".into(),
        name: "risky".into(),
        eligible: false,
        risky: true,
        reasons: Vec::new(),
        reason_codes: vec![],
        nominal: Default::default(),
        recommended: false,
        rungs: vec![quasar_client_core::player::ProfileRung {
            position: 1,
            codec: Some(PlayerCodec::H264),
            width: 1920,
            height: 1080,
            fps: 60,
            eligible: true,
            risky: false,
            bitrate_kbps: 18_000,
            reasons: vec![],
            reason_codes: vec![],
        }],
        pyrowave: None,
    }]));
    let (mut rig, _) = rig_without_decoders(control);
    let eligible = |rig: &Rig| match &rig.player.state().profiles {
        ProfilesState::Ready(profiles) => profiles[0].eligible,
        other => panic!("{other:?}"),
    };
    assert!(!eligible(&rig));
    update(&mut rig, capabilities());
    assert_eq!(answered_against(&rig), [1, 1, 2, 2]);
    assert!(eligible(&rig));
}

/// A list from the older report is better than none.
#[test]
fn a_list_that_does_not_load_again_after_an_updated_report_stays() {
    let (mut rig, armed) = rig_without_decoders(FakeControl::new());
    armed.lock().unwrap().profiles = server_error();
    update(&mut rig, capabilities());
    let state = rig.player.state();
    assert!(matches!(state.profiles, ProfilesState::Ready(_)));
    assert_eq!(state.problem, None);
}

#[test]
fn an_updated_report_with_nobody_signed_in_goes_nowhere() {
    let mut rig = Rig::new(FakeControl::new());
    update(&mut rig, capabilities());
    rig.tick(60_000);
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
    assert_eq!(rig.player.state().problem, None);

    // Nor does the last account's.
    let (mut rig, armed) = rig_without_decoders(FakeControl::new());
    armed.lock().unwrap().capabilities = server_error();
    update(&mut rig, capabilities());
    rig.player.dispatch(PlayerAction::SignOut);
    rig.tick(60_000);
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);

    // Nor is anything loaded again for it: stored during a session, and the sign-out comes before the
    // next heartbeat.
    let (mut rig, _) = rig_without_decoders(running_control());
    rig.launch();
    update(&mut rig, capabilities());
    rig.player.dispatch(PlayerAction::LoadProfiles);
    rig.player.dispatch(PlayerAction::Stop);
    rig.player.dispatch(PlayerAction::SignOut);
    let state = rig.player.state();
    assert_eq!(state.authentication, AuthenticationState::SignedOut);
    rig.player.dispatch(PlayerAction::SignIn {
        email: "another@example.com".into(),
        password: "test".into(),
    });
    rig.player.dispatch(PlayerAction::LoadProfiles);
    let before = answered_against(&rig);
    rig.tick(60_000);
    assert_eq!(answered_against(&rig), before);
}

#[test]
fn a_hung_post_of_an_updated_report_is_given_up_at_its_bound() {
    let mut control = FakeControl::new();
    control.report_hang = Some(Duration::from_secs(30));
    let wait = Arc::clone(&control.report_wait);
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    update(&mut rig, capabilities());
    rig.tick(20_000);
    assert_eq!(*wait.lock().unwrap(), Duration::from_secs(10), "two posts");
}

/// The advisory report `POST` runs ahead of the profiles `GET`; against a server that never
/// answers it must be bounded, so the options load is not held for the transport's whole timeout.
#[test]
fn a_hung_report_post_does_not_hold_the_launch_options_past_its_bound() {
    let mut control = FakeControl::new();
    control.report_hang = Some(Duration::from_secs(30));
    let wait = Arc::clone(&control.report_wait);
    let limits = Arc::clone(&control.request_limits);
    let mut rig = Rig::signed_in(control);
    rig.player
        .dispatch(PlayerAction::UseCachedCapabilities(Box::new(
            measured_capabilities(),
        )));
    rig.player.dispatch(PlayerAction::LoadProfiles);
    assert!(
        *wait.lock().unwrap() <= Duration::from_secs(5),
        "the POST waited {:?}",
        wait.lock().unwrap()
    );
    assert_eq!(limits.lock().unwrap().last(), Some(&None), "limit lifted");
    assert_eq!(
        rig.control.lock().unwrap().profile_loads,
        1,
        "the options load went ahead"
    );
}

#[test]
fn capabilities_before_sign_in_are_refused_rather_than_posted() {
    let mut rig = Rig::new(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
    // The app sends the report by itself: nothing for the person to read.
    assert_eq!(rig.player.state().problem, None);
}

/// Every action that starts or picks up a session is counted once when it is done, whatever came of
/// it, and nothing else is; the count is not part of the state.
#[test]
fn a_session_start_is_counted_once_however_it_ends() {
    let resume = |rig: &mut Rig, action: fn(Uuid) -> PlayerAction, id: Uuid| {
        let before = rig.player.starts_finished();
        rig.player.dispatch(PlayerAction::DiscoverSessions);
        assert_eq!(rig.player.starts_finished(), before);
        rig.player.dispatch(action(id));
        assert_eq!(rig.player.starts_finished(), before + 1);
    };
    // Invalid, and again in the same words: the state is the same, the count is not.
    let mut rig = Rig::new(FakeControl::new());
    rig.launch();
    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    let refused = rig.player.state().clone();
    rig.launch();
    assert_eq!(rig.player.state(), &refused);
    assert_eq!(rig.player.starts_finished(), 2);

    // Two rejoins of a session that is gone, refused in the same words (#304).
    let mut rig = Rig::signed_in(FakeControl::new());
    let gone = Uuid::from_u128(0x9);
    resume(&mut rig, PlayerAction::RejoinTo, gone);
    let words = rig.player.state().problem.clone().expect("refused");
    resume(&mut rig, PlayerAction::RejoinTo, gone);
    assert_eq!(rig.player.state().problem.as_ref(), Some(&words));
    resume(&mut rig, PlayerAction::ReattachTo, gone);

    // A session built, which says which start it came of; heartbeats, a refusal for it, a stop, a
    // dismissal.
    let mut rig = Rig::signed_in(running_control());
    resume(&mut rig, PlayerAction::RejoinTo, gone);
    let before = rig.player.starts_finished();
    rig.launch();
    assert_eq!(rig.player.starts_finished(), before + 1);
    let start_of = |rig: &Rig| rig.player.state().session.as_ref().unwrap().progress.start;
    assert_eq!(start_of(&rig), before + 1);
    // Another start refused for it leaves its number alone.
    rig.launch();
    assert_eq!(rig.player.starts_finished(), before + 2);
    assert_eq!(start_of(&rig), before + 1);
    let before = before + 1;
    rig.tick(1_000);
    rig.player.dispatch(PlayerAction::SwapApp {
        app_id: Uuid::from_u128(0xb),
    });
    rig.player.dispatch(PlayerAction::Stop);
    rig.player.dispatch(PlayerAction::DismissProblem);
    assert_eq!(rig.player.starts_finished(), before + 1);

    // Dropped unrun once shutdown has begun.
    rig.player.cancellation().begin_shutdown();
    rig.launch();
    assert_eq!(rig.player.starts_finished(), before + 2);
}

#[test]
fn library_ready_carries_the_load_wall_clock_for_staleness() {
    // NCR-10 (issue #62): the shell derives a "last refreshed Nm ago" badge from this, not from
    // its own clock, so it agrees with the policy about when the library was actually fetched.
    let mut rig = Rig::signed_in(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::LoadLibrary {
        now_unix_ms: 1_700_000_000_000,
    });
    match state.library {
        LibraryState::Ready {
            loaded_at_unix_ms,
            ref items,
        } => {
            assert_eq!(loaded_at_unix_ms, 1_700_000_000_000);
            assert_eq!(items.len(), 1);
        }
        other => panic!("expected LibraryState::Ready, got {other:?}"),
    }

    // A later reload republishes a fresh timestamp — staleness is always relative to the *last*
    // load, not the first.
    let state = rig.player.dispatch(PlayerAction::LoadLibrary {
        now_unix_ms: 1_700_000_060_000,
    });
    match state.library {
        LibraryState::Ready {
            loaded_at_unix_ms, ..
        } => {
            assert_eq!(loaded_at_unix_ms, 1_700_000_060_000);
        }
        other => panic!("expected LibraryState::Ready, got {other:?}"),
    }
}

#[test]
fn set_favourite_applies_optimistically_before_the_server_confirms() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });

    let state = rig.player.dispatch(PlayerAction::SetFavourite {
        app_id: app_id(),
        favourite: true,
    });

    match state.library {
        LibraryState::Ready { ref items, .. } => {
            assert!(items[0].favourite, "the heart must move immediately");
        }
        other => panic!("expected LibraryState::Ready, got {other:?}"),
    }
    assert_eq!(
        rig.control.lock().unwrap().favourite_calls,
        vec![(app_id(), true)]
    );
}

#[test]
fn set_favourite_rolls_back_on_a_server_failure() {
    let mut rig = Rig::signed_in(
        FakeControl::new().with_favourite_reply(ControlFailure::other("nope", false)),
    );
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });

    let state = rig.player.dispatch(PlayerAction::SetFavourite {
        app_id: app_id(),
        favourite: true,
    });

    match state.library {
        LibraryState::Ready { ref items, .. } => {
            assert!(
                !items[0].favourite,
                "a failed request must not leave the optimistic update standing"
            );
        }
        other => panic!("expected LibraryState::Ready, got {other:?}"),
    }
}

#[test]
fn set_favourite_before_the_library_loads_is_refused() {
    let mut rig = Rig::signed_in(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::SetFavourite {
        app_id: app_id(),
        favourite: true,
    });
    assert_eq!(
        state.problem.map(|p| p.kind),
        Some(ProblemKind::InvalidAction)
    );
    assert!(rig.control.lock().unwrap().favourite_calls.is_empty());
}

#[test]
fn load_highlights_populates_state_in_server_order() {
    let mut rig = Rig::signed_in(FakeControl::new().with_highlights(Ok(vec![HighlightItem {
        app_id: app_id(),
        reason: HighlightReason::Live,
        session_id: Some(session_id()),
        session_started_at_unix_ms: Some(1_700_000_000_000),
        play_seconds: 42,
        last_played_at_unix_ms: None,
    }])));

    let state = rig.player.dispatch(PlayerAction::LoadHighlights {
        now_unix_ms: 1_700_000_060_000,
    });

    match state.highlights {
        HighlightsState::Ready {
            ref items,
            loaded_at_unix_ms,
        } => {
            assert_eq!(loaded_at_unix_ms, 1_700_000_060_000);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].app_id, app_id());
            assert_eq!(items[0].reason, HighlightReason::Live);
        }
        other => panic!("expected HighlightsState::Ready, got {other:?}"),
    }
}

#[test]
fn load_highlights_failure_leaves_state_failed_without_a_problem() {
    let mut rig = Rig::signed_in(
        FakeControl::new().with_highlights(Err(ControlFailure::other("down", false))),
    );
    let state = rig
        .player
        .dispatch(PlayerAction::LoadHighlights { now_unix_ms: 0 });
    assert_eq!(state.highlights, HighlightsState::Failed);
    assert_eq!(state.problem, None, "the rail fails silently");
}

#[test]
fn load_highlights_still_reports_a_refused_token_or_an_old_build() {
    let mut rig =
        Rig::signed_in(FakeControl::new().with_highlights(Err(ControlFailure::Authentication)));
    let state = rig
        .player
        .dispatch(PlayerAction::LoadHighlights { now_unix_ms: 0 });
    assert_eq!(state.highlights, HighlightsState::Failed);
    assert_eq!(
        state.problem.map(|p| p.kind),
        Some(ProblemKind::Authentication)
    );
    let mut rig = Rig::signed_in(FakeControl::new().with_highlights(Err(
        ControlFailure::Incompatible {
            message: "too old".into(),
            min_client_version: None,
            latest_client_version: None,
        },
    )));
    let state = rig
        .player
        .dispatch(PlayerAction::LoadHighlights { now_unix_ms: 0 });
    assert_eq!(
        state.problem.map(|p| p.kind),
        Some(ProblemKind::Compatibility)
    );
}

/// The game page's cache: one entry per app, the last good answer kept while a refetch is out
/// and after it fails, the failure recorded on the entry rather than as the player's problem, and
/// everything gone at sign-out.
#[test]
fn app_profiles_are_kept_per_app_and_fail_quietly() {
    use quasar_client_core::player::AccountStatus;
    let control = FakeControl::new();
    let armed = Arc::clone(&control.armed);
    let mut rig = Rig::signed_in(control);
    let state = rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 1_000,
    });
    let entry = &state.app_profiles[&app_id()];
    assert_eq!(entry.status, AccountStatus::Ready);
    assert_eq!(entry.requested_at_unix_ms, 1_000);
    assert_eq!(
        entry
            .profiles
            .as_ref()
            .map(|profiles| profiles[0].id.as_str()),
        Some("1080p60")
    );
    assert_eq!(state.app_profiles.len(), 1, "only the app asked for");

    armed.lock().unwrap().app_profiles = Some(ControlFailure::other("down", false));
    let state = rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: app_id(),
        now_unix_ms: 2_000,
    });
    let entry = &state.app_profiles[&app_id()];
    assert_eq!(entry.status, AccountStatus::Failed);
    assert!(entry.profiles.is_some(), "the last good answer stays");
    assert_eq!(state.problem, None, "the page says so, not the banner");

    armed.lock().unwrap().app_profiles = Some(ControlFailure::Authentication);
    let state = rig.player.dispatch(PlayerAction::LoadAppProfiles {
        app_id: Uuid::from_u128(77),
        now_unix_ms: 3_000,
    });
    assert_eq!(
        state.app_profiles[&Uuid::from_u128(77)].status,
        AccountStatus::Failed
    );
    assert_eq!(
        state.problem.map(|p| p.kind),
        Some(ProblemKind::Authentication),
        "a refused token is still reported"
    );

    let state = rig.player.dispatch(PlayerAction::SignOut);
    assert!(state.app_profiles.is_empty());
}

#[test]
fn other_control_failures_still_surface_as_the_problem() {
    // The highlights' quiet failure is theirs alone: the next control call that fails is the
    // player's problem as before.
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_highlights(Err(ControlFailure::other("down", false)))
            .with_favourite_reply(ControlFailure::other("nope", false)),
    );
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    let state = rig
        .player
        .dispatch(PlayerAction::LoadHighlights { now_unix_ms: 0 });
    assert_eq!(state.problem, None);
    let state = rig.player.dispatch(PlayerAction::SetFavourite {
        app_id: app_id(),
        favourite: true,
    });
    assert_eq!(state.problem.map(|p| p.kind), Some(ProblemKind::Control));
}

#[test]
fn sign_out_revokes_the_token_and_clears_account_state() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    let state = rig.player.dispatch(PlayerAction::SignOut);

    assert_eq!(rig.control.lock().unwrap().sign_outs, 1);
    assert_eq!(state.authentication, AuthenticationState::SignedOut);
    assert_eq!(state.library, LibraryState::Unloaded);
}

#[test]
fn sign_out_is_refused_while_a_stream_is_live() {
    // Signing out with a live session would orphan it server-side.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let state = rig.player.dispatch(PlayerAction::SignOut);

    assert_eq!(rig.control.lock().unwrap().sign_outs, 0);
    assert!(matches!(
        state.authentication,
        AuthenticationState::SignedIn { .. }
    ));
    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
}

fn the_log(rig: &mut Rig) -> Vec<String> {
    rig.player.dispatch(PlayerAction::BuildDiagnostics);
    let bundle = rig.player.diagnostics().expect("a bundle");
    let json: serde_json::Value = serde_json::from_str(&bundle.json).expect("valid json");
    json["engine_log"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["line"].as_str().map(str::to_owned))
        .collect()
}

/// A session ended by the person, whose release the server does not acknowledge, and they sign
/// out at once (#340's own steps). A person who has signed out can do nothing about a session:
/// the log says that its end was not confirmed, without its id, and the form says nothing. The
/// sign-in itself is over at the server in both cases: revoked now, or no longer valid.
#[test]
fn a_release_left_at_a_sign_out_is_for_the_log_and_not_for_the_form() {
    let over = SignOutFailure::Refused {
        answer: RequestCause::Status(401),
        failure: ControlFailure::Authentication,
    };
    for revoke in [None, Some(over)] {
        // The release that ends the session, and the one at the sign-out.
        let mut control = running_control()
            .with_stop_reply(ControlFailure::other("server error 503 (some_code)", true));
        control.sign_out_reply = revoke.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig.player.dispatch(PlayerAction::Stop);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);

        let state = rig.player.dispatch(PlayerAction::SignOut);
        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert_eq!(state.problem, None, "{revoke:?}");
        assert_eq!(rig.control.lock().unwrap().stops.len(), 2, "{revoke:?}");

        let log = the_log(&mut rig);
        assert!(
            log.iter()
                .any(|line| line.contains("end of a session not confirmed, attempts: 2")),
            "{log:?}"
        );
        for kept_out in [session_id().to_string().as_str(), "some_code"] {
            assert!(!log.iter().any(|line| line.contains(kept_out)), "{log:?}");
        }
    }
}

/// The same with the release's whole budget spent by the attempt at the sign-out: that attempt
/// gives up with a problem of its own, which is not left on the form either.
#[test]
fn a_release_given_up_at_the_sign_out_is_not_on_the_form() {
    let control = running_control().with_stop_reply(ControlFailure::other("busy", true));
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.player.dispatch(PlayerAction::Stop);
    let mut now = 1_000;
    while rig.control.lock().unwrap().stops.len() < 9 {
        now += 10_000;
        rig.tick(now);
        assert!(now < 1_000_000, "the retries stopped");
    }
    assert_eq!(rig.phase(), PlaybackPhase::Stopping);
    let state = rig.player.dispatch(PlayerAction::SignOut);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 10);
    assert_eq!(state.problem, None);
}

/// What was wrong before the sign-out is about the sign-in that ended with it: it is not on the
/// form, whether the server confirmed the sign-out or not. A build that must be updated is: it
/// cannot sign in again either, and the notice of an unconfirmed sign-out does not hide it.
#[test]
fn only_a_required_update_outlives_a_sign_out() {
    let unconfirmed = SignOutFailure::NotSent(TransportCause::Unreachable);
    let after = |failure: ControlFailure, revoke: Option<SignOutFailure>| {
        let mut control = FakeControl::new();
        control.sign_out_reply = revoke;
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        armed.lock().unwrap().library = Some(failure);
        let before = rig
            .player
            .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 1 });
        assert!(before.problem.is_some(), "the library did not load");
        let state = rig.player.dispatch(PlayerAction::SignOut);
        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        (before.problem, state.problem)
    };

    let raw = || ControlFailure::other("transport error: connection refused", true);
    assert_eq!(after(raw(), None).1, None);
    let notice = after(raw(), Some(unconfirmed.clone())).1.expect("a notice");
    assert!(notice.message.starts_with("You are signed out here. "));

    for revoke in [None, Some(unconfirmed)] {
        let (before, now) = after(client_too_old(), revoke.clone());
        assert_eq!(
            before.as_ref().map(|problem| &problem.kind),
            Some(&ProblemKind::Compatibility)
        );
        assert_eq!(now, before, "{revoke:?}");
    }
}

/// Everything the app sends by itself and that needs a sign-in.
fn requests_the_app_sends_by_itself() -> Vec<PlayerAction> {
    use quasar_client_core::player::AccountAction;
    let mut actions = vec![
        PlayerAction::ReportCapabilities(Box::new(capabilities())),
        PlayerAction::UseCachedCapabilities(Box::new(capabilities())),
        PlayerAction::LoadLibrary { now_unix_ms: 1 },
        PlayerAction::LoadHighlights { now_unix_ms: 1 },
        PlayerAction::LoadHomeLayout,
        PlayerAction::LoadProfiles,
        PlayerAction::LoadAppProfiles {
            app_id: app_id(),
            now_unix_ms: 1,
        },
        PlayerAction::DiscoverSessions,
        PlayerAction::RejoinTo(session_id()),
    ];
    actions.extend(
        [
            AccountAction::LoadProfile,
            AccountAction::LoadDevices,
            AccountAction::LoadUiPreferences,
            AccountAction::LoadRegionInput,
            AccountAction::LoadSettingsDescriptor,
            AccountAction::LoadProfilePreferences,
            AccountAction::LoadPlayHistory,
            AccountAction::LoadStorage,
            AccountAction::LoadSessionHistory,
            AccountAction::KeepSteamWarm { now_unix_ms: 1 },
            AccountAction::LoadSessionVerdict,
        ]
        .map(PlayerAction::Account),
    );
    actions
}

/// Everything a person asks for that needs a sign-in, with the words that say so.
fn requests_a_person_makes() -> Vec<(PlayerAction, &'static str)> {
    use quasar_client_core::player::{
        AccountAction, DisplayUpdate, FieldUpdate, PasswordChange, ProfilePreferencesPatch,
        RegionInputPatch, SteamDialogs, StripPosition, UiPreferencesEdit,
    };
    let device_id = Uuid::from_u128(0xD1);
    let start = "Sign in to start a game.";
    let mut actions = vec![
        (
            PlayerAction::SetFavourite {
                app_id: app_id(),
                favourite: true,
            },
            "Sign in to change your favourites.",
        ),
        (
            PlayerAction::ReattachTo(session_id()),
            "Sign in to resume a session.",
        ),
        (
            PlayerAction::Launch {
                app_id: app_id(),
                profile_id: None,
                microphone: false,
            },
            start,
        ),
        (
            PlayerAction::LaunchPyroWave {
                app_id: app_id(),
                profile_id: None,
                microphone: false,
            },
            start,
        ),
        (
            PlayerAction::LaunchWithCodec {
                app_id: app_id(),
                profile_id: "1080p60".into(),
                microphone: false,
                codec: PlayerCodec::H264,
            },
            start,
        ),
        (
            PlayerAction::LaunchManual {
                app_id: app_id(),
                profile_id: "1080p60".into(),
                microphone: false,
                codec: None,
            },
            start,
        ),
    ];
    actions.extend(
        [
            (
                AccountAction::ChangePassword(PasswordChange::new("old".into(), "new".into())),
                "Sign in to change your password.",
            ),
            (
                AccountAction::RenameDevice {
                    device_id,
                    name: "Sofa".into(),
                },
                "Sign in to rename a device.",
            ),
            (
                AccountAction::SetDeviceTrusted {
                    device_id,
                    trusted: true,
                },
                "Sign in to change which devices are trusted.",
            ),
            (
                AccountAction::RevokeDevice { device_id },
                "Sign in to revoke a device.",
            ),
            (
                AccountAction::UpdateUiPreferences(UiPreferencesEdit {
                    strip_position: Some(StripPosition::Top),
                    ..UiPreferencesEdit::default()
                }),
                "Sign in to change the overlay settings.",
            ),
            (
                AccountAction::UpdateRegionInput(RegionInputPatch {
                    raw_mouse: Some(FieldUpdate::Set(true)),
                    ..RegionInputPatch::default()
                }),
                "Sign in to change the region and input settings.",
            ),
            (
                AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
                    steam_dialogs: Some(SteamDialogs::Show),
                    ..ProfilePreferencesPatch::default()
                }),
                "Sign in to change the streaming settings.",
            ),
            (
                AccountAction::LoadMoreSessionHistory,
                "Sign in to load the session history.",
            ),
            (
                AccountAction::EndSession {
                    session_id: session_id(),
                },
                "Sign in to end a session.",
            ),
            (
                AccountAction::UpdateSessionDisplay(DisplayUpdate {
                    ui_scale: Some(1.5),
                    ..DisplayUpdate::default()
                }),
                "Sign in to change the display settings.",
            ),
        ]
        .map(|(action, words)| (PlayerAction::Account(action), words)),
    );
    actions
}

/// A request the app had queued behind a sign-out (#340: the Steam heartbeat) is refused with
/// nobody signed in. Nobody asked for it, so nothing of it shows: the state is the one the
/// sign-out left, and nothing is sent.
#[test]
fn a_request_the_app_sent_behind_a_sign_out_changes_nothing_on_the_form() {
    for action in requests_the_app_sends_by_itself() {
        let sent = format!("{action:?}");
        let mut rig = Rig::signed_in(FakeControl::new());
        let signed_out = rig.player.dispatch(PlayerAction::SignOut);
        assert_eq!(signed_out.problem, None, "{sent}");
        let after = rig.player.dispatch(action);
        assert_eq!(after, signed_out, "{sent}");
        let log = rig.control.lock().unwrap();
        assert_eq!(
            (
                log.list_sessions_calls,
                log.profile_loads,
                log.capability_reports
            ),
            (0, 0, 0),
            "{sent}"
        );
    }
}

/// What the person asked for is answered, in words for them. A request of the app's that comes
/// after it neither replaces the answer nor takes it away.
#[test]
fn what_a_person_asks_for_with_nobody_signed_in_is_answered() {
    for (action, words) in requests_a_person_makes() {
        let sent = format!("{action:?}");
        let mut rig = Rig::signed_in(FakeControl::new());
        rig.player.dispatch(PlayerAction::SignOut);
        let state = rig.player.dispatch(action);
        let problem = state.problem.expect(&sent);
        assert_eq!(problem.kind, ProblemKind::InvalidAction, "{sent}");
        assert_eq!(problem.message, words, "{sent}");
        for quiet in requests_the_app_sends_by_itself() {
            let state = rig.player.dispatch(quiet);
            assert_eq!(state.problem.as_ref(), Some(&problem), "{sent}");
        }
    }
}

// --- lifecycle -------------------------------------------------------------------------

#[test]
fn a_launch_walks_the_phases_to_playing() {
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Pending),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_sessions([
                ServerSessionState::Assigned,
                ServerSessionState::Starting,
                ServerSessionState::Running,
            ]),
    );
    rig.launch();
    assert_eq!(rig.phase(), PlaybackPhase::Queued);

    rig.tick(100);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Connecting,
        "assigned + attached"
    );

    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting);

    rig.media.emit_playing();
    rig.tick(300);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn a_reconnecting_phase_is_actually_observable() {
    // POL-01: `reconcile_phase` used to overwrite the transition table at the end of nearly every
    // dispatch, mapping Reconnecting + a running server back to Playing in the same tick. A media
    // interruption was invisible to every shell.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);

    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "a transient drop must be visible even while the server still says running"
    );
}

#[test]
fn a_transient_drop_restarts_ice_instead_of_re_minting_a_token() {
    // POL-25: the cheap recovery path. Tearing down and re-minting for a blip that the existing
    // PeerConnection can recover from throws away the decoder and burns a signaling token.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);

    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::RestartIce(PeerConnection::Video))),
        1,
        "expected exactly one ICE restart"
    );
    assert_eq!(log.count(|c| matches!(c, CandidateCommand::Stop)), 0);
    drop(log);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before,
        "a transient drop must not mint a new token"
    );

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        2_100,
        1.0,
    )]);
    rig.tick(2_100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn a_mint_refused_while_the_control_plane_restarts_leaves_no_problem_once_it_plays_on() {
    // #67: the re-attach's first signaling mint answered `503 agent_not_connected` (the agent
    // had not re-registered yet); the retry worked and the stream played on, but the 503 stayed
    // up as the player's problem for the rest of the session.
    let mut control = running_control();
    control.sessions.clear();
    control
        .sessions
        .extend((0..40).map(|_| Ok(record(ServerSessionState::Running))));
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    armed.lock().unwrap().mint = Some(ControlFailure::Other {
        message: "server error 503 (agent_not_connected)".into(),
        retryable: true,
        retry_after_secs: None,
        cause: Default::default(),
    });
    rig.tick(2_600);
    assert!(armed.lock().unwrap().mint.is_none(), "the mint consumed it");
    assert_eq!(
        rig.problem_kind(),
        Some(ProblemKind::Control),
        "reported while it is the latest word"
    );
    rig.tick(2_700);
    if rig.phase() == PlaybackPhase::Reattaching {
        assert_eq!(
            rig.problem_kind(),
            Some(ProblemKind::Control),
            "an answered poll does not clear it while the re-attach is pending"
        );
    }
    let mut step = 3_000;
    while rig.phase() == PlaybackPhase::Reattaching && step < 60_000 {
        rig.tick(step);
        step += 500;
    }
    rig.media.emit_playing();
    for _ in 0..6 {
        rig.tick(step);
        step += 1_000;
    }
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(rig.problem_kind(), None, "the answered poll clears it");
}

#[test]
fn a_full_drop_mints_a_fresh_token_and_reattaches() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    // The first backoff has not elapsed yet.
    rig.tick(2_100);
    assert_eq!(rig.control.lock().unwrap().mints, mints_before);

    rig.tick(2_600);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 1,
        "a full drop spends the token, so recovery must mint a new one"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Reattach { .. })),
        1
    );
}

/// OF2-P §9: a WebTransport fallback inside the launch token's TTL uses that token (the engine
/// attaches it itself, policy mints nothing); one past the TTL gets a freshly minted token and a
/// `Reattach` asking both peers for offers.
#[test]
fn a_late_transport_fallback_mints_fresh_signaling() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media.emit([CandidateEvent::TransportFallback {
        reason: "connect_failed".into(),
        cause: "early".into(),
        needs_signaling: false,
    }]);
    rig.tick(1_100);
    assert_eq!(rig.control.lock().unwrap().mints, mints_before);
    assert!(rig.media.log.lock().unwrap().reattach_modes().is_empty());

    rig.media.emit([CandidateEvent::TransportFallback {
        reason: "stream_lost".into(),
        cause: "late".into(),
        needs_signaling: true,
    }]);
    rig.tick(1_200);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 1,
        "a fallback past the TTL mints a new signaling token"
    );
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::REQUEST_ALL]
    );
    assert_eq!(
        rig.player
            .state()
            .session
            .as_ref()
            .and_then(|s| s.transport_fallback.clone())
            .as_deref(),
        Some("stream_lost")
    );
}

#[test]
fn running_totals_belong_to_the_session_and_survive_a_media_reattach() {
    // `control-api.md` calls the cumulative keys cumulative "for the page view"; here the session
    // is the unit. A recovery re-attaches the same session's media, which does not start a new
    // session: the totals carry on. A *new launch* resets them (the fresh-attempt path).
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(vec![
        metric(
            MetricName::PacketsLost,
            MeasurementSource::CandidateInternal,
            1,
            6.0,
        ),
        metric(
            MetricName::FreezeCount,
            MeasurementSource::CandidateInternal,
            1,
            2.0,
        ),
    ]);
    rig.tick(2_000);
    assert_eq!(rig.stream_health().packets_lost, Some(6));

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(3_000);
    rig.tick(3_600);
    assert!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Reattach { .. }))
            >= 1,
        "the drop must have re-attached"
    );
    let health = rig.stream_health();
    assert_eq!(
        health.packets_lost,
        Some(6),
        "a re-attach is not a new session"
    );
    assert_eq!(health.freeze_count, Some(2));
}

#[test]
fn a_new_launch_starts_its_totals_from_nothing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(vec![metric(
        MetricName::PacketsLost,
        MeasurementSource::CandidateInternal,
        1,
        6.0,
    )]);
    rig.tick(2_000);
    assert_eq!(rig.stream_health().packets_lost, Some(6));

    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    rig.launch();
    assert_eq!(rig.stream_health().packets_lost, None);
}

#[test]
fn reattach_backoff_is_exponential_and_bounded() {
    // POL-06: there was no clock and no delay at all — reattach fired on every tick at whatever
    // rate the shell happened to tick.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut now = 2_000u64;
    let mut mint_times = Vec::new();
    let mut previous_mints = rig.control.lock().unwrap().mints;

    rig.media.emit([CandidateEvent::Disconnected]);
    // Step the clock finely so the first tick past each deadline is the one that acts.
    for _ in 0..400 {
        now += 100;
        rig.tick(now);
        let mints = rig.control.lock().unwrap().mints;
        if mints > previous_mints {
            mint_times.push(now);
            previous_mints = mints;
            // Each mint reattaches; report another drop so recovery keeps escalating.
            rig.media.emit([CandidateEvent::Disconnected]);
        }
        if rig.phase().is_terminal() {
            break;
        }
    }

    assert!(
        mint_times.len() >= 3,
        "expected several attempts, got {mint_times:?}"
    );
    let gaps: Vec<u64> = mint_times.windows(2).map(|w| w[1] - w[0]).collect();
    for pair in gaps.windows(2) {
        assert!(
            pair[1] >= pair[0],
            "backoff must not shrink between attempts: {gaps:?}"
        );
    }
    assert!(
        gaps.last().copied().unwrap_or(0) > gaps.first().copied().unwrap_or(u64::MAX),
        "backoff must actually grow: {gaps:?}"
    );
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Failed,
        "the retry budget is bounded, so an endless drop must terminate"
    );
}

#[test]
fn next_attempt_at_ms_is_published_while_recovery_backs_off_and_cleared_once_it_fires() {
    // NCR-12: the shell renders a "retrying in Ns" countdown from ActiveSession::next_attempt_at_ms
    // (mirrors Player::next_attempt_at_ms, which advance_recovery itself reads).
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut now = 2_000u64;
    rig.tick(now);
    rig.media.emit([CandidateEvent::Disconnected]);
    now += 100;
    rig.tick(now);

    let next_attempt_at_ms = rig
        .player
        .state()
        .session
        .as_ref()
        .expect("a session")
        .next_attempt_at_ms
        .expect("recovery backing off must publish a next-attempt deadline");
    assert!(
        next_attempt_at_ms > now,
        "the deadline must be in the future when it is first scheduled"
    );

    // Step the clock past the deadline; the scheduled reattach fires and clears it.
    now = next_attempt_at_ms + 50;
    rig.tick(now);
    assert_eq!(
        rig.player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .next_attempt_at_ms,
        None,
        "a performed reattach must clear the deadline, not leave a stale one"
    );
}

#[test]
fn a_recovery_that_never_lands_fails_rather_than_looping_forever() {
    // POL-06: the attempt used to be counted *after* a teardown that could fail, so the bounded
    // budget never applied in the one case it existed for.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut now = 2_000u64;
    for _ in 0..200 {
        rig.media.emit([CandidateEvent::Disconnected]);
        now += 10_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Media));
}

// --- close codes -------------------------------------------------------------------------

#[test]
fn close_codes_are_classified_in_policy() {
    // POL-16/POL-26: close-code semantics were split across engines, and every unrecognized code
    // (1006 included) was folded into "benign normal close".
    struct Case {
        code: u16,
        phase: PlaybackPhase,
        remints: bool,
    }
    let cases = [
        // Terminal and explicitly not recoverable: reconnecting would fight the new owner.
        Case {
            code: 4410,
            phase: PlaybackPhase::TakenOver,
            remints: false,
        },
        // The session is gone server-side.
        Case {
            code: 4404,
            phase: PlaybackPhase::Failed,
            remints: false,
        },
        // The relay to the node agent is down, but media runs between this client and the host,
        // not through the relay, so a playing session re-attaches signaling in place (P06-013).
        // `host_lost_has_an_exit_and_a_bound` covers 4500 with no media to protect.
        Case {
            code: 4500,
            phase: PlaybackPhase::Reattaching,
            remints: true,
        },
        // The single-use token is spent; recovery needs a fresh one.
        Case {
            code: 4401,
            phase: PlaybackPhase::Reattaching,
            remints: true,
        },
        // Not yet assigned to a host — retry shortly.
        Case {
            code: 4409,
            phase: PlaybackPhase::Reattaching,
            remints: true,
        },
        // The real-world network drop. This is the one that used to read as a graceful `bye`.
        Case {
            code: 1006,
            phase: PlaybackPhase::Reattaching,
            remints: true,
        },
        // A genuine graceful end. `Stopping` while it reads the record for the end reason
        // (ACC-144); `Stopped` once that bounded read is over, checked below.
        Case {
            code: 1000,
            phase: PlaybackPhase::Stopping,
            remints: false,
        },
    ];

    for case in cases {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        let mints_before = rig.control.lock().unwrap().mints;

        rig.media
            .emit([CandidateEvent::CloseObserved { code: case.code }]);
        rig.tick(2_000);
        assert_eq!(
            rig.phase(),
            case.phase,
            "close code {} landed in the wrong phase",
            case.code
        );

        // Give recovery every chance to fire.
        rig.tick(60_000);
        let minted = rig.control.lock().unwrap().mints > mints_before;
        assert_eq!(
            minted, case.remints,
            "close code {} re-minted: {minted}, expected {}",
            case.code, case.remints
        );
        if case.code == 1000 {
            assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        }
    }
}

#[test]
fn a_takeover_never_re_mints_even_across_many_ticks() {
    // 4410 is terminal by contract: a client that re-mints here fights the client that just took
    // the session over, and both fail.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4410 }]);
    for tick in 1..20u64 {
        rig.tick(2_000 + tick * 30_000);
    }
    assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
    assert_eq!(rig.control.lock().unwrap().mints, mints_before);
    // ACC-40: a typed problem, so a shell can say "another device took over" rather than show a
    // generic control error.
    assert_eq!(rig.problem_kind(), Some(ProblemKind::TakenOver));
}

// --- signaling error codes and takeover outcomes (ACC-40 / P06-014) ------------------------
//
// `signaling.md` amendment 42: a host `error` may carry `code` and `pc`; `takeover_abandoned`
// and `takeover_rate_limited` leave the session and socket up with no media on that `pc`.
// Amendment 54: `taken_over` is followed by a `4410` close, and the client "treats it as `4410`:
// it does not mint a token or reconnect".

/// Replays `fixtures/transcripts/signaling-takeover.json` through the policy. See the fixture's
/// `about` for the step and expectation vocabulary.
#[test]
fn p06_014_takeover_transcripts() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/transcripts/signaling-takeover.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    let document: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("parsing {}: {error}", path.display()));
    let transcripts = document["transcripts"].as_array().expect("transcripts");
    assert!(!transcripts.is_empty(), "no takeover transcripts to replay");

    for transcript in transcripts {
        let name = transcript["name"].as_str().expect("a transcript name");
        let mut rig = Rig::signed_in(running_control());
        let mut now = 1_000u64;
        let mut at_play = None;
        for step in transcript["steps"].as_array().expect("steps") {
            let mut elapsed = 100;
            match (step.as_str(), step.as_object()) {
                (Some("playing"), _) => {
                    rig.play();
                    let log = rig.control.lock().unwrap();
                    at_play = Some((log.mints, log.stops.len()));
                }
                (Some("wait"), _) => elapsed = 1_100,
                (Some("socket_open"), _) => rig.media.emit([CandidateEvent::Reattached]),
                (Some("connected"), _) => rig.media.emit([CandidateEvent::PeerConnected {
                    peer: PeerConnection::Video,
                }]),
                (Some("connected:audio"), _) => rig.media.emit([CandidateEvent::PeerConnected {
                    peer: PeerConnection::Audio,
                }]),
                (None, Some(object)) if object.contains_key("receive") => {
                    // Decoded as the wire type, then reported the way the GStreamer engine
                    // reports it, so the fixture exercises both halves.
                    let frame: SignalingFrame = serde_json::from_value(object["receive"].clone())
                        .unwrap_or_else(|error| panic!("{name}: a wire frame: {error}"));
                    let peer = match frame.peer() {
                        PeerConnectionId::Video => PeerConnection::Video,
                        PeerConnectionId::Audio => PeerConnection::Audio,
                    };
                    let SignalingFrame::Error { message, code, .. } = frame else {
                        panic!("{name}: only error frames are scripted here");
                    };
                    rig.media.emit([CandidateEvent::SignalingError {
                        peer,
                        code,
                        message,
                    }]);
                }
                (None, Some(object)) if object.contains_key("close") => {
                    rig.media.emit([CandidateEvent::CloseObserved {
                        code: u16::try_from(object["close"].as_u64().expect("a close code"))
                            .expect("a close code"),
                    }])
                }
                (None, Some(object)) if object.contains_key("wait_ms") => {
                    elapsed = object["wait_ms"].as_u64().expect("a wait in ms")
                }
                other => panic!("{name}: unknown step {other:?}"),
            }
            now += elapsed;
            rig.tick(now);
        }

        let expect = &transcript["expect"];
        assert_eq!(
            format!("{:?}", rig.phase()),
            expect["phase"].as_str().expect("an expected phase"),
            "{name}: wrong phase"
        );
        let problem = rig.player.state().problem.clone();
        assert_eq!(
            problem
                .as_ref()
                .map(|problem| format!("{:?}", problem.kind)),
            expect["problem"].as_str().map(str::to_owned),
            "{name}: wrong problem ({problem:?})"
        );
        assert_eq!(
            problem.as_ref().map(|problem| problem.retryable),
            expect["retryable"].as_bool(),
            "{name}: wrong retryable flag"
        );
        let (mints_at_play, stops_at_play) = at_play.expect("a 'playing' step");
        let log = rig.control.lock().unwrap();
        assert_eq!(
            (log.mints - mints_at_play) as u64,
            expect["mints"].as_u64().unwrap(),
            "{name}: signaling tokens minted after the session played"
        );
        assert_eq!(
            (log.stops.len() - stops_at_play) as u64,
            expect["stops"].as_u64().unwrap(),
            "{name}: session DELETEs after the session played"
        );
        drop(log);
        let media = rig.media.log.lock().unwrap();
        assert_eq!(
            media.count(|c| matches!(c, CandidateCommand::Stop)) == 0,
            expect["media_kept"].as_bool().unwrap(),
            "{name}: whether the engine was kept"
        );
        let peer_names = |peers: Vec<PeerConnection>| -> Vec<String> {
            peers
                .into_iter()
                .map(|peer| match peer {
                    PeerConnection::Video => "video".to_owned(),
                    PeerConnection::Audio => "audio".to_owned(),
                })
                .collect()
        };
        let expected_names = |key: &str| -> Option<Vec<String>> {
            expect.get(key).map(|names| {
                names
                    .as_array()
                    .expect("a list of peers")
                    .iter()
                    .map(|name| name.as_str().expect("a peer").to_owned())
                    .collect()
            })
        };
        if let Some(expected) = expected_names("restart_ice") {
            let restarts = media
                .commands
                .iter()
                .filter_map(|c| match c {
                    CandidateCommand::RestartIce(peer) => Some(*peer),
                    _ => None,
                })
                .collect();
            assert_eq!(
                peer_names(restarts),
                expected,
                "{name}: restart_ice requests"
            );
        }
        if let Some(expected) = expected_names("holds") {
            let holds = media
                .commands
                .iter()
                .filter_map(|c| match c {
                    CandidateCommand::HoldIceRestarts { peer, duration_ms } => {
                        assert_eq!(*duration_ms, 60_000, "{name}: the hold spans the window");
                        Some(*peer)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(peer_names(holds), expected, "{name}: engine restart holds");
        }
        drop(media);
        // Amendment 42: the socket stays open, so a refusal never replaces it.
        if expect.get("restart_ice").is_some() {
            assert!(
                rig.media.log.lock().unwrap().reattach_modes().is_empty(),
                "{name}: the open socket must not be replaced"
            );
        }
        assert!(
            rig.player.check_invariants().is_empty(),
            "{name}: the player was left inconsistent: {:?}",
            rig.player.check_invariants()
        );
    }
}

#[test]
fn takeover_outcomes_say_what_happened_in_their_message() {
    let receive = |rig: &mut Rig, pc: PeerConnection, code: SignalingErrorCode| {
        rig.media.emit([CandidateEvent::SignalingError {
            peer: pc,
            code: Some(code),
            message: "host words".into(),
        }]);
        rig.tick(2_000);
        rig.player.state().problem.clone().expect("a problem")
    };

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let problem = receive(
        &mut rig,
        PeerConnection::Audio,
        SignalingErrorCode::TakeoverRateLimited,
    );
    assert!(
        problem.message.contains("60"),
        "takeover_rate_limited says how long it waits: {}",
        problem.message
    );
    // Not a server backoff hint: that would hold back an unrelated signaling re-attach too.
    assert_eq!(problem.retry_after_secs, None);

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let problem = receive(
        &mut rig,
        PeerConnection::Video,
        SignalingErrorCode::TakenOver,
    );
    assert_eq!(problem.kind, ProblemKind::TakenOver);
    assert!(!problem.retryable);
}

/// The engine reports `taken_over` and the close that follows it in one batch. A close that is not
/// `4410` (the socket dropping before the control plane's close arrives) must not start a
/// recovery behind the takeover.
#[test]
fn a_socket_drop_in_the_same_batch_as_taken_over_schedules_nothing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;
    rig.media.emit([
        CandidateEvent::SignalingError {
            peer: PeerConnection::Video,
            code: Some(SignalingErrorCode::TakenOver),
            message: "moved".into(),
        },
        CandidateEvent::CloseObserved { code: 1006 },
    ]);
    rig.tick(2_000);
    rig.tick(120_000);
    assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::TakenOver));
    assert_eq!(rig.control.lock().unwrap().mints, mints_before);
    let session = rig.player.state().session.clone().expect("a session");
    assert_eq!(session.next_attempt_at_ms, None, "no reattach is scheduled");
    assert!(rig.player.check_invariants().is_empty());
}

/// `signaling.md`: on `4404` the client "reads the session to tell the user why". The session
/// read after the close says why it ended, and the problem carries that instead of a generic
/// "no longer available".
#[test]
fn a_4404_reads_the_session_to_say_why_it_ended() {
    let failed = SessionRecord {
        error_message: Some("the game crashed on start".into()),
        ..record(ServerSessionState::Failed)
    };
    let revoked = SessionRecord {
        end_reason: Some(SessionEndReason::EntitlementRevoked),
        ..record(ServerSessionState::Stopped)
    };
    let exited = SessionRecord {
        end_reason: Some(SessionEndReason::GameExited),
        ..record(ServerSessionState::Stopped)
    };
    let cases: [(Option<SessionRecord>, PlaybackPhase, Option<&str>); 4] = [
        (Some(failed), PlaybackPhase::Failed, Some("crashed")),
        (Some(revoked), PlaybackPhase::Stopped, Some("access")),
        // A game that exits is a normal end: no problem to show.
        (Some(exited), PlaybackPhase::Stopped, None),
        // The read says nothing new (still running): the generic failure, as before.
        (None, PlaybackPhase::Failed, Some("no longer available")),
    ];
    for (read, phase, message) in cases {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        let mints_before = rig.control.lock().unwrap().mints;
        // The tick's own poll comes first and still sees the session running; the read made for
        // the close is the second call.
        armed.lock().unwrap().session_reads =
            [Some(record(ServerSessionState::Running)), read.clone()]
                .into_iter()
                .flatten()
                .map(Ok)
                .collect();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4404 }]);
        rig.tick(2_000);
        rig.tick(60_000);
        assert_eq!(rig.phase(), phase, "{read:?}");
        let problem = rig.player.state().problem.clone();
        match message {
            Some(words) => assert!(
                problem
                    .as_ref()
                    .is_some_and(|problem| problem.message.contains(words)),
                "{read:?}: expected a problem mentioning {words:?}, got {problem:?}"
            ),
            None => assert!(problem.is_none(), "{read:?}: unexpected {problem:?}"),
        }
        // The reason the 4404 read found reaches the snapshot, and a revoked entitlement is a
        // notice rather than a `Control` error (ACC-129).
        let reason = read.as_ref().and_then(|record| record.end_reason);
        assert_eq!(rig.player.state().session_end_reason, reason, "{read:?}");
        if reason == Some(SessionEndReason::EntitlementRevoked) {
            assert_eq!(
                problem.map(|problem| problem.kind),
                Some(ProblemKind::SessionEnded)
            );
        }
        assert_eq!(rig.control.lock().unwrap().mints, mints_before);
        assert!(rig.player.check_invariants().is_empty());
    }
}

/// P06-017 on the 4404 path: a `426` on the session read is the update-required state, not
/// "no longer available".
#[test]
fn a_426_on_the_4404_session_read_is_update_required() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    armed.lock().unwrap().session_reads = [
        Ok(record(ServerSessionState::Running)),
        Err(client_too_old()),
    ]
    .into();
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4404 }]);
    rig.tick(2_000);
    rig.tick(60_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Compatibility, "{problem:?}");
    assert_eq!(problem.min_client_version.as_deref(), Some("9.9.0"));
    assert!(!rig.phase().is_live());
    assert!(rig.player.check_invariants().is_empty());
}

fn rate_limited(rig: &mut Rig, peer: PeerConnection, now: u64) {
    rig.media.emit([CandidateEvent::SignalingError {
        peer,
        code: Some(SignalingErrorCode::TakeoverRateLimited),
        message: "too many".into(),
    }]);
    rig.tick(now);
}

/// Amendment 42 bounds nothing on the client side, so this does: a host that keeps refusing a
/// peer gets [`MAX_REATTACH_ATTEMPTS`] (5) retries a minute apart, and then the client stops. On
/// audio the session plays on; on video the stream ends here, and the session is not released.
#[test]
fn takeover_rate_limited_retries_are_bounded_per_peer() {
    for peer in [PeerConnection::Audio, PeerConnection::Video] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        let mut now = 2_000u64;
        for _ in 0..5 {
            rate_limited(&mut rig, peer, now);
            now += 61_000;
            rig.tick(now);
        }
        let restarts = |rig: &Rig| {
            rig.media
                .log
                .lock()
                .unwrap()
                .count(|c| *c == CandidateCommand::RestartIce(peer))
        };
        assert_eq!(restarts(&rig), 5, "{peer:?}: one retry per refusal");
        rate_limited(&mut rig, peer, now);
        now += 120_000;
        rig.tick(now);
        assert_eq!(
            restarts(&rig),
            5,
            "{peer:?}: the sixth refusal is not retried"
        );
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::TakeoverRateLimited);
        assert!(!problem.retryable, "{peer:?}: {problem:?}");
        let expected = match peer {
            PeerConnection::Audio => PlaybackPhase::Playing,
            PeerConnection::Video => PlaybackPhase::Failed,
        };
        assert_eq!(rig.phase(), expected, "{peer:?}");
        assert!(
            rig.control.lock().unwrap().stops.is_empty(),
            "{peer:?}: never released"
        );
        assert!(rig.player.check_invariants().is_empty());
    }
}

/// A `takeover_rate_limited` on video before the stream ever played (a launch, or a resume of a
/// session another device holds): the signaling watchdog must not fire inside the host's 60 s
/// window, and when the launch does give up it ends here without releasing a session amendment 42
/// says "keeps running".
#[test]
fn a_rate_limited_launch_waits_out_the_window_and_never_releases_the_session() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Signaling);
    rate_limited(&mut rig, PeerConnection::Video, 300);

    // Past the 30 s signaling budget, inside the host's window: still waiting.
    rig.tick(40_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Signaling,
        "{:?}",
        rig.player.state().problem
    );
    rig.tick(60_400);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| *c == CandidateCommand::RestartIce(PeerConnection::Video)),
        1,
        "the retry goes out once the window has passed"
    );
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Signaling,
        "the stage gets a fresh budget"
    );

    // The retried peer never connects: the launch gives up, locally.
    rig.tick(80_000);
    rig.tick(91_500);
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::TakeoverRateLimited);
    assert_eq!(
        problem.launch_failure.as_ref().map(|failure| failure.stage),
        Some(LaunchStage::Signaling)
    );
    assert!(
        rig.control.lock().unwrap().stops.is_empty(),
        "the session keeps running (amendment 42), so it is not released"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// A takeover retry is per engine and per session: once the stream ends, nothing from it fires
/// into the next one.
#[test]
fn a_pending_takeover_retry_does_not_outlive_its_session() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rate_limited(&mut rig, PeerConnection::Audio, 2_000);
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    rig.tick(70_000);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::RestartIce(_))),
        0,
        "a stopped session's retry must not fire"
    );
}

/// If the socket drops after the takeover retry went out, the request went with it; the in-place
/// re-attach asks for that peer's offer instead of nothing asking again.
#[test]
fn a_takeover_retry_lost_with_the_socket_is_asked_for_on_the_reattach() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rate_limited(&mut rig, PeerConnection::Video, 2_000);
    rig.tick(62_100);
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(62_200);
    rig.tick(64_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::RequestOffers {
            video: true,
            audio: false
        }]
    );
}

/// Amendment 42: "the client can tell that case from its own answer". A video answer that
/// declined the video section names the codec; any other answer is one the host could not apply.
#[test]
fn takeover_abandoned_says_codec_only_when_our_answer_declined_video() {
    for (declined_by, codec) in [
        (Some("port"), true),
        (Some("inactive"), true),
        (None, false),
    ] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        let mut answer = video_signature("H264");
        match declined_by {
            Some("port") => answer.media[0].rejected = true,
            Some(_) => answer.media[0].direction = Some(Direction::Inactive),
            None => answer.media[0].direction = Some(Direction::RecvOnly),
        }
        rig.media.emit([
            CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::ClientAnswer,
                signature: answer,
            },
            CandidateEvent::SignalingError {
                peer: PeerConnection::Video,
                code: Some(SignalingErrorCode::TakeoverAbandoned),
                message: "no".into(),
            },
        ]);
        rig.tick(2_000);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::TakeoverAbandoned);
        assert_eq!(
            problem.message.contains("codec"),
            codec,
            "{declined_by:?}: {}",
            problem.message
        );
        if !codec {
            assert!(
                problem.message.contains("could not apply"),
                "{}",
                problem.message
            );
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
        assert!(
            rig.control.lock().unwrap().stops.is_empty(),
            "the session keeps running (amendment 42), so it is not released"
        );
    }
}

/// An audio-only takeover outcome is informational: the session plays on, and when the server
/// later fails the session its own reason replaces it.
#[test]
fn an_audio_takeover_problem_does_not_hide_a_later_server_reason() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.media.emit([CandidateEvent::SignalingError {
        peer: PeerConnection::Audio,
        code: Some(SignalingErrorCode::TakeoverAbandoned),
        message: "no".into(),
    }]);
    rig.tick(2_000);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::TakeoverAbandoned));
    armed.lock().unwrap().session_reads = [Ok(SessionRecord {
        error_message: Some("the host crashed".into()),
        ..record(ServerSessionState::Failed)
    })]
    .into();
    rig.tick(3_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert!(problem.message.contains("host crashed"), "{problem:?}");
}

/// A record that has already ended is final even with `host_lost` still in its detail: reading it
/// as a live host loss scheduled reattach mints for a session that no longer exists.
#[test]
fn a_terminal_record_with_host_lost_detail_schedules_nothing() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;
    armed.lock().unwrap().session_reads = [Ok(SessionRecord {
        state_detail: Some("host_lost".into()),
        ..record(ServerSessionState::Stopped)
    })]
    .into();
    rig.tick(2_000);
    rig.tick(60_000);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(rig.control.lock().unwrap().mints, mints_before);
    let session = rig.player.state().session.clone().expect("a session");
    assert_eq!(session.next_attempt_at_ms, None);
}

/// The offline reaper's row (`failed`, `state_detail: host_lost`, its reason in `error_message`,
/// no `failure_code`) is a lost host, not a generic server failure: the host-lost card must fire
/// against a real server, and it said so only in the detail.
#[test]
fn a_reaped_session_is_reported_as_a_lost_host_with_the_servers_words() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    armed.lock().unwrap().session_reads = [Ok(SessionRecord {
        state_detail: Some("host_lost".into()),
        error_message: Some("host stopped sending heartbeats".into()),
        ..record(ServerSessionState::Failed)
    })]
    .into();
    rig.tick(2_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::HostLost);
    assert_eq!(problem.message, "host stopped sending heartbeats");
    let server = problem.server_failure.expect("the server's record");
    assert_eq!(server.failure_code, None);
    assert_eq!(server.state_detail.as_deref(), Some("host_lost"));
}

// --- signaling re-attach (P06-013, issue #275) ---------------------------------------------
//
// `signaling.md` §Mid-session reconnection: a client whose signaling socket closes while its peer
// connections still carry media mints a token, reopens, keeps both peer connections, and MUST NOT
// send `restart_ice` on that attach. `4401`, `4404` and `4410` end the in-place re-attach; `4410`
// is terminal outright. `restart_ice` is for the media path: ICE disconnected or failed, a media
// stall, or a media recovery that was in flight when signaling dropped.

/// Replays `fixtures/transcripts/signaling-reattach.json` through the policy. See the fixture's
/// `about` for the step and expectation vocabulary.
#[test]
fn p06_013_reattach_transcripts() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fixtures/transcripts/signaling-reattach.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    let document: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("parsing {}: {error}", path.display()));
    let transcripts = document["transcripts"].as_array().expect("transcripts");
    assert!(
        !transcripts.is_empty(),
        "no re-attach transcripts to replay"
    );

    for transcript in transcripts {
        let name = transcript["name"].as_str().expect("a transcript name");
        let mut rig = Rig::signed_in(running_control());
        let mut now = 1_000u64;
        let mut mints_at_play = None;
        for step in transcript["steps"].as_array().expect("steps") {
            let wait = step.as_str() == Some("wait");
            // `"ice_disconnected:audio"` names a peer; a bare step is the video peer.
            let (verb, peer) = match step.as_str().map(|s| s.split_once(':').unwrap_or((s, ""))) {
                Some((verb, "audio")) => (Some(verb), PeerConnection::Audio),
                Some((verb, _)) => (Some(verb), PeerConnection::Video),
                None => (None, PeerConnection::Video),
            };
            match (verb, step.get("close").and_then(|code| code.as_u64())) {
                (Some("playing"), _) => {
                    rig.play();
                    mints_at_play = Some(rig.control.lock().unwrap().mints);
                }
                (Some("ice_interrupted"), _) => {
                    rig.media.emit([CandidateEvent::Interrupted { peer }])
                }
                (Some("ice_disconnected"), _) => rig
                    .media
                    .emit([CandidateEvent::RecoveryAttempt { peer, attempt: 1 }]),
                (Some("ice_recovered"), _) => rig.media.emit([CandidateEvent::Recovered { peer }]),
                (Some("frames"), _) => rig.media.emit_metrics([metric(
                    MetricName::FramesDecoded,
                    MeasurementSource::CandidateInternal,
                    now + 100,
                    1.0,
                )]),
                (Some("ice_failed"), _) => rig
                    .media
                    .emit([CandidateEvent::RecoveryExhausted { peer, attempts: 3 }]),
                (Some("wait"), _) => {}
                // The replacement socket is open. The GStreamer engine reports this on open for
                // an in-place re-attach that kept video, and with the first frame otherwise.
                (Some("socket_open"), _) => rig.media.emit([CandidateEvent::Reattached]),
                (Some("frame"), _) => rig.media.emit([CandidateEvent::FirstFrame]),
                (None, Some(code)) => rig.media.emit([CandidateEvent::CloseObserved {
                    code: u16::try_from(code).expect("a close code"),
                }]),
                other => panic!("{name}: unknown step {other:?}"),
            }
            // A retry backs off 500 ms, then 1 s; a `wait` outlasts both.
            now += if wait { 1_100 } else { 100 };
            rig.tick(now);
        }

        let expect = &transcript["expect"];
        assert_eq!(
            format!("{:?}", rig.phase()),
            expect["phase"].as_str().expect("an expected phase"),
            "{name}: wrong phase"
        );
        let log = rig.media.log.lock().unwrap();
        let reattaches: Vec<&str> = log
            .reattach_modes()
            .into_iter()
            .map(|mode| match mode {
                ReattachMode::InPlace => "nothing",
                ReattachMode::RequestOffers {
                    video: true,
                    audio: true,
                } => "restart_ice:video+audio",
                ReattachMode::RequestOffers {
                    video: true,
                    audio: false,
                } => "restart_ice:video",
                ReattachMode::RequestOffers {
                    video: false,
                    audio: true,
                } => "restart_ice:audio",
                ReattachMode::RequestOffers { .. } => "restart_ice:none (malformed)",
                ReattachMode::Rebuild => "rebuild:video+audio",
            })
            .collect();
        let expected: Vec<&str> = expect["reattaches"]
            .as_array()
            .expect("expected reattaches")
            .iter()
            .map(|mode| mode.as_str().expect("a reattach mode"))
            .collect();
        assert_eq!(
            reattaches, expected,
            "{name}: what each replacement socket asks for on open"
        );
        assert_eq!(
            log.count(|c| matches!(c, CandidateCommand::RestartIce(_))) as u64,
            expect["restart_ice_on_open_socket"].as_u64().unwrap(),
            "{name}: restart_ice requests on the socket that was already open"
        );
        assert_eq!(
            log.attach_reattach_flags(),
            vec![false],
            "{name}: the fresh launch attaches once and asks the host for nothing on open"
        );
        assert_eq!(
            log.count(|c| matches!(c, CandidateCommand::Stop)) == 0,
            expect["media_kept"].as_bool().unwrap(),
            "{name}: whether the engine (and its peer connections) was kept"
        );
        drop(log);
        assert_eq!(
            (rig.control.lock().unwrap().mints - mints_at_play.expect("a 'playing' step")) as u64,
            expect["mints"].as_u64().unwrap(),
            "{name}: signaling tokens minted after the session played"
        );
        assert!(
            rig.player.check_invariants().is_empty(),
            "{name}: the player was left inconsistent"
        );
    }
}

/// One in-place re-attach episode: the socket drops with media flowing, `retries` replacement
/// sockets fail before one opens, and the session is back to `Playing`.
fn reattach_in_place_once(rig: &mut Rig, now: &mut u64, retries: usize) {
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    *now += 100;
    rig.tick(*now);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    for _ in 0..retries {
        // The backoff caps at 8 s, so this always reaches the mint and the `Reattach`.
        *now += 10_000;
        rig.tick(*now);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        *now += 100;
        rig.tick(*now);
    }
    *now += 10_000;
    rig.tick(*now);
    // What the engine reports for an in-place re-attach: `Reattached` when the socket opens, and
    // no new first frame, because the frames never stopped.
    rig.media.emit([CandidateEvent::Reattached]);
    *now += 100;
    rig.tick(*now);
    assert_eq!(rig.phase(), PlaybackPhase::Playing, "the episode recovered");
}

/// `ms` of heartbeats a second apart. (One jump of a minute is a suspend, and proves nothing
/// about the socket.)
fn observed(rig: &mut Rig, now: &mut u64, ms: u64) {
    for _ in 0..ms / 1_000 {
        *now += 1_000;
        rig.tick(*now);
    }
}

/// The web client's bound (quasar `web/src/pages/app/sessionRuntime.ts`,
/// `MAX_SIGNALING_EPISODES = 12`): a control plane that accepts each attach and drops it again
/// would otherwise have the client mint tokens forever, because every successful re-attach resets
/// the per-episode retry budget.
#[test]
fn p06_013_reattach_is_bounded_to_twelve_episodes() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;
    let mut now = 1_000u64;
    for _ in 0..12 {
        reattach_in_place_once(&mut rig, &mut now, 0);
    }
    assert_eq!(rig.control.lock().unwrap().mints, mints_before + 12);

    // The thirteenth outage inside the window ends the session instead of minting again.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    now += 100;
    rig.tick(now);
    now += 30_000;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 12,
        "a thirteenth episode mints nothing"
    );
    let message = rig.player.state().problem.as_ref().unwrap().message.clone();
    assert!(
        message.contains("signaling") && message.contains("12"),
        "the failure names the bound it hit: {message}"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Retries inside one episode — replacement sockets that fail before one opens — are the
/// per-episode retry budget's to bound, not the episode count's.
#[test]
fn p06_013_retries_inside_an_episode_are_not_new_episodes() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut now = 1_000u64;
    for _ in 0..12 {
        reattach_in_place_once(&mut rig, &mut now, 2);
    }
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

/// `SIGNALING_STABLE_RESET_MS = 60_000` in the web client: signaling that has stayed up for a
/// minute means the outage is over, so a long, healthy session that saw a dozen unrelated blips
/// hours apart is not ended by the thirteenth.
#[test]
fn p06_013_sixty_seconds_of_stable_signaling_forgives_the_episode_count() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;
    let mut now = 1_000u64;
    for _ in 0..12 {
        reattach_in_place_once(&mut rig, &mut now, 0);
    }
    observed(&mut rig, &mut now, 60_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    reattach_in_place_once(&mut rig, &mut now, 0);
    assert_eq!(rig.control.lock().unwrap().mints, mints_before + 13);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace; 13],
        "every episode re-attached in place, without asking for offers"
    );
}

#[test]
fn p06_013_less_than_sixty_seconds_stable_is_not_forgiven() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut now = 1_000u64;
    for _ in 0..12 {
        reattach_in_place_once(&mut rig, &mut now, 0);
    }
    observed(&mut rig, &mut now, 59_000);
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    now += 100;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
}

/// ACC-43 still holds on the in-place path: a `426` on the replacement-token mint is the
/// update-required state and stops the session cleanly.
#[test]
fn p06_013_a_426_on_an_in_place_reattach_mint_stops_cleanly() {
    let (mut rig, armed) = gated_rig();
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    armed.lock().unwrap().mint = Some(client_too_old());
    rig.tick(2_600);
    assert!(armed.lock().unwrap().mint.is_none(), "the mint consumed it");
    assert_stopped_cleanly(&rig);
    assert!(
        rig.media.log.lock().unwrap().reattach_modes().is_empty(),
        "nothing re-attaches after the 426"
    );
}

/// A playing rig plus its per-method failure slots.
fn armed_rig() -> (Rig, Arc<Mutex<Armed>>) {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    (rig, armed)
}

/// `503 agent_not_connected`: the control plane refuses to mint while the host agent is
/// reconnecting after a control-plane restart.
fn agent_not_connected() -> ControlFailure {
    ControlFailure::Other {
        message: "agent_not_connected".into(),
        retryable: true,
        retry_after_secs: None,
        cause: Default::default(),
    }
}

/// Drive a playing session through one socket drop whose mints are refused until `agent_back_ms`
/// after the drop. Returns the time of the first successful mint, or `None` if the session ended
/// first.
fn ride_out_a_control_plane_restart(
    rig: &mut Rig,
    armed: &Mutex<Armed>,
    agent_back_ms: u64,
) -> Option<u64> {
    let mints_before = rig.control.lock().unwrap().mints;
    let dropped_at = 2_000u64;
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(dropped_at);
    let mut now = dropped_at;
    let mut minted_ok_at = None;
    while now < dropped_at + 200_000 {
        now += 250;
        // Arm a refusal for the next mint while the agent is still away.
        armed.lock().unwrap().mint = (now < dropped_at + agent_back_ms).then(agent_not_connected);
        let reattaches_before = rig.media.log.lock().unwrap().reattach_modes().len();
        rig.tick(now);
        if rig.phase().is_terminal() {
            return None;
        }
        if rig.media.log.lock().unwrap().reattach_modes().len() > reattaches_before {
            minted_ok_at = Some(now - dropped_at);
            break;
        }
    }
    assert!(rig.control.lock().unwrap().mints > mints_before);
    minted_ok_at
}

/// The H finding on #292: in-place retries used the ordinary 5-attempt budget, about 15 s of
/// backoff, so a control-plane restart killed a session whose media was flowing the whole time.
/// `control-api.md` §signaling-token: the retry budget "should outlast" the agent's grace
/// (`QUASAR_SESSION_GRACE_SECS`, 90 s by default).
#[test]
fn p06_013_an_in_place_reattach_outlasts_a_control_plane_restart() {
    let (mut rig, armed) = armed_rig();
    let back_after = ride_out_a_control_plane_restart(&mut rig, &armed, 60_000)
        .expect("the session must survive a 60 s control-plane restart");
    assert!(
        back_after >= 60_000,
        "re-attached only once the agent was back: {back_after}"
    );
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace]
    );
    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(2_000 + back_after + 100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop)),
        0,
        "media was never torn down"
    );
}

/// The budget is bounded all the same: an agent that never comes back ends the session after the
/// in-place budget, and not before the agent's own 90 s grace.
#[test]
fn p06_013_an_in_place_reattach_gives_up_after_its_time_budget() {
    let (mut rig, armed) = armed_rig();
    let mut now = 2_000u64;
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(now);
    let mut ended_at = None;
    while now < 400_000 {
        now += 250;
        armed.lock().unwrap().mint = Some(agent_not_connected());
        rig.tick(now);
        if rig.phase().is_terminal() {
            ended_at = Some(now - 2_000);
            break;
        }
    }
    let ended_at = ended_at.expect("the in-place budget is bounded");
    assert!(
        (90_000..=140_000).contains(&ended_at),
        "ended {ended_at} ms after the drop"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert!(rig.media.log.lock().unwrap().reattach_modes().is_empty());
}

/// Past the agent's grace the mint answers `409`, which no wait can change; the in-place budget
/// must not keep minting for two minutes after it. The contract's code is
/// `session_not_reconnectable`; every released control plane answers `conflict`, so on this
/// route any `409` is the verdict, whatever its code (#213).
#[test]
fn p06_013_a_refused_reattach_mint_ends_the_episode_at_once() {
    // Built through the production mapping from the status and body the server sends.
    let refusals = [
        (
            409,
            Some("session_not_reconnectable"),
            "409 session_not_reconnectable",
        ),
        (409, Some("conflict"), "409 conflict"),
        (409, None, "409 with no code"),
        (404, Some("not_found"), "404 not_found"),
        // Any other `4xx` is a refusal no wait changes, and is not retried behind a frozen
        // picture either (the mint ruling, #213).
        (401, Some("unauthorized"), "401 unauthorized"),
        (403, Some("forbidden"), "403 forbidden"),
        (400, Some("validation_failed"), "400 validation_failed"),
        (422, None, "422"),
    ];
    for (status, code, label) in refusals {
        let (mut rig, armed) = armed_rig();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(2_000);
        let mints_before = rig.control.lock().unwrap().mints;
        armed.lock().unwrap().mint =
            Some(ControlFailure::from_signaling_mint(ApiError::from_status(
                status,
                ErrorDetails {
                    code: code.map(str::to_owned),
                    ..ErrorDetails::default()
                },
            )));
        rig.tick(2_600);
        assert_eq!(
            rig.control.lock().unwrap().mints,
            mints_before + 1,
            "{label}"
        );
        assert_eq!(rig.phase(), PlaybackPhase::Failed, "{label} is final");
        rig.tick(60_000);
        assert_eq!(
            rig.control.lock().unwrap().mints,
            mints_before + 1,
            "{label}: no further mint"
        );
    }
}

/// What a wait can change is retried within the in-place budget, and only that: a control plane
/// mid-restart, or a proxy in front of it, answers `5xx` or `429`, drops the connection, or
/// sends a body that will not decode. (Before #213 a `403` and a `400` were retried too; the
/// contract's ruling is that every `4xx` but `429` is final.)
#[test]
fn p06_013_other_mint_refusals_are_retried_within_the_budget() {
    let waited_out = [
        ("503", ApiError::from_status(503, ErrorDetails::default())),
        ("502", ApiError::from_status(502, ErrorDetails::default())),
        ("429", ApiError::from_status(429, ErrorDetails::default())),
        (
            "a network error",
            ApiError::Transport(TransportError::words_only("connection reset")),
        ),
        (
            "an unreadable body",
            ApiError::Decode("unreadable body".into()),
        ),
    ];
    for (label, error) in waited_out {
        let (mut rig, armed) = armed_rig();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(2_000);
        armed.lock().unwrap().mint = Some(ControlFailure::from_signaling_mint(error));
        rig.tick(2_600);
        assert!(!rig.phase().is_terminal(), "{label} must be retried");
        rig.tick(12_000);
        assert_eq!(
            rig.media.log.lock().unwrap().reattach_modes(),
            vec![ReattachMode::InPlace],
            "{label}: the next mint re-attaches"
        );
    }
}

/// The reading of a `409` as "the session has ended" belongs to the signaling-token mint alone
/// (#213). The same status from a launch is `home_in_use` or another conflict with a meaning of
/// its own, and `transport_unavailable` is a different thing again: none of them is read as the
/// session being gone, on the route-neutral mapping every other call uses.
#[test]
fn a_409_from_any_other_route_is_not_the_session_having_ended() {
    let conflict = |code: Option<&str>| {
        ApiError::from_status(
            409,
            ErrorDetails {
                code: code.map(str::to_owned),
                ..ErrorDetails::default()
            },
        )
    };
    for code in [Some("conflict"), Some("transport_unavailable"), None] {
        assert!(
            !matches!(
                ControlFailure::from(conflict(code)),
                ControlFailure::SessionNotReconnectable | ControlFailure::SessionGone
            ),
            "{code:?}"
        );
        assert_eq!(
            ControlFailure::from_signaling_mint(conflict(code)),
            ControlFailure::SessionNotReconnectable,
            "{code:?} on the signaling-token mint"
        );
    }
    assert!(matches!(
        ControlFailure::from(conflict(Some("home_in_use"))),
        ControlFailure::SessionInUse { .. }
    ));
    // The mint's reading changes nothing else: a 503 is still waited out, a 404 still gone.
    assert!(matches!(
        ControlFailure::from_signaling_mint(ApiError::from_status(503, ErrorDetails::default())),
        ControlFailure::Other {
            retryable: true,
            ..
        }
    ));
    assert_eq!(
        ControlFailure::from_signaling_mint(ApiError::from_status(404, ErrorDetails::default())),
        ControlFailure::SessionGone
    );
}

/// #292 re-review: a long in-place episode's retry count must not carry into an escalation. A
/// minute of `503 agent_not_connected` leaves it near a dozen, and a `4401` on the replacement
/// socket used to fail the session on the first full-drop attempt.
#[test]
fn p06_013_an_escalation_after_a_long_episode_gets_a_fresh_budget() {
    let (mut rig, armed) = armed_rig();
    let back_after = ride_out_a_control_plane_restart(&mut rig, &armed, 60_000)
        .expect("the episode survives the restart");
    let mut now = 2_000 + back_after;
    // The replacement socket's token is refused.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4401 }]);
    now += 100;
    rig.tick(now);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reattaching,
        "the escalation is a recovery, not a failure"
    );
    now += 10_000;
    rig.tick(now);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace, ReattachMode::REQUEST_ALL]
    );
    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    now += 100;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

/// An episode that escalates to a full drop (here: the replacement token is refused, 4401) still
/// starts the 60 s stability window once signaling is back, so blips hours apart, each one
/// escalating, do not add up to the cap.
#[test]
fn p06_013_an_escalated_episode_is_forgiven_after_sixty_seconds_too() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut now = 1_000u64;
    for _ in 0..12 {
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        now += 100;
        rig.tick(now);
        now += 10_000;
        rig.tick(now);
        // The replacement's token is refused: in place ends, ordinary recovery asks for offers.
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4401 }]);
        now += 100;
        rig.tick(now);
        now += 10_000;
        rig.tick(now);
        rig.media
            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
        now += 100;
        rig.tick(now);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        // An hour of stable play between blips.
        now += 3_600_000;
        rig.tick(now);
    }
    // The thirteenth blip, hours later, is an ordinary in-place re-attach.
    reattach_in_place_once(&mut rig, &mut now, 0);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn host_lost_in_the_state_detail_is_honoured() {
    let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Running),
        signaling: signaling(),
        webtransport: None,
    }));
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut lost = record(ServerSessionState::Running);
    lost.state_detail = Some("host_lost".into());
    control.sessions.push_back(Ok(lost));

    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.tick(2_000);

    assert_eq!(rig.phase(), PlaybackPhase::HostLost);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::HostLost));
}

// --- cancel and duplicate launches --------------------------------------------------------

#[test]
fn cancel_is_terminal_from_every_non_terminal_phase() {
    for state in [
        ServerSessionState::Pending,
        ServerSessionState::Assigned,
        ServerSessionState::Starting,
        ServerSessionState::Running,
    ] {
        let mut rig = Rig::signed_in(FakeControl::new().with_launch(Ok(LaunchResult {
            session: record(state.clone()),
            signaling: signaling(),
            webtransport: None,
        })));
        rig.launch();
        assert!(!rig.phase().is_terminal());

        rig.player.dispatch(PlayerAction::Cancel);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Stopped,
            "cancel from server state {state:?} must be terminal"
        );
        assert_eq!(
            rig.control.lock().unwrap().stops,
            vec![session_id()],
            "cancel must tear the server session down, not just forget it"
        );
    }
}

#[test]
fn cancel_from_playing_and_from_recovery_is_terminal() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::Cancel);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    rig.player.dispatch(PlayerAction::Cancel);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
}

#[test]
fn a_cancel_that_lands_while_a_launch_is_in_flight_abandons_the_session() {
    // The missing edge: the control seam is synchronous and `dispatch` takes `&mut self`, so a
    // `Cancel` action could never reach a launch that was still running. A shell now holds a
    // cancellation token and trips it from its UI thread; policy honours it on return and tears
    // down whatever the server committed, so a cancelled launch cannot leak a live session.
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Assigned),
        signaling: signaling(),
        webtransport: None,
    })));
    // Arm the fake to trip this player's token mid-request, exactly as a user pressing cancel on
    // another thread would.
    *rig.cancel_on_launch.lock().unwrap() = Some(rig.player.cancellation());
    rig.launch();

    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(rig.player.starts_finished(), 1, "one launch, one answer");
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "a session the server committed before the cancel landed must still be torn down"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        0,
        "a cancelled launch must never attach media"
    );
}

#[test]
fn a_second_launch_while_one_is_live_is_refused() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.launch();

    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert_eq!(
        rig.control.lock().unwrap().launches.len(),
        1,
        "one Photon process presents one stream; the second launch must not reach the server"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    // Nor the engine, which has the first one's stream up.
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop)),
        0,
        "the stream that is up goes on"
    );
}

#[test]
fn a_launch_after_a_stop_is_allowed_again() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);

    rig.launch();
    assert_eq!(rig.control.lock().unwrap().launches.len(), 2);
}

/// The bug this closes (relaunch-after-stop, macOS #197 — the real cause, found from a live
/// reproduction log after the surface-staleness fix above turned out not to be it: the engine
/// genuinely attached, negotiated, and presented real frames on the second launch, then policy
/// tore the session down anyway a few seconds later).
///
/// `Stop`'s own `CandidateCommand::Stop` queues a `Stopped` event on the candidate's shared output
/// buffer — but `shutdown_media` clears `media_started` in the very same call, and
/// `drain_media_events` refuses to run at all while `media_started` is `false`. So that `Stopped`
/// event sits undrained for as long as the user is back at the library, and lands in the very
/// *first* drain after the next launch's `Attach` has already set `media_attached` back to `true`
/// — `apply_media_event`'s `Stopped` handler does not know it is stale, and flips `media_attached`
/// back to `false`. Every real progress event the new session reports after that (`FirstFrame`
/// above all) is then silently dropped by `FirstFrame`'s own `if !self.media_attached { return }`
/// guard, so the launch never leaves `WaitingForFirstFrame` and the presentation watchdog kills a
/// session that was, by every measure the engine had, already playing.
#[test]
fn a_stale_stopped_event_from_the_previous_session_does_not_poison_the_next_attach() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);

    // The real race this closes: the engine's own teardown queues `Stopped` on the shared output
    // buffer after the policy has already stopped draining it (`media_started` went `false` the
    // instant `Stop` was issued) — simulated here by queuing it directly, with no drain in
    // between, exactly the gap between `shutdown_media` and the next launch.
    rig.media.emit([CandidateEvent::Stopped]);

    rig.launch();
    rig.media.emit_playing();
    rig.tick(1_000);

    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "a stale Stopped event queued by the previous session's own teardown must not be drained \
         into this session and swallow its FirstFrame"
    );
}

#[test]
fn a_failed_attach_does_not_leave_the_engine_marked_as_started() {
    // Remembering a failed attach as "started" makes the next attempt send `Reattach` to an
    // engine that never attached, which recovers into a hang.
    let mut rig = Rig::signed_in(running_control());
    *rig.media.fail_attach.lock().unwrap() = true;
    rig.launch();
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    // Let recovery run: the retry must Attach again, never Reattach.
    *rig.media.fail_attach.lock().unwrap() = false;
    for tick in 1..8u64 {
        rig.tick(tick * 2_000);
        rig.media.emit_playing();
    }
    rig.tick(20_000);

    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::Reattach { .. })),
        0,
        "a retry after a failed attach must build the engine, not re-point it"
    );
    assert!(log.count(|c| matches!(c, CandidateCommand::Attach(_))) >= 1);
}

/// The same-process recovery case: unlike the cold-process resume above, this `Rig` *did*
/// attach media before — the very first `Attach` — but it failed, and the fake candidate
/// refuses a failed `Attach` before it is ever logged, so every `Attach` this test observes is
/// the automatic retry that follows. The failure clears `media_started`, so that retry takes
/// the same `Attach` arm the original launch did — but its coordinates come from
/// `mint_signaling` (CONNECT-SPEC step 8), not the launch response (step 7), and must carry the
/// replacement flag so the engine still sends the open-time `restart_ice` hint. Deriving the
/// flag from "has this process attached before" instead of the coordinates' own provenance
/// would say `false` here, indistinguishable from the original fresh-launch attach.
#[test]
fn same_process_recovery_after_a_failed_attach_carries_replacement_provenance() {
    let mut rig = Rig::signed_in(running_control());
    *rig.media.fail_attach.lock().unwrap() = true;
    rig.launch();
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    *rig.media.fail_attach.lock().unwrap() = false;
    for tick in 1..8u64 {
        rig.tick(tick * 2_000);
        rig.media.emit_playing();
    }
    rig.tick(20_000);

    let log = rig.media.log.lock().unwrap();
    let flags = log.attach_reattach_flags();
    assert!(
        !flags.is_empty(),
        "the retry after the failed attach must have attached at least once"
    );
    assert!(
        flags.iter().all(|&reattach| reattach),
        "every retry after a failed attach mints replacement coordinates: {flags:?}"
    );
}

// --- surface-attach race (accreleus/photon#193 follow-up) -----------------------------

/// The bug this closes: a shell's `PlayView`/`MetalLayerView` only mount once the session this
/// same `Launch` dispatch publishes flips the shell's route, so the shell cannot possibly have
/// called `attach_surface` before `Launch` returns. Without the wait, `attach_if_possible` ran
/// synchronously inside `Launch` and attached the engine against the placeholder headless
/// `NativeSurface` the `Player` was constructed with — the pipeline decoded and played audio for
/// the whole session, but never presented anything, and the shell's real surface arriving a
/// moment later had no effect (see the rebind test below for why).
#[test]
fn launch_with_no_surface_defers_attach_until_the_shell_attaches_one() {
    let mut rig = Rig::signed_in_expecting_shell_surface(running_control());
    rig.launch();
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        0,
        "Attach must not go out before the shell has ever called attach_surface"
    );

    // Still well within the grace window: another heartbeat must keep waiting, not attach
    // headless out of impatience.
    rig.tick(1_000);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        0,
        "a heartbeat inside the grace window must not attach either"
    );

    rig.player.attach_surface(real_surface());
    rig.tick(1_500);

    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "attach_surface must unblock exactly one Attach, on the next heartbeat"
    );
}

/// The contrasting case: a `Player` built the way every non-shell caller builds one
/// (`quasar-harness`, and every other direct `Player::new` with no `expect_shell_surface`) hands
/// `Player::new` an already-decided, deliberately headless `NativeSurface` and means it as final.
/// `Launch` must attach on the spot, exactly as it always has — the wait exists only for a
/// `Player` that explicitly opted into it.
#[test]
fn launch_with_a_declared_headless_surface_attaches_immediately() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "a Player never armed with expect_shell_surface must attach synchronously inside Launch"
    );
}

/// The rebind half: a shell slower than the grace period (or one that simply never opted into
/// the wait's benefit before this particular attach) gets a headless `Attach` — decode and audio
/// run, nothing is presented — and its real surface, arriving after, must swap the live
/// presentation sink in place (`CandidateCommand::RebindSurface`) rather than being silently
/// dropped, and must not tear the session down and re-`Attach`/`Reattach` to do it.
#[test]
fn a_real_surface_arriving_after_a_headless_attach_triggers_a_rebind_not_a_reattach() {
    let mut rig = Rig::signed_in_expecting_shell_surface(running_control());
    rig.launch();
    // Let the grace period expire without ever attaching a surface: the launch proceeds headless.
    rig.tick(10_000);
    {
        let log = rig.media.log.lock().unwrap();
        assert_eq!(
            log.count(|c| matches!(c, CandidateCommand::Attach(_))),
            1,
            "grace expiry must still attach — headless, but attach"
        );
        assert_eq!(
            log.count(|c| matches!(c, CandidateCommand::RebindSurface(_))),
            0
        );
    }

    rig.player.attach_surface(real_surface());

    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::RebindSurface(_))),
        1,
        "a surface arriving after an already-headless attach must rebind"
    );
    assert_eq!(
        log.count(|c| matches!(
            c,
            CandidateCommand::Attach(_) | CandidateCommand::Reattach { .. }
        )),
        1,
        "the rebind must not tear the pipeline down and re-issue Attach/Reattach — the original \
         headless Attach above is still the only one"
    );
}

/// The bug this closes (relaunch-after-stop, macOS #197): a shell's `Player` is a singleton for
/// the app's whole life, so a *second* `Launch` after `Stop` runs `reset_media_runtime` against a
/// `runtime.surface` still holding the **first** session's real `NativeSurface` — the layer
/// pointer of a `PlayView` that has since been torn down. `awaiting_shell_surface` only ever waits
/// while `runtime.surface.kind == Headless`; without also collapsing `runtime.surface` back to
/// headless here, the second launch reads that stale-but-not-Headless surface, skips the wait
/// entirely, and (if the new `PlayView`'s own `attach_metal_layer` has not landed yet) attaches
/// straight onto the dead pointer — with `media_configured` also left `true` from the first
/// session, so the candidate never even gets a fresh `configure()` to notice the surface changed.
/// The result: a black stream nothing ever rebinds, exactly matching "second launch never
/// connects; only quitting and relaunching the app works" (the shell process, and so the `Player`
/// singleton, only resets on a real quit).
#[test]
fn a_relaunch_after_stop_still_waits_for_the_new_shells_surface() {
    let mut rig = Rig::signed_in_expecting_shell_surface(running_control());

    // First session: attaches only once the shell hands over a real surface, then plays to
    // completion and is stopped — the ordinary end-of-session path back to the library.
    rig.launch();
    rig.player.attach_surface(real_surface());
    rig.tick(500);
    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "sanity: exactly the first session's Attach so far"
    );

    // Second session: the user launches again from the library. The new `PlayView`'s
    // `MetalLayerView` has not mounted yet — no `attach_surface` call for this attempt — exactly
    // the ordinary case where `Launch`'s own synchronous `attach_if_possible` runs before SwiftUI
    // has even routed to the play screen (see `launch_with_no_surface_defers_attach_until_the_
    // shell_attaches_one` above for why that ordering can never be relied on).
    rig.launch();
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "a second launch must not attach onto the first session's now-dead surface — it must \
         wait for the new shell to call attach_surface, exactly like the very first launch did"
    );

    // Heartbeats inside the grace window must keep waiting, not attach headless out of
    // impatience, and must not touch the previous session's dead surface either.
    rig.tick(1_500);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "a heartbeat inside the grace window must not attach either"
    );

    // The new PlayView mounts and hands over its (fresh) real surface: exactly one more Attach,
    // against the new surface, on the next heartbeat.
    rig.player.attach_surface(real_surface());
    rig.tick(2_000);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        2,
        "the new shell's attach_surface must unblock exactly one more Attach"
    );
}

/// A candidate that cannot even be configured, counting how often it was asked.
///
/// `NoMediaEngine` fails at the attach, which is one step later; this covers an engine that is
/// unavailable earlier, where the pending signaling token is still in the caller's hand.
/// A candidate whose `configure` fails *recoverably*, so the launch parks on the server's rung
/// instead of attaching straight through to `Connecting`.
///
/// This is what makes `Assigned` and `Starting` observable at all: with a healthy engine the
/// client attaches the moment the server says `assigned`, so both rungs are transient.
struct NotYetConfigurableCandidate;

impl MediaCandidate for NotYetConfigurableCandidate {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "not-yet".into(),
            presentation_path: "none".into(),
        }
    }

    fn configure(&mut self, _runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        // Recoverable, unlike `Unavailable`: the session stays alive and the token is put back.
        Err(CandidateFailure::Media(
            "the engine is still warming up".into(),
        ))
    }

    fn execute(&mut self, _command: CandidateCommand) -> Result<(), CandidateFailure> {
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        CandidateOutput::default()
    }
}

struct UnconfigurableCandidate {
    configures: Arc<Mutex<usize>>,
    /// What it logs of a refused `configure`, as an engine with a missing part does.
    logs: Option<&'static str>,
}

impl MediaCandidate for UnconfigurableCandidate {
    fn identity(&self) -> CandidateIdentity {
        CandidateIdentity::Synthetic {
            simulated_kind: CandidateKind::Gstreamer,
            dependency_revision: "absent".into(),
            presentation_path: "none".into(),
        }
    }

    fn configure(&mut self, _runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        *self.configures.lock().unwrap() += 1;
        Err(CandidateFailure::Unavailable(
            "no engine to configure".into(),
        ))
    }

    fn execute(&mut self, _command: CandidateCommand) -> Result<(), CandidateFailure> {
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        let mut output = CandidateOutput::default();
        if *self.configures.lock().unwrap() > 0 {
            output
                .events
                .extend(self.logs.take().map(|line| CandidateEvent::Log {
                    level: quasar_client_core::diagnostics::LogLevel::Error,
                    line: LogText::from(line),
                }));
        }
        output
    }
}

#[test]
fn a_terminal_configure_failure_is_not_retried_once_per_heartbeat() {
    // The attach path takes the signaling token out of `pending_signaling` before configuring. If
    // a terminal configure failure put it back, every heartbeat would walk the same path again —
    // `can_attach` reads the last polled *server* state, not the phase, so a session the server
    // still reports as running keeps qualifying long after the stream has been failed.
    let configures = Arc::new(Mutex::new(0usize));
    let mut rig = Rig::with_candidate(
        running_control(),
        Box::new(UnconfigurableCandidate {
            configures: configures.clone(),
            logs: None,
        }),
        CandidateHandle::default(),
    );
    rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    rig.launch();

    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert_eq!(*configures.lock().unwrap(), 1);

    for tick in 1..8u64 {
        rig.tick(tick * 5_000);
    }
    assert_eq!(
        *configures.lock().unwrap(),
        1,
        "a terminal configure failure must not be re-run on every heartbeat"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert_eq!(rig.control.lock().unwrap().stops, vec![session_id()]);
}

#[test]
fn a_build_with_no_media_engine_fails_the_launch_instead_of_retrying_forever() {
    // The iOS shell ships without an engine. A launch there must end in a stated failure rather
    // than in a spinner: `NoMediaEngine` refuses the attach as `Unavailable`, and policy must
    // treat that as terminal rather than spending the reattach budget on five identical failures.
    let mut rig = Rig::with_candidate(
        running_control(),
        Box::new(NoMediaEngine),
        CandidateHandle::default(),
    );
    rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    rig.launch();

    assert_eq!(
        rig.phase(),
        PlaybackPhase::Failed,
        "an absent engine is terminal, not a transient drop"
    );
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media);
    assert!(
        !problem.retryable,
        "retrying cannot make an engine appear in the binary"
    );
    assert!(
        problem.message.contains("no media engine"),
        "the message must name the cause, got: {}",
        problem.message
    );

    // The server-side session it did create is deleted: a client that can never present a stream
    // must not leave one running against the user's quota.
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "the launched session must be torn down server-side"
    );

    // And it stays terminal: further heartbeats neither re-attach nor resurrect the phase.
    let revision_before = rig.player.state().revision;
    for tick in 1..8u64 {
        rig.tick(tick * 5_000);
    }
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "no retry loop: the teardown happened once"
    );
    // And it does not churn: seven heartbeats against a settled terminal state change nothing,
    // so there is no new revision for a shell to re-read (P92-4). This assertion used to read
    // `>`, which measured the churn and called it progress.
    assert_eq!(
        rig.player.state().revision,
        revision_before,
        "a heartbeat that changes nothing must not publish a new revision"
    );
}

#[test]
fn a_stuck_teardown_eventually_stops_locking_the_user_out() {
    // POL-23: `media_started` stayed true forever when shutdown kept failing, so every later
    // launch was refused with "previous stream cleanup is still in progress" — permanently.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    *rig.media.stop_failures.lock().unwrap() = 100;
    rig.player.dispatch(PlayerAction::Stop);

    let mut launches = 0;
    for _ in 0..10 {
        rig.launch();
        launches = rig.control.lock().unwrap().launches.len();
        if launches > 1 {
            break;
        }
    }
    assert!(
        launches > 1,
        "a permanently failing teardown must not lock the user out forever"
    );
}

// --- problems ----------------------------------------------------------------------------

#[test]
fn a_problem_survives_the_heartbeat() {
    // POL-05: `problem` was cleared at the top of every dispatch, and `Synchronize` is the runtime
    // heartbeat — so any error lived for exactly one snapshot and was then silently erased.
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(ControlFailure::NoHost {
        retry_after_secs: Some(30),
        refusal: LaunchRefusal::NoHostAvailable,
        message: None,
    })));
    rig.launch();
    assert_eq!(rig.problem_kind(), Some(ProblemKind::NoHost));

    for tick in 1..5u64 {
        rig.tick(tick * 1_000);
        assert_eq!(
            rig.problem_kind(),
            Some(ProblemKind::NoHost),
            "the heartbeat must not erase the failure the user needs to see"
        );
    }

    let state = rig.player.dispatch(PlayerAction::DismissProblem);
    assert!(state.problem.is_none());
}

#[test]
fn a_retry_after_hint_reaches_the_problem() {
    // POL-19: without headers on the response this was unreadable by construction.
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(ControlFailure::NoHost {
        retry_after_secs: Some(45),
        refusal: LaunchRefusal::NoHostAvailable,
        message: None,
    })));
    rig.launch();
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.retry_after_secs, Some(45));
    assert!(problem.retryable);
}

#[test]
fn home_in_use_carries_the_conflicting_session_id_to_the_shell() {
    // POL-20: the id is the only affordance the server offers for "go to your running session".
    let other = Uuid::from_u128(0xC0FFEE);
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(
        ControlFailure::SessionInUse {
            session_id: Some(other),
            message: "your home is already running an app".into(),
            reason: None,
        },
    )));
    rig.launch();

    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::SessionInUse);
    assert_eq!(problem.session_id, Some(other));
}

#[test]
fn a_media_failure_that_also_fails_teardown_reports_both() {
    // POL-22: the control-plane failure was set and then unconditionally overwritten by the media
    // message, so the user heard about the media error and never about the leaked server session.
    let mut control = running_control();
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.media.emit([CandidateEvent::Failed {
        message: "decoder exploded".into(),
        kind: FailureKind::Pipeline,
    }]);
    rig.tick(2_000);

    let message = rig
        .player
        .state()
        .problem
        .as_ref()
        .map(|problem| problem.message.clone())
        .expect("a problem");
    assert!(message.contains("decoder exploded"), "got: {message}");
    assert!(
        message.contains("torn down"),
        "the leaked server session must be reported too, got: {message}"
    );
}

// --- input --------------------------------------------------------------------------------

#[test]
fn input_does_not_churn_the_snapshot() {
    // POL-04: routing input through `dispatch` deep-cloned the whole state (library included) and
    // bumped `revision` on every sample. At 1000 Hz that is 1000 library clones a second.
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    rig.play();
    let revision = rig.player.state().revision;

    for _ in 0..1_000 {
        rig.player
            .send_input(&InputEvent::MouseMoveRelative {
                dx: 1.0,
                dy: -1.0,
                seq: None,
                tc: None,
            })
            .expect("input send");
    }

    assert_eq!(
        rig.player.state().revision,
        revision,
        "input must not publish a new snapshot"
    );
    assert_eq!(
        rig.media.log.lock().unwrap().sent_input().len(),
        1_000,
        "every sample must still reach the engine"
    );
}

#[test]
fn input_outside_playback_is_dropped_silently() {
    // A mouse move before the stream is up is normal, not an error worth a user-visible problem.
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    rig.player
        .send_input(&InputEvent::MouseMoveRelative {
            dx: 1.0,
            dy: 1.0,
            seq: None,
            tc: None,
        })
        .expect("a dropped sample is not a failure");

    assert!(rig.player.state().problem.is_none());
    assert!(rig.media.log.lock().unwrap().sent_input().is_empty());
}

#[test]
fn losing_focus_releases_every_held_key_button_and_pad() {
    // POL-13: nothing tracked held input, so alt-tabbing away left the host holding the keys and
    // the game continued to be played by a ghost.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    for event in [
        InputEvent::Key {
            code: 30,
            pressed: true,
        },
        InputEvent::Key {
            code: 17,
            pressed: true,
        },
        InputEvent::MouseButton {
            button: BTN_LEFT,
            pressed: true,
        },
        InputEvent::Gamepad {
            index: 0,
            buttons: vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.75, 0.0],
            axes: vec![0.5, 0.0, 0.0, 0.0],
        },
        // Released before focus loss: it must NOT appear in the burst.
        InputEvent::Key {
            code: 42,
            pressed: true,
        },
        InputEvent::Key {
            code: 42,
            pressed: false,
        },
    ] {
        rig.player.send_input(&event).expect("input send");
    }

    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.dispatch(PlayerAction::FocusLost);
    let sent = rig.media.log.lock().unwrap().sent_input();
    let burst = &sent[before..];

    // The exact sequence, not just its membership (P92-8). Order is part of the contract: the
    // burst is a wire sequence the host applies in order, and keys ascending -> buttons ascending
    // -> pads ascending is what makes it reproducible across runs. Asserting the whole Vec also
    // catches a duplicate or a stray extra event, which `contains` cannot.
    assert_eq!(
        burst,
        [
            // keys, ascending: 17 before 30. Key 42 is absent - it was released before focus loss.
            InputEvent::Key {
                code: 17,
                pressed: false
            },
            InputEvent::Key {
                code: 30,
                pressed: false
            },
            InputEvent::MouseButton {
                button: BTN_LEFT,
                pressed: false
            },
            // A pad holding a trigger is zeroed wholesale, not per-button.
            InputEvent::gamepad_zero_state(0),
        ],
        "the release burst must be exactly this sequence"
    );

    // The burst is one-shot: a second focus loss with nothing held sends nothing.
    let after_burst = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.dispatch(PlayerAction::FocusLost);
    assert_eq!(
        rig.media.log.lock().unwrap().sent_input().len(),
        after_burst
    );
}

#[test]
fn right_and_middle_mouse_buttons_round_trip_and_release_on_focus_lost() {
    // photon right-click-not-captured bug: the macOS shell's local `NSEvent` monitor only
    // consumed left-button events, so a right/middle click reached the local app *and* the
    // stream. `HeldInput`/`InputSink` are button-code-agnostic (BTreeSet<u32>, keyed on
    // whatever `input.md` code arrives), so the wire/policy layer already handled BTN_RIGHT
    // (273) and BTN_MIDDLE (274) correctly -- this pins that down so a future regression here
    // is caught even though the shell-side fix lives in Swift.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.player
        .send_input(&InputEvent::MouseButton {
            button: BTN_RIGHT,
            pressed: true,
        })
        .expect("right button press send");
    rig.player
        .send_input(&InputEvent::MouseButton {
            button: BTN_MIDDLE,
            pressed: true,
        })
        .expect("middle button press send");

    let sent = rig.media.log.lock().unwrap().sent_input();
    assert_eq!(
        sent,
        [
            InputEvent::MouseButton {
                button: BTN_RIGHT,
                pressed: true
            },
            InputEvent::MouseButton {
                button: BTN_MIDDLE,
                pressed: true
            },
        ],
        "both presses must reach the wire exactly as sent"
    );

    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.dispatch(PlayerAction::FocusLost);
    let sent = rig.media.log.lock().unwrap().sent_input();
    let burst = &sent[before..];

    // Buttons release in ascending code order: 273 (BTN_RIGHT) before 274 (BTN_MIDDLE).
    assert_eq!(
        burst,
        [
            InputEvent::MouseButton {
                button: BTN_RIGHT,
                pressed: false
            },
            InputEvent::MouseButton {
                button: BTN_MIDDLE,
                pressed: false
            },
        ],
        "focus loss must release both the right and the middle button"
    );
}

#[test]
fn capture_released_drops_keyboard_and_mouse_but_forwards_gamepad() {
    // accreleus/photon capture-release bug: Escape released capture on the macOS shell (cursor
    // freed, local UI interactive again), but nothing stopped the shell from continuing to call
    // `send_input` for every subsequent key/mouse event -- the stream kept eating local input.
    // `capture_active` is the fix's authoritative half: `InputSink::send` must drop keyboard and
    // mouse events outright once the shell reports capture released, regardless of what the
    // shell-side check did or didn't do. Gamepad is exempt -- it follows its own frontmost/
    // visible policy (CONNECT-SPEC step 9), never pointer-lock capture.
    let mut rig = Rig::signed_in(running_control());
    rig.play(); // engages capture, matching the real shell's `PlayView`.

    rig.player.capture_sink().set_active(false);

    for event in [
        InputEvent::Key {
            code: 30,
            pressed: true,
        },
        InputEvent::MouseButton {
            button: BTN_LEFT,
            pressed: true,
        },
        InputEvent::MouseMoveRelative {
            dx: 4.0,
            dy: -2.0,
            seq: None,
            tc: None,
        },
        InputEvent::Scroll { dx: 0.0, dy: 120.0 },
    ] {
        rig.player
            .send_input(&event)
            .expect("a dropped sample is not a failure");
    }
    assert!(
        rig.media.log.lock().unwrap().sent_input().is_empty(),
        "keyboard/mouse must not reach the engine while capture is released"
    );

    let gamepad = InputEvent::Gamepad {
        index: 0,
        buttons: vec![0.0; STANDARD_GAMEPAD_BUTTONS],
        axes: vec![0.0; STANDARD_GAMEPAD_AXES],
    };
    rig.player.send_input(&gamepad).expect("input send");
    assert_eq!(
        rig.media.log.lock().unwrap().sent_input(),
        vec![gamepad],
        "gamepad forwarding does not follow pointer-lock capture"
    );
}

#[test]
fn re_engaging_capture_resumes_keyboard_and_mouse_forwarding() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().set_active(false);

    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input send");
    assert!(rig.media.log.lock().unwrap().sent_input().is_empty());

    rig.player.capture_sink().set_active(true);
    let event = InputEvent::Key {
        code: 30,
        pressed: true,
    };
    rig.player.send_input(&event).expect("input send");
    assert_eq!(
        rig.media.log.lock().unwrap().sent_input(),
        vec![event],
        "re-engaging capture must resume forwarding"
    );
}

#[test]
fn releasing_capture_alone_does_not_release_held_input() {
    // `capture_active` only gates forwarding; it is not a release path. The release burst is
    // POL-13's `FocusLost`, dispatched separately by the shell (`InputCapture.suspend`) whenever
    // capture releases -- this pins that the two are independent, so a future change to one
    // cannot silently start relying on the other.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input send");

    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.capture_sink().set_active(false);
    assert_eq!(
        rig.media.log.lock().unwrap().sent_input().len(),
        before,
        "toggling capture_active must not itself emit anything"
    );
}

// --- capture lifecycle in policy (P06-040) ------------------------------------------------

/// The macOS shell's engage: it locks the pointer, and Escape belongs to the game.
const DESKTOP_ENGAGE: CaptureEvent = CaptureEvent::Engage {
    pointer_lock: true,
    keyboard_lock: true,
};

/// Play, engage capture the way a shell does, and hold two keys, a mouse button, one pad
/// mid-press and one pad at rest. Returns how many events were on the wire before the release.
fn play_captured_and_hold_everything(rig: &mut Rig) -> usize {
    rig.play();
    rig.player.capture_sink().set_active(false);
    let outcome = rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    assert_eq!(outcome.state, CaptureState::PointerLocked);
    for event in [
        InputEvent::Key {
            code: 30,
            pressed: true,
        },
        InputEvent::Key {
            code: 17,
            pressed: true,
        },
        InputEvent::MouseButton {
            button: BTN_LEFT,
            pressed: true,
        },
        InputEvent::Gamepad {
            index: 0,
            buttons: vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.75, 0.0],
            axes: vec![0.5, 0.0, 0.0, 0.0],
        },
        InputEvent::gamepad_zero_state(1),
    ] {
        rig.player.send_input(&event).expect("input send");
    }
    rig.media.log.lock().unwrap().sent_input().len()
}

/// The exact release a capture loss must send after [`play_captured_and_hold_everything`]: a
/// key-up for every held key (ascending), the button, then a zeroed `gp` for **each** pad,
/// including the one whose last sample was already at rest.
fn full_release() -> Vec<InputEvent> {
    vec![
        InputEvent::Key {
            code: 17,
            pressed: false,
        },
        InputEvent::Key {
            code: 30,
            pressed: false,
        },
        InputEvent::MouseButton {
            button: BTN_LEFT,
            pressed: false,
        },
        InputEvent::gamepad_zero_state(0),
        InputEvent::gamepad_zero_state(1),
    ]
}

fn sent_since(rig: &Rig, before: usize) -> Vec<InputEvent> {
    rig.media.log.lock().unwrap().sent_input()[before..].to_vec()
}

#[test]
fn engaging_capture_opens_the_forwarding_gate() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().set_active(false);
    let key = InputEvent::Key {
        code: 30,
        pressed: true,
    };
    rig.player.send_input(&key).expect("input send");
    assert!(rig.media.log.lock().unwrap().sent_input().is_empty());

    let outcome = rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    assert_eq!(outcome.state, CaptureState::PointerLocked);
    assert!(!outcome.release_held, "engaging releases nothing");
    rig.player.send_input(&key).expect("input send");
    assert_eq!(rig.media.log.lock().unwrap().sent_input(), vec![key]);
}

#[test]
fn engaging_capture_outside_playback_is_refused() {
    let rig = Rig::signed_in(running_control());
    let outcome = rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    assert_eq!(outcome.state, CaptureState::Released);
    assert_eq!(rig.player.capture_sink().state(), CaptureState::Released);
}

#[test]
fn the_deliberate_release_chord_sends_a_key_up_for_every_held_key_and_zeroes_each_pad() {
    let mut rig = Rig::signed_in(running_control());
    let before = play_captured_and_hold_everything(&mut rig);

    let outcome = rig
        .player
        .capture_sink()
        .handle(CaptureEvent::DeliberateRelease);

    assert_eq!(outcome.state, CaptureState::Released);
    assert!(outcome.consumed, "the host never sees the chord");
    assert_eq!(sent_since(&rig, before), full_release());

    // Released means released: a key the shell still forwards is dropped.
    let after = rig.media.log.lock().unwrap().sent_input().len();
    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("a dropped sample is not a failure");
    assert_eq!(rig.media.log.lock().unwrap().sent_input().len(), after);
}

#[test]
fn focus_loss_through_capture_releases_every_held_key_and_zeroes_each_pad() {
    let mut rig = Rig::signed_in(running_control());
    let before = play_captured_and_hold_everything(&mut rig);

    let outcome = rig.player.capture_sink().handle(CaptureEvent::FocusLost);

    assert_eq!(outcome.state, CaptureState::Released);
    assert_eq!(sent_since(&rig, before), full_release());

    // One-shot: a second focus loss with nothing held sends nothing.
    let after = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert_eq!(rig.media.log.lock().unwrap().sent_input().len(), after);
}

#[test]
fn hud_summon_releases_capture_sends_the_release_and_opens_the_hud() {
    let mut rig = Rig::signed_in(running_control());
    let before = play_captured_and_hold_everything(&mut rig);

    let outcome = rig.player.capture_sink().handle(CaptureEvent::SummonHud);

    assert_eq!(outcome.state, CaptureState::Released);
    assert!(outcome.open_hud);
    assert_eq!(sent_since(&rig, before), full_release());
}

#[test]
fn escape_with_keyboard_lock_reaches_the_game_and_keeps_capture() {
    // Owner, 2026-09-07: on the desktop client Escape is the game's; ⌃⌥⇧Z releases.
    let mut rig = Rig::signed_in(running_control());
    let before = play_captured_and_hold_everything(&mut rig);

    let outcome = rig.player.capture_sink().handle(CaptureEvent::Escape);

    assert_eq!(outcome.state, CaptureState::PointerLocked);
    assert!(!outcome.consumed, "the shell forwards Escape to the game");
    assert!(sent_since(&rig, before).is_empty(), "nothing is released");
}

#[test]
fn escape_without_keyboard_lock_releases_capture_and_everything_held() {
    let mut rig = Rig::signed_in(running_control());
    let before = play_captured_and_hold_everything(&mut rig);
    rig.player.capture_sink().handle(CaptureEvent::Engage {
        pointer_lock: true,
        keyboard_lock: false,
    });

    let outcome = rig.player.capture_sink().handle(CaptureEvent::Escape);

    assert_eq!(outcome.state, CaptureState::Released);
    assert!(outcome.consumed, "the releasing Escape is not forwarded");
    assert_eq!(sent_since(&rig, before), full_release());
}

#[test]
fn clicking_the_video_after_a_release_recaptures() {
    // #214: re-engaging after the chord released capture must resume forwarding.
    let mut rig = Rig::signed_in(running_control());
    play_captured_and_hold_everything(&mut rig);
    rig.player
        .capture_sink()
        .handle(CaptureEvent::DeliberateRelease);

    let outcome = rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    assert_eq!(outcome.state, CaptureState::PointerLocked);
    let before = rig.media.log.lock().unwrap().sent_input().len();
    let key = InputEvent::Key {
        code: 44,
        pressed: true,
    };
    rig.player.send_input(&key).expect("input send");
    assert_eq!(sent_since(&rig, before), vec![key]);
}

#[test]
fn capture_ends_with_playback() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    rig.player.dispatch(PlayerAction::Stop);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(rig.player.capture_sink().state(), CaptureState::Released);
}

#[test]
fn a_capture_release_that_cannot_be_sent_stays_held_and_is_reported() {
    // The capture path runs outside the policy lock, so the failure is parked and raised on the
    // next dispatch. What did not go out stays held for the next release.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    let key = InputEvent::Key {
        code: 30,
        pressed: true,
    };
    rig.player.send_input(&key).expect("input send");

    *rig.media.fail_input.lock().unwrap() = true;
    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player
        .capture_sink()
        .handle(CaptureEvent::DeliberateRelease);
    assert_eq!(rig.media.log.lock().unwrap().sent_input().len(), before);
    assert!(
        rig.player.state().problem.is_none(),
        "not raised until dispatch"
    );

    rig.tick(10);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media);
    assert!(problem.message.contains("held keys"), "{}", problem.message);

    *rig.media.fail_input.lock().unwrap() = false;
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert_eq!(
        sent_since(&rig, before),
        vec![InputEvent::Key {
            code: 30,
            pressed: false
        }],
        "the retained key is released on the next attempt"
    );
}

#[test]
fn a_parked_capture_release_failure_is_dropped_once_playback_has_ended() {
    // The exit path's own release speaks for whatever is left; a stale capture failure must not
    // replace the reason the session ended.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input send");

    *rig.media.fail_input.lock().unwrap() = true;
    rig.player
        .capture_sink()
        .handle(CaptureEvent::DeliberateRelease);
    *rig.media.fail_input.lock().unwrap() = false;
    rig.player.dispatch(PlayerAction::Stop);

    assert_ne!(rig.phase(), PlaybackPhase::Playing);
    let problem = rig.player.state().problem.clone();
    assert!(
        problem
            .as_ref()
            .is_none_or(|problem| !problem.message.contains("held keys")),
        "a parked failure must not surface after playback ended: {problem:?}"
    );
}

#[test]
fn a_parked_capture_release_failure_does_not_replace_a_problem_already_shown() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input send");
    // Any non-informational problem on screen: a refused action is the simplest to raise.
    rig.player.dispatch(PlayerAction::SignIn {
        email: "other@example.com".into(),
        password: "x".into(),
    });
    let shown = rig.player.state().problem.clone().expect("a refusal");
    assert_eq!(shown.kind, ProblemKind::InvalidAction);

    *rig.media.fail_input.lock().unwrap() = true;
    rig.player
        .capture_sink()
        .handle(CaptureEvent::DeliberateRelease);
    rig.tick(10);

    assert_eq!(rig.player.state().problem, Some(shown));
}

#[test]
fn an_idle_pad_that_cannot_be_zeroed_raises_no_problem() {
    // Every reporting pad is zeroed on release, but a resting pad holds nothing on the host: a
    // failed courtesy zero (an engine already detached on an exit path) is not "held keys".
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player
        .send_input(&InputEvent::gamepad_zero_state(0))
        .expect("input send");

    *rig.media.fail_input.lock().unwrap() = true;
    rig.player.dispatch(PlayerAction::FocusLost);
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    rig.tick(10);

    assert!(
        rig.player.state().problem.is_none(),
        "{:?}",
        rig.player.state().problem
    );
}

fn next_session_id() -> Uuid {
    Uuid::from_u128(0x5E5520)
}

/// Two launches: the first is [`session_id`], the second a different session on a new host.
fn two_session_control() -> FakeControl {
    running_control()
        .with_launch(Ok(LaunchResult {
            session: SessionRecord {
                id: next_session_id(),
                ..record(ServerSessionState::Running)
            },
            signaling: signaling(),
            webtransport: None,
        }))
        .echoing_session_ids()
}

#[test]
fn a_new_session_does_not_inherit_the_previous_sessions_held_input() {
    // Whatever the last session could not release belongs to that host, not the next one.
    let mut rig = Rig::signed_in(two_session_control());
    rig.play();
    for event in [
        InputEvent::Key {
            code: 30,
            pressed: true,
        },
        InputEvent::gamepad_zero_state(2),
    ] {
        rig.player.send_input(&event).expect("input send");
    }
    *rig.media.fail_input.lock().unwrap() = true;
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    *rig.media.fail_input.lock().unwrap() = false;
    let releases = rig.player.input_sink().flow().releases;

    rig.launch();
    rig.media.emit_playing();
    rig.tick(4_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.player.input_sink().flow().session,
        Some(next_session_id())
    );
    assert_eq!(
        rig.player.input_sink().flow().releases,
        releases + 1,
        "the drop counts as a release, so a router waits for every pad to rest again"
    );

    // The physical key-up, with capture not engaged: no press on this host to release.
    rig.player.capture_sink().set_active(false);
    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: false,
        })
        .expect("input send");
    assert!(
        sent_since(&rig, before).is_empty(),
        "a key-up for a press the new host never saw"
    );

    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert!(
        sent_since(&rig, before).is_empty(),
        "no key-up or pad zero from the previous session"
    );
}

#[test]
fn a_reattach_to_the_same_session_keeps_what_its_host_still_holds() {
    // The exit burst failed and the session ended here, but the host still runs it and still
    // holds W. Resuming it must not forget that: the next release lifts W on that host.
    let mut control = running_control();
    control.sessions.clear();
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    control.sessions.push_back(Ok(SessionRecord {
        state_detail: Some("game exited".into()),
        ..record(ServerSessionState::Stopped)
    }));
    control.listed = vec![record(ServerSessionState::Running)];
    // Read by the resume's own validation.
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.play();
    let w = |pressed| InputEvent::Key { code: 17, pressed };
    rig.player.send_input(&w(true)).expect("input send");

    *rig.media.fail_input.lock().unwrap() = true;
    for second in 2..12u64 {
        rig.tick(second * 1_000);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert!(rig.phase().is_terminal());
    *rig.media.fail_input.lock().unwrap() = false;
    let releases = rig.player.input_sink().flow().releases;

    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    rig.media.emit_playing();
    rig.tick(20_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(
        rig.player.input_sink().with_held(|held| held.key_held(17)),
        "the host still holds W"
    );
    assert_eq!(rig.player.input_sink().flow().releases, releases);

    rig.player.capture_sink().handle(DESKTOP_ENGAGE);
    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert_eq!(sent_since(&rig, before), vec![w(false)]);
}

#[test]
fn a_key_up_that_cannot_be_sent_leaves_its_press_held() {
    // The gate is open but the input channel has just closed: the release is not on the wire, so
    // the host still holds W and the record must say so.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let w = |pressed| InputEvent::Key { code: 17, pressed };
    rig.player.send_input(&w(true)).expect("input send");

    *rig.media.fail_input.lock().unwrap() = true;
    assert!(rig.player.send_input(&w(false)).is_err());
    *rig.media.fail_input.lock().unwrap() = false;
    assert!(rig.player.input_sink().with_held(|held| held.key_held(17)));

    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert_eq!(
        sent_since(&rig, before),
        vec![w(false)],
        "the release burst carries the release that failed"
    );
}

#[test]
fn a_press_or_pad_state_that_cannot_be_sent_is_not_recorded() {
    // The host never got the press, so nothing is held and no burst releases it; the pad state
    // the host has is still the last one that went out.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let rest = InputEvent::gamepad_zero_state(0);
    rig.player.send_input(&rest).expect("input send");
    let mut pressed = InputEvent::gamepad_zero_state(0);
    if let InputEvent::Gamepad { buttons, .. } = &mut pressed {
        buttons[0] = 1.0;
    }

    *rig.media.fail_input.lock().unwrap() = true;
    assert!(rig
        .player
        .send_input(&InputEvent::Key {
            code: 17,
            pressed: true
        })
        .is_err());
    assert!(rig.player.send_input(&pressed).is_err());
    *rig.media.fail_input.lock().unwrap() = false;

    let sink = rig.player.input_sink();
    assert!(!sink.with_held(|held| held.key_held(17)));
    assert_eq!(sink.with_held(|held| held.held_count()), 0);
    let InputEvent::Gamepad { buttons, axes, .. } = &rest else {
        unreachable!()
    };
    assert_eq!(
        sink.with_held(|held| held.pad_state(0).cloned()),
        Some((buttons.clone(), axes.clone()))
    );

    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.capture_sink().handle(CaptureEvent::FocusLost);
    assert_eq!(
        sent_since(&rig, before),
        vec![rest],
        "no key-up for a press the host never got; the pad is zeroed as every pad is"
    );
}

// --- the held record's host -------------------------------------------------------------------
//
// The held record describes presses that one still-reachable host session holds. A release burst
// goes only to a host that can receive it (an engine attached for a live or recovering session);
// a record whose host can never be told anything again is dropped silently; and a held-keys
// problem is raised only for a burst that was attempted and failed, never over a more actionable
// problem. Each test asserts the record, what reached the engine, and the problem shown.

const KEY_W: u32 = 17;

fn w(pressed: bool) -> InputEvent {
    InputEvent::Key {
        code: KEY_W,
        pressed,
    }
}

/// Every `SendInput` that reached the engine, sent or refused.
fn input_attempts(rig: &Rig) -> usize {
    *rig.media.input_attempts.lock().unwrap()
}

fn held_w(rig: &Rig) -> bool {
    rig.player
        .input_sink()
        .with_held(|held| held.key_held(KEY_W))
}

fn held_is_empty(rig: &Rig) -> bool {
    rig.player.input_sink().with_held(|held| held.is_empty())
}

fn held_session(rig: &Rig) -> Option<Uuid> {
    rig.player.input_sink().with_held(|held| held.session())
}

fn shows_held_keys_problem(rig: &Rig) -> bool {
    rig.player
        .state()
        .problem
        .as_ref()
        .is_some_and(|problem| problem.message.contains("held keys"))
}

/// Play, hold W (on the wire), then stop with the engine refusing input. The exit burst is
/// attempted against the still-attached engine and fails, so the record still holds W. The engine
/// keeps refusing input afterwards, as a detached one does ("candidate is not attached").
fn play_and_fail_the_exit_burst(rig: &mut Rig) {
    rig.play();
    rig.player.send_input(&w(true)).expect("input send");
    *rig.media.fail_input.lock().unwrap() = true;
    let attempts = input_attempts(rig);
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    assert!(rig.phase().is_terminal());
    assert!(
        input_attempts(rig) > attempts,
        "the exit burst was attempted"
    );
    assert!(held_w(rig), "the refused burst left W held");
    assert!(
        rig.player.check_invariants().is_empty(),
        "{:?}",
        rig.player.check_invariants()
    );
}

#[test]
fn a_failed_exit_burst_then_sign_out_drops_the_record_and_focus_loss_sends_nothing() {
    let mut rig = Rig::signed_in(running_control());
    play_and_fail_the_exit_burst(&mut rig);

    rig.player.dispatch(PlayerAction::SignOut);
    assert!(
        held_is_empty(&rig),
        "no account is left to reach the host that held W"
    );
    // What the exit itself reported is cleared, so what follows is measured on its own.
    rig.player.dispatch(PlayerAction::DismissProblem);
    let attempts = input_attempts(&rig);
    rig.player.dispatch(PlayerAction::FocusLost);
    rig.tick(4_000);

    assert_eq!(input_attempts(&rig), attempts, "nothing is sent");
    assert_eq!(rig.player.state().problem, None);
    assert!(held_is_empty(&rig));
    assert!(rig.player.check_invariants().is_empty());
}

/// Sign-out with W still held on a host that ended, and a revoke that fails (offline): the player
/// holds no token, the held record is dropped, and no release burst is attempted at any point,
/// during the sign-out or after it (a late key-up from a shell's input router included).
#[test]
fn a_sign_out_whose_revoke_fails_leaves_no_token_no_held_record_and_sends_no_burst() {
    let mut rig = Rig::signed_in(
        running_control().with_sign_out_reply(SignOutFailure::NotSent(TransportCause::Unreachable)),
    );
    play_and_fail_the_exit_burst(&mut rig);
    assert!(rig.player.session_token().is_some());
    let attempts = input_attempts(&rig);

    let state = rig.player.dispatch(PlayerAction::SignOut);

    assert_eq!(
        rig.control.lock().unwrap().sign_outs,
        1,
        "the revoke was tried"
    );
    assert_eq!(state.authentication, AuthenticationState::SignedOut);
    assert!(
        rig.player.session_token().is_none(),
        "a failed revoke leaves no token"
    );
    assert!(held_is_empty(&rig), "the record went with the account");
    assert_eq!(
        input_attempts(&rig),
        attempts,
        "no burst was attempted while signing out"
    );
    assert!(!shows_held_keys_problem(&rig));

    // A key-up the shell routes afterwards finds nothing held and the gate closed.
    let _ = rig.player.input_sink().send(&w(false));
    rig.player.dispatch(PlayerAction::FocusLost);
    rig.tick(4_000);
    assert_eq!(input_attempts(&rig), attempts, "nothing is sent afterwards");
    assert!(held_is_empty(&rig));
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn a_launch_refused_before_an_id_keeps_its_problem_through_focus_loss() {
    let mut rig = Rig::signed_in(running_control().with_launch(Err(client_too_old())));
    play_and_fail_the_exit_burst(&mut rig);

    rig.launch();
    assert!(rig.phase().is_terminal());
    assert_update_required(rig.player.state());
    assert!(
        held_is_empty(&rig),
        "the launch never learned a session, and no earlier one is attachable"
    );
    let attempts = input_attempts(&rig);
    rig.player.dispatch(PlayerAction::FocusLost);
    rig.tick(4_000);

    assert_eq!(input_attempts(&rig), attempts, "nothing is sent");
    assert_update_required(rig.player.state());
    assert!(held_is_empty(&rig));
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn a_failed_exit_burst_raises_nothing_on_focus_loss_back_in_the_library() {
    let mut rig = Rig::signed_in(running_control());
    play_and_fail_the_exit_burst(&mut rig);
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    rig.player.dispatch(PlayerAction::DismissProblem);

    let attempts = input_attempts(&rig);
    rig.player.dispatch(PlayerAction::FocusLost);
    rig.tick(4_000);

    assert_eq!(
        input_attempts(&rig),
        attempts,
        "no engine is attached, so there is no host to send to"
    );
    assert_eq!(rig.player.state().problem, None);
    // Dormant, not dropped: the ended session is still the current one, and a reattach to it
    // (`a_reattach_to_the_same_session_keeps_what_its_host_still_holds`) lifts W on its host.
    assert!(held_w(&rig));
    assert_eq!(held_session(&rig), Some(session_id()));
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn focus_loss_while_playing_raises_the_held_keys_problem_when_the_burst_fails() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.send_input(&w(true)).expect("input send");
    *rig.media.fail_input.lock().unwrap() = true;
    let attempts = input_attempts(&rig);

    rig.player.dispatch(PlayerAction::FocusLost);

    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        input_attempts(&rig),
        attempts + 1,
        "the burst was attempted"
    );
    assert!(shows_held_keys_problem(&rig));
    assert!(held_w(&rig), "W stays held for the next attempt");
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn a_failed_focus_loss_burst_does_not_replace_a_problem_already_shown() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.send_input(&w(true)).expect("input send");
    rig.player.dispatch(PlayerAction::SignIn {
        email: "other@example.com".into(),
        password: "x".into(),
    });
    let shown = rig.player.state().problem.clone().expect("a refusal");
    assert_eq!(shown.kind, ProblemKind::InvalidAction);
    *rig.media.fail_input.lock().unwrap() = true;
    let attempts = input_attempts(&rig);

    rig.player.dispatch(PlayerAction::FocusLost);

    assert_eq!(
        input_attempts(&rig),
        attempts + 1,
        "the burst was attempted"
    );
    assert_eq!(rig.player.state().problem, Some(shown));
    assert!(held_w(&rig));
}

#[test]
fn an_unsupported_transport_launch_drops_what_an_earlier_session_left_held() {
    let control = running_control()
        .with_launch(Ok(LaunchResult {
            session: SessionRecord {
                id: next_session_id(),
                transport: Some("webtransport".into()),
                ..record(ServerSessionState::Running)
            },
            signaling: signaling(),
            webtransport: None,
        }))
        .echoing_session_ids();
    let mut rig = Rig::signed_in(control);
    play_and_fail_the_exit_burst(&mut rig);
    let releases = rig.player.input_sink().flow().releases;

    rig.launch();
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::UnsupportedTransport);
    assert!(held_is_empty(&rig), "W belonged to the previous host");
    assert_eq!(held_session(&rig), Some(next_session_id()));
    assert_eq!(rig.player.input_sink().flow().releases, releases + 1);

    let attempts = input_attempts(&rig);
    rig.player.dispatch(PlayerAction::FocusLost);
    assert_eq!(input_attempts(&rig), attempts, "nothing is sent");
    assert_eq!(rig.player.state().problem, Some(problem));
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn a_cancelled_launch_the_server_committed_drops_what_an_earlier_session_left_held() {
    let mut rig = Rig::signed_in(two_session_control());
    play_and_fail_the_exit_burst(&mut rig);
    rig.player.dispatch(PlayerAction::DismissProblem);
    *rig.cancel_on_launch.lock().unwrap() = Some(rig.player.cancellation());

    rig.launch();
    assert_eq!(
        rig.player.state().session.as_ref().and_then(|s| s.id),
        Some(next_session_id())
    );
    assert!(held_is_empty(&rig), "W belonged to the previous host");
    assert_eq!(held_session(&rig), Some(next_session_id()));

    let attempts = input_attempts(&rig);
    rig.player.dispatch(PlayerAction::FocusLost);
    assert_eq!(input_attempts(&rig), attempts, "nothing is sent");
    assert!(!shows_held_keys_problem(&rig));
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn a_key_down_racing_a_release_never_lands_after_the_release() {
    // `send` and `capture` share the held lock: a racing press goes out before the burst (and is
    // released by it) or is dropped by the closed gate. The release fires only once the sender is
    // already pressing, and the sender keeps pressing until the release has returned, so every
    // iteration straddles the window. Both outcomes are counted to prove it was exercised.
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let press = InputEvent::Key {
        code: 30,
        pressed: true,
    };
    let release = InputEvent::Key {
        code: 30,
        pressed: false,
    };
    let mut landed_before_release = 0;
    let mut dropped_by_gate = 0;
    for _ in 0..500 {
        rig.player.capture_sink().handle(DESKTOP_ENGAGE);
        let before = rig.media.log.lock().unwrap().sent_input().len();
        let input = rig.player.input_sink();
        let capture = rig.player.capture_sink();
        let attempted = AtomicUsize::new(0);
        let released = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // A few presses after the release has returned are certain to meet a closed gate.
                let mut after_release = 0;
                while after_release < 3 {
                    if released.load(Ordering::SeqCst) {
                        after_release += 1;
                    }
                    input.send(&press).expect("input send");
                    attempted.fetch_add(1, Ordering::SeqCst);
                    // Let the release thread in: a mutex is not fair, and a tight loop re-taking
                    // `held` would starve it.
                    std::thread::yield_now();
                }
            });
            scope.spawn(|| {
                while attempted.load(Ordering::SeqCst) == 0 {
                    std::hint::spin_loop();
                }
                capture.handle(CaptureEvent::DeliberateRelease);
                released.store(true, Ordering::SeqCst);
            });
        });
        let attempted = attempted.into_inner();
        let sent = sent_since(&rig, before);
        let landed = sent.iter().filter(|event| **event == press).count();
        if let Some(released_at) = sent.iter().position(|event| *event == release) {
            assert!(
                !sent[released_at..].contains(&press),
                "a key-down landed after its release: {sent:?}"
            );
        } else {
            assert_eq!(
                landed, 0,
                "a press went out with no release behind it: {sent:?}"
            );
        }
        if landed > 0 {
            landed_before_release += 1;
        }
        if landed < attempted {
            dropped_by_gate += 1;
        }
    }
    assert!(
        landed_before_release > 0 && dropped_by_gate > 0,
        "the race window was not exercised: {landed_before_release} iterations had presses land \
         before the release, {dropped_by_gate} had presses dropped by the gate"
    );
}

#[test]
fn every_exit_from_playing_releases_held_input() {
    // Focus loss is not the only way the user stops driving the game: a drop, a takeover, and a
    // stop all leave the host holding whatever was down.
    type Exit = Box<dyn Fn(&mut Rig)>;
    let exits: Vec<(&str, Exit)> = vec![
        (
            "transient drop",
            Box::new(|rig: &mut Rig| {
                rig.media.emit([CandidateEvent::Interrupted {
                    peer: PeerConnection::Video,
                }]);
                rig.tick(2_000);
            }),
        ),
        (
            "full drop",
            Box::new(|rig: &mut Rig| {
                rig.media.emit([CandidateEvent::Disconnected]);
                rig.tick(2_000);
            }),
        ),
        (
            "takeover",
            Box::new(|rig: &mut Rig| {
                rig.media
                    .emit([CandidateEvent::CloseObserved { code: 4410 }]);
                rig.tick(2_000);
            }),
        ),
        (
            "stop",
            Box::new(|rig: &mut Rig| {
                rig.player.dispatch(PlayerAction::Stop);
            }),
        ),
    ];

    for (name, exit) in exits {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.player
            .send_input(&InputEvent::Key {
                code: 30,
                pressed: true,
            })
            .expect("input send");
        let before = rig.media.log.lock().unwrap().sent_input().len();

        exit(&mut rig);

        let sent = rig.media.log.lock().unwrap().sent_input();
        assert!(
            sent[before..].contains(&InputEvent::Key {
                code: 30,
                pressed: false
            }),
            "{name} must release held keys, sent {:?}",
            &sent[before..]
        );
    }
}

#[test]
fn analog_trigger_values_reach_the_engine_intact() {
    // POL-14: a Vec<u8> collapsed every partial trigger pull to fully-off or fully-on.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut buttons = vec![0.0; 8];
    buttons[6] = 0.33;
    rig.player
        .send_input(&InputEvent::Gamepad {
            index: 0,
            buttons: buttons.clone(),
            axes: vec![0.0; STANDARD_GAMEPAD_AXES],
        })
        .expect("input send");

    let sent = rig.media.log.lock().unwrap().sent_input();
    match sent.first() {
        Some(InputEvent::Gamepad { buttons, .. }) => assert_eq!(buttons[6], 0.33),
        other => panic!("expected a gamepad event, got {other:?}"),
    }
}

/// A control plane that can serve two launches, so a test can observe what the *second* one
/// configures the engine with.
fn twice_launchable_control() -> FakeControl {
    running_control().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Running),
        signaling: signaling(),
        webtransport: None,
    }))
}

// --- decode failures (#119) ------------------------------------------------------------------

/// A codec this device cannot decode is attributed to the decode stage and offered no retry.
///
/// It used to arrive as prose on an untyped channel and be reported as a generic media failure —
/// "media pipeline failed", with a retry button that could only ever fail again, because the host
/// picks the codec and nothing on the client changes between attempts. The shell needs to be able
/// to say which codec, and that trying again is pointless.
#[test]
fn an_undecodable_codec_is_attributed_to_decode_and_is_not_retryable() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.media.emit([CandidateEvent::Failed {
        message: "vtdec_hw got no codec_data (av1C)".into(),
        kind: FailureKind::DecodeUnsupported {
            codec: "av1".into(),
        },
    }]);
    rig.tick(10);

    let problem = rig.player.state().problem.clone().expect("a problem");
    let failure = problem
        .launch_failure
        .expect("an undecodable codec must be attributed to a launch stage");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert!(
        failure.detail.contains("av1"),
        "the codec must be named so the shell can say which one: {}",
        failure.detail
    );
    assert!(
        !problem.retryable,
        "retrying negotiates the same codec and fails the same way"
    );
}

/// The ordinary case is untouched: a pipeline failure is still a retryable media problem with no
/// stage attribution, because any stage could have produced it.
#[test]
fn a_generic_pipeline_failure_is_still_reported_as_one() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Failed {
        message: "video branch failed".into(),
        kind: FailureKind::Pipeline,
    }]);
    rig.tick(10);

    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media);
    assert!(problem.launch_failure.is_none());
}

/// The bug this closes (accreleus/photon#205): a launch whose engine attached but then failed
/// to build a session at all — GStreamer/element init, or pipeline construction, failed or
/// panicked, with nothing ever produced but a stale "connecting" screen — used to reach here as
/// this same `Pipeline` kind, and `apply_media_event` routed it straight to `fail_active_stream`
/// with no `LaunchStage` attribution, indistinguishable from an ordinary mid-session drop. A
/// shell still on the "starting the stream" screen needs to know a *launch* failed, and where.
/// `Pipeline` is now routed through `fail_media_stage`, which already knows how to tell "still
/// launching" from "already played" — this pins the still-launching half; the unchanged half is
/// `a_generic_pipeline_failure_is_still_reported_as_one` above.
#[test]
fn an_engine_that_never_builds_a_session_fails_the_launch_and_releases_it() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "sanity: the launch has not played yet"
    );

    rig.media.emit([CandidateEvent::Failed {
        message: "required element 'rtprtxsend' is unavailable".into(),
        kind: FailureKind::Pipeline,
    }]);
    rig.tick(10);

    let failure = launch_failure(&rig).expect(
        "a launch that never built a session must be attributed to a launch stage, not left as \
         an unattributed mid-session drop",
    );
    assert_eq!(failure.stage, LaunchStage::Engine);
    assert!(
        failure.detail.contains("rtprtxsend"),
        "the actual reason (the missing element) must reach the shell, not a generic \
         \"media pipeline failed\": {}",
        failure.detail
    );
    assert!(rig.phase().is_terminal());
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "the session the server created for this launch is released, not left running server-side \
         behind a client that gave up on it"
    );
}

// --- transport trust (#102) ----------------------------------------------------------------

/// Revoking a server's LAN acknowledgement must reach the engine, not just the control-plane
/// transport.
///
/// The trust policy used to be frozen at `Player` construction, which made a revocation cosmetic
/// on the signaling half: the shell stopped trusting the server for HTTP while the engine went on
/// opening `ws://` sockets to it for the life of the runtime. This asserts the direction that
/// matters — taking permission away — and that the engine is reconfigured so the change is
/// actually carried, rather than merely stored.
#[test]
fn revoking_the_acknowledgement_makes_the_next_attach_refuse_unencrypted_signaling() {
    let mut rig = Rig::signed_in(twice_launchable_control());
    rig.player.update_trust(TrustPolicy {
        pin: quasar_client_core::media_candidate::ServerPin::None,
        allow_insecure_http: true,
    });
    rig.play();

    let acknowledged = rig
        .media
        .log
        .lock()
        .unwrap()
        .configured_trust
        .last()
        .expect("the launch configures the engine")
        .clone();
    assert!(
        acknowledged.permits_scheme("ws").is_ok(),
        "the acknowledged server may use unencrypted signaling"
    );

    // The player clears the acknowledgement — in the shell, the toggle in the server's settings.
    rig.player.update_trust(TrustPolicy::default());
    rig.player.dispatch(PlayerAction::Stop);
    rig.play();

    let revoked = rig
        .media
        .log
        .lock()
        .unwrap()
        .configured_trust
        .last()
        .expect("the next launch reconfigures the engine")
        .clone();
    let refusal = revoked
        .permits_scheme("ws")
        .expect_err("a revoked acknowledgement must refuse ws://");
    assert!(refusal.contains("unencrypted"), "{refusal}");
    assert!(
        revoked.permits_scheme("wss").is_ok(),
        "revocation narrows to wss://, it does not break the server"
    );
}

/// A policy that did not change must not churn the engine: `update_trust` is called on every
/// settings write, and reconfiguring on each one would drop the media engine's setup for nothing.
#[test]
fn re_applying_the_same_trust_policy_does_not_reconfigure_the_engine() {
    let mut rig = Rig::signed_in(twice_launchable_control());
    rig.play();
    let before = rig.media.log.lock().unwrap().configures;

    rig.player.update_trust(TrustPolicy::default());
    rig.player.dispatch(PlayerAction::Stop);
    rig.play();

    assert_eq!(
        rig.media.log.lock().unwrap().configures,
        before,
        "an unchanged policy leaves the configured engine alone"
    );
}

// --- microphone, swap, discovery -----------------------------------------------------------

#[test]
fn launch_carries_the_rung_table_and_external_resize_verdict_through_to_the_session() {
    // session-display-stream amendment: the resolution-rung table and the external-resize
    // verdict live on `Session.stream`, not on the app's advertised (pre-launch) stream — a
    // 3-axis launch-options / in-session resize picker needs them off the live session.
    let mut record = record(ServerSessionState::Running);
    record.stream.rungs = vec![(1280, 720), (1920, 1080)];
    record.stream.external_resize_supported = Some(true);
    record.stream.external_width = Some(1920);
    record.stream.external_height = Some(1080);
    record.stream.external_owner = Some(quasar_client_core::player::ExternalOwner::Auto);

    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Ok(LaunchResult {
        session: record,
        signaling: signaling(),
        webtransport: None,
    })));
    let state = rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: false,
    });

    let stream = state.session.expect("a session").stream.expect("a stream");
    assert_eq!(stream.rungs, vec![(1280, 720), (1920, 1080)]);
    assert_eq!(stream.external_resize_supported, Some(true));
    assert_eq!(stream.external_width, Some(1920));
    assert_eq!(stream.external_height, Some(1080));
    assert_eq!(
        stream.external_owner,
        Some(quasar_client_core::player::ExternalOwner::Auto)
    );
}

#[test]
fn a_launch_can_ask_for_a_microphone() {
    // POL-09: `mic` was hard-coded to None and there was no way to ask, so a Photon session could
    // never have a microphone — and the m-line rides the first and only audio offer, so it could
    // never gain one later either.
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: true,
    });
    assert!(
        rig.control.lock().unwrap().launches[0].microphone,
        "the mic request must reach the launch"
    );
}

#[test]
fn the_microphone_can_be_muted_and_unmuted_when_it_was_negotiated() {
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: true,
    });
    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: false,
        device_id: None,
    });
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::SetMicrophone { enabled: false, .. })),
        1
    );

    rig.media.emit([CandidateEvent::MicrophoneChanged {
        enabled: false,
        error: None,
    }]);
    rig.tick(2_000);
    assert!(!rig.player.state().session.as_ref().unwrap().microphone);
}

/// NCR-14 story 30: choosing an output device goes through policy, and the state the shell reads
/// is what the engine reports rendering to.
#[test]
fn the_audio_output_device_can_be_chosen_and_is_reported_back() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.player.dispatch(PlayerAction::SetAudioOutput {
        device_uid: Some("BuiltInSpeakerDevice".into()),
    });
    assert_eq!(
        rig.media.log.lock().unwrap().count(|c| matches!(
            c,
            CandidateCommand::SetAudioOutput { device_uid: Some(uid) } if uid == "BuiltInSpeakerDevice"
        )),
        1,
        "the request must reach the engine"
    );
    // Until the engine confirms, the state says nothing: the request is not the outcome.
    assert_eq!(
        rig.player.state().session.as_ref().unwrap().audio_output,
        None
    );

    rig.media.emit([CandidateEvent::AudioOutputChanged {
        device: Some("BuiltInSpeakerDevice".into()),
        error: None,
    }]);
    rig.tick(2_000);
    assert_eq!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .audio_output
            .as_deref(),
        Some("BuiltInSpeakerDevice")
    );
}

/// The unprompted half, and the reason the state is engine-reported rather than policy-chosen:
/// unplugging the selected device forces a fallback nobody asked for. A shell showing its own
/// last request would keep naming a device that is no longer rendering anything.
#[test]
fn an_unplugged_output_device_falls_back_to_default_without_being_asked() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::SetAudioOutput {
        device_uid: Some("USBHeadsetDevice".into()),
    });
    rig.media.emit([CandidateEvent::AudioOutputChanged {
        device: Some("USBHeadsetDevice".into()),
        error: None,
    }]);
    rig.tick(2_000);
    assert_eq!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .audio_output
            .as_deref(),
        Some("USBHeadsetDevice")
    );

    let commands_before = rig.media.log.lock().unwrap().count(|_| true);
    // The device is unplugged. Nothing dispatched an action; the engine reports the fallback.
    rig.media.emit([CandidateEvent::AudioOutputChanged {
        device: None,
        error: None,
    }]);
    rig.tick(2_000);

    assert_eq!(
        rig.player.state().session.as_ref().unwrap().audio_output,
        None,
        "the state must follow the engine back to the system default"
    );
    assert_eq!(
        rig.media.log.lock().unwrap().count(|_| true),
        commands_before,
        "an unprompted fallback must not make policy issue a command of its own"
    );
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "audio device trouble must not stop the stream"
    );
}

/// A device that will not open is a visible, retryable problem — never a terminal one.
#[test]
fn an_output_device_that_will_not_open_is_reported_and_the_stream_keeps_running() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::AudioOutputChanged {
        device: None,
        error: Some("audio sink would not reopen".into()),
    }]);
    rig.tick(2_000);

    assert_eq!(rig.problem_kind(), Some(ProblemKind::Media));
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn a_session_launched_without_a_microphone_says_so_instead_of_doing_nothing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: true,
        device_id: None,
    });

    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::SetMicrophone { .. })),
        0
    );
}

#[test]
fn a_status_poll_that_fails_once_raises_a_problem_the_next_answer_clears() {
    // #38: a poll lost to a transport error (the network away, the control plane restarting)
    // raised a problem that stayed over a session playing on long after the next poll answered.
    let mut control = running_control();
    control.sessions.clear();
    control
        .sessions
        .extend((0..3).map(|_| Ok(record(ServerSessionState::Running))));
    control.sessions.push_back(Err(ControlFailure::Other {
        message: "server error 503 (agent_not_connected)".into(),
        retryable: true,
        retry_after_secs: None,
        cause: Default::default(),
    }));
    control
        .sessions
        .extend((0..12).map(|_| Ok(record(ServerSessionState::Running))));
    let mut rig = Rig::signed_in(control);
    rig.play();
    let mut seen = false;
    for step in 1..=10 {
        rig.tick(1_000 + step * 1_000);
        seen |= rig.problem_kind() == Some(ProblemKind::Control);
    }
    assert!(
        seen,
        "the failed poll is reported while it is the latest word"
    );
    assert_eq!(rig.problem_kind(), None, "the next answer clears it");
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn a_status_poll_refused_for_good_keeps_its_problem() {
    // Only a retryable poll failure is cleared by the next answer (#38).
    let mut control = running_control();
    control.sessions.clear();
    control
        .sessions
        .extend((0..3).map(|_| Ok(record(ServerSessionState::Running))));
    control.sessions.push_back(Err(ControlFailure::Other {
        message: "refused".into(),
        retryable: false,
        retry_after_secs: None,
        cause: Default::default(),
    }));
    control
        .sessions
        .extend((0..12).map(|_| Ok(record(ServerSessionState::Running))));
    let mut rig = Rig::signed_in(control);
    rig.play();
    for step in 1..=10 {
        rig.tick(1_000 + step * 1_000);
    }
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Control));
}

#[test]
fn swapping_the_app_keeps_media_continuous() {
    // POL-12: swap keeps the same PeerConnection, tracks and DataChannel — there must be no
    // renegotiation, no teardown, and no new attach.
    let next_app = Uuid::from_u128(0xB002);
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let attaches = rig
        .media
        .log
        .lock()
        .unwrap()
        .count(|c| matches!(c, CandidateCommand::Attach(_)));

    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    assert_eq!(rig.phase(), PlaybackPhase::Swapping);
    assert_eq!(
        rig.control.lock().unwrap().swaps,
        vec![(session_id(), next_app)]
    );

    rig.media.emit([CandidateEvent::SwapContinuous]);
    rig.tick(2_000);

    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.player.state().session.as_ref().unwrap().app_id,
        next_app,
        "the swap target becomes the session's app"
    );
    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::Attach(_))),
        attaches,
        "a swap must not re-attach"
    );
    assert_eq!(log.count(|c| matches!(c, CandidateCommand::Stop)), 0);
}

#[test]
fn the_engine_is_told_once_when_the_server_finishes_a_swap() {
    // The engine proves continuity only after `SourceSwapped` (MED-24): the player sends it when
    // the server reports the target app running and no longer `swapping`, and only once.
    let next_app = Uuid::from_u128(0xB003);
    let mut control = running_control();
    control.sessions.clear();
    let mut swapping = record(ServerSessionState::Running);
    swapping.state_detail = Some("swapping".into());
    for _ in 0..4 {
        control.sessions.push_back(Ok(swapping.clone()));
    }
    let mut done = record(ServerSessionState::Running);
    done.app_id = next_app;
    for _ in 0..40 {
        control.sessions.push_back(Ok(done.clone()));
    }
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    let swapped = |rig: &Rig| {
        rig.media.log.lock().unwrap().count(
            |c| matches!(c, CandidateCommand::SourceSwapped { app_id, .. } if *app_id == next_app),
        )
    };
    for step in 1..=12 {
        rig.tick(2_000 + step * 1_000);
    }
    assert_eq!(swapped(&rig), 1, "told once, after the server finished");
    rig.media.emit([CandidateEvent::SwapContinuous]);
    rig.tick(20_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.player.state().session.as_ref().unwrap().app_id,
        next_app
    );
}

/// A rig playing `app_id()` whose session polls answer `records` in order (then `running`).
fn swap_rig(records: Vec<SessionRecord>) -> Rig {
    let mut control = running_control();
    control.sessions.clear();
    for record in records {
        control.sessions.push_back(Ok(record));
    }
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig
}

fn swap_record(app: Uuid, detail: Option<&str>) -> SessionRecord {
    let mut record = record(ServerSessionState::Running);
    record.app_id = app;
    record.state_detail = detail.map(str::to_owned);
    record
}

fn announced(rig: &Rig) -> usize {
    rig.media
        .log
        .lock()
        .unwrap()
        .count(|c| matches!(c, CandidateCommand::SourceSwapped { .. }))
}

fn poll(rig: &mut Rig, from: u64, polls: u64) {
    for step in 1..=polls {
        rig.tick(from + step * 1_000);
    }
}

#[test]
fn a_rolled_back_swap_ends_and_the_session_plays_on() {
    let next_app = Uuid::from_u128(0xB004);
    let mut records = vec![swap_record(app_id(), Some("swapping")); 2];
    records.extend(vec![
        swap_record(
            app_id(),
            Some("swap failed, rolled back: the app crashed")
        );
        20
    ]);
    let mut rig = swap_rig(records);
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    assert_eq!(rig.phase(), PlaybackPhase::Swapping);
    poll(&mut rig, 2_000, 8);
    assert_eq!(rig.phase(), PlaybackPhase::Playing, "not stuck swapping");
    assert_eq!(announced(&rig), 0);
    assert_eq!(
        rig.player.state().session.as_ref().unwrap().app_id,
        app_id()
    );
    // Another swap may be asked for.
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    assert_eq!(rig.control.lock().unwrap().swaps.len(), 2);
}

#[test]
fn the_old_app_back_after_swapping_ends_the_swap() {
    let next_app = Uuid::from_u128(0xB005);
    let mut records = vec![swap_record(app_id(), Some("swapping")); 2];
    records.extend(vec![swap_record(app_id(), None); 20]);
    let mut rig = swap_rig(records);
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    poll(&mut rig, 2_000, 8);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(announced(&rig), 0);
}

#[test]
fn a_host_lost_mid_swap_abandons_it() {
    let next_app = Uuid::from_u128(0xB006);
    let mut records = vec![swap_record(app_id(), Some("swapping")); 2];
    records.extend(vec![swap_record(app_id(), Some("host_lost")); 20]);
    let mut rig = swap_rig(records);
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    poll(&mut rig, 2_000, 8);
    assert_ne!(rig.phase(), PlaybackPhase::Swapping, "never stuck swapping");
    assert_eq!(announced(&rig), 0);
}

#[test]
fn a_swap_to_the_app_already_running_waits_for_the_server_to_act() {
    // The first poll after the press is the session as it was: not the swap done.
    let mut records = vec![swap_record(app_id(), None)];
    records.push(swap_record(app_id(), Some("swapping")));
    records.extend(vec![swap_record(app_id(), Some("swap complete")); 20]);
    let mut rig = swap_rig(records);
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: app_id() });
    rig.tick(3_000);
    assert_eq!(
        announced(&rig),
        0,
        "the first poll is not the server acting"
    );
    poll(&mut rig, 3_000, 8);
    assert_eq!(announced(&rig), 1);
}

#[test]
fn a_swap_is_announced_again_after_a_reattach() {
    let next_app = Uuid::from_u128(0xB007);
    let mut records = vec![swap_record(app_id(), Some("swapping"))];
    records.extend(vec![swap_record(next_app, None); 30]);
    let mut rig = swap_rig(records);
    rig.player
        .dispatch(PlayerAction::SwapApp { app_id: next_app });
    poll(&mut rig, 2_000, 6);
    assert_eq!(announced(&rig), 1);
    // The engine's watch is gone with the re-attach: it is told again.
    rig.media.emit([CandidateEvent::Reattached]);
    poll(&mut rig, 10_000, 6);
    assert_eq!(announced(&rig), 2);
    rig.media.emit([CandidateEvent::SwapContinuous]);
    rig.tick(30_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.player.state().session.as_ref().unwrap().app_id,
        next_app
    );
}

#[test]
fn swapping_outside_playback_is_refused() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.player.dispatch(PlayerAction::SwapApp {
        app_id: Uuid::from_u128(0xB002),
    });
    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert!(rig.control.lock().unwrap().swaps.is_empty());
}

#[test]
fn session_discovery_is_driven_by_the_policy_not_the_shell() {
    // POL-11: recovery lived in a separate object and required the shell to fetch
    // `GET /v1/sessions` itself and hand the records in — the shell ordering a protocol step.
    let mut control = FakeControl::new();
    control.listed = vec![
        record(ServerSessionState::Running),
        SessionRecord {
            stream_profile_id: None,
            id: Uuid::from_u128(0xDEAD),
            ..record(ServerSessionState::Stopped)
        },
    ];
    let mut rig = Rig::signed_in(control);
    let state = rig.player.dispatch(PlayerAction::DiscoverSessions);

    assert_eq!(rig.control.lock().unwrap().list_sessions_calls, 1);
    assert_eq!(
        state.resumable_sessions.len(),
        1,
        "a terminal session must not be offered as resumable"
    );
    assert_eq!(state.resumable_sessions[0].id, session_id());
}

/// An empty `resumable_sessions` means "none run" only once the list has been read: before the
/// first answer, and after a failed one, a shell must not take it for that (#205).
#[test]
fn the_running_sessions_are_known_only_once_they_have_been_read() {
    let state = |control: FakeControl| {
        let mut rig = Rig::signed_in(control);
        let before = rig.player.state().sessions_list;
        let after = rig.player.dispatch(PlayerAction::DiscoverSessions);
        let signed_out = rig.player.dispatch(PlayerAction::SignOut);
        (before, after.sessions_list, signed_out.sessions_list)
    };
    assert_eq!(
        state(FakeControl::new()),
        (
            SessionsList::Unread,
            SessionsList::Read,
            SessionsList::Unread
        )
    );
    let mut failing = FakeControl::new();
    failing.list_error = Some(agent_not_connected());
    assert_eq!(state(failing).1, SessionsList::Failed);
}

#[test]
fn reattaching_to_a_discovered_session_resumes_it_without_launching() {
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);

    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    rig.media.emit_playing();
    rig.tick(1_000);

    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(
        rig.control.lock().unwrap().launches.is_empty(),
        "resuming must never consume a second encode reservation"
    );
    assert_eq!(rig.control.lock().unwrap().mints, 1);
}

/// The cold-process resume case the coordinator review on #188 called out: this `Rig` is a
/// brand new process (`media_started` is `false`, nothing has ever attached), so `ReattachTo`
/// takes the same `CandidateCommand::Attach` arm a fresh launch would — but `mint_signaling`
/// (`POST /v1/sessions/{id}/signaling-token`) still hands back *replacement* coordinates
/// (CONNECT-SPEC step 8), and the engine still needs the open-time `restart_ice` hint because the
/// host has no offer buffered for this new socket. Deriving the hint from "has this process
/// attached before" instead of from the coordinates' own provenance silently dropped it here —
/// exactly this scenario — because a fresh process reattaching to a session it never touched
/// looks, from `media_started`'s point of view, identical to a first launch.
#[test]
fn cold_process_resume_still_carries_replacement_provenance_into_the_attach() {
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);

    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));

    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "a process that has never attached this session takes the Attach arm, not Reattach"
    );
    assert_eq!(
        log.attach_reattach_flags(),
        vec![true],
        "mint_signaling coordinates are a step-8 replacement even on a process's first attach"
    );
}

#[test]
fn reattaching_to_a_session_the_server_no_longer_offers_is_refused() {
    // A stale click must not open the wrong session.
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player
        .dispatch(PlayerAction::ReattachTo(Uuid::from_u128(0xBAD)));

    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert_eq!(rig.control.lock().unwrap().mints, 0);
    assert!(rig.player.state().session.is_none());
}

#[test]
fn reattaching_validates_the_session_against_a_fresh_get_before_resuming() {
    // CONNECT-SPEC step 5/8: a resumable session's cached record can be stale by the time the
    // user clicks it -- `DiscoverSessions` ran a while ago, or (a cold-process resume) it was
    // never fetched by this process at all. The server's current state, not the cached one, must
    // decide whether reattach is safe to attempt.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    // The cache says `Running`; the live GET the reattach itself makes says the session has
    // since gone terminal.
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Stopped)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    assert_eq!(rig.player.state().resumable_sessions.len(), 1);

    let state = rig.player.dispatch(PlayerAction::ReattachTo(session_id()));

    assert_eq!(
        rig.control.lock().unwrap().mints,
        0,
        "a session the live GET reports terminal must never be minted signaling for"
    );
    assert!(
        state.session.is_none(),
        "a rejected resume must not leave a phantom Launching session behind"
    );
    assert_eq!(
        state.problem.as_ref().map(|problem| problem.kind.clone()),
        Some(ProblemKind::Control)
    );
    assert!(
        state
            .resumable_sessions
            .iter()
            .all(|session| session.id != session_id()),
        "a session just proven stale must not still be offered"
    );
}

#[test]
fn reattaching_when_the_live_get_fails_surfaces_the_failure_rather_than_resuming_blind() {
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control.sessions.push_back(Err(ControlFailure::SessionGone));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);

    let state = rig.player.dispatch(PlayerAction::ReattachTo(session_id()));

    assert_eq!(rig.control.lock().unwrap().mints, 0);
    assert!(state.session.is_none());
    assert!(state.problem.is_some());
}

#[test]
fn a_stale_resume_whose_ladder_exhausts_releases_it_and_launches_the_same_app_fresh() {
    // The scenario behind photon#189: quitting mid-stream left a session alive on the server: the
    // next launch resumes it, but the host behind it is gone, so no amount of reattaching ever
    // lands an ICE connection. Telling the user their launch is broken is wrong -- what actually
    // happened is that the *resume* was stale, and the right recovery is exactly what the user's
    // own next click would have done: release the dead session and start a fresh one.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    let resumed = rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    assert_eq!(
        rig.control.lock().unwrap().mints,
        1,
        "the resume itself must still mint replacement signaling"
    );
    // A resume is numbered like a launch, so a shell's loader tells it from what came before.
    let resume_number = resumed.session.as_ref().unwrap().progress.launch;
    assert_eq!(resume_number, 1);

    let mut now = 1_000u64;
    for _ in 0..200 {
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        now += 10_000;
        rig.tick(now);
        // A relaunch keeps the ladder from ever reaching `is_terminal()`: it lands back on
        // `Launching`, not `Failed`/`Rejected`. The loop's own exit condition is therefore the
        // observable it exists to prove -- a fresh launch was actually placed.
        if !rig.control.lock().unwrap().launches.is_empty() {
            break;
        }
    }

    let log = rig.control.lock().unwrap();
    assert_eq!(
        log.stops,
        vec![session_id()],
        "the stale session must be released exactly once"
    );
    assert_eq!(
        log.launches.len(),
        1,
        "the ladder giving up must place exactly one fresh launch, not loop"
    );
    assert_eq!(log.launches[0].app_id, app_id());
    drop(log);
    assert!(
        !rig.phase().is_terminal(),
        "a stale resume falling through to a fresh launch must not read as a failure"
    );
    // The fallback launch is a launch of its own: the next number, never the resume's.
    let state = rig.player.dispatch(PlayerAction::DismissProblem);
    assert_eq!(
        state.session.as_ref().unwrap().progress.launch,
        resume_number + 1
    );
}

#[test]
fn a_resume_marks_its_launch_progress_resumed_and_a_fresh_launch_does_not() {
    // A shell's play-time tracker counts a resumed session from the server's `started_at`, and
    // knows a resume only by `progress.resumed`: the flag must be set by `ReattachTo` and left
    // clear by an ordinary launch.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    let resumed = rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    let session = resumed.session.as_ref().expect("a resumed session");
    assert!(session.progress.resumed, "a ReattachTo is a resume");

    let mut rig = Rig::signed_in(FakeControl::new());
    rig.launch();
    let state = rig.player.state();
    let session = state.session.as_ref().expect("a launched session");
    assert!(!session.progress.resumed, "a fresh launch is not a resume");
}

#[test]
fn a_rejoin_whose_ladder_exhausts_detaches_and_leaves_the_session_running() {
    // A shell's automatic rejoin (an app back from the background): the same stale shape as
    // above, but the session may well be alive on the host (this device's network is what came
    // back badly), so it is neither released nor replaced by a fresh launch with server
    // defaults. This device lets go of it as `Detach` does and says why.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::RejoinTo(session_id()));
    assert_eq!(
        rig.control.lock().unwrap().mints,
        1,
        "the rejoin mints signaling"
    );

    let mut now = 1_000u64;
    for _ in 0..200 {
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        now += 10_000;
        rig.tick(now);
        if rig.player.state().session.is_none() {
            break;
        }
    }

    let state = rig.player.state();
    assert!(state.session.is_none(), "{:?}", state.session);
    let problem = state.problem.clone().expect("the failure is published");
    assert!(
        problem.launch_failure.is_some(),
        "the stage it never got past is named: {problem:?}"
    );
    assert!(
        state
            .resumable_sessions
            .iter()
            .any(|session| session.id == session_id()),
        "the session stays offered"
    );
    let mints = rig.control.lock().unwrap().mints;
    for _ in 0..20 {
        now += 10_000;
        rig.tick(now);
    }
    let log = rig.control.lock().unwrap();
    assert!(log.stops.is_empty(), "nothing released: {:?}", log.stops);
    assert!(log.launches.is_empty(), "no fresh launch");
    assert_eq!(log.mints, mints, "no reattach after letting go");
}

#[test]
fn detaching_from_a_resume_leaves_the_server_session_running() {
    // Continue playing, then Escape on its loader: only this device lets go. No `DELETE`, no
    // later relaunch, no session left in the state; the session stays offered.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
    let state = rig.player.dispatch(PlayerAction::Detach);
    assert!(state.session.is_none(), "{:?}", state.session);
    let mut now = 1_000u64;
    for _ in 0..20 {
        now += 10_000;
        rig.tick(now);
    }
    let log = rig.control.lock().unwrap();
    assert!(log.stops.is_empty(), "nothing released: {:?}", log.stops);
    assert!(log.launches.is_empty(), "no fallback launch");
    assert_eq!(log.mints, 1, "no reattach after the detach");
    drop(log);
    // Nothing to detach from: a no-op.
    let state = rig.player.dispatch(PlayerAction::Detach);
    assert!(state.session.is_none());
}

#[test]
fn profiles_load_through_the_policy() {
    let mut rig = Rig::signed_in(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::LoadProfiles);
    match state.profiles {
        ProfilesState::Ready(profiles) => {
            assert_eq!(profiles.len(), 1);
            assert!(profiles[0].recommended);
        }
        other => panic!("expected loaded profiles, got {other:?}"),
    }
}

// --- telemetry -------------------------------------------------------------------------------

#[test]
fn health_samples_are_batched_rather_than_posted_one_request_each() {
    // POL-24: every ReportHealth posted exactly one sample synchronously, which made the
    // contract's <=64-samples-per-request chunking dead code and put an HTTP round trip on every
    // telemetry tick.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    // `play()` itself queues one automatic sample on entering Playing (issue #50) -- 71 total
    // once the 70 manual dispatches below land, so the cap-triggered flush is [64] and [7] is
    // left queued, not [1] and [6] as before automatic sampling existed.

    for index in 0..70 {
        rig.player.dispatch(PlayerAction::ReportHealth {
            observed_at_unix_ms: 1_700_000_000_000 + index,
            inputs: HealthInputs {
                decode_ms: Some(4.0),
                ..HealthInputs::default()
            },
            telemetry: StreamTelemetry {
                fps: Some(59.9),
                rtt_ms: Some(21.0),
                packets_lost: Some(3),
                bitrate_kbps: Some(18_000),
                codec_mime_type: Some("video/H264".into()),
                ..StreamTelemetry::default()
            },
        });
    }

    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches,
        vec![64],
        "one full batch should have been posted, the rest still queued"
    );

    // Teardown flushes whatever is left rather than losing it.
    rig.player.dispatch(PlayerAction::Stop);
    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(batches, vec![64, 7]);
}

#[test]
fn automatic_health_samples_accumulate_only_while_playing_and_throttle_to_1hz() {
    // Issue #50: the Player itself samples stream_health once a second while Playing, with no
    // shell needing to dispatch anything -- this is what makes the native reporter actually run
    // in the shipped path instead of sitting dead behind a `ReportHealth` no one calls.
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    // Still climbing the launch ladder -- must not queue anything yet.
    rig.tick(100);
    rig.tick(500);

    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    // One automatic sample queued on entering Playing.

    // Several ticks within the same second must not add a second sample.
    rig.tick(1_200);
    rig.tick(1_500);
    rig.tick(1_999);

    // A full second later, exactly one more sample queues.
    rig.tick(2_000);
    rig.tick(2_300);

    rig.player.dispatch(PlayerAction::Stop);
    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches,
        vec![2],
        "1 Hz throttle: ~1.3 s of Playing (t=1_000..2_300) should queue exactly 2 samples"
    );

    // Stopped is terminal; further ticks must not resurrect sampling or flushing.
    rig.tick(3_000);
    rig.tick(4_000);
    let batches_after = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches_after, batches,
        "no further samples or flushes once the session is Stopped"
    );
}

#[test]
fn a_failed_stats_post_never_becomes_a_player_problem_and_is_not_retried_immediately() {
    // Issue #50: telemetry is best-effort. A failed POST must never surface as a Player problem
    // or affect the playback phase, the failed batch is dropped (not retained/duplicated), and
    // the endpoint is not hammered again right away.
    let control =
        running_control().with_health_failures(1, ControlFailure::other("server error", true));
    let mut rig = Rig::signed_in(control);
    rig.play();

    // Push the pending batch to the cap so a flush is attempted deterministically, and scripted
    // to fail once.
    for i in 0..63 {
        rig.player.dispatch(PlayerAction::ReportHealth {
            observed_at_unix_ms: i,
            inputs: HealthInputs::default(),
            telemetry: StreamTelemetry::default(),
        });
    }
    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches,
        vec![64],
        "the cap-triggered flush was attempted (and failed)"
    );
    assert_eq!(
        rig.problem_kind(),
        None,
        "a failed stats POST must never surface as a Player problem"
    );

    // Immediately after: a couple more samples queue, but neither the cap (well under 64) nor
    // the backoff (just started) permit another attempt yet.
    rig.player.dispatch(PlayerAction::ReportHealth {
        observed_at_unix_ms: 100,
        inputs: HealthInputs::default(),
        telemetry: StreamTelemetry::default(),
    });
    rig.tick(1_200);
    rig.player.dispatch(PlayerAction::ReportHealth {
        observed_at_unix_ms: 200,
        inputs: HealthInputs::default(),
        telemetry: StreamTelemetry::default(),
    });
    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches,
        vec![64],
        "no retry immediately after a failure -- the endpoint is not hammered"
    );

    // Well past both the flush cadence and the backoff window, the next sample triggers a real
    // retry and it succeeds (only the first report_health call was scripted to fail).
    rig.tick(70_000);
    rig.player.dispatch(PlayerAction::ReportHealth {
        observed_at_unix_ms: 300,
        inputs: HealthInputs::default(),
        telemetry: StreamTelemetry::default(),
    });
    let batches = rig.control.lock().unwrap().health_batches.clone();
    assert_eq!(
        batches.len(),
        2,
        "the flush is retried once the backoff and cadence windows have both passed"
    );
    assert_eq!(rig.problem_kind(), None);
}

#[test]
fn health_without_a_session_is_refused_rather_than_queued_forever() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player.dispatch(PlayerAction::ReportHealth {
        observed_at_unix_ms: 1,
        inputs: HealthInputs::default(),
        telemetry: StreamTelemetry::default(),
    });
    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert!(rig.control.lock().unwrap().health_batches.is_empty());
}

#[test]
fn a_measured_round_trip_reaches_the_snapshot() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let state = rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 23.5,
    });
    assert_eq!(state.round_trip_ms, Some(23.5));
}

// --- additive decoding -------------------------------------------------------------------------

#[test]
fn an_unrecognized_server_state_keeps_the_session_alive() {
    // POL-07: an additive server release must not strand or fail a live session.
    let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Unknown("hibernating".into())),
        signaling: signaling(),
        webtransport: None,
    }));
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    let mut rig = Rig::signed_in(control);

    rig.launch();
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Queued,
        "unknown reads as settling"
    );
    assert!(rig.player.state().problem.is_none());

    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

// --- snapshot ordering -------------------------------------------------------------------------

/// `revision` moves once per *change*, not once per dispatch (P92-4).
///
/// It is the shell's cache key: a new one means "re-read everything", and the FFI layer rebuilds
/// the whole projection — a record per library item — when it sees one. Bumping it on every
/// dispatch made a `Synchronize` heartbeat that found nothing to do cost a full rebuild, several
/// times a second, forever. Input was already exempt from this (POL-04); the heartbeat was not,
/// and runs just as often.
#[test]
fn a_dispatch_that_changes_something_publishes_exactly_one_new_revision() {
    let mut rig = Rig::signed_in(running_control());
    let mut previous = rig.player.state().revision;
    for action in [
        PlayerAction::LoadLibrary { now_unix_ms: 0 },
        PlayerAction::LoadProfiles,
        PlayerAction::ObserveRoundTrip { round_trip_ms: 7.0 },
        PlayerAction::ObserveRoundTrip { round_trip_ms: 9.0 },
    ] {
        let state = rig.player.dispatch(action);
        assert_eq!(
            state.revision,
            previous.wrapping_add(1),
            "a dispatch that changed the state must publish exactly one new revision"
        );
        previous = state.revision;
    }
}

#[test]
fn a_dispatch_that_changes_nothing_publishes_no_new_revision() {
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    // Establish the round trip first, so the repeat below is genuinely a no-op rather than the
    // first measurement arriving.
    rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 11.0,
    });
    let settled = rig.player.state().revision;

    // Nothing to dismiss, nothing held to release, the same round trip again, and a heartbeat
    // with no session to advance. Each is a real thing a shell or runtime sends constantly.
    for action in [
        PlayerAction::DismissProblem,
        PlayerAction::FocusLost,
        PlayerAction::ObserveRoundTrip {
            round_trip_ms: 11.0,
        },
        PlayerAction::ObserveRoundTrip {
            round_trip_ms: 11.0,
        },
    ] {
        let label = format!("{action:?}");
        let state = rig.player.dispatch(action);
        assert_eq!(
            state.revision, settled,
            "{label} changed nothing and must not publish a new revision"
        );
    }
    for tick in 1..20u64 {
        rig.tick(tick * 1_000);
    }
    assert_eq!(
        rig.player.state().revision,
        settled,
        "nineteen idle heartbeats must not publish nineteen revisions"
    );

    // And the gate is not simply stuck: something that does change still moves it.
    let state = rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 12.5,
    });
    assert_eq!(
        state.revision,
        settled.wrapping_add(1),
        "the gate must still let a real change through"
    );
}

// --- the input path is independent of control-plane I/O (P92-1) ----------------------------

#[test]
fn input_does_not_block_while_a_control_call_is_in_flight() {
    // The whole reason input is not a `PlayerAction`. `dispatch` holds the policy lock across a
    // control-plane call, and that call is real, blocking HTTP on the shell's own client. If input
    // shared that lock, every mouse sample would queue behind it — dead input at exactly the
    // moment the user is watching the screen (P92-1).
    //
    // The fake parks *inside* the session poll, so the policy lock is genuinely held by a blocked
    // thread for the duration. If `send_input` needed that lock it could not return, and this test
    // would hang rather than fail — which is the honest signal for a lock-ordering regression.
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));

    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Arm the gate only now, so the polls that got us to Playing ran unimpeded.
    *rig.gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let sink = rig.player.input_sink();
    let sent_before = rig.media.log.lock().unwrap().sent_input().len();
    let log = Arc::clone(&rig.media.log);

    let ticker = std::thread::spawn(move || {
        rig.tick(2_000);
        rig
    });

    // The heartbeat is now inside the blocking control call, holding the policy lock.
    entered.wait();

    // Input must still go through, right now, on this thread.
    for _ in 0..64 {
        sink.send(&InputEvent::MouseMoveRelative {
            dx: 1.0,
            dy: -1.0,
            seq: None,
            tc: None,
        })
        .expect("input must not fail while a control call is in flight");
    }
    let sent_during = log.lock().unwrap().sent_input().len();
    assert_eq!(
        sent_during - sent_before,
        64,
        "every sample sent while the policy lock was held must have reached the engine"
    );

    // Let the poll finish and join, so a regression shows up as a failure rather than a hang.
    release.wait();
    let rig = ticker.join().expect("heartbeat thread");
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

// --- microphone device removal (NCR-14) ---------------------------------------------------

#[test]
fn microphone_still_present_is_pure_and_checks_a_fake_device_list() {
    // The pure decision behind the removed/replugged transition -- no Player, no candidate, just
    // a device id and a fake device list, exactly as the coordinator asked for.
    let devices = vec![
        "Built-in Microphone".to_string(),
        "USB Headset Mic".to_string(),
    ];

    assert!(
        microphone_still_present(Some("Built-in Microphone"), &devices),
        "a selected device that is in the list is still present"
    );
    assert!(
        !microphone_still_present(Some("USB Headset Mic (unplugged)"), &devices),
        "a selected device that is NOT in the list is not present"
    );
    assert!(
        microphone_still_present(None, &devices),
        "no explicit selection against a non-empty list is present -- unresolved uncertainty \
         has something to be uncertain in favor of"
    );
    assert!(
        !microphone_still_present(Some("USB Headset Mic"), &[]),
        "an explicitly-selected device is not present against an empty list"
    );
    assert!(
        !microphone_still_present(None, &[]),
        "review #163: an empty device list is unconditionally \"not present\", including no \
         explicit selection -- there is nothing left to default to, so unresolved uncertainty \
         has nothing to be uncertain in favor of either. (In production this `None` case is now \
         only a pre-open bootstrap state -- the engine resolves even the system default to a \
         concrete UID the moment it opens the device, review #163 Critical.)"
    );
}

#[test]
fn microphone_device_removed_stops_capture_cleanly_and_the_session_continues() {
    // NCR-14 mic-removal handling: device unplugged mid-session -> mic branch stops cleanly,
    // session continues, and the shell can tell "unavailable" apart from "muted".
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: true,
    });
    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: true,
        device_id: Some("USB Headset Mic".into()),
    });
    assert!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .microphone_available
    );

    rig.media.emit([CandidateEvent::MicrophoneDeviceRemoved]);
    rig.tick(2_000);

    let state = rig.player.state();
    let session = state
        .session
        .as_ref()
        .expect("session survives a mic removal");
    assert_eq!(
        session.phase,
        PlaybackPhase::Playing,
        "losing a microphone must never end the stream -- video keeps playing"
    );
    assert!(
        !session.microphone,
        "the mic branch stops cleanly -- nothing should read as still capturing from a device \
         that is gone"
    );
    assert!(
        !session.microphone_available,
        "the shell must be able to show \"microphone unavailable\", distinct from \"muted\""
    );
    assert!(
        state.problem.is_none(),
        "an unplugged mic is a visible-in-the-session-state fact, not a Problem card -- the \
         video path is completely unaffected"
    );
}

#[test]
fn microphone_device_available_re_arms_without_silently_resuming_capture() {
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: true,
    });
    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: true,
        device_id: Some("USB Headset Mic".into()),
    });
    rig.media.emit([CandidateEvent::MicrophoneDeviceRemoved]);
    rig.tick(2_000);
    assert!(
        !rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .microphone_available
    );

    // Replug.
    rig.media.emit([CandidateEvent::MicrophoneDeviceAvailable]);
    rig.tick(3_000);

    let session = rig.player.state().session.clone().expect("session");
    assert!(
        session.microphone_available,
        "replugging must re-arm the picker"
    );
    assert!(
        !session.microphone,
        "re-arming must NOT silently resume capture on its own -- the user (or the shell on \
         their behalf) has to ask again, the same as any other microphone enable"
    );

    // And asking again actually works -- the session was never otherwise disturbed.
    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: true,
        device_id: Some("USB Headset Mic".into()),
    });
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::SetMicrophone { enabled: true, .. })),
        2,
        "the re-enable request must actually reach the engine (this is the 2nd enable:true -- \
         the 1st was the original SetMicrophone before the removal), not just fail to raise a \
         Problem"
    );
    assert!(
        rig.player.state().problem.is_none(),
        "re-enabling after a re-arm must be accepted like any other in-session mic toggle"
    );

    // review #163: assert the flag itself, not just "no error" -- a request that reached the
    // engine but whose confirmation this test never checked would pass the assertions above even
    // if `microphone` never actually flipped.
    rig.media.emit([CandidateEvent::MicrophoneChanged {
        enabled: true,
        error: None,
    }]);
    rig.tick(4_000);
    assert!(
        rig.player.state().session.as_ref().unwrap().microphone,
        "once the engine confirms, the session must actually read as capturing again"
    );
}

/// review #163: the two Playing-phase tests above cover the common case, but "losing a
/// microphone is never a reason to degrade the stream" (the type doc comment on
/// `ActiveSession::microphone_available`) is a claim about every phase a session can be in while
/// it still exists, not just `Playing` -- a device unplug during a network-triggered reconnect is
/// exactly the kind of "two unrelated bad things at once" moment worth its own coverage.
#[test]
fn microphone_removal_and_replug_during_reconnecting_leave_the_phase_untouched() {
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::Launch {
        app_id: app_id(),
        profile_id: None,
        microphone: true,
    });
    rig.media.emit_playing();
    rig.tick(1_000);
    rig.player.dispatch(PlayerAction::SetMicrophone {
        enabled: true,
        device_id: Some("USB Headset Mic".into()),
    });

    // Interrupted + MicrophoneDeviceRemoved land in the same `Synchronize` tick, mirroring how
    // `a_reconnecting_phase_is_actually_observable` proves Reconnecting is reached at all --
    // batched, so this does not also depend on whether a *later*, separate tick's stale
    // server-record re-derivation happens to resolve the reconnect on its own (it can: nothing
    // ever fully detached on the cheap ICE-restart path, so `apply_server_record` re-observing
    // "still attached" is a legitimate, independent way back to `Playing`, distinct from the
    // explicit `Recovered` event `a_transient_drop_restarts_ice_instead_of_re_minting_a_token`
    // exercises -- this test's job is the mic fields, not pinning down which path won).
    rig.media.emit([
        CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        },
        CandidateEvent::MicrophoneDeviceRemoved,
    ]);
    rig.tick(2_000);
    {
        let state = rig.player.state();
        let session = state
            .session
            .as_ref()
            .expect("session survives reconnecting");
        assert_eq!(
            session.phase,
            PlaybackPhase::Reconnecting,
            "a mic removal must not itself move the phase, mid-reconnect or otherwise"
        );
        assert!(!session.microphone);
        assert!(!session.microphone_available);
    }

    // Replug lands on a later tick, by which point the connection may have already recovered on
    // its own (see above) -- this only asserts what NCR-14 actually promises: the picker re-arms,
    // capture is not silently resumed, and nothing about it raises a Problem, regardless of which
    // phase the session has settled into by then.
    rig.media.emit([CandidateEvent::MicrophoneDeviceAvailable]);
    rig.tick(2_000);
    let state = rig.player.state();
    let session = state
        .session
        .as_ref()
        .expect("session survives reconnecting");
    assert!(
        !session.phase.is_terminal(),
        "a device event during recovery must never itself end the session"
    );
    assert!(
        session.microphone_available,
        "the picker re-arms during a reconnect the same as it would during ordinary playback"
    );
    assert!(
        !session.microphone,
        "re-arming still must not resume capture on its own"
    );
    assert!(state.problem.is_none());
}

/// review #163: `Player::synchronize` drains media events even in a terminal phase (`if
/// phase.is_terminal() { self.drain_media_events(); ... return; }`) -- so a mic event arriving
/// after `Stop` is NOT a structural no-op, it is genuinely applied to the (still-`Some`, now
/// terminal) session record, same as any other candidate event. `state.session` itself is only
/// ever cleared on sign-out (`Player::sign_out`), not on `Stop` -- a stopped session's record
/// stays around as history until then. What actually matters, and what this test pins down, is
/// that a stray device event after Stop cannot move a terminal phase, raise a Problem, or
/// otherwise "resurrect" the session into something that looks active again.
#[test]
fn microphone_removal_and_replug_after_stop_do_not_resurrect_the_session() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);

    rig.media.emit([CandidateEvent::MicrophoneDeviceRemoved]);
    rig.tick(1_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Stopped,
        "a device event after Stop must not move a terminal phase"
    );
    assert!(rig.player.state().problem.is_none());

    rig.media.emit([CandidateEvent::MicrophoneDeviceAvailable]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert!(rig.player.state().problem.is_none());
}

#[test]
fn mouse_flood_preserves_ordering_and_bounded_latency_under_contention() {
    // NCR-13 acceptance item 4: "high-rate mouse samples preserve ordering, timestamps, and
    // sequence diagnostics under load." Same setup as the test above (the policy lock is
    // genuinely held by a blocked heartbeat thread throughout), but flooded from three
    // concurrent threads -- mouse, gamepad, keyboard -- the way three independent input sources
    // (a mouse, a `GCController`, the keyboard) actually contend on a real machine, at a rate
    // exceeding 1 kHz.
    const MOUSE_SAMPLES: usize = 4_000;
    const GAMEPAD_SAMPLES: usize = 500;
    const KEY_SAMPLES: usize = 500;

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));

    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Arm the gate only now, so the polls that got us to Playing ran unimpeded.
    *rig.gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let log = Arc::clone(&rig.media.log);

    // Three independent `InputSink`s, exactly as three independent shell capture paths (mouse,
    // `GCController`, keyboard) would each hold their own -- `input_sink()` is `&self` on
    // `Player` and callable any number of times; the returned sinks share the same
    // `Arc`-wrapped engine handle, held-input set, and playing flag underneath, which is exactly
    // what makes them safe to drive from independent threads at once.
    let mouse_sink = rig.player.input_sink();
    let gamepad_sink = rig.player.input_sink();
    let key_sink = rig.player.input_sink();

    let ticker = std::thread::spawn(move || {
        rig.tick(2_000);
        rig
    });

    // The heartbeat is now inside the blocking control call, holding the policy lock.
    entered.wait();

    let flood_start = Instant::now();

    let mouse_thread = std::thread::spawn(move || {
        let mut latencies = Vec::with_capacity(MOUSE_SAMPLES);
        for seq in 0..MOUSE_SAMPLES as u32 {
            let sample_at = Instant::now();
            mouse_sink
                .send(&InputEvent::MouseMoveRelative {
                    dx: 1.0,
                    dy: -1.0,
                    seq: Some(seq),
                    // The same client-monotonic clock InputCapture.swift stamps `mm.tc` from
                    // (mach_absolute_time-backed) -- here, milliseconds since the flood started.
                    tc: Some(sample_at.duration_since(flood_start).as_secs_f64() * 1000.0),
                })
                .expect("mouse send must not fail under contention");
            latencies.push(sample_at.elapsed());
        }
        latencies
    });

    let gamepad_thread = std::thread::spawn(move || {
        for i in 0..GAMEPAD_SAMPLES {
            gamepad_sink
                .send(&InputEvent::Gamepad {
                    index: 0,
                    buttons: vec![0.0; STANDARD_GAMEPAD_BUTTONS],
                    axes: vec![(i as f64 % 100.0) / 100.0; STANDARD_GAMEPAD_AXES],
                })
                .expect("gamepad send must not fail under contention");
        }
    });

    let key_thread = std::thread::spawn(move || {
        for i in 0..KEY_SAMPLES {
            key_sink
                .send(&InputEvent::Key {
                    code: 30,
                    pressed: i % 2 == 0,
                })
                .expect("key send must not fail under contention");
        }
    });

    let mouse_latencies = mouse_thread.join().expect("mouse thread");
    gamepad_thread.join().expect("gamepad thread");
    key_thread.join().expect("key thread");
    let flood_elapsed = flood_start.elapsed();

    // Let the heartbeat's blocking control call finish and join, so a lock-ordering regression
    // shows up as a failure rather than a hang.
    release.wait();
    let rig = ticker.join().expect("heartbeat thread");
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    // --- no drops, and the mouse stream's own seq/tc ordering survives the contention ---
    let sent = log.lock().unwrap().sent_input();
    let mouse_events: Vec<(u32, f64)> = sent
        .iter()
        .filter_map(|event| match event {
            InputEvent::MouseMoveRelative {
                seq: Some(seq),
                tc: Some(tc),
                ..
            } => Some((*seq, *tc)),
            _ => None,
        })
        .collect();
    assert_eq!(
        mouse_events.len(),
        MOUSE_SAMPLES,
        "every mouse sample sent while flooded (contending with gamepad/keyboard and a held          policy lock) must reach the engine -- no drops"
    );
    let recorded_seqs: Vec<u32> = mouse_events.iter().map(|(seq, _)| *seq).collect();
    let expected_seqs: Vec<u32> = (0..MOUSE_SAMPLES as u32).collect();
    assert_eq!(
        recorded_seqs, expected_seqs,
        "the mouse stream's own seq values must arrive in exactly the order they were sent,          with none skipped or duplicated -- InputSink::send is synchronous and the log records          commands in execute() call order, so a single sender's stream can never be reordered          by contention from other threads, only interleaved with their samples"
    );
    let recorded_tcs: Vec<f64> = mouse_events.iter().map(|(_, tc)| *tc).collect();
    assert!(
        recorded_tcs.windows(2).all(|pair| pair[1] >= pair[0]),
        "tc must be monotonically non-decreasing across the recorded mouse stream, matching the          monotonic clock it was stamped from"
    );

    let gamepad_count = sent
        .iter()
        .filter(|event| matches!(event, InputEvent::Gamepad { .. }))
        .count();
    let key_count = sent
        .iter()
        .filter(|event| matches!(event, InputEvent::Key { .. }))
        .count();
    assert_eq!(
        gamepad_count, GAMEPAD_SAMPLES,
        "every gamepad sample sent under contention must reach the engine -- no drops"
    );
    assert_eq!(
        key_count, KEY_SAMPLES,
        "every key sample sent under contention must reach the engine -- no drops"
    );

    // --- latency: printed always, asserted against a loose ceiling by default ---
    //
    // Review #162: the earlier 20ms/5ms bounds were tight enough to flake on a loaded CI runner
    // -- a thread descheduled once in 4,000 samples is a scheduler fact, not a regression in this
    // code. Ordering and no-drop above are the actual value of this test; latency is now printed
    // unconditionally (so a real regression is still visible in the test log) and asserted only
    // against a loose ceiling that catches a genuine multi-hundred-millisecond stall, not
    // scheduler noise. The original tight bounds -- still real measurements, not invented, see
    // below -- are opt-in via PHOTON_STRICT_LATENCY=1 for a quiet, dedicated machine.
    //
    // Measured on the machine that produced this comment (in-process test harness: a
    // near-instant `FakeCandidate::execute`, three flood threads plus the ticker thread genuinely
    // contending for the same `held`/`media` mutexes), across five consecutive debug-build runs:
    // worst single-sample send-call latency ranged 30.8-160.8 µs, p99 ranged 6.4-12.2 µs.
    let max_latency = mouse_latencies
        .iter()
        .max()
        .copied()
        .expect("at least one sample");
    let mut sorted_latencies = mouse_latencies.clone();
    sorted_latencies.sort_unstable();
    let p99_index = (sorted_latencies.len() * 99 / 100).min(sorted_latencies.len() - 1);
    let p99_latency = sorted_latencies[p99_index];
    println!(
        "mouse_flood latency: max={max_latency:?} p99={p99_latency:?} (reference-machine range: max 30.8-160.8µs, p99 6.4-12.2µs)"
    );
    if std::env::var("PHOTON_STRICT_LATENCY").as_deref() == Ok("1") {
        assert!(
            max_latency < Duration::from_millis(20),
            "worst-case sample-to-wire latency {max_latency:?} exceeded the strict 20ms bound (measured range on the reference machine was 30.8-160.8µs) -- PHOTON_STRICT_LATENCY=1 was set"
        );
        assert!(
            p99_latency < Duration::from_millis(5),
            "p99 sample-to-wire latency {p99_latency:?} exceeded the strict 5ms bound (measured range on the reference machine was 6.4-12.2µs) -- PHOTON_STRICT_LATENCY=1 was set"
        );
    } else {
        // Loose ceilings: not a measurement of steady-state latency, a tripwire against an actual
        // stall (e.g. a lock-ordering regression that reintroduces a wait on a control-plane
        // round trip). 250ms/50ms tolerate a descheduled thread on a loaded shared runner without
        // ever tolerating a user-visible hang.
        assert!(
            max_latency < Duration::from_millis(250),
            "worst-case sample-to-wire latency {max_latency:?} exceeded the 250ms loose ceiling -- this is not scheduler noise"
        );
        assert!(
            p99_latency < Duration::from_millis(50),
            "p99 sample-to-wire latency {p99_latency:?} exceeded the 50ms loose ceiling -- this is not scheduler noise"
        );
    }

    // --- the flood itself was actually a >=1kHz mouse, not a slow loop that happened to pass ---
    let throughput_hz = MOUSE_SAMPLES as f64 / flood_elapsed.as_secs_f64();
    assert!(
        throughput_hz > 1_000.0,
        "the flood must exceed 1kHz effective throughput to be a valid test of a high-rate          mouse; measured {throughput_hz:.0} Hz over {flood_elapsed:?}"
    );
}

#[test]
fn a_second_launch_is_still_refused_when_input_shares_the_engine() {
    // The sink shares the engine handle with the policy; that must not weaken the invariant the
    // policy enforces.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let sink = rig.player.input_sink();
    sink.send(&InputEvent::Key {
        code: 30,
        pressed: true,
    })
    .expect("input send");

    rig.launch();
    assert_eq!(rig.problem_kind(), Some(ProblemKind::InvalidAction));
    assert_eq!(rig.control.lock().unwrap().launches.len(), 1);
}

#[test]
fn host_lost_has_an_exit_and_a_bound() {
    // P92-3: HostLost used to schedule nothing, so `advance_recovery`'s arm for it was dead and
    // the phase was a dead end — the user sat in "the host went away" forever with the client
    // making no attempt to get them back.
    //
    // Before the first frame: with no media path to protect, `4500` is the host going away. (A
    // playing session re-attaches signaling in place instead; see `p06_013_reattach_transcripts`.)
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.tick(1_000);
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4500 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::HostLost);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::HostLost));

    // It tries.
    rig.tick(3_000);
    assert!(
        rig.control.lock().unwrap().mints > mints_before,
        "HostLost must attempt recovery, not sit there"
    );

    // And it gives up rather than retrying forever.
    let mut now = 4_000u64;
    for _ in 0..200 {
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4500 }]);
        now += 30_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
}

#[test]
fn a_repeated_host_lost_detail_does_not_burn_the_retry_budget() {
    // `host_lost` is a `state_detail` the poll re-reports on every tick. Counting each repeat as a
    // fresh attempt would spend the whole budget in as many ticks, before one backoff elapsed.
    let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Running),
        signaling: signaling(),
        webtransport: None,
    }));
    control
        .sessions
        .push_back(Ok(record(ServerSessionState::Running)));
    for _ in 0..12 {
        let mut lost = record(ServerSessionState::Running);
        lost.state_detail = Some("host_lost".into());
        control.sessions.push_back(Ok(lost));
    }
    let mut rig = Rig::signed_in(control);
    rig.play();

    // Tick fast, well inside the backoff window, so nothing should actually be attempted.
    for tick in 1..10u64 {
        rig.tick(1_000 + tick * 10);
    }
    assert_eq!(
        rig.phase(),
        PlaybackPhase::HostLost,
        "a repeated detail must not race the session to Failed"
    );
    assert_eq!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .reconnect_attempt,
        1,
        "one entry into HostLost is one attempt, however often the detail repeats"
    );
}

#[test]
fn a_graceful_host_close_still_releases_the_server_session() {
    // P92-5: signaling ending is not the server forgetting the session. Skipping the DELETE left
    // it holding an encode reservation and the user's quota until the reaper noticed.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1000 }]);
    rig.tick(2_000);
    // The record never leaves `running` here, so the release waits out the bounded read for the
    // end reason (ACC-144) and then goes out regardless.
    rig.tick(5_000);

    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "a graceful close must still tear the session down"
    );
}

#[test]
fn a_takeover_does_not_delete_the_session_out_from_under_the_new_owner() {
    // The counterpart to the above: 4410 means somebody else owns this session now, so deleting it
    // would kill *their* stream.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4410 }]);
    rig.tick(2_000);

    assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
    assert!(
        rig.control.lock().unwrap().stops.is_empty(),
        "a takeover must never DELETE the session"
    );
}

#[test]
fn launching_on_an_expired_or_expiring_token_is_refused() {
    // P92-6: there is no refresh endpoint, so a launch begun on a token that is about to die
    // strands the user mid-game and wastes an encode reservation.
    let deadline = 10_000_000i64;
    for (now, label) in [(deadline + 1, "expired"), (deadline - 60_000, "expiring")] {
        let control = FakeControl {
            sign_in: Some(Ok(sign_in_result(Some(deadline)))),
            ..running_control()
        };
        let mut rig = Rig::signed_in(control);
        rig.tick_at(1_000, now);

        rig.launch();
        assert_eq!(
            rig.problem_kind(),
            Some(ProblemKind::Authentication),
            "a {label} token must refuse the launch"
        );
        assert!(
            rig.control.lock().unwrap().launches.is_empty(),
            "a {label} token must not reach the server"
        );
    }
}

#[test]
fn launching_on_a_fresh_token_is_unaffected() {
    let deadline = 10_000_000i64;
    let control = FakeControl {
        sign_in: Some(Ok(sign_in_result(Some(deadline)))),
        ..running_control()
    };
    let mut rig = Rig::signed_in(control);
    rig.tick_at(1_000, deadline - 60 * 60 * 1_000);

    rig.launch();
    assert_eq!(rig.control.lock().unwrap().launches.len(), 1);
    assert!(rig.player.state().problem.is_none());
}

#[test]
fn a_release_burst_that_cannot_be_sent_stays_held_and_is_reported() {
    // P92-7: the burst used to clear the held set before sending and swallow every error, so a
    // failure left the host holding keys policy had already forgotten - unreleasable, and silent.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    for event in [
        InputEvent::Key {
            code: 30,
            pressed: true,
        },
        InputEvent::Key {
            code: 17,
            pressed: true,
        },
    ] {
        rig.player.send_input(&event).expect("input send");
    }

    // The engine refuses input from here on.
    *rig.media.fail_input.lock().unwrap() = true;
    let before = rig.media.log.lock().unwrap().sent_input().len();
    rig.player.dispatch(PlayerAction::FocusLost);

    assert_eq!(
        rig.media.log.lock().unwrap().sent_input().len(),
        before,
        "nothing got through"
    );
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media);
    assert!(problem.retryable);
    assert!(
        problem.message.contains("held keys"),
        "the user must be told, got: {}",
        problem.message
    );

    // The set was retained, so the next attempt releases everything.
    *rig.media.fail_input.lock().unwrap() = false;
    rig.player.dispatch(PlayerAction::FocusLost);
    let sent = rig.media.log.lock().unwrap().sent_input();
    assert_eq!(
        &sent[before..],
        [
            InputEvent::Key {
                code: 17,
                pressed: false
            },
            InputEvent::Key {
                code: 30,
                pressed: false
            },
        ],
        "a retained burst must be released in full on the next attempt"
    );
}

// --- stored-token sign-in (#77 follow-up (a)) -----------------------------------------

#[test]
fn a_stored_token_signs_in_without_re_posting_credentials() {
    let mut rig = Rig::new(FakeControl::new());
    let state = rig.player.dispatch(PlayerAction::RestoreSession {
        access_token: "kept-in-the-keychain".into(),
        expires_at_unix_ms: Some(10_000),
    });

    assert!(matches!(
        state.authentication,
        AuthenticationState::SignedIn { .. }
    ));
    assert!(state.problem.is_none());
    // The token went to the control plane verbatim; no password was ever presented.
    assert_eq!(
        rig.control.lock().unwrap().restored_tokens,
        vec!["kept-in-the-keychain".to_string()]
    );
}

#[test]
fn a_rejected_stored_token_fails_and_leaves_nothing_to_persist() {
    let mut rig = Rig::new(FakeControl {
        restore: Some(Err(ControlFailure::Authentication)),
        ..FakeControl::new()
    });
    let state = rig.player.dispatch(PlayerAction::RestoreSession {
        access_token: "revoked".into(),
        expires_at_unix_ms: None,
    });

    assert!(matches!(state.authentication, AuthenticationState::Failed));
    assert_eq!(
        state.problem.expect("a problem").kind,
        ProblemKind::Authentication
    );
    // Nothing for the shell to write back: a dead token must not be re-persisted.
    assert!(rig.player.session_token().is_none());
}

#[test]
fn a_restored_session_keeps_the_servers_own_expiry() {
    // The restore carries the expiry the *original* login was granted, so an old token still
    // expires on time instead of being silently treated as fresh for another full lifetime.
    let mut rig = Rig::new(FakeControl::new());
    rig.player.dispatch(PlayerAction::RestoreSession {
        access_token: "kept".into(),
        expires_at_unix_ms: Some(60_000),
    });
    let state = rig.player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 0,
        now_unix_ms: 61_000,
    });
    match state.authentication {
        AuthenticationState::SignedIn { expiry, .. } => assert_eq!(expiry, TokenExpiry::Expired),
        other => panic!("expected a signed-in state, got {other:?}"),
    }
}

#[test]
fn the_token_to_persist_is_available_after_signing_in_and_gone_after_signing_out() {
    let mut rig = Rig::signed_in(FakeControl::new());
    let token = rig.player.session_token().expect("a token to persist");
    assert_eq!(token.access_token, "minted-token");

    rig.player.dispatch(PlayerAction::SignOut);
    assert!(rig.player.session_token().is_none());
}

#[test]
fn a_stored_token_is_refused_while_a_stream_is_live() {
    // Swapping the account underneath a running stream would orphan the server session.
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Running),
        signaling: signaling(),
        webtransport: None,
    })));
    rig.launch();
    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    let state = rig.player.dispatch(PlayerAction::RestoreSession {
        access_token: "another".into(),
        expires_at_unix_ms: None,
    });
    assert_eq!(
        state.problem.expect("a problem").kind,
        ProblemKind::InvalidAction
    );
    assert!(rig.control.lock().unwrap().restored_tokens.is_empty());
}

// --- unsupported transport (ACC-41 / P06-015) -----------------------------------------

fn launched_with_transport(transport: Option<&str>) -> FakeControl {
    FakeControl::new().with_launch(Ok(LaunchResult {
        session: SessionRecord {
            transport: transport.map(str::to_string),
            ..record(ServerSessionState::Running)
        },
        signaling: signaling(),
        webtransport: None,
    }))
}

#[test]
fn a_webtransport_launch_is_refused_and_the_session_is_deleted() {
    let mut rig = Rig::signed_in(launched_with_transport(Some("webtransport")));
    rig.launch();
    let state = rig.player.state();

    let problem = state.problem.clone().expect("a typed problem");
    assert_eq!(problem.kind, ProblemKind::UnsupportedTransport);
    assert!(!problem.retryable);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "the session the server created must be released"
    );
    assert_eq!(
        rig.control.lock().unwrap().mints,
        0,
        "no signaling is minted"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        0,
        "no media is attached or started"
    );
}

#[test]
fn a_launch_after_a_refused_transport_is_not_blocked_by_cleanup() {
    let mut control = launched_with_transport(Some("webtransport"));
    control = control.with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Running),
        signaling: signaling(),
        webtransport: None,
    }));
    let mut rig = Rig::signed_in(control);
    rig.launch();
    assert_eq!(rig.problem_kind(), Some(ProblemKind::UnsupportedTransport));

    rig.launch();

    let state = rig.player.state();
    assert!(
        state.problem.is_none(),
        "ensure_clean_slate must let the retry through"
    );
    assert_eq!(rig.control.lock().unwrap().launches.len(), 2);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "the second launch attaches normally"
    );
}

#[test]
fn a_426_on_the_release_does_not_replace_the_unsupported_transport_problem() {
    // Decision: the transport refusal wins. The launch itself was accepted, so the 426 is not what
    // ended the session, and the version gate answers the next call anyway, where it surfaces
    // as the update-required problem (P06-017).
    let control = launched_with_transport(Some("webtransport")).with_stop_reply(client_too_old());
    let mut rig = Rig::signed_in(control);
    rig.launch();

    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::UnsupportedTransport);
    assert!(
        !problem.message.contains("may still hold"),
        "a 426 gives up quietly, with no leak warning"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "no DELETE retries"
    );
}

#[test]
fn a_transient_release_failure_keeps_the_problem_and_the_session_stays_stopping() {
    let mut control = launched_with_transport(Some("webtransport"));
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.launch();

    assert_eq!(rig.phase(), PlaybackPhase::Stopping);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::UnsupportedTransport));

    // The retry lands once the backoff has passed; the problem survives it.
    rig.tick(1_000_000);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::UnsupportedTransport));
    assert_eq!(rig.control.lock().unwrap().stops.len(), 2);
}

#[test]
fn resuming_a_webtransport_session_is_declined_without_deleting_it() {
    // A web client's session on a `webtransport` profile can appear in the resumable list. It is
    // not Photon's to delete, so Photon only declines to attach.
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control.sessions.push_back(Ok(SessionRecord {
        transport: Some("webtransport".into()),
        ..record(ServerSessionState::Running)
    }));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);

    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));

    assert_eq!(rig.problem_kind(), Some(ProblemKind::UnsupportedTransport));
    assert!(rig.player.state().session.is_none(), "nothing was adopted");
    let control = rig.control.lock().unwrap();
    assert!(
        control.stops.is_empty(),
        "a session Photon did not launch is never deleted"
    );
    assert_eq!(control.mints, 0, "no signaling is minted");
    drop(control);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        0
    );
}

#[test]
fn resuming_a_webrtc_session_still_attaches() {
    let mut control = FakeControl::new();
    control.listed = vec![record(ServerSessionState::Running)];
    control.sessions.push_back(Ok(SessionRecord {
        transport: Some("webrtc".into()),
        ..record(ServerSessionState::Running)
    }));
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);

    rig.player.dispatch(PlayerAction::ReattachTo(session_id()));

    assert!(rig.problem_kind().is_none());
    assert_eq!(rig.control.lock().unwrap().mints, 1);
}

#[test]
fn an_unknown_transport_is_refused_like_webtransport() {
    let mut rig = Rig::signed_in(launched_with_transport(Some("quic-future")));
    rig.launch();
    let state = rig.player.state();

    assert_eq!(
        state.problem.clone().expect("a typed problem").kind,
        ProblemKind::UnsupportedTransport
    );
    assert_eq!(rig.control.lock().unwrap().stops, vec![session_id()]);
}

#[test]
fn webrtc_and_an_absent_transport_launch_normally() {
    for transport in [Some("webrtc"), None] {
        let mut rig = Rig::signed_in(launched_with_transport(transport));
        rig.launch();
        let state = rig.player.state();

        assert!(state.problem.is_none(), "transport {transport:?}");
        assert!(rig.control.lock().unwrap().stops.is_empty());
    }
}

// --- present pacing -------------------------------------------------------------------

#[test]
fn present_pacing_reaches_the_engine_without_the_policy_lock() {
    let rig = Rig::new(FakeControl::new());
    let present = rig.player.present_sink();
    present.set_pacing(true).expect("pacing enabled");
    present.tick().expect("tick");
    present.tick().expect("tick");

    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::SetPresentPacing(true))),
        1
    );
    assert_eq!(log.count(|c| matches!(c, CandidateCommand::PresentTick)), 2);
}

#[test]
fn present_ticks_do_not_publish_a_snapshot() {
    // A display link fires at panel rate; a state delivery per tick would stall the UI.
    let rig = Rig::new(FakeControl::new());
    let before = rig.player.state().revision;
    rig.player.present_sink().tick().expect("tick");
    assert_eq!(rig.player.state().revision, before);
}

// --- #101: the engine's measurements reach the session a shell renders -----------------

/// One candidate metric sample at `at_ms` on the candidate's own monotonic clock.
fn metric(name: MetricName, source: MeasurementSource, at_ms: u64, value: f64) -> MetricSample {
    MetricSample {
        name,
        source,
        observed_at_ns: at_ms * 1_000_000,
        value,
    }
}

#[test]
fn stream_metrics_reach_the_session_summary() {
    // The engine measured all of this and `drain_media_events` dropped it, so the HUD could
    // describe the session's shape but never its behaviour (#101).
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut samples = Vec::new();
    for i in 0..60 {
        samples.push(metric(
            MetricName::DecodeMs,
            MeasurementSource::CandidateInternal,
            i,
            4.0,
        ));
        samples.push(metric(
            MetricName::PresentIntervalMs,
            MeasurementSource::PresentationAdapter,
            i,
            16.6,
        ));
        samples.push(metric(
            MetricName::FullFrameCpuCopies,
            MeasurementSource::PresentationAdapter,
            i,
            0.0,
        ));
    }
    samples.push(metric(
        MetricName::JitterTargetMs,
        MeasurementSource::CandidateInternal,
        60,
        100.0,
    ));
    samples.push(metric(
        MetricName::StaleFrameDrops,
        MeasurementSource::PresentationAdapter,
        60,
        2.0,
    ));
    rig.media.emit_metrics(samples);
    rig.tick(2_000);

    let health = rig.stream_health();
    let decode = health.decode_ms.expect("decode measured");
    assert!(
        (decode.p50 - 4.0).abs() < 1e-9,
        "decode p50 was {}",
        decode.p50
    );
    let present = health.present_interval_ms.expect("present measured");
    assert!((present.p50 - 16.6).abs() < 1e-9);
    assert_eq!(
        health.present_source,
        Some(quasar_client_core::stream_health::PresentSeries::Scanout),
        "a scanout series must be labelled, not passed off as an unqualified interval"
    );
    assert_eq!(health.jitter_target_ms, Some(100.0));
    assert_eq!(health.stale_drops, 2);
    assert_eq!(
        health.cpu_copies_per_frame,
        Some(0.0),
        "the native path costs no full-frame CPU copies and the HUD should be able to say so"
    );
    assert!(health.health.is_some(), "enough was measured to classify");
}

#[test]
fn an_unmeasured_stream_reports_absence_rather_than_zero() {
    // A session with no samples yet must not render as a perfectly smooth 0 ms stream.
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let health = rig.stream_health();
    assert!(health.is_empty());
    assert!(health.present_interval_ms.is_none());
    assert!(health.present_source.is_none());
    assert!(health.glass_to_glass_ms.is_none());
    assert!(health.health.is_none());
}

#[test]
fn observed_round_trips_land_in_the_summary() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 10.0,
    });
    rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 20.0,
    });

    assert_eq!(rig.stream_health().input_rtt_p50_ms, Some(15.0));
}

#[test]
fn a_new_session_does_not_inherit_the_previous_stream_summary() {
    // Cadence belongs to the stream that produced it. Carrying it across would make a fresh
    // launch open showing the last session's percentiles.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(vec![metric(
        MetricName::DecodeMs,
        MeasurementSource::CandidateInternal,
        1,
        40.0,
    )]);
    rig.tick(2_000);
    assert!(rig.stream_health().decode_ms.is_some());

    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    rig.launch();

    assert!(
        rig.stream_health().decode_ms.is_none(),
        "a fresh session must start from nothing measured"
    );
}

fn clock_metrics(at_ms: u64, offset_ms: f64, uncertainty_ms: f64) -> Vec<MetricSample> {
    vec![
        metric(
            MetricName::ClockOffsetMs,
            MeasurementSource::CandidateInternal,
            at_ms,
            offset_ms,
        ),
        metric(
            MetricName::ClockOffsetUncertaintyMs,
            MeasurementSource::CandidateInternal,
            at_ms,
            uncertainty_ms,
        ),
    ]
}

#[test]
fn no_clock_estimate_means_nothing_is_posted_never_a_zero_offset() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    for second in 2..=10 {
        rig.tick(second * 1_000);
    }
    assert!(rig.control.lock().unwrap().clock_posts.is_empty());
}

#[test]
fn the_clock_offset_is_posted_from_the_ping_pong_window_on_change_or_every_minute() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // The first estimate goes out as soon as there is one.
    rig.media.emit_metrics(clock_metrics(1, -3.2, 1.8));
    rig.tick(2_000);
    assert_eq!(rig.control.lock().unwrap().clock_posts, vec![(-3.2, 1.8)]);

    // Within 5 ms and inside the minute: nothing more.
    rig.media.emit_metrics(clock_metrics(2, -1.0, 1.5));
    rig.tick(3_000);
    rig.tick(30_000);
    assert_eq!(rig.control.lock().unwrap().clock_posts.len(), 1);

    // A move of more than 5 ms posts at once.
    rig.media.emit_metrics(clock_metrics(3, 4.0, 1.5));
    rig.tick(31_000);
    assert_eq!(
        rig.control.lock().unwrap().clock_posts,
        vec![(-3.2, 1.8), (4.0, 1.5)]
    );

    // And a minute after that, the same value is posted again.
    rig.tick(90_999);
    assert_eq!(rig.control.lock().unwrap().clock_posts.len(), 2);
    // (Health is sampled at most once a second, so the next look is a second later.)
    rig.tick(92_000);
    assert_eq!(rig.control.lock().unwrap().clock_posts.len(), 3);
}

#[test]
fn a_new_session_posts_its_own_first_clock_estimate() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(clock_metrics(1, 2.0, 1.0));
    rig.tick(2_000);
    assert_eq!(rig.control.lock().unwrap().clock_posts.len(), 1);

    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(3_000);
    rig.launch();
    rig.media.emit_playing();
    rig.tick(4_000);
    rig.media.emit_metrics(clock_metrics(1, 2.0, 1.0));
    rig.tick(5_000);
    assert_eq!(
        rig.control.lock().unwrap().clock_posts.len(),
        2,
        "the previous session's gate must not swallow this session's first post"
    );
}

#[test]
fn an_engine_measured_round_trip_needs_no_shell_action() {
    // The GStreamer engine runs `input.md`'s ping/pong itself and reports the round trip as a
    // metric. A shell that never dispatches `ObserveRoundTrip` must still get a live Input row —
    // that action stays for engines which cannot self-measure, not as a requirement.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(vec![
        metric(
            MetricName::InputRttMs,
            MeasurementSource::CandidateInternal,
            1,
            11.0,
        ),
        metric(
            MetricName::InputRttMs,
            MeasurementSource::CandidateInternal,
            2,
            13.0,
        ),
    ]);
    rig.tick(2_000);

    let health = rig.stream_health();
    assert_eq!(health.input_rtt_p50_ms, Some(12.0));
    assert_eq!(
        health.input_rtt_source,
        Some(quasar_client_core::stream_health::RttSource::Engine),
        "the engine's own measurement must be labelled as such"
    );
}

#[test]
fn an_engine_round_trip_supersedes_a_shell_observed_one() {
    // Both present: the engine's is the transport's own number, the shell's also carries its
    // dispatch latency. Showing the shell's while the engine has a better one would overstate the
    // network by however slow the shell happened to be.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 55.0,
    });
    rig.media.emit_metrics(vec![metric(
        MetricName::InputRttMs,
        MeasurementSource::CandidateInternal,
        1,
        9.0,
    )]);
    rig.tick(2_000);

    let health = rig.stream_health();
    assert_eq!(health.input_rtt_p50_ms, Some(9.0));
    assert_eq!(
        health.input_rtt_source,
        Some(quasar_client_core::stream_health::RttSource::Engine)
    );
}

// --- NCR-11: launch sub-phases, the watchdog, and cancellation -------------------------

#[test]
fn every_phase_and_event_appears_in_the_sweep_arrays() {
    // Completeness itself is not this test's job any more: `lifecycle_enum!` generates `ALL`,
    // `COUNT`, `ordinal` and `from_ordinal` from the single variant list that declares the enum,
    // so a variant cannot be present in one and missing from another. What is *not* structural is
    // the assumption that makes `ordinal` free — that `self as usize` is the declaration index.
    // Give a variant an explicit discriminant and the two stop agreeing: `ordinal` starts
    // returning a value that does not index `ALL`, and the sweep silently visits the wrong row.
    // The round trip below is what pins that down, in both directions, over every entry.
    assert!(
        PlaybackPhase::from_ordinal(PlaybackPhase::COUNT).is_none(),
        "PlaybackPhase::from_ordinal accepted an index past the end of ALL"
    );
    for (index, phase) in PlaybackPhase::ALL.iter().enumerate() {
        assert_eq!(
            phase.ordinal(),
            index,
            "{phase:?} is missing from or misplaced in PlaybackPhase::ALL"
        );
        assert_eq!(
            PlaybackPhase::from_ordinal(index),
            Some(*phase),
            "ordinal and from_ordinal disagree at {index}"
        );
    }

    assert!(
        PlaybackEvent::from_ordinal(PlaybackEvent::COUNT).is_none(),
        "PlaybackEvent::from_ordinal accepted an index past the end of ALL"
    );
    for (index, event) in PlaybackEvent::ALL.iter().enumerate() {
        assert_eq!(
            event.ordinal(),
            index,
            "{event:?} is missing from or misplaced in PlaybackEvent::ALL"
        );
        assert_eq!(
            PlaybackEvent::from_ordinal(index),
            Some(*event),
            "ordinal and from_ordinal disagree at {index}"
        );
    }
}

/// Rung order along the launch ladder; a launch may skip rungs but must never go back one.
fn ladder_rank(phase: PlaybackPhase) -> Option<u8> {
    Some(match phase {
        PlaybackPhase::Launching => 0,
        PlaybackPhase::Queued => 1,
        PlaybackPhase::Assigned => 2,
        PlaybackPhase::Starting => 3,
        PlaybackPhase::Connecting => 4,
        PlaybackPhase::Signaling => 5,
        PlaybackPhase::WaitingForFirstFrame => 6,
        PlaybackPhase::Playing => 7,
        _ => return None,
    })
}

#[test]
fn the_transition_table_is_total_and_never_walks_the_ladder_backwards() {
    // Exhaustive over every (phase, event) pair — all 18 x 18, including `TakenOver` on both
    // axes. The table is the one place a stray adapter event could invent a path, so the
    // invariants are asserted for every pair rather than the handful a feature happens to
    // exercise.
    for phase in PlaybackPhase::ALL {
        for event in PlaybackEvent::ALL {
            let next = next_playback_phase(phase, event);

            if phase.is_terminal() {
                assert_eq!(next, phase, "{phase:?} is terminal but {event:?} moved it");
                continue;
            }

            if phase == PlaybackPhase::Stopping {
                let allowed = matches!(
                    event,
                    PlaybackEvent::Stopped
                        | PlaybackEvent::Failed
                        | PlaybackEvent::Rejected
                        | PlaybackEvent::TakenOver
                );
                if allowed {
                    assert!(
                        next.is_terminal(),
                        "{event:?} from Stopping must be terminal"
                    );
                } else {
                    assert_eq!(
                        next,
                        PlaybackPhase::Stopping,
                        "teardown is committed: {event:?} must not pull it back"
                    );
                }
                continue;
            }

            // A stop request is always honoured, from every live phase.
            if event == PlaybackEvent::StopRequested {
                assert_eq!(next, PlaybackPhase::Stopping, "stop refused from {phase:?}");
            }

            // The launch ladder is monotonic. Anything that leaves it (recovery, terminal) is
            // fine; sliding back down a rung is not.
            if let (Some(from), Some(to)) = (ladder_rank(phase), ladder_rank(next)) {
                assert!(
                    to >= from,
                    "{event:?} moved the ladder backwards: {phase:?} -> {next:?}"
                );
            }
        }
    }
}

#[test]
fn the_launch_ladder_has_a_rung_for_each_stage() {
    use PlaybackEvent as E;
    use PlaybackPhase as P;

    // The happy path, rung by rung. Each of these was previously collapsed into `Connecting`,
    // which is why a stalled launch could not say which half it stalled in.
    assert_eq!(next_playback_phase(P::Launching, E::Queued), P::Queued);
    assert_eq!(next_playback_phase(P::Queued, E::Assigned), P::Assigned);
    assert_eq!(next_playback_phase(P::Assigned, E::Starting), P::Starting);
    assert_eq!(
        next_playback_phase(P::Starting, E::Connecting),
        P::Connecting
    );
    assert_eq!(
        next_playback_phase(P::Connecting, E::SignalingStarted),
        P::Signaling
    );
    assert_eq!(
        next_playback_phase(P::Signaling, E::AwaitingFirstFrame),
        P::WaitingForFirstFrame
    );
    assert_eq!(
        next_playback_phase(P::WaitingForFirstFrame, E::Ready),
        P::Playing
    );

    // A first-frame wait is only reachable from a rung where negotiation actually happened: a
    // stray TrackReady must not pull a queued session into it.
    for phase in [P::Launching, P::Queued, P::Assigned, P::Starting] {
        assert_eq!(
            next_playback_phase(phase, E::AwaitingFirstFrame),
            phase,
            "{phase:?} has not negotiated anything yet"
        );
    }

    // Rejection is terminal and distinct from failure.
    assert_eq!(next_playback_phase(P::Queued, E::Rejected), P::Rejected);
    assert!(PlaybackPhase::Rejected.is_terminal());
    assert_ne!(PlaybackPhase::Rejected, PlaybackPhase::Failed);
}

/// Drive a launch to the point where both peer connections are up and a frame is awaited.
fn rig_awaiting_first_frame(policy: LaunchPolicy) -> Rig {
    rig_awaiting_first_frame_with(running_control(), policy)
}

fn rig_awaiting_first_frame_with(control: FakeControl, policy: LaunchPolicy) -> Rig {
    let mut rig = Rig::signed_in(control).with_launch_policy(policy);
    rig.launch();
    rig.tick(100);
    rig.media.emit([
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H264"),
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Audio,
        },
    ]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::WaitingForFirstFrame);
    rig
}

/// An SDP signature whose video m-line offers exactly `codec`.
fn video_signature(codec: &str) -> SdpSignature {
    let mut codecs = BTreeMap::new();
    codecs.insert(
        96,
        CodecSignature {
            name: codec.into(),
            clock_rate: 90_000,
            channels: None,
            fmtp: BTreeMap::new(),
            rtcp_feedback: BTreeSet::new(),
        },
    );
    SdpSignature {
        bundle: vec!["0".into()],
        media: vec![MediaSignature {
            kind: "video".into(),
            protocol: "UDP/TLS/RTP/SAVPF".into(),
            formats: vec!["96".into()],
            mid: Some("0".into()),
            direction: None,
            codecs,
            extensions: BTreeSet::new(),
            attributes: BTreeSet::new(),
            sctp_port: None,
            max_message_size: None,
            rejected: false,
        }],
    }
}

#[test]
fn negotiation_progress_walks_the_launch_sub_phases() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.tick(100);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting, "engine attached");

    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(200);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Signaling,
        "offer/answer in flight"
    );

    // One peer connection is not enough: the audio PC connecting first is routine, and treating
    // it as negotiated would start the decode clock while video is still handshaking.
    rig.media.emit([CandidateEvent::PeerConnected {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(300);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Signaling,
        "still negotiating video"
    );

    rig.media.emit([CandidateEvent::PeerConnected {
        peer: PeerConnection::Video,
    }]);
    rig.tick(400);
    assert_eq!(rig.phase(), PlaybackPhase::WaitingForFirstFrame);

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(500);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

/// A policy with deadlines short enough to expire inside a test's tick sequence.
fn quick_policy() -> LaunchPolicy {
    LaunchPolicy {
        admission: Duration::from_secs(5),
        signaling: Duration::from_secs(5),
        decode: Duration::from_secs(5),
        presentation: Duration::from_secs(2),
        ..LaunchPolicy::default()
    }
}

/// The typed failure on the current problem, if any.
fn launch_failure(rig: &Rig) -> Option<LaunchFailure> {
    rig.player
        .state()
        .problem
        .as_ref()
        .and_then(|problem| problem.launch_failure.clone())
}

#[test]
fn a_server_that_never_assigns_a_host_is_an_admission_failure() {
    // A launch stuck in the queue is the server's admission, not the client's decoder — and
    // before NCR-11 it simply waited forever with no phase and no message.
    let control = FakeControl::new()
        .with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Pending),
            signaling: signaling(),
            webtransport: None,
        }))
        .with_sessions(std::iter::repeat_with(|| ServerSessionState::Pending).take(8));
    let mut rig = Rig::signed_in(control).with_launch_policy(quick_policy());
    rig.launch();
    assert_eq!(rig.phase(), PlaybackPhase::Queued);

    rig.tick(1_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Queued,
        "still inside the budget"
    );

    rig.tick(10_000);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Admission);
    assert!(
        failure.detail.contains("assign a host"),
        "the detail must name what did not happen: {}",
        failure.detail
    );
    assert!(rig.phase().is_terminal());
}

#[test]
fn a_negotiation_that_never_connects_is_a_signaling_failure() {
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(quick_policy());
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Signaling);

    // Never connects.
    rig.tick(10_000);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Signaling);
    assert!(
        failure.detail.contains("peer connections"),
        "{}",
        failure.detail
    );
}

/// The bounded backstop (accreleus/photon#205): an engine that attaches and then reports
/// *nothing at all* — not even the `SdpObserved` `a_negotiation_that_never_connects_is_a_
/// signaling_failure` above still gets, closer to what a genuinely silent engine (init succeeded,
/// pipeline construction wedged with no error and no panic) would produce — must still not leave
/// a launch waiting forever. This is what "a launch must never wait indefinitely for an engine
/// that never started" is proved by: the existing `LaunchStage::Signaling` watchdog times the
/// `Connecting`/`Signaling` phases regardless of which events (if any) arrive during them, so it
/// is already the backstop for a silent engine, not only a slow-to-negotiate one — this pins that
/// for a report with literally zero engine events, and that the release still happens.
#[test]
fn an_engine_that_reports_nothing_at_all_still_fails_the_launch_and_releases_it() {
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(quick_policy());
    rig.launch();
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Attach(_))),
        1,
        "sanity: the engine did attach"
    );

    // No CandidateEvent of any kind, ever — the silent-engine case, not merely a slow one. Two
    // ticks, not one: the watchdog starts its clock on the tick it first sees the stage, so a
    // single jump straight to 10_000 would only arm it, not find it expired.
    rig.tick(10);
    rig.tick(10_000);

    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Signaling);
    assert!(rig.phase().is_terminal());
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "a launch that never starts must still release the session the server created for it"
    );
}

#[test]
fn connected_but_never_decoding_is_a_decode_failure() {
    // Both PCs up, no `DecodeMs` ever reported: the stream is not being decoded, so the decoder
    // is what to name — not the render path.
    let mut rig = rig_awaiting_first_frame(quick_policy());
    rig.tick(20_000);

    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert!(
        failure.detail.contains("decoder produced nothing"),
        "{}",
        failure.detail
    );
}

/// A 401 on the session poll during a launch is a dead sign-in, and stays the reason the launch
/// ended: the launch watchdog expiring later must not replace it with a retryable "the session
/// could not start" (#109). Retrying cannot work; signing in again can.
#[test]
fn a_401_during_a_launch_outlives_the_launch_watchdog() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(300);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Authentication));

    rig.tick(20_000);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Authentication, "{problem:?}");
    assert!(!problem.retryable, "a retry cannot cure a dead sign-in");
    assert_eq!(
        problem.launch_failure.map(|failure| failure.stage),
        Some(LaunchStage::Decode),
        "the stage the launch never got past is still named"
    );
}

/// The same 401 while a takeover retry is pending (amendment 42): the launch still ends locally,
/// without releasing the session, but on the sign-in problem rather than a retryable
/// `TakeoverRateLimited` (#109).
#[test]
fn a_401_during_a_rate_limited_launch_outlives_the_launch_watchdog() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(200);
    rate_limited(&mut rig, PeerConnection::Video, 300);
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(2_000);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Authentication));

    rig.tick(60_400);
    rig.tick(80_000);
    rig.tick(91_500);
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Authentication, "{problem:?}");
    assert!(!problem.retryable, "a retry cannot cure a dead sign-in");
    assert!(
        rig.control.lock().unwrap().stops.is_empty(),
        "the session keeps running (amendment 42), so it is not released"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Before the first frame, a video ICE interruption that recovers leaves the phase in
/// `Reconnecting` with nothing attached that can move it on. The launch deadline keeps running
/// through it, so the launch fails at the stage it never got past instead of waiting on the
/// engine's own timer forever (#110).
#[test]
fn a_recovered_interruption_before_the_first_frame_keeps_the_launch_deadline() {
    let mut rig = rig_awaiting_first_frame(LaunchPolicy::default());
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(300);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(400);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "sanity: the stuck state"
    );

    rig.tick(200_000);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
}

/// After the first frame the same `Reconnecting` is recovery, not a launch: no launch deadline
/// applies to it (#110 changes only the pre-first-frame case).
#[test]
fn a_mid_session_reconnecting_has_no_launch_deadline() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.tick(200_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    assert_eq!(launch_failure(&rig), None);
}

/// A never-played `Reconnecting` keeps its stage clock (#110), but not a frozen stage: decode
/// resuming moves the launch on to presentation with its own budget, exactly as it would have
/// from `WaitingForFirstFrame` (#126).
#[test]
fn decode_resuming_in_a_pre_first_frame_reconnecting_advances_to_presentation() {
    let mut rig = rig_awaiting_first_frame(LaunchPolicy::default());
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(300);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(400);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "sanity");

    rig.media.emit_metrics(vec![metric(
        MetricName::DecodeMs,
        MeasurementSource::CandidateInternal,
        1,
        4.0,
    )]);
    rig.tick(19_000);
    rig.tick(20_500);
    assert_eq!(
        launch_failure(&rig),
        None,
        "decode resumed, so the decode deadline no longer applies"
    );
    assert!(!rig.phase().is_terminal(), "{:?}", rig.phase());

    rig.tick(24_100);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Presentation);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
}

/// The advance needs negotiation finished too: a pre-first-frame `Reconnecting` with the audio
/// peer still negotiating stays in signaling even when the video peer reports a decode sample,
/// as the same launch would have stayed in `Signaling` (#126).
#[test]
fn a_pre_first_frame_reconnecting_with_audio_negotiating_stays_in_signaling() {
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(LaunchPolicy::default());
    rig.launch();
    rig.tick(100);
    rig.media.emit([
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H264"),
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
    ]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Signaling, "sanity");
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(300);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.media.emit_metrics(vec![metric(
        MetricName::DecodeMs,
        MeasurementSource::CandidateInternal,
        1,
        4.0,
    )]);
    rig.tick(400);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "sanity");

    rig.tick(31_000);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Signaling);
}

/// Decode samples from an earlier attach do not move a later attach on to presentation: after a
/// pre-first-frame drop and reattach, the new attach is timed at decode until it decodes itself
/// (#126).
#[test]
fn decode_samples_from_an_earlier_attach_do_not_advance_the_launch() {
    let mut rig = rig_awaiting_first_frame(LaunchPolicy::default());
    rig.media.emit_metrics(vec![metric(
        MetricName::DecodeMs,
        MeasurementSource::CandidateInternal,
        1,
        4.0,
    )]);
    rig.tick(300);

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "sanity");
    rig.tick(20_000);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting, "sanity");
    rig.media.emit([
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H264"),
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Audio,
        },
    ]);
    rig.tick(21_000);
    assert_eq!(rig.phase(), PlaybackPhase::WaitingForFirstFrame, "sanity");
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(21_100);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(21_200);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "sanity");

    rig.tick(27_000);
    assert_eq!(
        launch_failure(&rig),
        None,
        "the earlier attach's sample must not start a 5 s presentation clock"
    );
    rig.tick(41_500);
    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Decode);
}

/// After a poll 401, the release `DELETE` answered with a 426 is update-required, and that wins
/// over the sign-in problem: signing in again would only be refused by the version gate (#126).
#[test]
fn update_required_on_the_release_outranks_a_standing_401() {
    let mut control = running_control();
    control.stop_reply = Some(client_too_old());
    let armed = control.armed.clone();
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(300);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Authentication));

    rig.tick(20_000);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
    assert_update_required(rig.player.state());
    assert!(rig.player.check_invariants().is_empty());
}

/// The same 426 on a retried release: the first `DELETE` fails transiently, the retry is refused
/// by the version gate. Update-required replaces the sign-in problem, and with it the note that
/// the release is still being retried, which is no longer true (#126).
#[test]
fn update_required_on_a_retried_release_outranks_a_standing_401() {
    let mut control = running_control();
    control.stop_failures = 1;
    control.stop_reply = Some(client_too_old());
    let armed = control.armed.clone();
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(300);

    rig.tick(20_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Authentication, "{problem:?}");
    assert!(
        problem.message.contains("still being retried"),
        "{problem:?}"
    );

    rig.tick(30_000);
    rig.tick(40_000);
    assert_update_required(rig.player.state());
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert!(
        !problem.message.contains("still being retried"),
        "{problem:?}"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// An engine `Stop` that fails at the launch's expiry and again on the next heartbeat does not
/// replace the sign-in problem the launch ended on with a retryable media one (#126).
#[test]
fn a_repeated_engine_stop_failure_keeps_the_401_a_launch_ended_on() {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(300);
    *rig.media.stop_failures.lock().unwrap() = 2;

    rig.tick(20_000);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Authentication));

    rig.tick(20_500);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Authentication, "{problem:?}");
    assert!(!problem.retryable);
}

/// A session that played, with a mid-session 401 standing.
fn rig_playing_with_a_standing_401() -> (Rig, Arc<Mutex<Armed>>) {
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = rig_awaiting_first_frame_with(control, quick_policy());
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(300);
    assert_eq!(rig.phase(), PlaybackPhase::Playing, "sanity");
    armed.lock().unwrap().session = Some(ControlFailure::Authentication);
    rig.tick(2_000);
    assert_eq!(
        rig.problem_kind(),
        Some(ProblemKind::Authentication),
        "sanity"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Playing, "sanity");
    (rig, armed)
}

fn accepted_stops(rig: &Rig) -> usize {
    // The fake logs only a `Stop` it accepted.
    rig.media
        .log
        .lock()
        .unwrap()
        .count(|c| matches!(c, CandidateCommand::Stop))
}

/// The guard above is for an ended launch only. Detaching from a session that played shows the
/// engine's failed `Stop` over a standing 401, as it did before (#126).
#[test]
fn a_failed_stop_on_detach_is_shown_over_a_mid_session_401() {
    let (mut rig, _armed) = rig_playing_with_a_standing_401();
    *rig.media.stop_failures.lock().unwrap() = 1;
    rig.player.dispatch(PlayerAction::Detach);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media, "{problem:?}");
    assert!(problem.retryable, "{problem:?}");
    assert_eq!(accepted_stops(&rig), 0);
}

/// Likewise a stop of a session that played: the failed `Stop` is shown over the standing 401,
/// and the cleanup stays pending, so a later heartbeat retries it (#126).
#[test]
fn a_failed_stop_of_a_played_session_is_shown_over_a_401_and_retried() {
    let (mut rig, _armed) = rig_playing_with_a_standing_401();
    *rig.media.stop_failures.lock().unwrap() = 1;
    rig.player.dispatch(PlayerAction::Stop);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(problem.kind, ProblemKind::Media, "{problem:?}");
    assert_eq!(accepted_stops(&rig), 0);

    let mut now = 2_000;
    while accepted_stops(&rig) == 0 && now < 60_000 {
        now += 500;
        rig.tick(now);
    }
    assert_eq!(
        accepted_stops(&rig),
        1,
        "a later heartbeat retried the Stop"
    );
    assert!(rig.player.check_invariants().is_empty());
}

#[test]
fn decoding_but_never_presenting_is_a_presentation_failure() {
    // Same phase, same silence on `FirstFrame` — but the engine is reporting decode samples, so
    // frames exist and the render path is what failed. This split is the whole point of feeding
    // the watchdog from the engine's metrics rather than from a bare timer.
    let mut rig = rig_awaiting_first_frame(quick_policy());
    rig.media.emit_metrics(vec![
        metric(
            MetricName::DecodeMs,
            MeasurementSource::CandidateInternal,
            1,
            4.0,
        ),
        metric(
            MetricName::FrameAgeMs,
            MeasurementSource::PresentationAdapter,
            2,
            9.0,
        ),
    ]);
    rig.tick(300);
    rig.tick(20_000);

    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(
        failure.stage,
        LaunchStage::Presentation,
        "frames were decoding, so the decoder is not what failed"
    );
    assert!(failure.detail.contains("render path"), "{}", failure.detail);
}

#[test]
fn a_healthy_launch_is_never_tripped_by_the_watchdog() {
    // The watchdog must not turn a working launch into a failure the user then retries, costing
    // the server the admission it already granted.
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(quick_policy());
    rig.launch();
    rig.tick(100);
    rig.media.emit([
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H264"),
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Audio,
        },
        CandidateEvent::FirstFrame,
    ]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    // Long past every deadline; a running session has no launch stage left to time.
    rig.tick(600_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(launch_failure(&rig).is_none());
}

#[test]
fn each_stage_gets_its_own_budget_rather_than_one_shared_clock() {
    // A slow admission must not spend the signaling budget: entering a rung restarts its clock.
    let control = FakeControl::new()
        .with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Pending),
            signaling: signaling(),
            webtransport: None,
        }))
        .with_sessions([
            ServerSessionState::Pending,
            ServerSessionState::Pending,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
            ServerSessionState::Running,
        ]);
    let mut rig = Rig::signed_in(control).with_launch_policy(quick_policy());
    rig.launch();
    rig.tick(1_000);
    rig.tick(4_000);
    assert!(launch_failure(&rig).is_none(), "still inside admission");

    // Admission completes at t=4s having used most of its 5s budget; signaling now starts fresh.
    rig.tick(4_500);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(5_000);
    assert_eq!(rig.phase(), PlaybackPhase::Signaling);
    assert!(
        launch_failure(&rig).is_none(),
        "signaling must not inherit the time admission spent"
    );
}

#[test]
fn a_stalled_launch_reports_one_failure_not_one_per_heartbeat() {
    let mut rig = rig_awaiting_first_frame(quick_policy());
    rig.tick(20_000);
    let first = launch_failure(&rig).expect("a failure");
    for tick in 1..6 {
        rig.tick(20_000 + tick * 1_000);
    }
    assert_eq!(
        launch_failure(&rig).as_ref(),
        Some(&first),
        "the watchdog latches; a stalled launch is one problem, not a stream of them"
    );
}

// --- cancellation ---------------------------------------------------------------------

/// A control plane whose session poll parks on `state` forever, so a launch can be held on a
/// chosen rung rather than racing through to `Running`.
fn control_parked_on(state: ServerSessionState) -> FakeControl {
    FakeControl::new()
        .with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Pending),
            signaling: signaling(),
            webtransport: None,
        }))
        .with_sessions(std::iter::repeat_with(move || state.clone()).take(64))
}

#[test]
fn cancel_from_every_non_terminal_launch_phase_releases_the_slot_exactly_once() {
    // Property-style over the ladder: whichever rung the user gives up on, the server session
    // that was admitted must be released, and released once. A missed DELETE leaks an encode
    // reservation and the user's quota until the reaper notices.
    //
    // Each rung is *reached and asserted* before the cancel. An earlier version drove the same
    // `running_control()` for every case, so most iterations cancelled from whatever phase that
    // happened to produce — the loop looked exhaustive and tested one rung several times.
    for phase in PlaybackPhase::ALL
        .iter()
        .copied()
        .filter(|p| p.is_launching())
    {
        // The server state each rung needs, and the media events on top of it.
        let mut rig = match phase {
            // `Launching` exists only while the launch call itself is in flight: the response
            // carries a server record, and applying it moves the phase in the same dispatch. The
            // cancel-from-`Launching` case is therefore
            // `cancel_while_the_launch_call_is_in_flight_still_releases_the_slot`, which holds the
            // call open with the cancellation token and is the only way to observe this rung.
            PlaybackPhase::Launching => {
                let mut rig = Rig::signed_in(control_parked_on(ServerSessionState::Pending));
                rig.launch();
                assert_ne!(
                    rig.phase(),
                    PlaybackPhase::Launching,
                    "Launching is transient once a launch returns; see the in-flight cancel test"
                );
                continue;
            }
            PlaybackPhase::Queued => {
                let mut rig = Rig::signed_in(control_parked_on(ServerSessionState::Pending));
                rig.launch();
                rig.tick(100);
                rig
            }
            // `Assigned` is where the client attaches, so both of these need an engine that is
            // not ready yet — otherwise the attach walks them straight on to `Connecting` and the
            // rung is never observable.
            PlaybackPhase::Assigned | PlaybackPhase::Starting => {
                let server_state = if phase == PlaybackPhase::Assigned {
                    ServerSessionState::Assigned
                } else {
                    ServerSessionState::Starting
                };
                let mut rig = Rig::with_candidate(
                    control_parked_on(server_state),
                    Box::new(NotYetConfigurableCandidate),
                    CandidateHandle::default(),
                );
                rig.player.dispatch(PlayerAction::SignIn {
                    email: "player@example.com".into(),
                    password: "hunter2".into(),
                });
                rig.launch();
                // The launch response is `pending`; the rung under test comes from the poll.
                rig.tick(100);
                rig
            }
            PlaybackPhase::Connecting => {
                let mut rig = Rig::signed_in(control_parked_on(ServerSessionState::Running));
                rig.launch();
                rig.tick(100);
                rig
            }
            PlaybackPhase::Signaling => {
                let mut rig = Rig::signed_in(control_parked_on(ServerSessionState::Running));
                rig.launch();
                rig.tick(100);
                rig.media.emit([CandidateEvent::SdpObserved {
                    peer: PeerConnection::Video,
                    role: SdpRole::HostOffer,
                    signature: video_signature("H264"),
                }]);
                rig.tick(200);
                rig
            }
            PlaybackPhase::WaitingForFirstFrame => {
                let mut rig = Rig::signed_in(control_parked_on(ServerSessionState::Running));
                rig.launch();
                rig.tick(100);
                rig.media.emit([
                    CandidateEvent::SdpObserved {
                        peer: PeerConnection::Video,
                        role: SdpRole::HostOffer,
                        signature: video_signature("H264"),
                    },
                    CandidateEvent::PeerConnected {
                        peer: PeerConnection::Video,
                    },
                    CandidateEvent::PeerConnected {
                        peer: PeerConnection::Audio,
                    },
                ]);
                rig.tick(200);
                rig
            }
            other => unreachable!("{other:?} is not a launch rung"),
        };

        // The rung under test is actually the rung the session is on.
        assert_eq!(
            rig.phase(),
            phase,
            "the setup for {phase:?} did not reach it"
        );

        rig.player.dispatch(PlayerAction::Cancel);
        // Extra heartbeats: a retry path must not send a second DELETE.
        rig.tick(1_000);
        rig.tick(2_000);

        assert!(
            rig.phase().is_terminal(),
            "cancel from {phase:?} must end the session"
        );
        assert_eq!(
            rig.control.lock().unwrap().stops.len(),
            1,
            "cancel from {phase:?} must release the slot exactly once"
        );
    }
}

#[test]
fn cancel_while_the_launch_call_is_in_flight_still_releases_the_slot() {
    // The server committed a session before the cancel landed. It has to be torn down rather
    // than left to the reaper — the whole reason `launch` takes a cancellation token (#92).
    let mut rig = Rig::signed_in(running_control());
    *rig.cancel_on_launch.lock().unwrap() = Some(rig.player.cancellation());
    rig.launch();
    rig.tick(1_000);

    assert!(rig.phase().is_terminal());
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "a session the server created before the cancel landed must still be released"
    );
}

#[test]
fn cancel_while_waiting_for_a_first_frame_releases_the_slot() {
    let mut rig = rig_awaiting_first_frame(LaunchPolicy::default());
    rig.player.dispatch(PlayerAction::Cancel);
    rig.tick(1_000);

    assert!(rig.phase().is_terminal());
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
}

// --- codec ----------------------------------------------------------------------------

#[test]
fn the_engine_config_carries_no_codec_preference() {
    // The client accepts whatever rung the server resolved. There is deliberately nowhere on the
    // candidate seam to express a preference, and this pins that: a field added here would be a
    // negotiation policy the spec says the client must not have.
    let config = CandidateConfig::default();
    let rendered = format!("{config:?}");
    for forbidden in ["codec", "h264", "h265", "hevc", "av1", "vp9", "profile"] {
        assert!(
            !rendered.to_ascii_lowercase().contains(forbidden),
            "CandidateConfig must not carry codec policy, found {forbidden:?} in {rendered}"
        );
    }
}

#[test]
fn an_offer_naming_an_undecodable_codec_fails_at_signaling() {
    // Not silently accepted: an offer this device cannot decode will never produce a frame, and
    // waiting for the decode deadline would blame the decoder for a negotiation the server got
    // wrong.
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("VP8"),
    }]);
    rig.tick(200);

    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Signaling);
    assert!(failure.detail.contains("VP8"), "{}", failure.detail);
    assert!(rig.phase().is_terminal());
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "a refused offer still owes the server a DELETE"
    );
}

#[test]
fn a_server_selected_codec_the_device_decodes_is_accepted_without_comment() {
    // H.264 and HEVC are both decodable on this device; neither is preferred over the other and
    // both are accepted exactly as offered.
    for codec in ["H264", "H265"] {
        let mut rig = Rig::signed_in(running_control());
        rig.player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        rig.launch();
        rig.tick(100);
        rig.media.emit([CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature(codec),
        }]);
        rig.tick(200);

        assert!(launch_failure(&rig).is_none(), "{codec} must be accepted");
        assert_eq!(rig.phase(), PlaybackPhase::Signaling);
    }
}

#[test]
fn an_offer_is_accepted_when_capabilities_were_never_reported() {
    // Nothing to check against, and the server picked from what it knew. Refusing here would
    // break a shell that never reports capabilities rather than protect it.
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("VP8"),
    }]);
    rig.tick(200);

    assert!(launch_failure(&rig).is_none());
    assert_eq!(rig.phase(), PlaybackPhase::Signaling);
}

// --- rejection and recovery exhaustion ------------------------------------------------

#[test]
fn a_declined_launch_is_rejected_not_failed() {
    // "No host available" is the server saying no, not the client breaking, and the two want
    // different affordances.
    for (failure, expected) in [
        (
            ControlFailure::NoHost {
                retry_after_secs: None,
                refusal: LaunchRefusal::NoHostAvailable,
                message: None,
            },
            PlaybackPhase::Rejected,
        ),
        (ControlFailure::QuotaExceeded, PlaybackPhase::Rejected),
        (
            ControlFailure::other("the control plane is unreachable", true),
            PlaybackPhase::Failed,
        ),
    ] {
        let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(failure)));
        rig.launch();
        assert_eq!(rig.phase(), expected);
        assert!(rig.phase().is_terminal());
    }
}

/// A control plane whose session poll keeps reporting the launch as queued.
fn pending_control() -> FakeControl {
    FakeControl::new()
        .with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Pending),
            signaling: signaling(),
            webtransport: None,
        }))
        .with_sessions(std::iter::repeat_with(|| ServerSessionState::Pending).take(64))
}

#[test]
fn a_retry_after_extends_the_admission_budget() {
    // A server that asks for patience gets it: firing the admission watchdog inside a backoff the
    // server itself requested would turn its own rate limit into a client-side failure.
    //
    // The hint arrives on the *session poll*, which leaves the launch alive and polling — the one
    // place extra budget can actually be spent. It used to be read only at the launch call sites,
    // which end the session in the next statement, so it never extended anything.
    let policy = LaunchPolicy {
        admission: Duration::from_secs(10),
        ..quick_policy()
    };

    // Control: no hint, so the 10s budget expires by t=15s.
    let mut plain = Rig::signed_in(pending_control()).with_launch_policy(policy);
    plain.launch();
    plain.tick(1_000);
    plain.tick(15_000);
    let baseline = launch_failure(&plain).expect("a 10s budget must expire by 15s");
    assert_eq!(baseline.stage, LaunchStage::Admission);

    // Same timeline, but the first poll carries a 60s backoff.
    let mut patient = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Pending),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_session_failures(
                1,
                ControlFailure::NoHost {
                    retry_after_secs: Some(60),
                    refusal: LaunchRefusal::CapacityExhausted,
                    message: None,
                },
            )
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Pending).take(64)),
    )
    .with_launch_policy(policy);
    patient.launch();
    patient.tick(1_000);
    patient.tick(15_000);
    assert!(
        launch_failure(&patient).is_none(),
        "a 60s Retry-After must push the admission deadline past 15s"
    );

    // The grace is finite, not a reprieve: past 10s + 60s the watchdog still fires.
    patient.tick(80_000);
    let extended = launch_failure(&patient).expect("the extended budget still expires");
    assert_eq!(extended.stage, LaunchStage::Admission);
}

#[test]
fn recovery_exhausted_before_a_first_frame_names_the_stage() {
    // The reattach ladder giving up during a launch is still a launch failure, and the user who
    // never saw a frame should be told which part never came up.
    // Deadlines long enough that the frame watchdogs cannot fire first: the point here is the
    // reattach ladder giving up, not a stage timing out.
    let mut rig = rig_awaiting_first_frame(LaunchPolicy {
        admission: Duration::from_secs(3_600),
        signaling: Duration::from_secs(3_600),
        decode: Duration::from_secs(3_600),
        presentation: Duration::from_secs(3_600),
        ..LaunchPolicy::default()
    });
    let mut now = 1_000u64;
    for _ in 0..200 {
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        now += 10_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert!(rig.phase().is_terminal(), "the ladder must end, not loop");

    let failure = launch_failure(&rig).expect("a typed launch failure");
    // The stage is whichever rung the ladder was on when it gave up — after a full drop the
    // session is re-negotiating, so `Signaling` is the truthful answer rather than the frame
    // stage it had reached before the drop. What matters is that it is attributed at all, and
    // that it is not blamed on admission: the server admitted this session fine.
    assert_ne!(failure.stage, LaunchStage::Admission);
    assert_ne!(failure.stage, LaunchStage::Engine);
    assert!(
        failure.detail.contains("reattach attempts"),
        "the detail must say the recovery budget ran out: {}",
        failure.detail
    );
    assert!(
        rig.player
            .state()
            .problem
            .as_ref()
            .is_some_and(|problem| problem.retryable),
        "a launch that never started is worth another attempt"
    );
}

#[test]
fn an_absent_engine_is_reported_as_the_engine_stage() {
    // #108 made `CandidateFailure::Unavailable` terminal; NCR-11 gives it a name. "There is no
    // decoder" and "the decoder produced nothing" are different faults, and only one of them is
    // worth a retry button.
    let mut rig = Rig::with_candidate(
        running_control(),
        Box::new(NoMediaEngine),
        CandidateHandle::default(),
    );
    rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    rig.launch();

    let failure = launch_failure(&rig).expect("a typed launch failure");
    assert_eq!(failure.stage, LaunchStage::Engine);
    assert!(rig.phase().is_terminal());
    assert!(
        !rig.player
            .state()
            .problem
            .as_ref()
            .expect("a problem")
            .retryable,
        "no number of retries puts an engine in the binary"
    );
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "the session the server created is still released"
    );
}

#[test]
fn a_full_drop_forgets_which_peer_connections_were_up() {
    // The set describes the *current* attach. Carrying it across a drop meant the next attach
    // already satisfied "both peer connections are up", so a single `TrackReady` walked the
    // session into `WaitingForFirstFrame` with nothing renegotiated — and the decode watchdog
    // then started timing a stage the session had not reached.
    let mut rig = rig_awaiting_first_frame(LaunchPolicy::default());
    assert_eq!(rig.phase(), PlaybackPhase::WaitingForFirstFrame);

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    // The reattach brings the engine back up; nothing has connected on it yet.
    rig.tick(20_000);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting);

    // One track on one peer connection is not both of them.
    rig.media.emit([
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H264"),
        },
        CandidateEvent::TrackReady {
            track: TrackKind::Video,
        },
    ]);
    rig.tick(21_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Signaling,
        "a stale peer set must not fake a completed negotiation"
    );

    // Both, and only then.
    rig.media.emit([
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Audio,
        },
    ]);
    rig.tick(22_000);
    assert_eq!(rig.phase(), PlaybackPhase::WaitingForFirstFrame);
}

#[test]
fn a_stalled_reattach_of_a_played_session_is_not_a_launch_failure() {
    // The watchdog exists for launches. A session that played for an hour and then lost its
    // transport is *recovering*, and telling that user "the session could not start" is both
    // wrong and confusing — the failure belongs to reconnection.
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(quick_policy());
    rig.play();
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    // Far past every launch deadline.
    for tick in 1..10u64 {
        rig.tick(2_000 + tick * 30_000);
        if rig.phase().is_terminal() {
            break;
        }
    }

    assert!(
        launch_failure(&rig).is_none(),
        "a session that already played cannot fail to start"
    );
}

#[test]
fn a_mid_session_renegotiation_is_not_refused_on_codec_grounds() {
    // The codec check is a launch-time guard. Once the stream has played, an offer arriving here
    // is a renegotiation of something that demonstrably works; refusing it as a launch failure
    // would end a live session over a codec list the user has been watching.
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    rig.play();
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("VP8"),
    }]);
    rig.tick(2_000);

    assert!(
        launch_failure(&rig).is_none(),
        "a played session must not be torn down by the launch-time codec guard"
    );
    assert!(!rig.phase().is_terminal());
}

#[test]
fn a_cold_start_is_not_failed_for_being_slow() {
    // Cold `starting` runs 30-90s in the field, so the default admission budget must clear the
    // observed ceiling with margin rather than sit exactly on it.
    let policy = LaunchPolicy::default();
    assert!(
        policy.admission >= Duration::from_secs(120),
        "a 90s observed ceiling with a 90s budget fails a launch for being normal; got {:?}",
        policy.admission
    );
}

#[test]
fn a_booting_host_extends_the_rung_that_is_actually_waiting() {
    // The client attaches as soon as the server reports `assigned`, so by the time the state
    // reads `starting` it has already left admission and is sitting in `Connecting` waiting for
    // an offer from a host that is still coming up. The grace has to land on *that* rung — giving
    // it to admission alone would excuse the one stage that was never the one waiting.
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Assigned),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Starting).take(64)),
    )
    .with_launch_policy(LaunchPolicy {
        signaling: Duration::from_secs(10),
        ..quick_policy()
    });
    rig.launch();
    rig.tick(1_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Connecting,
        "the client attaches at assigned, before the host has finished booting"
    );

    // Well past the bare 10s signaling budget, but inside 10s + the boot grace.
    rig.tick(60_000);
    assert!(
        launch_failure(&rig).is_none(),
        "a host reported as starting must not have its signaling rung failed for booting"
    );

    // Still finite: a server wedged in `starting` eventually expires.
    rig.tick(400_000);
    let failure = launch_failure(&rig).expect("the extended budget still expires");
    assert_eq!(failure.stage, LaunchStage::Signaling);
}

#[test]
fn a_host_that_stays_assigned_for_a_minute_after_attach_still_launches() {
    // #101: a host that declines to adopt a warm runtime builds the session fresh, and keeps it
    // `assigned` while the declined runtime exits. The client has attached at `assigned`, so the
    // signaling rung is the one waiting; the boot grace must cover it before `starting` arrives.
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Assigned),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_sessions(
                std::iter::repeat_with(|| ServerSessionState::Assigned)
                    .take(13)
                    .chain([ServerSessionState::Starting, ServerSessionState::Running]),
            ),
    )
    .with_launch_policy(LaunchPolicy {
        signaling: Duration::from_secs(10),
        ..quick_policy()
    });
    rig.launch();
    rig.tick(1_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Connecting,
        "attached at assigned"
    );
    // A minute in `assigned`, polled every 5 s, well past the bare 10 s signaling budget.
    // `tick` takes the absolute clock in milliseconds.
    for second in (6..=61).step_by(5) {
        rig.tick(second * 1_000);
        assert!(
            launch_failure(&rig).is_none(),
            "a host still clearing a declined runtime must not fail the signaling rung"
        );
    }
    for second in 62..=64 {
        rig.tick(second * 1_000);
    }
    rig.media.emit_playing();
    rig.tick(65_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn a_host_that_stays_assigned_past_the_grace_still_fails_the_launch() {
    // The grace is granted once (a `max`): a server wedged in `assigned` still expires.
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Assigned),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Assigned).take(64)),
    )
    .with_launch_policy(LaunchPolicy {
        signaling: Duration::from_secs(10),
        ..quick_policy()
    });
    rig.launch();
    rig.tick(1_000);
    rig.tick(60_000);
    assert!(launch_failure(&rig).is_none(), "inside the grace");
    rig.tick(400_000);
    let failure = launch_failure(&rig).expect("the extended budget still expires");
    assert_eq!(failure.stage, LaunchStage::Signaling);
}

#[test]
fn a_capacity_refusal_with_a_backoff_lands_on_the_capacity_card() {
    // `503 capacity_exhausted` arrives as a typed `LaunchError` on the launch endpoint, but as a
    // generic retryable failure with a `Retry-After` anywhere else. Both are the server saying
    // "full right now, come back in N seconds" — a refusal with a remedy, which belongs on the
    // capacity card rather than the "something went wrong" one.
    let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(ControlFailure::Other {
        message: "capacity_exhausted".into(),
        retryable: true,
        retry_after_secs: Some(30),
        cause: Default::default(),
    })));
    rig.launch();

    assert_eq!(rig.phase(), PlaybackPhase::Rejected);
    let problem = rig.player.state().problem.as_ref().expect("a problem");
    assert_eq!(problem.retry_after_secs, Some(30));
}

#[test]
fn a_failure_without_a_backoff_hint_is_not_a_refusal() {
    // The `Retry-After` is what distinguishes a refusal from an outage. A transport error or a
    // bare gateway 503 carries no hint, and dressing it up as a capacity refusal would offer the
    // user a "try again in N seconds" that the server never promised.
    for failure in [
        ControlFailure::Other {
            message: "the control plane is unreachable".into(),
            retryable: true,
            retry_after_secs: None,
            cause: Default::default(),
        },
        ControlFailure::other("bad gateway", false),
    ] {
        let mut rig = Rig::signed_in(FakeControl::new().with_launch(Err(failure)));
        rig.launch();
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
    }
}

// --- releasing the server slot ---------------------------------------------------------

#[test]
fn a_transient_delete_failure_is_retried_until_it_lands() {
    // A `DELETE` that fails leaves the server holding an encode reservation and the user's quota
    // until its reaper notices. The shell saw a clean stop and nothing tried again.
    let mut control = running_control();
    control.stop_failures = 2;
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "the first attempt goes out immediately"
    );
    assert!(
        !rig.phase().is_terminal(),
        "a failed release holds the stop open"
    );

    // Backoff: a heartbeat inside the window must not spend an attempt. `play()` leaves the
    // clock at 1_000 and the first retry is 250ms out, so 1_100 is inside it.
    rig.tick(1_100);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "the retry waits for its backoff rather than hammering every heartbeat"
    );

    rig.tick(2_000);
    rig.tick(4_000);

    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        3,
        "two failures then a success is exactly three DELETEs"
    );

    // And nothing keeps trying once it landed.
    rig.tick(30_000);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 3);
}

#[test]
fn a_release_that_never_lands_ends_the_session_and_says_what_was_left_behind() {
    // Retrying forever is its own failure: it pins the user in an "Ending session…" spinner that
    // never resolves. The session finishes locally, and the problem names the id an operator
    // needs to reconcile against the server.
    let control = running_control().with_stop_reply(ControlFailure::other("network is down", true));
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.player.dispatch(PlayerAction::Stop);
    let mut now = 1_000u64;
    for _ in 0..40 {
        now += 5_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }

    assert_eq!(rig.phase(), PlaybackPhase::Stopped, "the stop must resolve");
    let attempts = rig.control.lock().unwrap().stops.len();
    assert_eq!(
        attempts, 10,
        "the budget is bounded, got {attempts} attempts"
    );

    let problem = rig.player.state().problem.as_ref().expect("a problem");
    assert!(
        problem.message.contains("may still hold this session"),
        "the problem must say what was left behind: {}",
        problem.message
    );
    assert!(
        problem.message.contains(&session_id().to_string()),
        "the problem must name the session id: {}",
        problem.message
    );

    // Given up means given up: no further DELETEs, and the problem is not re-raised per heartbeat.
    rig.tick(now + 120_000);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 10);
}

#[test]
fn a_server_that_already_forgot_the_session_counts_as_released() {
    // A 404 is the outcome the release wanted. Retrying it would spend the whole budget achieving
    // nothing and then report a leak that does not exist.
    let control = running_control().with_stop_reply(ControlFailure::SessionGone);
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(1_000);

    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "a 404 is success, not something to retry"
    );
    assert!(
        rig.player
            .state()
            .problem
            .as_ref()
            .is_none_or(|problem| !problem.message.contains("may still hold")),
        "a session the server already forgot is not a leak"
    );
}

#[test]
fn a_launch_failure_whose_release_also_fails_reports_both() {
    // The two facts arrive separately and both matter. Replacing the problem with the cleanup
    // note dropped the typed `launch_failure`, so a shell rendering the stage-specific card fell
    // back to a generic one precisely when things had gone worst.
    let control = running_control().with_stop_reply(ControlFailure::other("network is down", true));
    let mut rig = Rig::signed_in(control).with_launch_policy(quick_policy());
    rig.launch();
    rig.tick(100);

    // Stall in the first-frame wait until the watchdog fires, then let the release fail out.
    let mut now = 1_000u64;
    for _ in 0..40 {
        now += 5_000;
        rig.tick(now);
        if rig.phase().is_terminal() && rig.control.lock().unwrap().stops.len() >= 10 {
            break;
        }
    }

    let problem = rig.player.state().problem.as_ref().expect("a problem");
    let failure = problem
        .launch_failure
        .as_ref()
        .expect("the stage attribution must survive the cleanup note");
    assert_ne!(failure.stage, LaunchStage::Admission);
    assert!(
        problem.message.contains("could not start"),
        "the reason the session ended must survive: {}",
        problem.message
    );
    assert!(
        problem.message.contains("may still hold this session"),
        "and so must the cleanup note: {}",
        problem.message
    );
    assert!(
        !problem.retryable,
        "an unconfirmed release is not something a retry fixes"
    );
}

#[test]
fn a_stream_failure_release_is_counted_and_backed_off_like_any_other() {
    // `fail_active_stream` used to issue its own `control.stop`, so that attempt was not counted
    // against the budget and the first *retry* fired with no backoff — two immediate calls to a
    // control plane that was already failing.
    let control = running_control().with_stop_reply(ControlFailure::other("network is down", true));
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.media.emit([CandidateEvent::Failed {
        message: "decoder exploded".into(),
        kind: FailureKind::Pipeline,
    }]);
    rig.tick(2_000);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "the failure path spends one attempt, not an uncounted extra"
    );

    // Inside the first backoff window: no second call.
    rig.tick(2_100);
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "the first retry must wait for its backoff"
    );

    rig.tick(3_000);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 2);

    // And the whole budget is shared, not restarted by the failure path.
    let mut now = 3_000u64;
    for _ in 0..40 {
        now += 6_000;
        rig.tick(now);
    }
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        10,
        "one bounded budget, however the session ended"
    );
}

#[test]
fn an_absurd_retry_after_cannot_disable_the_admission_watchdog() {
    // The grace is the *server* choosing how long this client waits. A misconfigured proxy
    // sending seconds-since-epoch would otherwise buy ~58 years of admission budget and leave the
    // user in a spinner with no way out.
    let mut rig = Rig::signed_in(
        FakeControl::new()
            .with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Pending),
                signaling: signaling(),
                webtransport: None,
            }))
            .with_session_failures(
                1,
                ControlFailure::NoHost {
                    retry_after_secs: Some(1_788_000_000),
                    refusal: LaunchRefusal::CapacityExhausted,
                    message: None,
                },
            )
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Pending).take(256)),
    )
    .with_launch_policy(LaunchPolicy {
        admission: Duration::from_secs(10),
        ..quick_policy()
    });
    rig.launch();
    rig.tick(1_000);

    // Inside the cap the launch is still alive, so the hint is honoured up to a point.
    rig.tick(60_000);
    assert!(
        launch_failure(&rig).is_none(),
        "a large hint should still buy real time"
    );

    // Past 10s + the 10 minute cap it expires, rather than waiting out the server's number.
    rig.tick(11 * 60 * 1_000);
    let failure = launch_failure(&rig).expect("the capped budget must still expire");
    assert_eq!(failure.stage, LaunchStage::Admission);
}

// --- NCR-15: the diagnostic bundle -----------------------------------------------------

/// Parse the bundle a rig just built, so a test can assert on the document rather than on prose.
fn bundle(rig: &mut Rig) -> (serde_json::Value, Vec<(String, u64, u64)>) {
    rig.player.dispatch(PlayerAction::BuildDiagnostics);
    let built = rig.player.diagnostics().expect("a bundle was just built");
    let json: serde_json::Value =
        serde_json::from_str(&built.json).expect("the bundle must be valid JSON");
    let sections = built
        .sections
        .iter()
        .map(|section| (section.name.clone(), section.item_count, section.redactions))
        .collect();
    (json, sections)
}

fn section_named<'a>(sections: &'a [(String, u64, u64)], name: &str) -> &'a (String, u64, u64) {
    sections
        .iter()
        .find(|section| section.0 == name)
        .unwrap_or_else(|| panic!("no {name} section; saw {sections:?}"))
}

/// The manifest is the whole point of the feature: it is what lets a user see what they are about
/// to hand over. It must list every section the document contains, and nothing it does not.
#[test]
fn the_bundle_manifest_names_exactly_the_sections_the_document_contains() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let (json, sections) = bundle(&mut rig);

    let names: Vec<&str> = sections.iter().map(|section| section.0.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "client",
            "protocol",
            "server",
            "compatibility",
            "session",
            "transitions",
            "stream_health",
            "engine",
            "problems",
            "recovery",
            "engine_log",
        ]
    );
    let object = json.as_object().expect("the bundle is an object");
    for name in &names {
        assert!(object.contains_key(*name), "{name} is listed but absent");
    }

    // A list section's count is its entries; a record section's is the fields carrying a value.
    for (name, item_count, _) in &sections {
        let Some(items) = object[name.as_str()].get("items") else {
            continue;
        };
        assert_eq!(
            items.as_array().expect("a list section").len() as u64,
            *item_count,
            "{name} claims {item_count} items"
        );
    }
}

/// The launch ladder is the diagnosis. A bundle that cannot show which rung the session reached
/// leaves the reader exactly where a "it timed out" message did.
#[test]
fn the_bundle_carries_the_ladder_the_session_actually_walked() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let (json, sections) = bundle(&mut rig);

    let steps = json["transitions"]["items"]
        .as_array()
        .expect("transitions is a list");
    assert!(!steps.is_empty(), "a launch produces transitions");
    assert_eq!(steps[0]["from"], "Launching");
    let reached: Vec<&str> = steps
        .iter()
        .filter_map(|step| step["to"].as_str())
        .collect();
    assert!(
        reached.contains(&"Playing"),
        "the ladder should end at Playing, saw {reached:?}"
    );
    // Every step carries the clock reading that produced it, not just an order.
    assert!(steps.iter().all(|step| step["at_monotonic_ms"].is_u64()));

    assert_eq!(
        section_named(&sections, "transitions").1,
        steps.len() as u64
    );
    assert_eq!(json["session"]["phase"], "Playing");
    assert_eq!(json["schema"], 2);
}

/// The transition ring is bounded, and says so when it truncates.
#[test]
fn the_transition_ring_is_bounded_and_reports_what_it_dropped() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Far more transitions than the ring holds: each interruption/recovery pair is two.
    for tick in 0..400u64 {
        rig.media.emit([CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        }]);
        rig.tick(2_000 + tick * 10);
        rig.media.emit([CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        }]);
        rig.tick(2_005 + tick * 10);
    }

    let (json, sections) = bundle(&mut rig);
    let capacity = quasar_client_core::diagnostics::TRANSITION_RING_CAPACITY as u64;
    let kept = section_named(&sections, "transitions").1;
    assert_eq!(kept, capacity, "the ring must stop at its capacity");
    assert!(
        json["transitions"]["dropped"].as_u64().unwrap_or(0) > 0,
        "a truncated history must say that it is truncated"
    );
}

/// An engine log line reaches the bundle. What reads as a credential does not, even in a sentence
/// of this program's own: a line cannot hold another text, and is scrubbed all the same.
#[test]
fn engine_log_lines_reach_the_bundle_with_their_credentials_removed() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([
        CandidateEvent::Log {
            level: quasar_client_core::diagnostics::LogLevel::Warning,
            line: "video pipeline: jitterbuffer latency raised to 120ms".into(),
        },
        CandidateEvent::Log {
            level: quasar_client_core::diagnostics::LogLevel::Error,
            line: "signaling connect failed: wss://rig/v1/signal?token=9f3c1a2b rejected".into(),
        },
    ]);
    rig.tick(2_000);

    let (json, sections) = bundle(&mut rig);
    let lines = json["engine_log"]["items"]
        .as_array()
        .expect("engine_log is a list");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["level"], "warning");
    assert_eq!(
        lines[0]["line"], "video pipeline: jitterbuffer latency raised to 120ms",
        "an innocuous line must survive intact"
    );
    assert_eq!(lines[1]["level"], "error");
    let scrubbed = lines[1]["line"].as_str().expect("a line");
    assert!(
        !scrubbed.contains("9f3c1a2b"),
        "a token survived: {scrubbed}"
    );
    assert!(scrubbed.contains("[REDACTED]"));

    let (_, item_count, redactions) = section_named(&sections, "engine_log");
    assert_eq!(*item_count, 2);
    assert_eq!(
        *redactions, 1,
        "the manifest must report the one secret that was removed"
    );

    // Nothing anywhere in the document carries the token.
    assert!(!built_json(&json).contains("9f3c1a2b"));
}

fn built_json(json: &serde_json::Value) -> String {
    serde_json::to_string(json).expect("re-serializing a parsed bundle cannot fail")
}

/// The engine log ring is bounded at the documented capacity.
#[test]
fn the_engine_log_ring_holds_at_most_its_capacity() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let capacity = quasar_client_core::diagnostics::LOG_RING_CAPACITY;
    for index in 0..capacity * 2 {
        rig.media.emit([CandidateEvent::Log {
            level: quasar_client_core::diagnostics::LogLevel::Info,
            line: LogText::of(&[&"line ", &index]),
        }]);
    }
    rig.tick(2_000);

    let (json, sections) = bundle(&mut rig);
    assert_eq!(section_named(&sections, "engine_log").1, capacity as u64);
    let lines = json["engine_log"]["items"].as_array().expect("a list");
    assert_eq!(
        lines[capacity - 1]["line"],
        format!("line {}", capacity * 2 - 1),
        "the ring keeps the newest lines"
    );
    assert!(json["engine_log"]["dropped"].as_u64().unwrap_or(0) > 0);
}

/// Only the host of the signaling URL appears, and no token from anywhere does.
#[test]
fn the_bundle_names_the_server_by_host_and_carries_no_token() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let (json, _) = bundle(&mut rig);

    assert_eq!(json["server"]["signaling_host"], "quasar.example");
    assert_eq!(json["server"]["signaling_scheme"], "wss");
    assert!(
        json["server"]["control_plane_host"].is_null(),
        "the core resolves no control-plane host, and must not invent one"
    );

    let document = built_json(&json);
    for secret in ["one-shot", "hunter2", "/v1/signal"] {
        assert!(
            !document.contains(secret),
            "the bundle leaked {secret:?}: {document}"
        );
    }
}

/// A problem reaches the bundle as it was raised.
///
/// A control failure has no launch stage and no engine verdict — those are asserted by the two
/// typed-failure tests below. What this pins is that an ordinary problem is captured at all, with
/// its kind and its cause, and without its message, which is the screen's.
#[test]
fn problems_reach_the_bundle_as_they_were_raised() {
    let control = FakeControl::new().with_launch(Err(ControlFailure::Other {
        message: "no capacity right now".into(),
        retryable: true,
        retry_after_secs: None,
        cause: RequestCause::Status(502),
    }));
    let mut rig = Rig::signed_in(control);
    rig.launch();

    let (json, sections) = bundle(&mut rig);
    let problems = json["problems"]["items"].as_array().expect("a list");
    assert!(!problems.is_empty(), "a failed launch raises a problem");
    assert_eq!(problems[0]["kind"], "Control");
    assert!(problems[0]["launch_stage"].is_null());
    assert!(problems[0]["failure_kind"].is_null());
    assert_eq!(problems[0]["cause"], "request: answered 502");
    assert!(!built_json(&json).contains("no capacity right now"));
    assert_eq!(
        section_named(&sections, "problems").1,
        problems.len() as u64
    );
}

/// What a library, a browser or a server can put into an error's text: here the address of a
/// server that is not the signalling host, and a name from its certificate.
const FROM_OUTSIDE: &str = "https://nas.example:8443/v1/x: certificate not valid for name \
                            \"nas.example\"; certificate is only valid for DnsName(\"nas.lan\")";

/// The bundle has nothing of [`FROM_OUTSIDE`], and is returned to look for what it does have.
fn bundle_without_the_outside(rig: &mut Rig, case: &str) -> String {
    let document = built_json(&bundle(rig).0);
    for outside in ["nas.example", "nas.lan", ":8443", "DnsName"] {
        assert!(!document.contains(outside), "{case}, {outside}: {document}");
    }
    document
}

/// The same failed request from each transport, as the player hears of it: the native one, which
/// knows why a certificate was refused, and the browser's, which is told nothing.
fn failed_requests() -> Vec<(&'static str, ApiError)> {
    use quasar_client_core::control::exchange::{Sent, XhrOutcome};
    use quasar_client_core::failure_cause::CertificateReason;

    let native =
        |sent, cause| ApiError::Transport(TransportError::no_answer(sent, cause, FROM_OUTSIDE));
    let browser = |outcome: XhrOutcome| ApiError::Transport(outcome.response().unwrap_err());
    let threw = |name: &str| XhrOutcome::Threw {
        name: Some(name.into()),
        message: FROM_OUTSIDE.into(),
    };
    vec![
        (
            "not sent (certificate: issued for another name)",
            native(
                Sent::No,
                TransportCause::Certificate(CertificateReason::WrongName),
            ),
        ),
        (
            "not sent (unreachable)",
            native(Sent::No, TransportCause::Unreachable),
        ),
        (
            "no answer (timeout)",
            native(Sent::Maybe, TransportCause::Timeout),
        ),
        (
            "answered 200, the body was lost",
            ApiError::Transport(TransportError::body_lost(200, FROM_OUTSIDE)),
        ),
        (
            "an answer that could not be read",
            ApiError::Decode(FROM_OUTSIDE.into()),
        ),
        (
            "answered 502",
            ApiError::from_status(
                502,
                ErrorDetails {
                    code: Some(FROM_OUTSIDE.into()),
                    message: Some(FROM_OUTSIDE.into()),
                    ..ErrorDetails::default()
                },
            ),
        ),
        (
            "not sent (unreachable)",
            browser(XhrOutcome::Refused(FROM_OUTSIDE.into())),
        ),
        ("no answer (unreachable)", browser(threw("NetworkError"))),
        ("no answer (timeout)", browser(threw("TimeoutError"))),
        (
            "answered 502, the body was lost",
            browser(XhrOutcome::Returned {
                status: 502,
                headers: Vec::new(),
                body: Err(FROM_OUTSIDE.into()),
            }),
        ),
    ]
}

/// Every request a session makes can fail, on every transport. The bundle says which kind of
/// failure it was, and has no address or name from the error's text.
#[test]
fn a_failed_request_reaches_the_bundle_as_its_kind_alone() {
    for (kind, error) in failed_requests() {
        // The launch.
        let launch = FakeControl::new().with_launch(Err(ControlFailure::from(error.clone())));
        let mut rig = Rig::signed_in(launch);
        rig.launch();
        let shown = rig.player.state().problem.clone().expect("a problem");
        assert!(shown.message.contains("nas.example"), "the screen's words");
        let document = bundle_without_the_outside(&mut rig, kind);
        assert!(document.contains(&format!("request: {kind}")), "{document}");

        // The session poll, the statistics and the release, one after the other.
        let mut control = running_control()
            .with_health_failures(1, ControlFailure::from(error.clone()))
            .with_stop_reply(ControlFailure::from(error.clone()));
        control.sessions.clear();
        control
            .sessions
            .extend((0..3).map(|_| Ok(record(ServerSessionState::Running))));
        control
            .sessions
            .push_back(Err(ControlFailure::from(error.clone())));
        control
            .sessions
            .extend((0..40).map(|_| Ok(record(ServerSessionState::Running))));
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        // The mint of a re-attach.
        rig.media.emit([CandidateEvent::Disconnected]);
        armed.lock().unwrap().mint = Some(ControlFailure::from_signaling_mint(error.clone()));
        let mut now = 2_000;
        for _ in 0..12 {
            rig.tick(now);
            now += 1_000;
        }
        rig.player.dispatch(PlayerAction::Stop);
        for _ in 0..12 {
            rig.tick(now);
            now += 10_000;
        }
        assert!(armed.lock().unwrap().mint.is_none(), "{kind}: no mint");
        let document = bundle_without_the_outside(&mut rig, kind);
        assert!(document.contains(kind), "{document}");
        assert!(
            document.contains("the server did not confirm the end of the session, attempts: "),
            "{document}"
        );
    }
}

/// Everything an engine reports with a text of its own, on the native transports, over
/// WebTransport and in the browser: these are the same events. While the launch waits, while the
/// stream plays, and again after it has ended.
#[test]
fn what_an_engine_says_of_a_failure_reaches_the_bundle_as_its_kind_alone() {
    let text = || FROM_OUTSIDE.to_owned();
    let failed = |kind| CandidateEvent::Failed {
        message: text(),
        kind,
    };
    let decode = FailureKind::DecodeUnsupported {
        codec: "av1".into(),
    };
    for (event, kind) in [
        (failed(FailureKind::Pipeline), "engine ended: pipeline"),
        (failed(FailureKind::Transport), "engine ended: transport"),
        (failed(decode), "engine ended: decode_unsupported"),
        (
            failed(FailureKind::OfferRefused),
            "engine ended: offer_refused",
        ),
        (
            failed(FailureKind::DecoderFailed),
            "engine ended: decoder_failed",
        ),
        (
            CandidateEvent::SignalingError {
                peer: PeerConnection::Audio,
                code: Some(SignalingErrorCode::Other("nas.lan".into())),
                message: text(),
            },
            "signaling error on audio (code other, 7 characters)",
        ),
        (
            CandidateEvent::AudioOutputChanged {
                device: None,
                error: Some(text()),
            },
            r#""cause":"sound output""#,
        ),
        (
            CandidateEvent::MicrophoneChanged {
                enabled: false,
                error: Some(text()),
            },
            r#""cause":"microphone""#,
        ),
        (
            CandidateEvent::TransportFallback {
                reason: text(),
                cause: text(),
                needs_signaling: false,
            },
            "",
        ),
        (CandidateEvent::Diagnostic { message: text() }, ""),
    ] {
        for playing in [false, true] {
            let mut rig = Rig::signed_in(running_control());
            if playing {
                rig.play();
            } else {
                rig.launch();
            }
            let case = format!("{event:?}, playing: {playing}");
            // Twice in one drain: what an engine still reports behind its first failure is only
            // logged. In a later drain it would not be read any more.
            rig.media.emit([event.clone(), event.clone()]);
            rig.tick(2_000);
            let document = bundle_without_the_outside(&mut rig, &case);
            assert!(document.contains(kind), "{case}: {document}");
            if let Some(words) = kind.strip_prefix("engine ended: ") {
                let shown = rig.player.state().problem.clone().expect("a problem");
                assert!(shown.message.contains("nas.example"), "{case}: {shown:?}");
                let late = format!("after the attach had already failed or ended: {words}\"");
                assert!(document.contains(&late), "{case}: {document}");
            }
        }
    }
}

/// An engine that is not there, and one with a part missing, refuse the launch the same way. What
/// the engine logged of it is in the bundle, though the engine never started.
#[test]
fn an_engine_with_a_part_missing_reaches_the_bundle_with_what_it_logged() {
    let mut rig = Rig::with_candidate(
        running_control(),
        Box::new(UnconfigurableCandidate {
            configures: Arc::default(),
            logs: Some("the engine's own line"),
        }),
        CandidateHandle::default(),
    );
    rig.player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "hunter2".into(),
    });
    rig.launch();

    let (json, _) = bundle(&mut rig);
    assert_eq!(
        json["problems"]["items"][0]["cause"],
        "engine refused: no media engine, or a part of it is missing"
    );
    let lines = json["engine_log"]["items"].as_array().expect("a list");
    assert!(
        lines
            .iter()
            .any(|entry| entry["line"] == "the engine's own line"),
        "{lines:?}"
    );
}

/// Several refusals of a launch answer with the same status. The bundle says which one it was,
/// and what holds the home.
#[test]
fn a_refused_launch_reaches_the_bundle_as_the_refusal_it_was() {
    let answered = |status, code: &str, reason: Option<&str>| {
        ApiError::from_status(
            status,
            ErrorDetails {
                code: Some(code.into()),
                message: Some(FROM_OUTSIDE.into()),
                reason: reason.map(str::to_owned),
                ..ErrorDetails::default()
            },
        )
    };
    let refused = |error, reason: Option<&str>| ApiError::Launch {
        error,
        retry_after_secs: None,
        reason: reason.map(str::to_owned),
        message: Some(FROM_OUTSIDE.into()),
    };
    for (error, refusal, holder) in [
        (
            refused(LaunchError::NoHostAvailable, None),
            "NoHostAvailable",
            None,
        ),
        (
            refused(LaunchError::NoHostAvailable, Some("compat_tool_missing")),
            "CompatToolMissing",
            None,
        ),
        (
            refused(LaunchError::NoHostAvailable, Some("home_host_unavailable")),
            "HomeHostUnavailable",
            None,
        ),
        (
            answered(409, "home_in_use", Some("steam_game_running")),
            "HomeInUse",
            Some("SteamGameRunning"),
        ),
        (
            answered(409, "home_in_use", Some("steam_library_open_in_desktop")),
            "HomeInUse",
            Some("SteamLibraryOpenInDesktop"),
        ),
        // A reason this build does not know is not one.
        (
            answered(409, "home_in_use", Some("nas.example")),
            "HomeInUse",
            None,
        ),
    ] {
        let launch = FakeControl::new().with_launch(Err(ControlFailure::from(error)));
        let mut rig = Rig::signed_in(launch);
        rig.launch();
        bundle_without_the_outside(&mut rig, refusal);
        let (json, _) = bundle(&mut rig);
        let problem = &json["problems"]["items"][0];
        assert_eq!(problem["launch_refusal"], refusal, "{problem}");
        assert_eq!(problem["home_in_use_reason"].as_str(), holder, "{problem}");
    }

    // Any other failure of a launch is no refusal.
    let failed = FakeControl::new().with_launch(Err(ControlFailure::other("m", false)));
    let mut rig = Rig::signed_in(failed);
    rig.launch();
    let (json, _) = bundle(&mut rig);
    assert!(json["problems"]["items"][0]["launch_refusal"].is_null());
}

/// The server's `error_message` and a failure code this build does not know.
#[test]
fn what_the_server_says_of_a_failed_session_reaches_the_bundle_as_its_kind_alone() {
    for (code, kind) in [
        (Some("app_never_presented"), "server: app_never_presented"),
        (Some("nas.lan"), "server: other failure code (7 characters)"),
        (None, "server: no failure code"),
    ] {
        let mut control = running_control();
        let mut ended = record(ServerSessionState::Failed);
        ended.error_message = Some(FROM_OUTSIDE.into());
        ended.launch.failure_code = code.map(str::to_owned);
        control.sessions = [Ok(ended)].into();
        let mut rig = Rig::signed_in(control);
        rig.launch();
        rig.tick(1_000);
        rig.tick(2_000);
        let shown = rig.player.state().problem.clone().expect("a problem");
        assert!(shown.message.contains("nas.example"), "{shown:?}");
        let document = bundle_without_the_outside(&mut rig, kind);
        assert!(document.contains(kind), "{document}");
    }
}

/// The fields that can be a text of the server's or name a device: what is recorded of each, when
/// it is one this build knows and when it is not.
#[test]
fn the_fields_of_the_bundle_hold_no_text_from_outside() {
    let mut control = running_control();
    control.sessions.clear();
    control.sessions.extend((0..3).map(|_| {
        let mut odd = record(ServerSessionState::Unknown("nas.lan".into()));
        odd.state_detail = Some(FROM_OUTSIDE.into());
        Ok(odd)
    }));
    let mut signed_in = sign_in_result(None);
    signed_in.latest_client_version = Some("99.0.0-nas.example".into());
    control.sign_in = Some(Ok(signed_in));
    let mut rig = Rig::signed_in(control);
    let warning = rig.player.state().compatibility_warning.clone();
    assert!(warning.expect("a warning").contains("nas.example"));
    rig.player.update_trust(TrustPolicy {
        pin: ServerPin::Leaf { sha256: [0xab; 32] },
        allow_insecure_http: false,
    });
    rig.launch();
    rig.media.emit([CandidateEvent::AudioOutputChanged {
        device: Some("a4-c1-38-00-11-22:output".into()),
        error: None,
    }]);
    rig.tick(1_000);
    let session = rig.player.state().session.clone().expect("a session");
    assert_eq!(session.state_detail.as_deref(), Some(FROM_OUTSIDE));

    let document = bundle_without_the_outside(&mut rig, "fields");
    for gone in ["a4-c1-38", "abab", "state_detail", "pinned_leaf"] {
        assert!(!document.contains(gone), "{gone}: {document}");
    }
    let (json, _) = bundle(&mut rig);
    assert_eq!(json["session"]["server_state"], "other, 7 characters");
    assert_eq!(json["session"]["audio_output"], "chosen");
    assert_eq!(json["server"]["certificate_pinned"], true);
    assert_eq!(json["server"]["pin_kind"], "leaf");
    assert_eq!(json["compatibility"]["warning"], true);

    // What the reader of a bundle needs is still there.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let (json, _) = bundle(&mut rig);
    assert_eq!(json["session"]["session_id"], session_id().to_string());
    assert_eq!(json["session"]["server_state"], "Running");
    assert_eq!(json["session"]["audio_output"], "default");
    assert_eq!(json["server"]["pin_kind"], "none");
    assert_eq!(json["compatibility"]["warning"], false);
}

/// A refused launch that waits for its next try has raised no problem. The session block says what
/// it waits out and how often it was refused, and nothing once the request has gone out.
#[test]
fn a_launch_that_waits_out_a_refusal_says_so_in_the_bundle() {
    for (refusal, kind) in [
        (LaunchRefusal::CapacityExhausted, "CapacityExhausted"),
        (LaunchRefusal::SteamRestarting, "SteamRestarting"),
        (LaunchRefusal::HostNotReady, "HostNotReady"),
    ] {
        let refused = || {
            Err(ControlFailure::NoHost {
                retry_after_secs: Some(7),
                refusal,
                message: Some(FROM_OUTSIDE.into()),
            })
        };
        let mut control = running_control();
        control.launches.push_front(refused());
        control.launches.push_front(refused());
        let mut rig = Rig::signed_in(control);
        rig.launch();
        for attempt in 1..=2_u32 {
            assert!(rig.player.state().problem.is_none(), "{kind}");
            let session = rig.player.state().session.clone().expect("a session");
            assert_eq!(session.state_detail.as_deref(), Some(FROM_OUTSIDE));
            bundle_without_the_outside(&mut rig, kind);
            let (json, _) = bundle(&mut rig);
            let waits = &json["session"]["launch_retry"];
            assert_eq!(waits["kind"], kind, "{waits}");
            assert_eq!(waits["attempt"], attempt, "{waits}");
            let due = session.progress.retry.expect("a wait").due_at_ms;
            rig.tick(due);
        }
        let (json, _) = bundle(&mut rig);
        assert!(json["session"]["launch_retry"].is_null(), "{json}");
    }
}

/// The two versions of a `426`, and a codec, from the server.
#[test]
fn a_version_or_a_codec_reaches_the_bundle_only_when_it_is_one() {
    for (minimum, latest, recorded) in [
        ("9.9.0", "9.9.5-rc.1", ("9.9.0", "9.9.5-rc.1")),
        (
            "nas.lan",
            "9.9.5 from https://nas.example:8443",
            ("other, 7 characters", "other, 35 characters"),
        ),
    ] {
        let mut rig = Rig::new(FakeControl {
            sign_in: Some(Err(ControlFailure::Incompatible {
                message: FROM_OUTSIDE.into(),
                min_client_version: Some(minimum.into()),
                latest_client_version: Some(latest.into()),
            })),
            ..FakeControl::new()
        });
        rig.player.dispatch(PlayerAction::SignIn {
            email: "player@example.com".into(),
            password: "hunter2".into(),
        });
        bundle_without_the_outside(&mut rig, minimum);
        let (json, _) = bundle(&mut rig);
        assert_eq!(json["compatibility"]["min_client_version"], recorded.0);
        assert_eq!(json["compatibility"]["latest_client_version"], recorded.1);
        assert_eq!(
            json["problems"]["items"][0]["cause"],
            "request: answered 426"
        );
    }

    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.media.emit([CandidateEvent::Failed {
        message: FROM_OUTSIDE.into(),
        kind: FailureKind::DecodeUnsupported {
            codec: "nas.lan".into(),
        },
    }]);
    rig.tick(1_000);
    bundle_without_the_outside(&mut rig, "codec");
    let (json, _) = bundle(&mut rig);
    assert_eq!(
        json["problems"]["items"][0]["failure_codec"],
        "other, 7 characters"
    );
}

/// Many servers do their own signalling. Then the server's address is in the bundle, once, as the
/// signalling host, and not a second time from an error's text.
#[test]
fn a_server_that_does_its_own_signalling_is_named_once() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Failed {
        message: "wss://quasar.example/v1/signal: connection refused".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(2_000);
    let (json, _) = bundle(&mut rig);
    assert_eq!(json["server"]["signaling_host"], "quasar.example");
    assert_eq!(built_json(&json).matches("quasar.example").count(), 1);
}

/// Recovery attempts are recorded per peer, including the one that gives up.
#[test]
fn recovery_attempts_reach_the_bundle_including_the_one_that_gave_up() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([
        CandidateEvent::RecoveryAttempt {
            peer: PeerConnection::Video,
            attempt: 1,
        },
        CandidateEvent::RecoveryAttempt {
            peer: PeerConnection::Video,
            attempt: 2,
        },
        CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        },
    ]);
    rig.tick(2_000);

    let (json, sections) = bundle(&mut rig);
    let recovery = json["recovery"]["items"].as_array().expect("a list");
    assert_eq!(recovery.len(), 3);
    assert_eq!(recovery[0]["peer"], "Video");
    assert_eq!(recovery[0]["attempt"], 1);
    assert_eq!(recovery[0]["exhausted"], false);
    assert_eq!(recovery[2]["exhausted"], true);
    assert_eq!(section_named(&sections, "recovery").1, 3);
}

/// The engine section names what actually played and summarizes what it measured.
#[test]
fn the_engine_section_names_the_candidate_and_summarizes_its_metrics() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics(vec![
        metric(
            MetricName::DecodeMs,
            MeasurementSource::CandidateInternal,
            1,
            3.0,
        ),
        metric(
            MetricName::DecodeMs,
            MeasurementSource::CandidateInternal,
            2,
            9.0,
        ),
        metric(
            MetricName::DecodeMs,
            MeasurementSource::CandidateInternal,
            3,
            6.0,
        ),
    ]);
    rig.tick(2_000);

    let (json, sections) = bundle(&mut rig);
    assert!(
        json["engine"]["identity"].is_object(),
        "the engine is named"
    );
    let metrics = json["engine"]["metrics"].as_array().expect("a list");
    let decode = metrics
        .iter()
        .find(|entry| entry["name"] == "DecodeMs")
        .expect("the decode series was measured");
    assert_eq!(decode["count"], 3);
    assert_eq!(decode["min"], 3.0);
    assert_eq!(decode["max"], 9.0);
    assert_eq!(decode["last"], 6.0);
    // One item per series, plus the identity.
    assert_eq!(
        section_named(&sections, "engine").1,
        metrics.len() as u64 + 1
    );
}

/// A bundle is buildable at any point in the session's life, including after it has ended.
///
/// The after-teardown case is the one that matters: a user asks for diagnostics *because* the
/// session failed, so the rings must outlive the session rather than being cleared with it.
#[test]
fn a_bundle_builds_mid_session_and_again_after_teardown() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let (mid, mid_sections) = bundle(&mut rig);
    assert_eq!(mid["session"]["phase"], "Playing");
    let mid_steps = mid["transitions"]["items"]
        .as_array()
        .expect("a list")
        .len();
    assert!(mid_steps > 0);

    rig.player.dispatch(PlayerAction::Stop);
    rig.media.emit([CandidateEvent::Stopped]);
    rig.tick(3_000);

    let (after, after_sections) = bundle(&mut rig);
    assert_eq!(
        after_sections.len(),
        mid_sections.len(),
        "the same sections are reported before and after teardown"
    );
    let after_steps = after["transitions"]["items"]
        .as_array()
        .expect("a list")
        .len();
    assert!(
        after_steps > mid_steps,
        "teardown adds transitions rather than clearing them ({mid_steps} -> {after_steps})"
    );
    assert!(
        after["transitions"]["items"]
            .as_array()
            .expect("a list")
            .iter()
            .any(|step| step["to"] == "Stopped"),
        "the bundle should show the session ending"
    );
}

/// A bundle is buildable with no session at all — a launch that never got off the ground is
/// exactly when someone reaches for diagnostics.
#[test]
fn a_bundle_builds_before_anything_has_been_launched() {
    let mut rig = Rig::signed_in(running_control());
    let (json, sections) = bundle(&mut rig);

    assert_eq!(sections.len(), 11);
    assert!(json["session"]["phase"].is_null());
    assert!(json["server"]["signaling_host"].is_null());
    assert_eq!(section_named(&sections, "transitions").1, 0);
    assert_eq!(section_named(&sections, "engine_log").1, 0);
    // The static facts are there regardless.
    assert_eq!(
        json["client"]["client_version"],
        quasar_client_core::CLIENT_BUILD_VERSION
    );
    assert!(json["protocol"]["contract_version"].is_string());
}

/// Nothing about the bundle is published through the state snapshot.
///
/// A snapshot is cloned and delivered on every dispatch and every input tick; a JSON document
/// riding along would be re-delivered for the life of the session.
#[test]
fn building_a_bundle_does_not_put_it_in_the_state_snapshot() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Log {
        level: quasar_client_core::diagnostics::LogLevel::Info,
        line: "a distinctive marker line".into(),
    }]);
    rig.tick(2_000);

    let state = rig.player.dispatch(PlayerAction::BuildDiagnostics);
    let snapshot = format!("{state:?}");
    assert!(
        !snapshot.contains("a distinctive marker line"),
        "the bundle must not ride the state snapshot"
    );
    assert!(rig
        .player
        .diagnostics()
        .expect("a bundle")
        .json
        .contains("a distinctive marker line"));
}

/// What an attach and a re-attach carry can be printed without a token: neither the field nor a
/// URL's query, on either transport.
#[test]
fn an_attach_prints_no_token() {
    use quasar_client_core::player::{
        MediaSession, SignalingCoordinates, StreamDescription, WebTransportCoordinates,
    };
    let signaling = SignalingCoordinates {
        url: "wss://quasar.example/v1/signal?token=in-the-query#in-the-fragment".into(),
        token: "in-the-field".into(),
        ice_servers: Vec::new(),
    };
    let session = MediaSession {
        session_id: session_id(),
        signaling: signaling.clone(),
        stream: StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            codec: None,
            microphone_granted: false,
            rungs: Vec::new(),
            external_resize_supported: None,
            external_width: None,
            external_height: None,
            external_owner: None,
            render_width: None,
            render_height: None,
            ui_scale: None,
            playout0_ms: None,
        },
        reattach: false,
        webtransport: Some(WebTransportCoordinates {
            url: "https://host.example:4433/wt?token=in-the-query".into(),
            token: "in-the-field".into(),
            cert_hashes: Vec::new(),
        }),
        advertised_codecs: Default::default(),
        udp_relays_only: false,
    };
    for printed in [
        format!("{:?}", CandidateCommand::Attach(session)),
        format!(
            "{:#?}",
            CandidateCommand::Reattach {
                signaling,
                mode: ReattachMode::Rebuild,
            }
        ),
    ] {
        assert!(!printed.contains("in-the-"), "{printed}");
        assert!(
            printed.contains("wss://quasar.example/v1/signal\""),
            "the address stays: {printed}"
        );
    }
}

/// Every attach carries the video codecs this device's capability report claimed, and H.264, the
/// protocol's floor, when this run has reported nothing.
#[test]
fn an_attach_carries_the_codecs_the_report_claimed() {
    use quasar_client_core::advertised_codecs::AdvertisedCodecs;
    let attached = |report: Option<Capabilities>| {
        let mut rig = Rig::signed_in(running_control());
        if let Some(report) = report {
            rig.player
                .dispatch(PlayerAction::ReportCapabilities(Box::new(report)));
        }
        rig.launch();
        rig.tick(100);
        let log = rig.media.log.lock().unwrap();
        log.commands
            .iter()
            .find_map(|command| match command {
                CandidateCommand::Attach(session) => Some(session.advertised_codecs),
                _ => None,
            })
            .expect("the launch attaches")
    };
    let report = capabilities();
    assert_eq!(
        attached(Some(report.clone())),
        AdvertisedCodecs::from_report(Some(report.codecs()))
    );
    assert!(attached(Some(report.clone())).hevc);
    assert!(!attached(Some(report.clone().with_hevc(false))).hevc);
    assert_eq!(
        attached(Some(report.without_decoders())),
        AdvertisedCodecs::none()
    );
    assert_eq!(attached(None), AdvertisedCodecs::protocol_floor());
}

/// "Use relays over TCP" is on until the shell says otherwise, and every attach carries it.
#[test]
fn an_attach_carries_the_relay_setting() {
    for (told, udp_only) in [(None, false), (Some(true), false), (Some(false), true)] {
        let mut rig = Rig::signed_in(running_control());
        if let Some(on) = told {
            rig.player.dispatch(PlayerAction::SetTcpRelays(on));
        }
        rig.launch();
        rig.tick(100);
        let log = rig.media.log.lock().unwrap();
        let carried = log.commands.iter().find_map(|command| match command {
            CandidateCommand::Attach(session) => Some(session.udp_relays_only),
            _ => None,
        });
        assert_eq!(carried, Some(udp_only), "{told:?}");
    }
}

/// The state's connection details follow the engine for the video peer, note a session that
/// ended for want of a connection, and start afresh with the next launch.
#[test]
fn the_connection_details_follow_the_engine() {
    use quasar_client_core::relay::{ConnectionDetails, IcePath, RelaySummary, TcpRelaysOff};
    let relays = RelaySummary {
        udp: 1,
        skipped: Some(TcpRelaysOff::Runtime),
        ..Default::default()
    };
    let answered = || CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::ClientAnswer,
        signature: video_signature("H264"),
    };
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    assert_eq!(rig.player.state().connection, ConnectionDetails::default());
    rig.media.emit([
        CandidateEvent::RelaysConfigured { relays },
        CandidateEvent::IcePathObserved {
            peer: PeerConnection::Audio,
            path: IcePath::Relay(None),
        },
    ]);
    rig.tick(1_000);
    assert_eq!(rig.player.state().connection.relays, relays);
    assert_eq!(rig.player.state().connection.path, None, "audio's path");
    for path in [IcePath::Relay(None), IcePath::Direct] {
        rig.media.emit([CandidateEvent::IcePathObserved {
            peer: PeerConnection::Video,
            path,
        }]);
        rig.tick(1_100);
        assert_eq!(rig.player.state().connection.path, Some(path));
    }
    // Ended with the offer answered and the video peer not connected.
    rig.media.emit([
        answered(),
        CandidateEvent::Failed {
            message: "ICE failed".into(),
            kind: FailureKind::Transport,
        },
    ]);
    rig.tick(1_200);
    assert!(rig.phase().is_terminal());
    assert!(rig.player.state().connection.failed);
    assert_eq!(rig.player.state().connection.relays, relays);
    rig.launch();
    assert_eq!(rig.player.state().connection, ConnectionDetails::default());

    // Anything else is not a failed connection: an end before the offer was answered, a refused
    // offer, the pipeline's own fault, or any fault once the video is connected.
    for (events, what) in [
        (
            vec![CandidateEvent::Failed {
                message: "the socket closed".into(),
                kind: FailureKind::Transport,
            }],
            "a socket that closed before the answer",
        ),
        (
            vec![
                answered(),
                CandidateEvent::Failed {
                    message: "an element failed".into(),
                    kind: FailureKind::Pipeline,
                },
            ],
            "a pipeline fault while connecting",
        ),
        (
            vec![
                answered(),
                CandidateEvent::Failed {
                    message: "no hardware".into(),
                    kind: FailureKind::DecoderFailed,
                },
            ],
            "a decoder that did not open while connecting",
        ),
        (
            vec![CandidateEvent::Failed {
                message: "refused".into(),
                kind: FailureKind::OfferRefused,
            }],
            "a refused offer",
        ),
        (
            vec![
                answered(),
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Video,
                },
                CandidateEvent::Failed {
                    message: "fault".into(),
                    kind: FailureKind::Transport,
                },
            ],
            "a fault after connecting",
        ),
    ] {
        let mut rig = Rig::signed_in(running_control());
        rig.launch();
        rig.media.emit(events);
        rig.tick(1_000);
        assert!(rig.phase().is_terminal(), "{what}");
        assert!(!rig.player.state().connection.failed, "{what}");
    }
}

/// The relay note is about this attach's own connection: a session that played and dropped says it
/// only when a later attach was answered and did not connect.
#[test]
fn a_dropped_session_is_unconnected_only_after_an_answer() {
    for (answered, kind, failed) in [
        (false, FailureKind::Transport, false),
        (true, FailureKind::Transport, true),
        (true, FailureKind::Pipeline, false),
        (true, FailureKind::DecoderFailed, false),
    ] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media.emit([CandidateEvent::Disconnected]);
        rig.tick(1_000);
        rig.tick(5_000);
        assert_eq!(
            rig.media.log.lock().unwrap().reattach_modes().len(),
            1,
            "attached again"
        );
        if answered {
            rig.media.emit([CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::ClientAnswer,
                signature: video_signature("H264"),
            }]);
        }
        rig.media.emit([CandidateEvent::Failed {
            message: "gone".into(),
            kind: kind.clone(),
        }]);
        rig.tick(5_100);
        assert!(rig.phase().is_terminal(), "{answered} {kind:?}");
        assert_eq!(
            rig.player.state().connection.failed,
            failed,
            "{answered} {kind:?}"
        );
    }
}

/// A re-attach on peers that never dropped is answered and plays on its frames, with no word of a
/// connection. The session is connected then, whichever of the frames, a `FirstFrame` and the
/// answer comes first, and a later end is not for want of one.
#[test]
fn a_reattach_that_plays_on_frames_is_connected() {
    for order in ["answer, frames", "answer, first frame", "frames, answer"] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media.emit([CandidateEvent::Disconnected]);
        rig.tick(1_000);
        rig.tick(5_000);
        assert_eq!(rig.media.log.lock().unwrap().reattach_modes().len(), 1);
        assert_ne!(rig.phase(), PlaybackPhase::Playing, "{order}");
        // The engine kept the peer connections, so their frames are evidence.
        rig.media.emit([CandidateEvent::AttachServed {
            new_peer_connections: false,
        }]);
        let mut now = 5_000;
        for step in order.split(", ") {
            now += 100;
            match step {
                "answer" => {
                    rig.media.emit([CandidateEvent::SdpObserved {
                        peer: PeerConnection::Video,
                        role: SdpRole::ClientAnswer,
                        signature: video_signature("H264"),
                    }]);
                    rig.tick(now);
                }
                "first frame" => {
                    rig.media.emit([CandidateEvent::FirstFrame]);
                    rig.tick(now);
                }
                _ => {
                    // As long as policy wants to see them flow.
                    for _ in 0..50 {
                        rig.media.emit_metrics([metric(
                            MetricName::FramesDecoded,
                            MeasurementSource::CandidateInternal,
                            now,
                            1.0,
                        )]);
                        rig.tick(now);
                        if rig.phase() == PlaybackPhase::Playing {
                            break;
                        }
                        now += 100;
                    }
                }
            }
            if step != "answer" {
                assert_eq!(rig.phase(), PlaybackPhase::Playing, "{order}: {step}");
            }
        }
        rig.media.emit([CandidateEvent::Failed {
            message: "the socket closed".into(),
            kind: FailureKind::Transport,
        }]);
        rig.tick(now + 100);
        assert!(rig.phase().is_terminal(), "{order}");
        assert!(!rig.player.state().connection.failed, "{order}");
    }
}

/// An answer that comes while the session plays on frames settles nothing for the next attach: when
/// those peers are lost, and the re-attach is answered and never connects, the session ended for
/// want of a connection.
#[test]
fn a_session_that_played_on_frames_and_lost_its_peers_is_unconnected() {
    let answered = || {
        [CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::ClientAnswer,
            signature: video_signature("H264"),
        }]
    };
    let reattaches = |rig: &Rig| rig.media.log.lock().unwrap().reattach_modes().len();
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(1_000);
    rig.tick(5_000);
    assert_eq!(reattaches(&rig), 1);
    // The engine kept the peer connections, so their frames are evidence.
    rig.media.emit([CandidateEvent::AttachServed {
        new_peer_connections: false,
    }]);
    let mut now = 5_000;
    while rig.phase() != PlaybackPhase::Playing && now < 10_000 {
        now += 100;
        rig.media.emit_metrics([metric(
            MetricName::FramesDecoded,
            MeasurementSource::CandidateInternal,
            now,
            1.0,
        )]);
        rig.tick(now);
    }
    assert_eq!(rig.phase(), PlaybackPhase::Playing, "on frames alone");
    rig.media.emit(answered());
    now += 100;
    rig.tick(now);

    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    while reattaches(&rig) < 2 && now < 40_000 {
        now += 500;
        rig.tick(now);
    }
    assert_eq!(reattaches(&rig), 2, "attached again");
    rig.media.emit(answered());
    now += 100;
    rig.tick(now);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);
    rig.media.emit([CandidateEvent::Failed {
        message: "ICE failed".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(now + 100);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
    assert!(rig.player.state().connection.failed);
}

/// A rejoin that was answered and never connected is unconnected too, and its card carries the
/// note.
#[test]
fn a_rejoin_that_never_connected_says_that_relays_were_left_out() {
    use quasar_client_core::relay::{RelaySummary, TcpRelaysOff};
    let mut control = running_control();
    control.listed = vec![record(ServerSessionState::Running)];
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::RejoinTo(session_id()));
    rig.tick(100);
    rig.media.emit([
        CandidateEvent::RelaysConfigured {
            relays: RelaySummary {
                skipped: Some(TcpRelaysOff::Runtime),
                ..Default::default()
            },
        },
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::ClientAnswer,
            signature: video_signature("H264"),
        },
    ]);
    rig.tick(1_000);
    // The launch watchdog's signaling budget runs out.
    for second in 2..200 {
        rig.tick(second * 1_000);
        if rig.player.state().problem.is_some() {
            break;
        }
    }
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert_eq!(
        problem.launch_failure.as_ref().map(|failure| failure.stage),
        Some(LaunchStage::Signaling),
        "{problem:?}"
    );
    assert!(rig.player.state().connection.failed);
    let card = failure_card_of(&rig, true);
    assert!(
        card.message.ends_with(
            "TCP relays are disabled on this build's media runtime, and some networks need one."
        ),
        "{}",
        card.message
    );
}

/// The kept sign-in prints without its token.
#[test]
fn a_kept_sign_in_prints_no_token() {
    let printed = format!(
        "{:?}",
        SessionToken {
            access_token: "in-the-field".into(),
            expires_at_unix_ms: Some(7),
        }
    );
    assert!(!printed.contains("in-the-field"), "{printed}");
    assert!(printed.contains("Some(7)"), "{printed}");
}

/// What the person reads on the card a failed launch or rejoin leaves.
fn failure_card_of(rig: &Rig, rejoin: bool) -> quasar_client_core::session_view::loader::Failure {
    use quasar_client_core::session_view::launch::{ending, Ending};
    match ending(
        rig.player.state(),
        app_id(),
        Some(session_id()),
        &quasar_client_core::session_view::launch::LaunchChoice::ServerDefault,
        rejoin,
    ) {
        Some(Ending::Card(card)) => card.failure,
        other => panic!("not a card: {other:?}"),
    }
}

/// What the engine sends for an offer it refuses, in its order and in one drain: the offer it saw,
/// the refusal, and the pipeline's own end.
fn refused_offer_events() -> [CandidateEvent; 3] {
    const REFUSED: &str = "the host offered video as H265, which this device did not offer to play";
    [
        CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("H265"),
        },
        CandidateEvent::Failed {
            message: REFUSED.into(),
            kind: FailureKind::OfferRefused,
        },
        CandidateEvent::Failed {
            message: REFUSED.into(),
            kind: FailureKind::Pipeline,
        },
    ]
}

const REFUSED_SENTENCE: &str =
    "The host offered video as H265, which this device did not offer to play.";

/// A refused offer ends a launch once, at signaling, with Retry and the codec named as the cause,
/// whether or not this run has reported what it decodes; and nothing the engine says after it
/// changes that.
#[test]
fn a_refused_offer_keeps_its_launch_failure() {
    for reported in [true, false] {
        let mut rig = Rig::signed_in(running_control());
        if reported {
            rig.player
                .dispatch(PlayerAction::ReportCapabilities(Box::new(
                    capabilities().with_hevc(false),
                )));
        }
        rig.launch();
        rig.media.emit(refused_offer_events());
        rig.tick(1_000);
        let problem = rig.player.state().problem.clone().expect("a problem");
        let failure = problem.launch_failure.clone().expect("a launch failure");
        assert_eq!(failure.stage, LaunchStage::Signaling, "{reported}");
        assert_eq!(failure.failure_kind, Some(FailureKind::OfferRefused));
        assert!(problem.retryable, "{reported}: the host may choose another");
        assert_eq!(rig.control.lock().unwrap().stops, [session_id()]);
        let card = failure_card_of(&rig, false);
        assert_eq!(card.title, "This device cannot play the stream");
        assert_eq!(
            card.message,
            format!("{REFUSED_SENTENCE} Try again: the host may choose another codec.")
        );
        assert!(card.retryable);
        let (json, _) = bundle(&mut rig);
        assert!(json["problems"]["items"]
            .as_array()
            .expect("a list")
            .iter()
            .any(|problem| problem["failure_kind"] == "offer_refused"));
    }
}

/// The same three events on a rejoin: it stays a failed rejoin, the session is left running, and
/// the card says why.
#[test]
fn a_refused_offer_keeps_its_rejoin_failure() {
    let mut control = running_control();
    control.listed = vec![record(ServerSessionState::Running)];
    let mut rig = Rig::signed_in(control);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(
            capabilities().with_hevc(false),
        )));
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::RejoinTo(session_id()));
    rig.tick(100);
    rig.media.emit(refused_offer_events());
    rig.tick(1_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    assert!(
        problem
            .message
            .starts_with("the session could not be rejoined: the host offered video as H265"),
        "{}",
        problem.message
    );
    let failure = problem.launch_failure.clone().expect("a stage");
    assert_eq!(failure.stage, LaunchStage::Signaling);
    assert!(problem.retryable);
    assert!(rig.control.lock().unwrap().stops.is_empty(), "left running");
    let card = failure_card_of(&rig, true);
    assert_eq!(card.title, "Couldn't rejoin your session");
    assert!(
        card.message.starts_with(REFUSED_SENTENCE),
        "{}",
        card.message
    );
}

/// A codec this device cannot decode is followed by the pipeline's end too, and keeps its own
/// failure: no Retry, and the codec named.
#[test]
fn an_undecodable_codec_keeps_its_launch_failure() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.media.emit([
        CandidateEvent::Failed {
            message: "no hardware decoder".into(),
            kind: FailureKind::DecodeUnsupported {
                codec: "av1".into(),
            },
        },
        CandidateEvent::Failed {
            message: "no hardware decoder".into(),
            kind: FailureKind::Pipeline,
        },
    ]);
    rig.tick(1_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    let failure = problem.launch_failure.clone().expect("a launch failure");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert!(!problem.retryable);
    let card = failure_card_of(&rig, false);
    assert_eq!(card.title, "This device cannot play the stream");
    assert_eq!(
        card.message,
        "The host sent video as AV1, which this device cannot decode."
    );
}

/// What the engine sends when its video decoder fails: that, and the pipeline's own end behind it.
fn decoder_failed_events() -> [CandidateEvent; 2] {
    [FailureKind::DecoderFailed, FailureKind::Pipeline].map(|kind| CandidateEvent::Failed {
        message: "the decoder gave an error".into(),
        kind,
    })
}

const DECODER_SENTENCE: &str = "The video decoder on this device failed.";

/// A decoder that fails is this device's failure and not the network's, before the first picture
/// and after it: the card says so, offers Retry, and says nothing of a path to the host.
#[test]
fn a_decoder_that_fails_is_not_shown_as_a_network_problem() {
    for playing in [false, true] {
        let mut rig = Rig::signed_in(running_control());
        if playing {
            rig.play();
        } else {
            rig.launch();
        }
        rig.media.emit(decoder_failed_events());
        rig.tick(2_000);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::Media, "playing: {playing}");
        assert!(problem.retryable, "playing: {playing}");
        let launch = problem
            .launch_failure
            .map(|failure| (failure.stage, failure.failure_kind));
        let expected = (LaunchStage::Decode, Some(FailureKind::DecoderFailed));
        assert_eq!(launch, (!playing).then_some(expected));
        assert!(!rig.player.state().connection.failed, "playing: {playing}");
        assert_eq!(rig.control.lock().unwrap().stops, [session_id()]);
        let card = failure_card_of(&rig, false);
        assert_eq!(card.title, "This device cannot play the stream");
        assert_eq!(
            card.message,
            format!("{DECODER_SENTENCE} Try again. If it keeps failing, restart Photon.")
        );
        assert!(card
            .detail
            .is_some_and(|detail| detail.contains("the decoder gave an error")));
        assert!(card.retryable);
    }
}

/// The same on a rejoin: it stays a failed rejoin, the session is left running, and the card says
/// why.
#[test]
fn a_decoder_that_fails_keeps_its_rejoin_failure() {
    let mut control = running_control();
    control.listed = vec![record(ServerSessionState::Running)];
    let mut rig = Rig::signed_in(control);
    rig.player.dispatch(PlayerAction::DiscoverSessions);
    rig.player.dispatch(PlayerAction::RejoinTo(session_id()));
    rig.tick(100);
    // Our answer is out and the video not connected: what a relay note would hang on.
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::ClientAnswer,
        signature: video_signature("H264"),
    }]);
    rig.media.emit(decoder_failed_events());
    rig.tick(1_000);
    let problem = rig.player.state().problem.clone().expect("a problem");
    let failure = problem.launch_failure.expect("a stage");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert_eq!(failure.failure_kind, Some(FailureKind::DecoderFailed));
    assert!(problem.retryable);
    assert!(!rig.player.state().connection.failed);
    assert!(rig.control.lock().unwrap().stops.is_empty(), "left running");
    let card = failure_card_of(&rig, true);
    assert_eq!(card.title, "Couldn't rejoin your session");
    assert!(
        card.message.starts_with(DECODER_SENTENCE),
        "{}",
        card.message
    );
}

/// The failures whose cause may well be the network keep the card that says so.
#[test]
fn a_pipeline_or_transport_failure_keeps_the_network_card() {
    for kind in [FailureKind::Pipeline, FailureKind::Transport] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media.emit([CandidateEvent::Failed {
            message: "the stream ended".into(),
            kind: kind.clone(),
        }]);
        rig.tick(2_000);
        let card = failure_card_of(&rig, false);
        assert_eq!(card.title, "Could not reach the stream", "{kind:?}");
        assert!(card.message.contains("Check your network"), "{kind:?}");
    }
}

/// What the engine says of an attach that has ended changes nothing, while either half of that
/// still stands: an engine that did not stop, under a session that is over, or a session still
/// winding down, whose engine is stopped.
#[test]
fn a_late_failure_changes_nothing_while_the_other_half_is_outstanding() {
    // The session has failed; the engine refused its first stop and is still up.
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    *rig.media.stop_failures.lock().unwrap() = 1;
    rig.media.emit(refused_offer_events());
    rig.tick(1_000);
    let failure = rig
        .player
        .state()
        .problem
        .as_ref()
        .and_then(|problem| problem.launch_failure.clone())
        .expect("a launch failure");
    assert_eq!(failure.failure_kind, Some(FailureKind::OfferRefused));

    // The host ended the session: the engine is stopped, and the session waits for its record's
    // end reason. The pipeline's own end comes in the same batch, and is not why it ended.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([
        CandidateEvent::CloseObserved { code: 1000 },
        CandidateEvent::Failed {
            message: "a late end of the pipeline".into(),
            kind: FailureKind::Pipeline,
        },
    ]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Stopping);
    assert_eq!(rig.player.state().problem, None);
    rig.tick(5_000);
    assert_eq!(rig.phase(), PlaybackPhase::Stopped);
    assert_eq!(rig.player.state().problem, None);
}

/// An offer that could not be read names no codec, so its card promises no other codec.
#[test]
fn an_unreadable_offer_promises_no_other_codec() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.media.emit([CandidateEvent::Failed {
        message: "the host offered video in a form this device could not read".into(),
        kind: FailureKind::OfferRefused,
    }]);
    rig.tick(1_000);
    let card = failure_card_of(&rig, false);
    assert_eq!(card.title, "This device cannot play the stream");
    assert_eq!(
        card.message,
        "The host offered video in a form this device could not read. Try again."
    );
    assert!(card.retryable);
}

/// A refused offer in a session that has played ends it, names the codec, and is no launch
/// failure.
#[test]
fn a_refused_offer_ends_a_playing_session() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit(refused_offer_events());
    rig.tick(2_000);
    assert!(rig.phase().is_terminal(), "{:?}", rig.phase());
    assert!(launch_failure(&rig).is_none(), "it had already played");
    assert_eq!(failure_card_of(&rig, false).message, REFUSED_SENTENCE);
}

/// The engine's typed verdict survives all the way into the bundle, codec and all.
///
/// #119 typed `CandidateEvent::Failed` so policy would not have to read prose. This carries it one
/// hop further: a reader of the bundle — a person, or a script triaging reports — should not have
/// to parse "av1 cannot be decoded on this device" back apart either. The stage says which rung
/// stalled; the kind says what went wrong there; the codec is named on its own.
#[test]
fn a_typed_engine_failure_reaches_the_bundle_with_its_codec_named() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.media.emit([CandidateEvent::Failed {
        message: "vtdec_hw has no AV1 decoder".into(),
        kind: FailureKind::DecodeUnsupported {
            codec: "av1".into(),
        },
    }]);
    rig.tick(1_000);

    let failure = launch_failure(&rig).expect("a typed engine failure is a launch failure");
    assert_eq!(failure.stage, LaunchStage::Decode);
    assert_eq!(
        failure.failure_kind,
        Some(FailureKind::DecodeUnsupported {
            codec: "av1".into()
        })
    );

    let (json, _) = bundle(&mut rig);
    let problems = json["problems"]["items"].as_array().expect("a list");
    let decode = problems
        .iter()
        .find(|problem| problem["failure_kind"] == "decode_unsupported")
        .expect("the typed failure should be in the bundle");
    assert_eq!(decode["launch_stage"], "decode");
    assert_eq!(
        decode["failure_codec"], "av1",
        "the codec must be a field, not something to parse out of the message"
    );
    assert_eq!(
        decode["retryable"], false,
        "the host chose the codec; another attempt negotiates the same one"
    );
}

/// A failure with no typed verdict leaves the field empty rather than inventing one.
#[test]
fn a_watchdog_failure_carries_no_engine_verdict() {
    let mut rig = Rig::signed_in(running_control()).with_launch_policy(quick_policy());
    rig.launch();
    rig.tick(100);
    rig.media.emit([CandidateEvent::SdpObserved {
        peer: PeerConnection::Video,
        role: SdpRole::HostOffer,
        signature: video_signature("H264"),
    }]);
    rig.tick(200);
    assert_eq!(rig.phase(), PlaybackPhase::Signaling);

    // Never connects: the watchdog, not the engine, ends this one.
    rig.tick(10_000);
    let failure = launch_failure(&rig).expect("the signaling watchdog should have fired");
    assert_eq!(failure.stage, LaunchStage::Signaling);
    assert_eq!(
        failure.failure_kind, None,
        "policy declared this failure; there is no engine verdict behind it"
    );

    let (json, _) = bundle(&mut rig);
    let problems = json["problems"]["items"].as_array().expect("a list");
    let timed_out = problems
        .iter()
        .find(|problem| problem["launch_stage"] == "signaling")
        .expect("the watchdog failure should be in the bundle");
    assert!(timed_out["failure_kind"].is_null());
    assert!(timed_out["failure_codec"].is_null());
}

// --- #103: invariants, and the leaks the torture gate found ----------------------------

/// The invariant set holds through an ordinary session, start to finish.
///
/// The torture gate checks this across a thousand randomised sequences; this pins the happy path
/// on its own, so a failure there is immediately distinguishable from "the rules are wrong".
#[test]
fn a_healthy_session_holds_every_invariant_at_every_stage() {
    let mut rig = Rig::signed_in(running_control());
    assert!(rig.player.check_invariants().is_empty());

    rig.launch();
    assert!(rig.player.check_invariants().is_empty(), "after launch");

    rig.media.emit_playing();
    rig.tick(1_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty(), "while playing");
    rig.player.capture_sink().set_active(true);

    rig.player
        .send_input(&InputEvent::Key {
            code: 30,
            pressed: true,
        })
        .expect("input");
    assert!(
        rig.player.check_invariants().is_empty(),
        "a key held during playback is legitimate"
    );

    rig.player.dispatch(PlayerAction::Stop);
    rig.media.emit([CandidateEvent::Stopped]);
    rig.tick(2_000);
    assert!(
        rig.player.check_invariants().is_empty(),
        "after teardown: the held key must have been released with the phase"
    );
}

/// A panic that left the player consistent must not raise a problem (P92-11).
///
/// Crying wolf on every recovered panic would train a user to ignore the one that matters.
#[test]
fn recovering_a_sound_player_says_nothing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.recover_from_poison();
    assert!(
        rig.player.state().problem.is_none(),
        "a sound player must not be told it is broken"
    );
}

/// Signing out spends the pending release rather than dropping it.
///
/// Sign-out revokes the very token a `DELETE` needs, so a release still owed at that moment can
/// only be attempted now or never. Carrying the flag past sign-out left a retry that could never
/// succeed and a server session holding the user's quota that nothing would ever reclaim — the
/// player did not even have the id any more. Found by the #103 torture gate.
#[test]
fn signing_out_spends_the_release_the_session_still_owed() {
    // One transient refusal, so the release is still outstanding when the user signs out.
    let mut control = running_control();
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.play();

    // A media failure ends the session terminally *and* leaves the release outstanding — the
    // shape that let sign-out drop it. (A plain `Stop` leaves the session `Stopping` instead,
    // which a sign-out finishes by the same step: see the `Stopping` tests.)
    rig.media.emit([CandidateEvent::Failed {
        message: "decoder exploded".into(),
        kind: FailureKind::Pipeline,
    }]);
    rig.tick(1_000);
    assert!(rig.phase().is_terminal());
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id()],
        "one DELETE was attempted, and refused"
    );

    // Signing out immediately: the backoff has not elapsed, so the ordinary retry would not fire.
    // It has to, because after this there is no token left to retry with.
    rig.player.dispatch(PlayerAction::SignOut);
    assert_eq!(
        rig.control.lock().unwrap().stops,
        vec![session_id(), session_id()],
        "sign-out must spend the last chance to release the session"
    );
    assert!(
        rig.player.check_invariants().is_empty(),
        "no cleanup may be left pending against a session the player no longer has"
    );
}

/// A first frame belonging to an attachment that is already gone is stale.
///
/// After a full drop the transport is down and the next attach has to produce its own frame.
/// Crediting the stale one left `media_ready` set with nothing attached, and the very next
/// `Recovered` took its `if media_ready` branch straight to `Playing` — the phase said playing
/// over a surface with nothing behind it. Found by the #103 torture gate.
#[test]
fn a_first_frame_from_a_dropped_attachment_does_not_mark_the_session_ready() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // The transport goes, and a frame from the old attachment arrives behind it in the same drain.
    rig.media.emit([
        CandidateEvent::Disconnected,
        CandidateEvent::FirstFrame,
        CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        },
    ]);
    rig.tick(2_000);

    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "a stale frame must not walk the session back to Playing on a dropped attachment"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// A terminal phase absorbs engine progress, not just engine transitions.
///
/// An engine that reports `Recovered` in the same drain as the failure that ended the session used
/// to set `media_attached` back to true *after* teardown had cleared it, leaving a player that
/// believed it held an engine it had already stopped — and every later launch refused with
/// "previous stream cleanup is still in progress". Found by the #103 torture gate.
#[test]
fn a_terminal_session_absorbs_engine_progress_reported_behind_it() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([
        CandidateEvent::Failed {
            message: "the pipeline gave up".into(),
            kind: FailureKind::Pipeline,
        },
        CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        },
        CandidateEvent::FirstFrame,
    ]);
    rig.tick(2_000);

    assert!(rig.phase().is_terminal(), "the failure ends the session");
    assert!(
        rig.player.check_invariants().is_empty(),
        "the engine must not be marked attached again after teardown"
    );

    // And the player is not wedged: a fresh launch is accepted rather than refused because the
    // previous stream is believed to be still shutting down.
    rig.launch();
    rig.media.emit_playing();
    rig.tick(3_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

/// A non-finite round trip is refused at the boundary, and cannot wedge the revision gate.
///
/// NaN is never equal to itself, so one stored in `PlayerState` would make the settled-state
/// comparison report a change on *every* subsequent dispatch — `revision` would move and the FFI
/// layer would rebuild the whole projection on every heartbeat, for the life of the session. That
/// is precisely the cost P92-4 exists to remove, reintroduced by one bad measurement.
#[test]
fn a_non_finite_round_trip_is_refused_and_does_not_wedge_the_revision_gate() {
    let mut rig = Rig::signed_in(running_control());
    rig.player.dispatch(PlayerAction::ObserveRoundTrip {
        round_trip_ms: 11.0,
    });
    let settled = rig.player.state().revision;

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let state = rig
            .player
            .dispatch(PlayerAction::ObserveRoundTrip { round_trip_ms: bad });
        assert_eq!(
            state.round_trip_ms,
            Some(11.0),
            "{bad} must not replace the last good measurement"
        );
        assert_eq!(
            state.revision, settled,
            "{bad} changed nothing and must not publish a new revision"
        );
    }

    // The gate is still closed a dispatch later — the failure mode is that it never closes again.
    for tick in 1..10u64 {
        rig.tick(tick * 1_000);
    }
    assert_eq!(rig.player.state().revision, settled);
}

// --- #103: the wire packs, dispatched through the policy -------------------------------

fn fixture_pack(pack: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core/ has a parent")
        .join("fixtures/quasar-wire")
        .join(pack)
}

fn fixture_json(pack: &str, name: &str) -> serde_json::Value {
    let path = fixture_pack(pack).join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parsing {}: {error}", path.display()))
}

/// Every close code in both packs, driven through the **policy** to a playback phase.
///
/// `control.json` has listed these since the packs were written and nothing ever fed them to
/// anything: the review found that only `4410` reached a phase, and only via a synthesised
/// takeover event. A close code that decodes but never moves the session is a code whose handling
/// nobody has checked — and the whole reason `4410` exists as a distinct code is that treating it
/// like an ordinary hang-up produced a two-tab displacement loop.
#[test]
fn every_close_code_in_the_packs_drives_the_policy_to_a_phase() {
    for pack in ["git-597b704", "git-ab2f4ac", "p9-02"] {
        let control = fixture_json(pack, "control.json");
        let codes = control["websocket_close_codes"]
            .as_object()
            .expect("close codes");
        assert!(!codes.is_empty(), "{pack}: no close codes to replay");

        for (raw, label) in codes {
            let code: u16 = raw.parse().expect("a numeric close code");
            let mut rig = Rig::signed_in(running_control());
            rig.play();
            assert_eq!(rig.phase(), PlaybackPhase::Playing);

            rig.media.emit([CandidateEvent::CloseObserved { code }]);
            rig.tick(2_000);
            let phase = rig.phase();

            // Every code must move the session off `Playing`: the socket carrying signaling is
            // gone, so "still playing" is never the truth after one arrives.
            assert_ne!(
                phase,
                PlaybackPhase::Playing,
                "{pack}: close {code} ({label}) left the session playing"
            );

            match code {
                // Terminal for this client, and specifically *not* recoverable: another client
                // holds the session now, and re-attaching is the displacement loop.
                4410 => assert_eq!(
                    phase,
                    PlaybackPhase::TakenOver,
                    "{pack}: close {code} ({label}) must be terminal takeover"
                ),
                // The session is gone server-side; reconnecting cannot bring it back.
                4404 => assert!(
                    phase.is_terminal(),
                    "{pack}: close {code} ({label}) landed on {phase:?}, which is not terminal"
                ),
                // Retryable, all three, for different reasons. `4401` is the one that reads
                // terminal and is not: signaling tokens are **single-use**, so a spent token is
                // the ordinary state of affairs after an attach and recovery mints a fresh one.
                // `4409` is a session that has not landed on a host yet, and `4500` is the relay
                // being down — neither is the client's fault or the client's to give up on. The
                // reattach budget is what stops each of them retrying forever.
                4401 | 4409 | 4500 => assert!(
                    !phase.is_terminal(),
                    "{pack}: close {code} ({label}) landed on {phase:?}; a retryable close must \
                     leave the session recovering"
                ),
                // A graceful close is the host saying it is done. It ends once the bounded read
                // for the end reason (ACC-144) is over; the fake record never gives one.
                1000 => {
                    assert_eq!(phase, PlaybackPhase::Stopping, "{pack}: a normal close");
                    rig.tick(5_000);
                    let phase = rig.phase();
                    assert!(
                        phase.is_terminal(),
                        "{pack}: a normal close landed on {phase:?}"
                    );
                }
                other => panic!("{pack}: close {other} ({label}) has no asserted policy outcome"),
            }

            assert!(
                rig.player.check_invariants().is_empty(),
                "{pack}: close {code} left the player inconsistent"
            );
        }
    }
}

/// An abnormal close — the common real-world drop — is recoverable, not fatal.
///
/// `1006` is what a dropped Wi-Fi connection produces, and it was in neither the fixtures nor any
/// test. It is the single most likely close code in the field.
#[test]
fn an_abnormal_close_is_recovered_rather_than_ending_the_session() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert!(
        !rig.phase().is_terminal(),
        "an abnormal close must be recovered, not treated as a hang-up; got {:?}",
        rig.phase()
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// The engine-level regression this whole change guards: a WebSocket *read* error on an
/// established signaling socket — `Protocol(ResetWithoutClosingHandshake)` is the ordinary shape
/// of a real network drop, and is exactly what a relaunched session hit mid-play in the field —
/// must reach policy as the same abnormal `CloseObserved` a clean stream end produces, never as a
/// terminal engine failure. Before the fix, `media_gstreamer::run_engine` propagated that error as
/// a hard `Err`, which reached `CandidateEvent::Failed{kind: Pipeline}` and tore the session down
/// through `fail_active_stream` — indistinguishable from a GStreamer pipeline that can never be
/// built again. CONNECT-SPEC step 7 is explicit that closing/losing the signaling socket ends
/// signaling, not the session, so media must be left running while a replacement socket is
/// negotiated (step 8).
#[test]
fn an_abnormal_close_while_playing_recovers_without_stopping_media() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mints_before = rig.control.lock().unwrap().mints;

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reattaching,
        "an abnormal close mid-session must mint a fresh token and reattach"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop)),
        0,
        "media must not be torn down on signaling loss alone -- only an exhausted recovery \
         budget or a terminal close code may stop it"
    );

    // The first backoff has not elapsed yet.
    rig.tick(2_100);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before,
        "recovery must back off before its first attempt"
    );

    rig.tick(2_600);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 1,
        "recovery must mint replacement signaling coordinates (POST .../signaling-token)"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Reattach { .. })),
        1,
        "recovery must reattach the existing engine instance with the replacement coordinates"
    );
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop)),
        0,
        "reattaching must not have stopped media either"
    );

    // The replacement socket negotiates and produces a frame.
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(2_700);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "a successful reattach must return the session to Playing"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// The other half of the same engine fix: a transport error while still launching -- `1006` /
/// reset-without-handshake / a `502` on the WS upgrade through a proxy, all of which the engine
/// now folds into the same abnormal-1006 signal -- must retry the attach with fresh coordinates
/// through the bounded ladder, not fail the launch outright the way a genuine local pipeline
/// construction failure (`accreleus/photon#205`) still does.
#[test]
fn a_transport_error_during_initial_attach_retries_with_fresh_coordinates_then_succeeds() {
    let mut rig = Rig::signed_in(running_control());
    rig.launch();
    rig.tick(100);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting, "engine attached");
    let mints_before = rig.control.lock().unwrap().mints;

    // The signaling WS upgrade fails (a reset, or a proxy 502) before any offer ever arrived.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(200);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reattaching,
        "a transport failure during the initial attach must retry, not fail the launch outright"
    );

    rig.tick(700);
    assert_eq!(
        rig.control.lock().unwrap().mints,
        mints_before + 1,
        "the retry must mint fresh signaling coordinates"
    );

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(800);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "a retry that lands must reach Playing, exactly like any other successful launch"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Once the bounded ladder gives up, the failure must name the last close code observed -- the one
/// diagnostic signal available for telling a flaky proxy from a host that stopped closing cleanly.
/// A generic "recovery exhausted its budget" said nothing about why the transport kept dropping.
#[test]
fn exhausted_recovery_names_the_last_close_code_in_the_failure() {
    // Ten seconds between heartbeats because each one takes ten: the control plane does not
    // answer, and the session read runs into its connect timeout. That is policy's own time and
    // is charged. (Ten seconds in which policy did nothing would be a suspend, and are not.)
    struct Clock(std::sync::atomic::AtomicU64);
    impl MeasurementClock for Clock {
        fn now_ns(&self) -> u64 {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    let clock = Arc::new(Clock(std::sync::atomic::AtomicU64::new(0)));
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in_on(control, clock.clone());
    rig.play();
    armed.lock().unwrap().on_request = Some(Box::new(move || {
        clock
            .0
            .fetch_add(10_000_000_000, std::sync::atomic::Ordering::SeqCst);
    }));

    let mut now = 2_000u64;
    for _ in 0..200 {
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        now += 10_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    let message = rig
        .player
        .state()
        .problem
        .as_ref()
        .expect("an exhausted recovery must leave a problem")
        .message
        .clone();
    assert!(
        message.contains("1006"),
        "the exhaustion failure must name the last close code observed, got: {message}"
    );
}

/// Every input message in both packs, sent through the **policy** to the engine.
///
/// Decoding them proves the shape; sending them proves the path. The gate here is that the policy
/// forwards each one to the engine while playing and drops it when not — a sample delivered to a
/// host that is no longer rendering is an input the user did not make.
#[test]
fn every_input_message_in_the_packs_reaches_the_engine_through_the_policy() {
    for pack in ["git-597b704", "git-ab2f4ac", "p9-02"] {
        let input = fixture_json(pack, "input.json");
        let messages = input["messages"].as_array().expect("input messages");

        let mut rig = Rig::signed_in(running_control());
        rig.play();

        let mut sent = 0_usize;
        for message in messages {
            let encoded = serde_json::to_string(message).expect("re-encoding a fixture message");
            // Ping/pong ride the same channel but are the clock-sync path, not input events.
            if matches!(message["t"].as_str(), Some("ping") | Some("pong")) {
                continue;
            }
            let event = InputEvent::from_wire_json(&encoded)
                .unwrap_or_else(|error| panic!("{pack}: {encoded} did not decode: {error:?}"));
            rig.player
                .send_input(&event)
                .unwrap_or_else(|error| panic!("{pack}: {encoded} was refused: {error:?}"));
            sent += 1;
        }
        assert!(sent > 0, "{pack}: no input messages were replayed");
        assert_eq!(
            rig.media.log.lock().unwrap().sent_input().len(),
            sent,
            "{pack}: the policy dropped a sample while playing"
        );

        // And the same messages, after the stream ends, must not reach the engine at all.
        //
        // The baseline is re-read *after* teardown rather than reused from above: leaving playback
        // with keys still down makes the policy send its own release events (POL-13), so the
        // engine legitimately receives more than was sent to it. Those releases are the feature,
        // not a leak, and counting from before the stop would blame them for one.
        rig.player.dispatch(PlayerAction::Stop);
        rig.media.emit([CandidateEvent::Stopped]);
        rig.tick(3_000);
        let after_teardown = rig.media.log.lock().unwrap().sent_input().len();
        assert!(
            after_teardown >= sent,
            "{pack}: teardown lost input the engine had already been sent"
        );
        for message in messages {
            if matches!(message["t"].as_str(), Some("ping") | Some("pong")) {
                continue;
            }
            let encoded = serde_json::to_string(message).expect("re-encoding a fixture message");
            let event = InputEvent::from_wire_json(&encoded).expect("decode");
            let _ = rig.player.send_input(&event);
        }
        assert_eq!(
            rig.media.log.lock().unwrap().sent_input().len(),
            after_teardown,
            "{pack}: input reached the engine after the stream ended"
        );
    }
}

#[test]
fn signaling_overlay_requires_fresh_presentation_and_no_media_failure() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit_metrics([metric(
        MetricName::PresentIntervalMs,
        MeasurementSource::PresentationAdapter,
        0,
        16.7,
    )]);
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    assert!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .background_media_active,
        "healthy signaling recovery must not obscure continuing video"
    );
    rig.tick(2_600);
    assert_eq!(rig.phase(), PlaybackPhase::Connecting);
    assert!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .background_media_active,
        "opening the replacement signaling socket must not obscure fresh video"
    );
    assert!(rig.player.check_invariants().is_empty());
    // A repeated sample cannot renew freshness after presentation has stopped.
    rig.media.emit_metrics([metric(
        MetricName::PresentIntervalMs,
        MeasurementSource::PresentationAdapter,
        0,
        16.7,
    )]);
    rig.tick(3_100);
    assert!(
        !rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .background_media_active,
        "stalled presentation must restore visible recovery feedback"
    );
}

#[test]
fn signaling_overlay_is_visible_without_frames_or_after_ice_failure() {
    for with_frame in [false, true] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        if with_frame {
            rig.media.emit_metrics([metric(
                MetricName::PresentIntervalMs,
                MeasurementSource::PresentationAdapter,
                0,
                16.7,
            )]);
            rig.media.emit([CandidateEvent::RecoveryAttempt {
                peer: PeerConnection::Video,
                attempt: 1,
            }]);
        }
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(2_000);
        assert!(
            !rig.player
                .state()
                .session
                .as_ref()
                .unwrap()
                .background_media_active
        );
        assert!(rig.player.check_invariants().is_empty());
    }
}

#[test]
fn background_signaling_never_masks_a_stopped_engine_or_terminal_close() {
    for event in [
        CandidateEvent::Stopped,
        CandidateEvent::CloseObserved { code: 4410 },
    ] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media.emit_metrics([metric(
            MetricName::PresentIntervalMs,
            MeasurementSource::PresentationAdapter,
            0,
            16.7,
        )]);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(2_000);
        assert!(
            rig.player
                .state()
                .session
                .as_ref()
                .unwrap()
                .background_media_active
        );
        rig.media.emit([event]);
        rig.tick(2_100);
        assert!(
            !rig.player
                .state()
                .session
                .as_ref()
                .unwrap()
                .background_media_active
        );
    }
}

#[test]
fn fresh_cached_capabilities_register_the_codec_guard_without_reposting() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player.dispatch(PlayerAction::UseCachedCapabilities(
        Box::new(capabilities()),
    ));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
    assert!(rig.player.state().problem.is_none());
    let mut signed_out = Rig::new(FakeControl::new());
    signed_out
        .player
        .dispatch(PlayerAction::UseCachedCapabilities(
            Box::new(capabilities()),
        ));
    assert_eq!(signed_out.player.state().problem, None, "the app sent it");
}

#[test]
fn actual_decoder_codec_and_rung_evidence_survive_to_the_next_probe() {
    let mut control = running_control();
    // The response says H264. Deliberately report a different actual decoder codec.
    let mut launched = record(ServerSessionState::Running);
    launched.stream_profile_id = Some("resolved-rung".into());
    control.launches.clear();
    control.sessions = std::iter::repeat_n(Ok(launched.clone()), 8).collect();
    control.launches.push_back(Ok(LaunchResult {
        session: launched,
        signaling: signaling(),
        webtransport: None,
    }));
    let mut rig = Rig::signed_in(control);
    rig.launch();
    rig.media.emit_playing();
    rig.tick(1_000);
    rig.media.emit([CandidateEvent::DecodedCodec {
        mime_type: "video/H265".into(),
        h264_profile: None,
    }]);
    rig.tick(2_000);
    rig.player.dispatch(PlayerAction::Stop);
    let samples = rig.control.lock().unwrap().health_samples.clone();
    assert_eq!(samples[0].telemetry.codec_mime_type, None);
    assert_eq!(
        samples[1].telemetry.codec_mime_type.as_deref(),
        Some("video/H265")
    );
    rig.player.dispatch(PlayerAction::UseCachedCapabilities(
        Box::new(capabilities()),
    ));
    let value = rig
        .control
        .lock()
        .unwrap()
        .last_capabilities
        .clone()
        .unwrap();
    assert_eq!(value["profiles"]["resolved-rung"]["decode_pass"], true);
    assert!(value["profiles"]["resolved-rung"]
        .get("h264_profile_decoded")
        .is_none());
    assert!(value["profiles"]["resolved-rung"]
        .get("present_pass")
        .is_none());
    rig.player.dispatch(PlayerAction::SignOut);
    rig.player.dispatch(PlayerAction::SignIn {
        email: "another@example.com".into(),
        password: "test".into(),
    });
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert!(rig
        .control
        .lock()
        .unwrap()
        .last_capabilities
        .as_ref()
        .unwrap()
        .get("profiles")
        .is_none());
}

#[test]
fn explicit_codec_checks_fresh_profile_rung_and_local_decode_before_launch() {
    use quasar_client_core::player::{PlayerCodec, ProfileRung};
    // Every invalid case must stop before the launch transport, including a failed refresh.
    for (profile_ok, rung_ok, risky, known_decode, refresh_ok, expected) in [
        (true, true, false, true, true, true),
        (false, true, false, true, true, false),
        (true, false, false, true, true, false),
        (true, true, true, true, true, false),
        (true, true, false, false, true, false),
        (true, true, false, true, false, false),
    ] {
        let mut control = running_control();
        control.profiles_reply = Some(if refresh_ok {
            Ok(vec![ProfileOption {
                id: "1080p60".into(),
                name: "1080p60".into(),
                eligible: profile_ok,
                risky: false,
                reasons: vec![],
                reason_codes: vec![],
                nominal: Default::default(),
                recommended: true,
                rungs: vec![ProfileRung {
                    position: 1,
                    codec: Some(PlayerCodec::H264),
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate_kbps: 18000,
                    eligible: rung_ok,
                    risky,
                    reasons: vec![],
                    reason_codes: vec![],
                }],
                pyrowave: None,
            }])
        } else {
            Err(ControlFailure::other("offline", true))
        });
        let mut rig = Rig::signed_in(control);
        if known_decode {
            rig.player
                .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        }
        rig.player.dispatch(PlayerAction::LaunchWithCodec {
            app_id: app_id(),
            profile_id: "1080p60".into(),
            microphone: true,
            codec: PlayerCodec::H264,
        });
        let calls = &rig.control.lock().unwrap().launches;
        assert_eq!(!calls.is_empty(), expected);
        if expected {
            assert_eq!(calls[0].codec, Some(PlayerCodec::H264));
            assert!(calls[0].microphone);
        }
    }
}

// ---- ACC-141: a risky ladder is offered through its eligible rungs ----

/// How the server rated one rung or one profile on `GET /v1/me/profiles`.
#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    Eligible,
    Risky,
    Ineligible,
}

fn verdict_flags(verdict: Verdict) -> (bool, bool) {
    (verdict == Verdict::Eligible, verdict == Verdict::Risky)
}

/// A 1080p60 ladder as the adapter projects it: the server's profile verdict plus one rung per
/// `(codec, verdict)` in preference order.
fn ladder(profile: Verdict, rungs: &[(PlayerCodec, Verdict)]) -> ProfileOption {
    use quasar_client_core::player::ProfileRung;
    let (eligible, risky) = verdict_flags(profile);
    ProfileOption {
        id: "1080p60".into(),
        name: "1080p60".into(),
        eligible,
        risky,
        reasons: if profile == Verdict::Eligible {
            vec![]
        } else {
            vec!["client does not accept this rung's codec".into()]
        },
        reason_codes: vec![],
        nominal: Default::default(),
        recommended: false,
        rungs: rungs
            .iter()
            .enumerate()
            .map(|(index, (codec, verdict))| {
                let (eligible, risky) = verdict_flags(*verdict);
                ProfileRung {
                    position: index as u64 + 1,
                    codec: Some(codec.clone()),
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate_kbps: 8000,
                    eligible,
                    risky,
                    reasons: vec![],
                    reason_codes: vec![],
                }
            })
            .collect(),
        pyrowave: None,
    }
}

/// The live ACC-141 shape: AV1 refused for codec support, HEVC and H.264 clean, and the profile
/// as a whole `risky` because its top rung is the AV1 one.
fn risky_av1_topped_ladder() -> ProfileOption {
    ladder(
        Verdict::Risky,
        &[
            (PlayerCodec::Av1, Verdict::Ineligible),
            (PlayerCodec::H265, Verdict::Eligible),
            (PlayerCodec::H264, Verdict::Eligible),
        ],
    )
}

/// A signed-in rig on an H.264 + HEVC, no-AV1 device (the test capabilities) whose profile list
/// is `profiles`, already loaded.
fn rig_with_profiles(profiles: Vec<ProfileOption>) -> Rig {
    let mut control = running_control();
    control.profiles_reply = Some(Ok(profiles));
    let mut rig = Rig::signed_in(control);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    rig.player.dispatch(PlayerAction::LoadProfiles);
    rig
}

fn loaded_profile(rig: &mut Rig) -> ProfileOption {
    match rig.player.dispatch(PlayerAction::LoadProfiles).profiles {
        ProfilesState::Ready(profiles) => profiles.into_iter().next().expect("one profile"),
        other => panic!("expected loaded profiles, got {other:?}"),
    }
}

fn launches_with_codec(profiles: Vec<ProfileOption>, codec: PlayerCodec) -> bool {
    let mut rig = rig_with_profiles(profiles);
    rig.player.dispatch(PlayerAction::LaunchWithCodec {
        app_id: app_id(),
        profile_id: "1080p60".into(),
        microphone: false,
        codec: codec.clone(),
    });
    let calls = &rig.control.lock().unwrap().launches;
    if let Some(call) = calls.first() {
        assert_eq!(call.codec, Some(codec));
    }
    !calls.is_empty()
}

#[test]
fn a_risky_ladder_with_a_clean_decodable_rung_is_selectable() {
    let mut rig = rig_with_profiles(vec![risky_av1_topped_ladder()]);
    let profile = loaded_profile(&mut rig);
    assert!(
        profile.eligible,
        "HEVC and H.264 are clean and decodable here, so the profile is offered"
    );
    assert!(profile.risky, "the server's own verdict is still visible");
}

#[test]
fn a_risky_ladder_launches_its_clean_codecs_and_refuses_the_refused_one() {
    assert!(launches_with_codec(
        vec![risky_av1_topped_ladder()],
        PlayerCodec::H265
    ));
    assert!(launches_with_codec(
        vec![risky_av1_topped_ladder()],
        PlayerCodec::H264
    ));
    assert!(
        !launches_with_codec(vec![risky_av1_topped_ladder()], PlayerCodec::Av1),
        "AV1 is neither decodable here nor eligible on the server"
    );
}

#[test]
fn an_explicit_codec_is_refused_when_its_own_rung_is_risky_or_ineligible() {
    for chosen in [Verdict::Risky, Verdict::Ineligible] {
        let profile = ladder(
            Verdict::Risky,
            &[
                (PlayerCodec::H265, chosen),
                (PlayerCodec::H264, Verdict::Eligible),
            ],
        );
        assert!(
            !launches_with_codec(vec![profile.clone()], PlayerCodec::H265),
            "the chosen HEVC rung is not clean"
        );
        assert!(
            launches_with_codec(vec![profile], PlayerCodec::H264),
            "another clean rung of the same ladder still launches"
        );
    }
}

#[test]
fn a_risky_ladder_without_a_clean_decodable_rung_stays_unselectable() {
    // Only AV1 is clean, and this device does not decode AV1.
    let undecodable = ladder(
        Verdict::Risky,
        &[
            (PlayerCodec::Av1, Verdict::Eligible),
            (PlayerCodec::H265, Verdict::Risky),
            (PlayerCodec::H264, Verdict::Ineligible),
        ],
    );
    // Risky for a non-codec reason: every rung is marginal on bandwidth.
    let marginal = ladder(
        Verdict::Risky,
        &[
            (PlayerCodec::H265, Verdict::Risky),
            (PlayerCodec::H264, Verdict::Risky),
        ],
    );
    for profile in [undecodable, marginal] {
        let mut rig = rig_with_profiles(vec![profile.clone()]);
        assert!(!loaded_profile(&mut rig).eligible);
        for codec in [PlayerCodec::Av1, PlayerCodec::H265, PlayerCodec::H264] {
            assert!(
                !launches_with_codec(vec![profile.clone()], codec.clone()),
                "{codec:?} must not launch"
            );
        }
    }
}

#[test]
fn a_server_ineligible_profile_stays_unselectable_even_with_clean_rungs() {
    let profile = ladder(
        Verdict::Ineligible,
        &[
            (PlayerCodec::H265, Verdict::Eligible),
            (PlayerCodec::H264, Verdict::Eligible),
        ],
    );
    let mut rig = rig_with_profiles(vec![profile.clone()]);
    assert!(!loaded_profile(&mut rig).eligible);
    assert!(!launches_with_codec(vec![profile], PlayerCodec::H264));
}

/// The same ladder with every rung at 4320p, taller than the 2160p this test device confirmed it
/// decodes in any codec.
fn taller_than_the_decoder(mut profile: ProfileOption) -> ProfileOption {
    for rung in &mut profile.rungs {
        rung.width = 7680;
        rung.height = 4320;
    }
    profile
}

#[test]
fn a_clean_rung_taller_than_the_decoder_does_not_make_a_risky_ladder_selectable() {
    let profile = taller_than_the_decoder(risky_av1_topped_ladder());
    let mut rig = rig_with_profiles(vec![profile.clone()]);
    assert!(!loaded_profile(&mut rig).eligible);
    for codec in [PlayerCodec::H265, PlayerCodec::H264] {
        assert!(
            !launches_with_codec(vec![profile.clone()], codec.clone()),
            "{codec:?} at 4320p exceeds this device's decoder"
        );
    }
}

#[test]
fn an_explicit_codec_is_refused_when_its_rung_is_taller_than_the_decoder() {
    // A clean rung of a server-eligible profile: only the decode height can refuse it. The
    // manual envelope and the shells' cascade already enforce it; the codec-only path did not.
    let clean = || {
        ladder(
            Verdict::Eligible,
            &[
                (PlayerCodec::H265, Verdict::Eligible),
                (PlayerCodec::H264, Verdict::Eligible),
            ],
        )
    };
    assert!(launches_with_codec(vec![clean()], PlayerCodec::H265));
    for codec in [PlayerCodec::H265, PlayerCodec::H264] {
        assert!(
            !launches_with_codec(vec![taller_than_the_decoder(clean())], codec.clone()),
            "{codec:?} at 4320p exceeds this device's decoder"
        );
    }
}

#[test]
fn a_risky_ladder_is_resolved_against_capabilities_that_arrive_after_the_profiles() {
    // No decoder support is known when the list first loads, so nothing can vouch for a rung.
    let mut control = running_control();
    control.profiles_reply = Some(Ok(vec![risky_av1_topped_ladder()]));
    let mut rig = Rig::signed_in(control);
    let state = rig.player.dispatch(PlayerAction::LoadProfiles);
    let ProfilesState::Ready(profiles) = state.profiles else {
        panic!("expected loaded profiles");
    };
    assert!(!profiles[0].eligible, "no confirmed decoder yet");

    // A cached report sets the decode floor without re-fetching the list.
    let state = rig.player.dispatch(PlayerAction::UseCachedCapabilities(
        Box::new(capabilities()),
    ));
    let ProfilesState::Ready(profiles) = state.profiles else {
        panic!("expected loaded profiles");
    };
    assert!(profiles[0].eligible, "HEVC/H.264 are now confirmed");
}

#[test]
fn manual_envelope_overrides_advice_but_requires_fresh_rung_and_real_decode() {
    use quasar_client_core::player::{PlayerCodec, ProfileRung};
    // `risky`: the rung is risky (advice, launched) rather than ineligible (refused);
    // `profile_capped`: the server rated the whole profile ineligible (refused).
    for (present, risky, profile_capped, known_decode, refresh_ok, height, expected, codec) in [
        (true, true, false, true, true, 1080, true, PlayerCodec::H264),
        (
            true,
            false,
            false,
            true,
            true,
            1080,
            false,
            PlayerCodec::H264,
        ),
        (true, true, true, true, true, 1080, false, PlayerCodec::H264),
        (
            false,
            true,
            false,
            true,
            true,
            1080,
            false,
            PlayerCodec::H264,
        ),
        (
            true,
            true,
            false,
            false,
            true,
            1080,
            false,
            PlayerCodec::H264,
        ),
        (
            true,
            true,
            false,
            true,
            false,
            1080,
            false,
            PlayerCodec::H264,
        ),
        (
            true,
            true,
            false,
            true,
            true,
            4320,
            false,
            PlayerCodec::H264,
        ),
        (true, true, false, true, true, 1080, false, PlayerCodec::Av1),
    ] {
        let mut control = running_control();
        control.profiles_reply = Some(if refresh_ok {
            Ok(if present {
                vec![ProfileOption {
                    id: "manual".into(),
                    name: "manual".into(),
                    eligible: false,
                    risky: !profile_capped,
                    reasons: vec!["historical_client_performance_failed".into()],
                    reason_codes: vec![],
                    nominal: Default::default(),
                    recommended: false,
                    rungs: vec![ProfileRung {
                        position: 1,
                        codec: Some(codec.clone()),
                        width: 1920,
                        height,
                        fps: 120,
                        bitrate_kbps: 8000,
                        eligible: false,
                        risky,
                        reasons: vec!["display_refresh_too_low".into()],
                        reason_codes: vec![],
                    }],
                    pyrowave: None,
                }]
            } else {
                vec![]
            })
        } else {
            Err(ControlFailure::other("offline", true))
        });
        let mut rig = Rig::signed_in(control);
        if known_decode {
            rig.player
                .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        }
        rig.player.dispatch(PlayerAction::LaunchManual {
            app_id: app_id(),
            profile_id: "manual".into(),
            microphone: false,
            codec: Some(codec.clone()),
        });
        let calls = &rig.control.lock().unwrap().launches;
        assert_eq!(!calls.is_empty(), expected, "present={present} risky={risky} capped={profile_capped} decode={known_decode} refresh={refresh_ok} height={height}");
        if expected {
            assert_eq!(calls[0].manual_dimensions, Some((1920, 1080, 120)));
        }
    }
}

// ---- ACC-44 / P06-018: the capability report is re-posted when a launch finds it stale ----

fn rig_with_stale_report() -> (Rig, Arc<Mutex<Armed>>) {
    let control = FakeControl::new();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.tick(1_000);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    rig.tick(1_000 + 600_001);
    (rig, armed)
}

#[test]
fn a_launch_with_a_report_older_than_ten_minutes_posts_a_fresh_one_first() {
    // Exactly ten minutes is still inside the server window.
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick(1_000);
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
    rig.tick(1_000 + 600_000);
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);

    // One millisecond past it is not.
    let (mut rig, _) = rig_with_stale_report();
    rig.launch();
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 2, "the stale report is re-posted");
    assert_eq!(log.launches.len(), 1);
}

#[test]
fn a_stale_report_still_launches_when_an_earlier_problem_is_showing() {
    let (mut rig, armed) = rig_with_stale_report();
    armed.lock().unwrap().library = Some(ControlFailure::other("library is down", false));
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    assert!(
        rig.problem_kind().is_some(),
        "an earlier problem is showing"
    );
    rig.launch();
    let log = rig.control.lock().unwrap();
    assert_eq!(log.capability_reports, 2);
    assert_eq!(
        log.launches.len(),
        1,
        "the refresh must not swallow the launch"
    );
}

#[test]
fn a_failed_refresh_still_launches_and_blocks_nothing() {
    let (mut rig, armed) = rig_with_stale_report();
    armed.lock().unwrap().capabilities = Some(ControlFailure::other("429", true));
    rig.launch();
    {
        let log = rig.control.lock().unwrap();
        assert_eq!(log.capability_attempts_failed, 1);
        assert_eq!(
            log.launches.len(),
            1,
            "a refused re-post must not block the launch"
        );
    }
    assert_ne!(rig.problem_kind(), Some(ProblemKind::Control));
}

#[test]
fn a_refresh_only_repost_carries_no_stale_network_figures() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick(1_000);
    let measured = quasar_client_core::capability::Capabilities::macos_videotoolbox(
        "quasar-native-test",
        quasar_client_core::capability::OsInfo {
            name: "macOS".into(),
            version: "15.5".into(),
            arch: "arm64".into(),
        },
        None,
        quasar_client_core::capability::Measurements::new(Some(6), Some(250_000)),
        vec![],
    );
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(measured)));
    {
        let log = rig.control.lock().unwrap();
        assert_eq!(log.last_capabilities.as_ref().unwrap()["rtt_ms"], 6);
    }
    rig.tick(1_000 + 600_001);
    rig.launch();
    let log = rig.control.lock().unwrap();
    let sent = log.last_capabilities.as_ref().unwrap();
    assert!(sent["rtt_ms"].is_null() && sent["bandwidth_kbps"].is_null());
}

#[test]
fn a_cached_report_of_unknown_age_is_re_posted_once_not_on_every_launch() {
    // `UseCachedCapabilities` means an earlier run posted it; how long ago is unknown.
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick(1_000);
    rig.player.dispatch(PlayerAction::UseCachedCapabilities(
        Box::new(capabilities()),
    ));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(2_000);
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
}

#[test]
fn a_launch_before_the_first_tick_treats_the_age_as_unknown() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.player
        .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
    assert_eq!(rig.control.lock().unwrap().capability_reports, 1);
    rig.launch();
    assert_eq!(
        rig.control.lock().unwrap().capability_reports,
        2,
        "no clock reading is not a fresh report"
    );
}

#[test]
fn a_launch_without_any_report_does_not_invent_one() {
    let mut rig = Rig::signed_in(FakeControl::new());
    rig.tick(10_000_000);
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().capability_reports, 0);
}

mod launch_vocabulary {
    use super::*;
    use quasar_client_core::launch_outcome::{HomeInUseReason, LaunchOutcomeKind, LaunchRetry};
    use quasar_client_core::player::SessionEndReason;

    fn refusal(
        refusal: LaunchRefusal,
        retry_after_secs: Option<u64>,
    ) -> Result<LaunchResult, ControlFailure> {
        Err(ControlFailure::NoHost {
            retry_after_secs,
            refusal,
            message: Some("server words".into()),
        })
    }

    fn control_with(
        refusals: impl IntoIterator<Item = Result<LaunchResult, ControlFailure>>,
    ) -> FakeControl {
        let mut control = FakeControl::new();
        for reply in refusals {
            control = control.with_launch(reply);
        }
        control
    }

    fn launches(rig: &Rig) -> usize {
        rig.control.lock().unwrap().launches.len()
    }

    fn outcome(rig: &Rig) -> quasar_client_core::launch_outcome::LaunchOutcome {
        rig.player
            .last_launch_outcome()
            .cloned()
            .expect("a typed launch outcome")
    }

    #[test]
    fn capacity_exhausted_retries_after_exactly_the_retry_after() {
        let mut rig = Rig::signed_in(control_with([refusal(
            LaunchRefusal::CapacityExhausted,
            Some(7),
        )]));
        rig.launch();
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::CapacityExhausted);
        assert_eq!(
            outcome(&rig).retry,
            LaunchRetry::After(Duration::from_secs(7))
        );
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Launching,
            "waiting, not rejected"
        );
        assert!(
            rig.player.state().problem.is_none(),
            "no error card while waiting"
        );

        rig.tick(6_999);
        assert_eq!(launches(&rig), 1, "not before the server's Retry-After");
        rig.tick(7_000);
        assert_eq!(launches(&rig), 2, "at the Retry-After");
        assert_ne!(rig.phase(), PlaybackPhase::Rejected);
    }

    #[test]
    fn a_webtransport_session_from_an_auto_retried_launch_is_still_refused() {
        // ACC-41: the transport guard sits on the success path both the first attempt and an
        // automatic retry share, so a retry that succeeds with a WebTransport session is
        // refused and the session deleted.
        let webtransport = Ok(LaunchResult {
            session: SessionRecord {
                transport: Some("webtransport".into()),
                ..record(ServerSessionState::Running)
            },
            signaling: signaling(),
            webtransport: None,
        });
        let mut rig = Rig::signed_in(control_with([
            refusal(LaunchRefusal::CapacityExhausted, Some(7)),
            webtransport,
        ]));
        rig.launch();
        assert_eq!(launches(&rig), 1);

        rig.tick(7_000);

        assert_eq!(launches(&rig), 2, "the retry fired");
        assert_eq!(
            rig.player.state().problem.clone().map(|p| p.kind),
            Some(ProblemKind::UnsupportedTransport)
        );
        assert_eq!(rig.control.lock().unwrap().stops, vec![session_id()]);
    }

    #[test]
    fn steam_restarting_retries_on_its_retry_after() {
        let mut rig = Rig::signed_in(control_with([
            refusal(LaunchRefusal::SteamRestarting, Some(2)),
            refusal(LaunchRefusal::SteamRestarting, Some(2)),
        ]));
        rig.launch();
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::SteamRestarting);
        assert_eq!(
            outcome(&rig).retry,
            LaunchRetry::After(Duration::from_secs(2))
        );
        rig.tick(2_000);
        rig.tick(3_999);
        assert_eq!(launches(&rig), 2);
        rig.tick(4_000);
        assert_eq!(launches(&rig), 3);
    }

    #[test]
    fn host_not_ready_retries_with_growing_backoff() {
        let mut rig = Rig::signed_in(control_with([
            refusal(LaunchRefusal::HostNotReady, None),
            refusal(LaunchRefusal::HostNotReady, None),
            refusal(LaunchRefusal::HostNotReady, None),
        ]));
        rig.launch();
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::HostNotReady);
        // 2 s, then 4 s, then 8 s after each refusal.
        rig.tick(1_999);
        assert_eq!(launches(&rig), 1);
        rig.tick(2_000);
        assert_eq!(launches(&rig), 2);
        rig.tick(5_999);
        assert_eq!(launches(&rig), 2);
        rig.tick(6_000);
        assert_eq!(launches(&rig), 3);
        rig.tick(13_999);
        assert_eq!(launches(&rig), 3);
        rig.tick(14_000);
        assert_eq!(launches(&rig), 4, "the fourth reply is the default success");
        assert!(rig.player.state().problem.is_none());
    }

    #[test]
    fn host_not_ready_stops_at_the_launch_watchdog() {
        let replies: Vec<_> = (0..64)
            .map(|_| refusal(LaunchRefusal::HostNotReady, None))
            .collect();
        let mut rig = Rig::signed_in(control_with(replies)).with_launch_policy(quick_policy());
        rig.launch();
        let mut fired_at = None;
        for second in 1..=40u64 {
            rig.tick(second * 1_000);
            if fired_at.is_none() && rig.phase() == PlaybackPhase::Rejected {
                fired_at = Some(second);
            }
        }
        let fired_at = fired_at.expect("the admission watchdog must end the retry loop");
        assert!(
            fired_at <= 8,
            "admission is 5 s from the first tick; fired at {fired_at}"
        );
        // The server never accepted the launch: this is a refusal, not a stalled session.
        assert!(launch_failure(&rig).is_none(), "no 'did not assign a host'");
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::NoHost);
        assert_eq!(
            problem.launch_refusal,
            Some(LaunchOutcomeKind::HostNotReady)
        );
        assert_eq!(problem.message, "server words");
        assert!(problem.retryable);
        let after_fire = launches(&rig);
        rig.tick(120_000);
        assert_eq!(
            launches(&rig),
            after_fire,
            "no relaunch after the watchdog fired"
        );
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
    }

    /// ACC-129: when the launch watchdog ends a `steam_restarting` wait, the problem says which
    /// refusal it was, so a shell can word "Steam is restarting" without parsing the message.
    #[test]
    fn a_steam_restarting_refusal_reaches_the_problem_typed() {
        let replies: Vec<_> = (0..64)
            .map(|_| refusal(LaunchRefusal::SteamRestarting, Some(2)))
            .collect();
        let mut rig = Rig::signed_in(control_with(replies)).with_launch_policy(quick_policy());
        rig.launch();
        for second in 1..=40u64 {
            rig.tick(second * 1_000);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::NoHost);
        assert_eq!(
            problem.launch_refusal,
            Some(LaunchOutcomeKind::SteamRestarting)
        );
        assert_eq!(rig.player.state().session_end_reason, None);
    }

    #[test]
    fn compat_tool_missing_has_no_automatic_retry_and_shows_the_server_message() {
        let mut rig = Rig::signed_in(control_with([refusal(
            LaunchRefusal::CompatToolMissing,
            Some(5),
        )]));
        rig.launch();
        for second in 1..=60u64 {
            rig.tick(second * 1_000);
        }
        assert_eq!(launches(&rig), 1, "no retry, even with a Retry-After");
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::CompatToolMissing);
        assert_eq!(outcome(&rig).retry, LaunchRetry::ByUser);
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::NoHost);
        assert_eq!(
            problem.launch_refusal,
            Some(LaunchOutcomeKind::CompatToolMissing)
        );
        assert!(
            problem.retryable,
            "amendment 56: it clears once a host installs the tool"
        );
        assert_eq!(problem.message, "server words");
    }

    #[test]
    fn home_host_unavailable_does_not_retry() {
        let mut rig = Rig::signed_in(control_with([refusal(
            LaunchRefusal::HomeHostUnavailable,
            None,
        )]));
        rig.launch();
        for second in 1..=60u64 {
            rig.tick(second * 1_000);
        }
        assert_eq!(launches(&rig), 1);
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::HomeHostUnavailable);
        assert_eq!(outcome(&rig).retry, LaunchRetry::Never);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert!(!problem.retryable);
        assert_eq!(
            problem.launch_refusal,
            Some(LaunchOutcomeKind::HomeHostUnavailable)
        );
        assert_eq!(problem.message, "server words");
    }

    #[test]
    fn plain_no_host_available_is_a_user_retry_not_an_automatic_one() {
        let mut rig = Rig::signed_in(control_with([refusal(
            LaunchRefusal::NoHostAvailable,
            None,
        )]));
        rig.launch();
        rig.tick(60_000);
        assert_eq!(launches(&rig), 1);
        assert_eq!(outcome(&rig).retry, LaunchRetry::ByUser);
        assert!(rig.player.state().problem.as_ref().unwrap().retryable);
    }

    fn in_use(reason: Option<HomeInUseReason>) -> Result<LaunchResult, ControlFailure> {
        Err(ControlFailure::SessionInUse {
            session_id: Some(Uuid::from_u128(0xC0FFEE)),
            message: "your home is already running an app".into(),
            reason,
        })
    }

    #[test]
    fn home_in_use_never_retries_and_keeps_the_steam_reason() {
        for reason in [
            None,
            Some(HomeInUseReason::SteamLibraryOpenInDesktop),
            Some(HomeInUseReason::SteamGameRunning),
        ] {
            // A live holder: the session the 409 names reads as running.
            let control =
                control_with([in_use(reason)]).with_sessions([ServerSessionState::Running]);
            let mut rig = Rig::signed_in(control);
            rig.launch();
            rig.tick(60_000);
            assert_eq!(launches(&rig), 1, "{reason:?}");
            assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::HomeInUse);
            assert_eq!(outcome(&rig).retry, LaunchRetry::Never);
            assert_eq!(outcome(&rig).home_in_use_reason, reason);
            let problem = rig.player.state().problem.clone().expect("a problem");
            assert_eq!(problem.kind, ProblemKind::SessionInUse);
            assert_eq!(problem.launch_refusal, Some(LaunchOutcomeKind::HomeInUse));
            assert_eq!(problem.session_id, Some(Uuid::from_u128(0xC0FFEE)));
            assert_eq!(problem.message, "your home is already running an app");
        }
    }

    #[test]
    fn a_previous_session_still_closing_is_retried_every_two_seconds() {
        let control = control_with([in_use(None)]).with_sessions([ServerSessionState::Stopping]);
        let mut rig = Rig::signed_in(control);
        rig.launch();
        assert_eq!(
            outcome(&rig).kind,
            LaunchOutcomeKind::PreviousSessionClosing
        );
        assert_eq!(
            outcome(&rig).retry,
            LaunchRetry::After(Duration::from_secs(2))
        );
        assert!(
            rig.player.state().problem.is_none(),
            "no error card while it closes"
        );
        rig.tick(1_999);
        assert_eq!(launches(&rig), 1);
        rig.tick(2_000);
        assert_eq!(
            launches(&rig),
            2,
            "the home freed up and the relaunch went through"
        );
        assert_ne!(rig.phase(), PlaybackPhase::Rejected);
    }

    #[test]
    fn the_closing_wait_gives_up_after_45_seconds() {
        let replies: Vec<_> = (0..64).map(|_| in_use(None)).collect();
        let control = control_with(replies)
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Stopping).take(64));
        let mut rig = Rig::signed_in(control);
        rig.launch();
        for second in 1..=60u64 {
            rig.tick(second * 1_000);
        }
        // Launches at 0, 2, ..., 44 s; the one at 44 s is refused with no time left to wait.
        assert_eq!(launches(&rig), 23);
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
        assert_eq!(outcome(&rig).kind, LaunchOutcomeKind::HomeInUse);
        assert_eq!(outcome(&rig).retry, LaunchRetry::Never);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::SessionInUse);
        assert_eq!(
            problem.launch_refusal,
            Some(LaunchOutcomeKind::HomeInUse),
            "a problem is the final answer, never the closing wait"
        );
        assert_eq!(
            problem.session_id, None,
            "the closing session is gone; do not point the button at it"
        );
        assert!(
            problem.message.contains("still closing"),
            "{}",
            problem.message
        );
    }

    #[test]
    fn the_watchdog_ending_a_closing_wait_drops_the_dead_session_id() {
        let replies: Vec<_> = (0..64).map(|_| in_use(None)).collect();
        let control = control_with(replies)
            .with_sessions(std::iter::repeat_with(|| ServerSessionState::Stopping).take(64));
        let mut rig = Rig::signed_in(control).with_launch_policy(LaunchPolicy {
            admission: Duration::from_secs(5),
            ..quick_policy()
        });
        rig.launch();
        for second in 1..=10u64 {
            rig.tick(second * 1_000);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Rejected);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.kind, ProblemKind::SessionInUse);
        assert_eq!(problem.session_id, None);
        assert!(
            problem.message.contains("still closing"),
            "{}",
            problem.message
        );
    }

    #[test]
    fn a_holder_that_already_stopped_counts_as_closing() {
        let control = control_with([in_use(None)]).with_sessions([ServerSessionState::Stopped]);
        let mut rig = Rig::signed_in(control);
        rig.launch();
        assert_eq!(
            outcome(&rig).kind,
            LaunchOutcomeKind::PreviousSessionClosing
        );
    }

    #[test]
    fn jittered_backoff_stays_within_twenty_percent() {
        for seed in [1u64, 7, 99, 12_345] {
            let mut rig =
                Rig::signed_in(control_with([refusal(LaunchRefusal::HostNotReady, None)]));
            rig.player = std::mem::replace(
                &mut rig.player,
                Player::new(
                    Box::new(FakeControl::new()),
                    Box::new(FakeCandidate(CandidateHandle::default())),
                    CandidateRuntime {
                        surface: NativeSurface::headless(16, 16),
                        clock: Arc::new(SystemMeasurementClock::new()),
                        config: CandidateConfig::default(),
                    },
                ),
            )
            .with_retry_jitter(seed);
            rig.launch();
            let LaunchRetry::After(delay) = outcome(&rig).retry else {
                panic!("expected an automatic retry")
            };
            let ms = delay.as_millis() as u64;
            assert!((1_600..=2_400).contains(&ms), "seed {seed}: {ms} ms");
        }
    }

    #[test]
    fn a_cancel_from_another_thread_ends_a_pending_retry_at_the_next_tick() {
        let mut rig = Rig::signed_in(control_with([refusal(LaunchRefusal::HostNotReady, None)]));
        rig.launch();
        // The token is cancelled without going through Stop, as a shell thread would.
        rig.player.cancellation().cancel();
        // Well before the 2 s retry falls due.
        rig.tick(1_000);
        assert_eq!(launches(&rig), 1, "no relaunch once cancelled");
        assert!(rig.phase().is_terminal(), "the cancel lands immediately");
        rig.tick(60_000);
        assert_eq!(launches(&rig), 1);
    }

    #[test]
    fn cancelling_while_a_retry_is_pending_stops_the_retries() {
        let mut rig = Rig::signed_in(control_with([refusal(LaunchRefusal::HostNotReady, None)]));
        rig.launch();
        rig.player.dispatch(PlayerAction::Stop);
        rig.tick(60_000);
        assert_eq!(launches(&rig), 1);
    }

    // --- session end reasons ------------------------------------------------------------

    fn ended(reason: Option<SessionEndReason>) -> FakeControl {
        let mut control = running_control();
        control.sessions.clear();
        control
            .sessions
            .push_back(Ok(record(ServerSessionState::Running)));
        control.sessions.push_back(Ok(SessionRecord {
            end_reason: reason,
            state_detail: Some("game exited".into()),
            ..record(ServerSessionState::Stopped)
        }));
        control
    }

    fn run_until_terminal(rig: &mut Rig) {
        for tick in 2..12u64 {
            rig.tick(tick * 1_000);
            if rig.phase().is_terminal() {
                break;
            }
        }
    }

    #[test]
    fn a_server_failed_session_shows_the_servers_error_message() {
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(SessionRecord {
            error_message: Some("the game exited before showing a frame".into()),
            state_detail: Some("app_exited_early".into()),
            ..record(ServerSessionState::Failed)
        }));
        let mut rig = Rig::signed_in(control);
        rig.launch();
        run_until_terminal(&mut rig);
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
        let problem = rig.player.state().problem.clone().expect("a card");
        assert_eq!(problem.message, "the game exited before showing a frame");
        assert!(problem.retryable);
    }

    #[test]
    fn an_engine_disconnect_one_tick_before_the_poll_sees_stopped_raises_no_error() {
        let mut rig = Rig::signed_in(ended(Some(SessionEndReason::GameExited)));
        rig.play();
        // The game quit: the media drops first, the poll reports `stopped` a tick later.
        rig.media.emit([CandidateEvent::Disconnected]);
        run_until_terminal(&mut rig);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(
            rig.player.state().problem.is_none(),
            "{:?}",
            rig.player.state().problem
        );
    }

    #[test]
    fn game_exited_returns_to_the_library_without_an_error_card() {
        let mut rig = Rig::signed_in(ended(Some(SessionEndReason::GameExited)));
        rig.play();
        run_until_terminal(&mut rig);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(rig.player.state().problem.is_none(), "no error card");
        assert_eq!(
            rig.player.last_session_end(),
            Some(SessionEndReason::GameExited)
        );
        // The snapshot carries it too, so a shell can return to the library on it (ACC-129).
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited)
        );
    }

    /// ACC-129: a launch clears the previous session's end reason, and the next end sets it again.
    /// The shells return to the library on the reason's arrival (`nil` to set), so a reason that
    /// survived the launch would leave the second game exit with no edge to act on.
    #[test]
    fn a_launch_clears_the_end_reason_so_the_next_end_arrives_again() {
        let mut control = ended(Some(SessionEndReason::GameExited));
        // The second session's polls: running, then the game exits again.
        control
            .sessions
            .push_back(Ok(record(ServerSessionState::Running)));
        control.sessions.push_back(Ok(SessionRecord {
            end_reason: Some(SessionEndReason::GameExited),
            ..record(ServerSessionState::Stopped)
        }));
        let mut rig = Rig::signed_in(control);
        rig.play();
        run_until_terminal(&mut rig);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited)
        );

        rig.launch();
        assert_eq!(
            rig.player.state().session_end_reason,
            None,
            "the launch clears the previous session's reason"
        );
        rig.media.emit_playing();
        for second in 20..40u64 {
            rig.tick(second * 1_000);
            if rig.phase().is_terminal() {
                break;
            }
        }
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited)
        );
        assert!(rig.player.state().problem.is_none());
    }

    /// ACC-129: the end reason belongs to the session that ended. Resuming another one clears it,
    /// so the shell can read its next arrival as "the session you are watching ended".
    #[test]
    fn resuming_a_session_clears_the_previous_end_reason() {
        let mut control = ended(Some(SessionEndReason::GameExited));
        control.listed = vec![record(ServerSessionState::Running)];
        // Read by the resume's own validation, after the first session has ended.
        control
            .sessions
            .push_back(Ok(record(ServerSessionState::Running)));
        let mut rig = Rig::signed_in(control);
        rig.play();
        run_until_terminal(&mut rig);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited)
        );
        rig.player.dispatch(PlayerAction::DiscoverSessions);
        let state = rig.player.dispatch(PlayerAction::ReattachTo(session_id()));
        assert!(state.session.is_some(), "{:?}", state.problem);
        assert_eq!(state.session_end_reason, None);
    }

    #[test]
    fn an_entitlement_revoked_stop_tells_the_user_why() {
        let mut rig = Rig::signed_in(ended(Some(SessionEndReason::EntitlementRevoked)));
        rig.play();
        run_until_terminal(&mut rig);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(
            rig.player.last_session_end(),
            Some(SessionEndReason::EntitlementRevoked)
        );
        // The user is told why, as a non-retryable notice of its own kind rather than a
        // `Control` error a shell would render as an error card (ACC-129).
        let problem = rig.player.state().problem.clone().expect("a notice");
        assert_eq!(problem.kind, ProblemKind::SessionEnded);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::EntitlementRevoked)
        );
        assert!(!problem.retryable);
        assert!(problem.message.contains("access"), "{}", problem.message);
    }

    // --- ACC-144: a host `bye` that lands before the record says why ------------------------

    /// The record a game exit eventually shows: `stopped`, `game_exited`.
    fn game_exited_record() -> SessionRecord {
        SessionRecord {
            end_reason: Some(SessionEndReason::GameExited),
            state_detail: Some("game exited".into()),
            ..record(ServerSessionState::Stopped)
        }
    }

    fn session_reads(rig: &Rig) -> usize {
        rig.control.lock().unwrap().session_reads
    }

    /// One snapshot per step, so a test can say what the shell saw on the way, not only where it
    /// ended up.
    fn phase_and_reason(rig: &Rig) -> (PlaybackPhase, Option<SessionEndReason>) {
        (rig.phase(), rig.player.state().session_end_reason)
    }

    /// The shell's "Session ended / Return to library" card is a terminal phase with no reason.
    /// A reason that arrives after it has shown still returns to the library, but only after the
    /// card has flashed up: the reason must arrive with the end, not after it.
    fn assert_no_reasonless_end_before(
        seen: &[(PlaybackPhase, Option<SessionEndReason>)],
        reason: SessionEndReason,
    ) {
        let first_with_reason = seen
            .iter()
            .position(|(_, seen)| *seen == Some(reason))
            .unwrap_or_else(|| panic!("the reason never arrived: {seen:?}"));
        assert!(
            seen[..first_with_reason]
                .iter()
                .all(|(phase, _)| !phase.is_terminal()),
            "the ended card showed before the reason arrived: {seen:?}"
        );
    }

    fn stops(rig: &Rig) -> Vec<Uuid> {
        rig.control.lock().unwrap().stops.clone()
    }

    /// (i) ACC-144, the owner's report: the game quit from its own menu, the host closed
    /// signaling with `bye` (close `1000`), and the record only said `stopped`/`game_exited` on a
    /// read made after the close. The client used to finish the session on the close alone and
    /// never read the record again, so the shell showed the generic ended card instead of
    /// returning to the library with "<Game> — session ended". Nor may it release first: its
    /// `DELETE` moves the row to `stopping`, and the server then drops the `game_exited` sample.
    #[test]
    fn a_bye_that_beats_the_game_exit_record_still_ends_with_game_exited() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            // The tick's own poll, before the close is drained: still running.
            Ok(record(ServerSessionState::Running)),
            // Read at the close: the server has not recorded the exit yet (`agent-api.md`: "the
            // old viewer's `bye` still goes first").
            Ok(record(ServerSessionState::Running)),
            // A heartbeat later it has.
            Ok(game_exited_record()),
        ]
        .into();
        let reads_before = session_reads(&rig);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);
        assert!(
            stops(&rig).is_empty(),
            "no DELETE while the record still says running"
        );
        let mut seen = vec![phase_and_reason(&rig)];
        for now in (2_500..=6_000).step_by(500) {
            rig.tick(now);
            seen.push(phase_and_reason(&rig));
        }
        assert_eq!(rig.phase(), PlaybackPhase::Stopped, "{seen:?}");
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited),
            "{seen:?}"
        );
        // The shell's `returnsToLibrary` edge (`nil` to set) happens, and no ended card first.
        assert_no_reasonless_end_before(&seen, SessionEndReason::GameExited);
        assert!(rig.player.state().problem.is_none(), "no error card");
        assert_eq!(stops(&rig), vec![session_id()], "then exactly one DELETE");
        assert_eq!(
            session_reads(&rig) - reads_before,
            3,
            "the tick's poll, the read at the close, and one retry"
        );
        assert!(rig.player.check_invariants().is_empty());
    }

    /// A session the host has ended, still waiting for its reason, and the person signs out.
    /// The sign-out is not refused: nothing plays, and it is carried out. The wait ends, and
    /// the release that was held back for the reason is sent, once, before the token goes.
    #[test]
    fn a_sign_out_while_a_host_ended_session_waits_for_its_reason_signs_out_and_releases() {
        let mut control = running_control();
        // The release's answer says why the session ended. Nobody waits for that any more.
        control.stop_body = Some(Some(game_exited_record()));
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            Ok(record(ServerSessionState::Running)),
            Ok(record(ServerSessionState::Running)),
            Ok(record(ServerSessionState::Running)),
        ]
        .into();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);
        assert!(stops(&rig).is_empty(), "the release waits for the reason");

        let state = rig.player.dispatch(PlayerAction::SignOut);

        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert!(state.session.is_none());
        assert_eq!(rig.control.lock().unwrap().sign_outs, 1);
        assert_eq!(stops(&rig), vec![session_id()], "the DELETE is not lost");
        assert_eq!(
            state.session_end_reason, None,
            "the wait for the reason ended with the sign-out"
        );
        {
            let log = rig.control.lock().unwrap();
            let at = |what| log.calls.iter().rposition(|call| *call == what);
            assert!(at("stop") < at("sign_out"), "{:?}", log.calls);
        }
        assert!(
            rig.player.check_invariants().is_empty(),
            "{:?}",
            rig.player.check_invariants()
        );
        // Nothing of that session is asked for afterwards.
        let reads = session_reads(&rig);
        for now in (2_500..=6_000).step_by(500) {
            rig.tick(now);
        }
        assert_eq!(stops(&rig).len(), 1);
        assert_eq!(session_reads(&rig), reads);
    }

    /// The person ended the session and its release is still being retried, and they sign out.
    /// The sign-out is not refused. It spends the release once more, now, and signs out whatever
    /// the answer; no retry is left behind for a token that is gone.
    #[test]
    fn a_sign_out_while_a_release_is_being_retried_signs_out_and_spends_the_release() {
        for failures in [1, 5] {
            let mut control = running_control();
            control.stop_failures = failures;
            let mut rig = Rig::signed_in(control);
            rig.play();
            rig.player.dispatch(PlayerAction::Stop);
            assert_eq!(rig.phase(), PlaybackPhase::Stopping, "{failures}");
            assert_eq!(stops(&rig).len(), 1, "{failures}");

            let state = rig.player.dispatch(PlayerAction::SignOut);

            assert_eq!(
                state.authentication,
                AuthenticationState::SignedOut,
                "{failures}"
            );
            assert!(state.session.is_none(), "{failures}");
            assert_eq!(rig.control.lock().unwrap().sign_outs, 1, "{failures}");
            assert_eq!(stops(&rig).len(), 2, "one more attempt, at the sign-out");
            assert!(
                rig.player.check_invariants().is_empty(),
                "{:?}",
                rig.player.check_invariants()
            );
            for now in (3_000..=60_000).step_by(3_000) {
                rig.tick(now);
            }
            assert_eq!(stops(&rig).len(), 2, "{failures}: no retry afterwards");
        }
    }

    /// (ii) The common, fast case: the record already says why at the close, so one read ends the
    /// session in the same dispatch with the reason, without lingering in `Stopping`.
    #[test]
    fn a_bye_after_the_record_says_why_ends_at_once_with_the_reason() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            Ok(record(ServerSessionState::Running)),
            Ok(game_exited_record()),
        ]
        .into();
        let reads_before = session_reads(&rig);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited)
        );
        assert_eq!(stops(&rig), vec![session_id()]);
        assert_eq!(
            session_reads(&rig) - reads_before,
            2,
            "the tick's poll and one read"
        );
    }

    /// (iii) The record leaves `running` with no reason (the agent ended the stream for some other
    /// reason). Nothing more can arrive, so the session ends at once, reasonless, without sitting
    /// out the rest of the wait.
    #[test]
    fn a_bye_whose_record_ends_without_a_reason_ends_promptly() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            Ok(record(ServerSessionState::Running)),
            Ok(record(ServerSessionState::Running)),
            Ok(record(ServerSessionState::Stopping)),
        ]
        .into();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);
        rig.tick(2_500);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped, "no 2 s hold");
        assert_eq!(rig.player.state().session_end_reason, None);
        assert!(rig.player.state().problem.is_none());
        assert_eq!(stops(&rig), vec![session_id()]);
        let reads = session_reads(&rig);
        rig.tick(3_000);
        assert_eq!(session_reads(&rig), reads, "no reads once ended");
    }

    /// (iv) The record stays `running` past the deadline (an older server, an image that does not
    /// report launch state, a slow agent). The release goes out at the deadline regardless, so the
    /// reservation is never leaked, and the session ends as it always did, reasonless. The wait is
    /// bounded in reads and in time: it neither hangs nor polls on.
    #[test]
    fn a_bye_whose_record_stays_running_releases_at_the_deadline() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        let reads_before = session_reads(&rig);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        let mut ended_at = None;
        for now in (2_000..=10_000).step_by(250) {
            rig.tick(now);
            if ended_at.is_none() && rig.phase().is_terminal() {
                ended_at = Some(now);
                assert_eq!(stops(&rig), vec![session_id()], "released as it ends");
            }
            if ended_at.is_none() {
                assert!(stops(&rig).is_empty(), "no DELETE before the wait ends");
            }
        }
        let ended_at = ended_at.expect("the session ended");
        // The close is drained at 2 000 ms; the wait is ~2 s, give or take one heartbeat.
        assert!(ended_at <= 4_250, "ended at {ended_at} ms");
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(rig.player.state().session_end_reason, None);
        assert!(rig.player.state().problem.is_none());
        assert_eq!(stops(&rig), vec![session_id()]);
        let reads = session_reads(&rig) - reads_before;
        // The tick's own poll plus at most four reads for the reason, and none once ended.
        assert!(reads <= 5, "{reads} session reads");
        assert!(rig.player.check_invariants().is_empty());
    }

    /// (iv) A late heartbeat (an app in the background, a stalled main thread) must not turn the
    /// wait into a read storm or a hang: past the deadline the session is released and ends
    /// without another read.
    #[test]
    fn a_bye_whose_wait_outlives_its_deadline_ends_without_reading_again() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        let reads_before = session_reads(&rig);
        rig.tick(60_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(rig.player.state().session_end_reason, None);
        assert_eq!(session_reads(&rig), reads_before);
        assert_eq!(stops(&rig), vec![session_id()]);
    }

    /// (v) The user presses Stop while the client is still waiting for the record. That ends the
    /// wait at once: the release goes out immediately, nothing more is read, and no reason is
    /// taken: the user knows why the session ended.
    #[test]
    fn a_stop_during_the_wait_releases_and_ends_at_once() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert!(stops(&rig).is_empty());
        let reads_before = session_reads(&rig);
        rig.player.dispatch(PlayerAction::Stop);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(stops(&rig), vec![session_id()]);
        rig.tick(2_500);
        assert_eq!(session_reads(&rig), reads_before);
        assert_eq!(stops(&rig), vec![session_id()]);
        assert_eq!(rig.player.state().session_end_reason, None);
    }

    /// (v) The user ended the session first. The host's `bye` that trails it is no news, so there
    /// is no read for a reason and no notice, even though the server had one cached.
    #[test]
    fn a_bye_after_the_user_stops_reads_nothing_and_sets_no_reason() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        // The server had cached `game_exited` before the user's stop; the 202 body carries it.
        armed.lock().unwrap().session_reads = [Ok(SessionRecord {
            end_reason: Some(SessionEndReason::GameExited),
            ..record(ServerSessionState::Running)
        })]
        .into();
        rig.tick(1_500);
        let reads_before = session_reads(&rig);
        rig.player.dispatch(PlayerAction::Stop);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        for now in (2_000..=6_000).step_by(500) {
            rig.tick(now);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(rig.player.state().session_end_reason, None);
        assert_eq!(session_reads(&rig), reads_before);
        assert_eq!(stops(&rig), vec![session_id()]);
    }

    /// (vi) The server had cached `game_exited` while the record still said `running`, and the
    /// record never left `running` within the wait. The release at the deadline answers `202`
    /// with the session, `stopping` and still carrying that reason, and the client takes it.
    #[test]
    fn a_bye_takes_the_reason_from_the_releases_202_body() {
        let mut control = running_control();
        control.sessions.clear();
        let running_but_exited = SessionRecord {
            end_reason: Some(SessionEndReason::GameExited),
            ..record(ServerSessionState::Running)
        };
        for _ in 0..8 {
            control.sessions.push_back(Ok(running_but_exited.clone()));
        }
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        armed.lock().unwrap().session_reads = [Ok(record(ServerSessionState::Running))].into();
        rig.play();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        let mut seen = Vec::new();
        for now in (2_000..=6_000).step_by(500) {
            rig.tick(now);
            seen.push(phase_and_reason(&rig));
        }
        assert_eq!(rig.phase(), PlaybackPhase::Stopped, "{seen:?}");
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::GameExited),
            "{seen:?}"
        );
        assert_no_reasonless_end_before(&seen, SessionEndReason::GameExited);
        assert_eq!(stops(&rig), vec![session_id()]);
    }

    /// (vi) Every read during the wait failed, so only the release can say why. Its `202` body is
    /// the session as the server holds it; a reason there is taken like one a read found.
    #[test]
    fn a_bye_whose_reads_all_fail_takes_the_reason_from_the_202_body() {
        let control = FakeControl {
            stop_body: Some(Some(SessionRecord {
                end_reason: Some(SessionEndReason::EntitlementRevoked),
                ..record(ServerSessionState::Stopping)
            })),
            ..running_control()
        };
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            Ok(record(ServerSessionState::Running)),
            Err(ControlFailure::other("connection reset", true)),
            Err(ControlFailure::other("connection reset", true)),
            Err(ControlFailure::other("connection reset", true)),
            Err(ControlFailure::other("connection reset", true)),
        ]
        .into();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        for now in (2_000..=6_000).step_by(500) {
            rig.tick(now);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::EntitlementRevoked)
        );
        assert_eq!(rig.problem_kind(), Some(ProblemKind::SessionEnded));
        assert_eq!(stops(&rig), vec![session_id()]);
    }
}

#[path = "support/offer_transcript.rs"]
#[allow(dead_code)]
mod offer_transcript;

fn transcript_offer_signature(
    transcripts: &offer_transcript::OfferTranscripts,
    root: &std::path::Path,
    offer: &offer_transcript::TranscriptOffer,
) -> SdpSignature {
    quasar_client_core::wire::normalize_sdp(&transcripts.offer_sdp(root, offer))
        .expect("transcript offers parse")
}

fn offer_peer(offer: &offer_transcript::TranscriptOffer) -> PeerConnection {
    match offer.pc.as_str() {
        "video" => PeerConnection::Video,
        "audio" => PeerConnection::Audio,
        other => panic!("unknown pc {other:?}"),
    }
}

/// `fixtures/transcripts/repeated-offers.json` through the policy, at the two moments an offer can
/// reach it.
///
/// **During a launch** every offer, superseded ones included, is checked against the device's
/// decodable codecs. The transcripts' offers must all pass without a problem, and the negative
/// control proves `SdpObserved` is consumed at all: the same transcript's first video offer with
/// its codec rewritten to one this device cannot decode ends the launch at signaling.
///
/// **Mid-session** policy deliberately does not re-check a renegotiation (`check_offered_codecs`
/// returns once the stream has played: refusing it would end a live session on a codec list the
/// user has been watching), so a re-offer, even one naming an undecodable codec, leaves the
/// session playing, with no problem, no token minted, no DELETE and no engine stop.
#[test]
fn p06_020_repeated_offer_transcripts_through_the_policy() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let transcripts = offer_transcript::OfferTranscripts::load(&root);
    assert!(!transcripts.transcripts.is_empty());
    for transcript in &transcripts.transcripts {
        let name = &transcript.name;
        assert!(
            transcript.offers().any(|offer| offer.pc == "video"),
            "{name}: no video offer"
        );

        // --- during a launch ---------------------------------------------------------------
        let mut rig = Rig::signed_in(running_control());
        rig.player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        rig.launch();
        rig.tick(100);
        let mut now = 200u64;
        let mut observed = 0_usize;
        for offer in transcript.offers() {
            rig.media.emit([CandidateEvent::SdpObserved {
                peer: offer_peer(offer),
                role: SdpRole::HostOffer,
                signature: transcript_offer_signature(&transcripts, &root, offer),
            }]);
            rig.tick(now);
            now += 100;
            observed += 1;
            assert_eq!(
                rig.problem_kind(),
                None,
                "{name}: offer {} (superseded: {}) raised a problem",
                offer.id,
                transcript.superseded.contains(&offer.id)
            );
            assert!(!rig.phase().is_terminal(), "{name}: offer {}", offer.id);
        }
        assert!(observed >= 2, "{name}: nothing re-offered");
        assert_eq!(rig.phase(), PlaybackPhase::Signaling, "{name}");

        // Negative control: the same transcript, first video offer made undecodable.
        let mut control = Rig::signed_in(running_control());
        control
            .player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        control.launch();
        control.tick(100);
        let first_video = transcript
            .offers()
            .find(|offer| offer.pc == "video")
            .expect("a video offer");
        let mut undecodable = transcript_offer_signature(&transcripts, &root, first_video);
        for media in undecodable.media.iter_mut().filter(|m| m.kind == "video") {
            for codec in media.codecs.values_mut() {
                codec.name = "VP8".into();
            }
        }
        control.media.emit([CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: undecodable,
        }]);
        control.tick(200);
        let failure = launch_failure(&control)
            .unwrap_or_else(|| panic!("{name}: an undecodable offer must change the outcome"));
        assert_eq!(failure.stage, LaunchStage::Signaling, "{name}");
        assert!(control.phase().is_terminal(), "{name}");

        // --- mid-session -------------------------------------------------------------------
        let mut rig = Rig::signed_in(running_control());
        rig.player
            .dispatch(PlayerAction::ReportCapabilities(Box::new(capabilities())));
        rig.play();
        let (mints_at_play, stops_at_play) = {
            let log = rig.control.lock().unwrap();
            (log.mints, log.stops.len())
        };
        let mut now = 5_000u64;
        for offer in transcript.offers() {
            rig.media.emit([CandidateEvent::SdpObserved {
                peer: offer_peer(offer),
                role: SdpRole::HostOffer,
                signature: transcript_offer_signature(&transcripts, &root, offer),
            }]);
            now += 100;
            rig.tick(now);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{name}: {}", offer.id);
            assert_eq!(rig.problem_kind(), None, "{name}: {}", offer.id);
        }
        // A renegotiation naming an undecodable codec does not end a stream that has played.
        rig.media.emit([CandidateEvent::SdpObserved {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: video_signature("VP8"),
        }]);
        rig.tick(now + 100);
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "{name}");
        assert_eq!(rig.problem_kind(), None, "{name}");
        let log = rig.control.lock().unwrap();
        assert_eq!(log.mints, mints_at_play, "{name}");
        assert_eq!(log.stops.len(), stops_at_play, "{name}");
        drop(log);
        assert_eq!(
            rig.media
                .log
                .lock()
                .unwrap()
                .count(|c| matches!(c, CandidateCommand::Stop)),
            0,
            "{name}: a re-offer must not stop the engine"
        );
    }
}

// --- shutdown and teardown (Player::teardown) -------------------------------------------

/// A live session is sent `Stop`, its release goes out, and the teardown reports it settled.
#[test]
fn teardown_stops_a_live_session_and_releases_it() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut seen = Vec::new();
    let outcome =
        rig.player
            .teardown_within(Duration::from_secs(5), Duration::from_millis(1), |state| {
                seen.push(state.session.as_ref().map(|session| session.phase))
            });
    assert!(outcome.settled);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
    assert!(rig
        .media
        .log
        .lock()
        .unwrap()
        .commands
        .contains(&CandidateCommand::Stop));
    assert_eq!(seen.last(), Some(&Some(PlaybackPhase::Stopped)));
}

/// A failed `DELETE` leaves the release owed on a backoff measured on the shell's clock. A
/// closing shell no longer advances that clock, so the teardown must, or every retry finds its
/// backoff unexpired and sends nothing: two failures, then the third attempt releases it.
#[test]
fn teardown_resends_a_failed_release_until_the_server_lets_go() {
    let mut control = running_control();
    control.stop_failures = 2;
    let mut rig = Rig::signed_in(control);
    rig.play();
    let started = Instant::now();
    let outcome =
        rig.player
            .teardown_within(Duration::from_secs(5), Duration::from_millis(5), |_| {});
    assert!(outcome.settled, "released after two failures");
    assert_eq!(rig.control.lock().unwrap().stops.len(), 3);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A server that never lets go: the teardown stops at its deadline and says it did not settle,
/// rather than hanging the shell that is closing.
#[test]
fn teardown_gives_up_at_its_deadline() {
    let control = running_control().with_stop_reply(ControlFailure::other("down", true));
    let mut rig = Rig::signed_in(control);
    rig.play();
    let started = Instant::now();
    let outcome = rig.player.teardown_within(
        Duration::from_millis(400),
        Duration::from_millis(20),
        |_| {},
    );
    assert!(!outcome.settled);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(!rig.control.lock().unwrap().stops.is_empty());
}

// --- leaving the foreground (Player::release_within) ------------------------------------

/// `Stop` on a signed-in player with nothing to end is what a backgrounding app sends when a
/// launch might be in flight: it changes nothing visible, raises no problem, sends no request and
/// leaves no cancel behind to bite the next launch.
#[test]
fn stop_with_nothing_to_end_changes_nothing() {
    let mut rig = Rig::signed_in(running_control());
    let before = rig.player.state().clone();
    let after = rig.player.dispatch(PlayerAction::Stop);
    assert_eq!(after, before);
    assert!(after.problem.is_none());
    assert!(rig.control.lock().unwrap().stops.is_empty());
    assert!(
        !rig.player.cancellation().is_cancelled(),
        "a stale cancel is left set"
    );
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().launches.len(), 1);
}

/// A release that fails is re-sent inside the deadline until the host lets go, and the player
/// takes actions again afterwards (the app may come back), unlike `teardown`.
#[test]
fn release_within_resends_a_failed_release_and_leaves_the_player_open() {
    let mut control = running_control();
    control.stop_failures = 2;
    let mut rig = Rig::signed_in(control);
    rig.play();
    let hold = rig
        .player
        .release_within(Duration::from_secs(5), Duration::from_millis(5), |_| {});
    assert_eq!(hold, HostHold::Free);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 3);
    assert!(!rig.player.cancellation().is_shutting_down());
    rig.launch();
    assert_eq!(
        rig.control.lock().unwrap().launches.len(),
        2,
        "usable again"
    );
}

/// A server that never lets go: the deadline passes and the hold is reported as still `Held`,
/// not as released.
#[test]
fn release_within_reports_a_release_that_never_lands_as_held() {
    let control = running_control().with_stop_reply(ControlFailure::other("down", true));
    let mut rig = Rig::signed_in(control);
    rig.play();
    let started = Instant::now();
    let hold = rig.player.release_within(
        Duration::from_millis(400),
        Duration::from_millis(20),
        |_| {},
    );
    assert_eq!(hold, HostHold::Held);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!rig.control.lock().unwrap().stops.is_empty());
    assert!(!rig.player.cancellation().is_shutting_down());
}

/// A release that never gets an answer cannot hold the worker past the budget: each request is
/// bounded by the time left in it, so `release_within` returns at about its deadline, `Held`,
/// instead of waiting out the transport's own timeout (30 s) per attempt.
#[test]
fn release_within_bounds_a_hanging_release_by_the_budget() {
    let mut control = running_control();
    control.stop_hang = Some(Duration::from_secs(5));
    let limits = control.request_limits.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();
    let started = Instant::now();
    let hold = rig.player.release_within(
        Duration::from_millis(400),
        Duration::from_millis(20),
        |_| {},
    );
    assert_eq!(hold, HostHold::Held);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the budget was 400 ms and the call took {:?}",
        started.elapsed()
    );
    let limits = limits.lock().unwrap().clone();
    let set: Vec<Duration> = limits.iter().flatten().copied().collect();
    assert!(!set.is_empty(), "no request limit was set");
    assert!(
        set.iter().all(|limit| *limit <= Duration::from_millis(400)),
        "a request was given more than the budget: {set:?}"
    );
    assert_eq!(limits.last(), Some(&None), "the limit was left set");
}

/// An ended session that still owes its release is `Held`, not `Free`: a media failure ends the
/// session, the first `DELETE` fails, and the host still has it until a retry lands.
#[test]
fn host_hold_is_held_for_an_ended_session_that_still_owes_its_release() {
    let mut control = running_control();
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    rig.play();
    rig.media.emit([CandidateEvent::Failed {
        message: "the decoder died".into(),
        kind: FailureKind::Transport,
    }]);
    rig.tick(2_000);
    assert!(rig.phase().is_terminal(), "the failure ended the session");
    assert_eq!(
        rig.control.lock().unwrap().stops.len(),
        1,
        "one failed DELETE"
    );
    assert_eq!(
        rig.player.host_hold(),
        HostHold::Held,
        "an ended session whose release failed is still on the host"
    );
    let hold = rig
        .player
        .release_within(Duration::from_secs(5), Duration::from_millis(5), |_| {});
    assert_eq!(hold, HostHold::Free);
}

/// A release the version gate refuses will be refused again: core stops trying at once and the
/// hold is `Unconfirmed`, neither released nor still being retried.
#[test]
fn release_within_reports_a_refused_release_as_unconfirmed() {
    let control = running_control().with_stop_reply(client_too_old());
    let mut rig = Rig::signed_in(control);
    rig.play();
    let hold = rig
        .player
        .release_within(Duration::from_secs(5), Duration::from_millis(5), |_| {});
    assert_eq!(hold, HostHold::Unconfirmed);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1, "no retry");
}

/// Home during a launch in flight: the cancel lands while the request is out, the launch abandons
/// the session the server created, its first release fails, and `release_within` carries the
/// retry to the end instead of leaving it for a heartbeat that will not come.
#[test]
fn release_within_finishes_the_release_of_an_abandoned_launch() {
    let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
        session: record(ServerSessionState::Assigned),
        signaling: signaling(),
        webtransport: None,
    }));
    control.stop_failures = 1;
    let mut rig = Rig::signed_in(control);
    *rig.cancel_on_launch.lock().unwrap() = Some(rig.player.cancellation());
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().stops.len(), 1, "first attempt");
    assert_eq!(rig.player.host_hold(), HostHold::Held, "release owed");
    let hold = rig
        .player
        .release_within(Duration::from_secs(5), Duration::from_millis(5), |_| {});
    assert_eq!(hold, HostHold::Free);
    assert_eq!(rig.control.lock().unwrap().stops.len(), 2);
}

/// Once shutdown has begun, an action queued behind it never runs: not a launch (whose start
/// used to reset the cancel token and run in full), not a library load, not a surface.
#[test]
fn nothing_but_stop_runs_once_shutdown_has_begun() {
    let mut rig = Rig::signed_in(running_control());
    let token = rig.player.cancellation();
    token.begin_shutdown();
    rig.launch();
    rig.player
        .dispatch(PlayerAction::LoadLibrary { now_unix_ms: 0 });
    rig.player.dispatch(PlayerAction::Synchronize {
        now_monotonic_ms: 10_000,
        now_unix_ms: 0,
    });
    rig.player.attach_surface(NativeSurface::headless(640, 360));
    assert!(rig.control.lock().unwrap().launches.is_empty());
    assert!(rig.player.state().session.is_none());
    assert!(token.is_shutting_down() && token.is_cancelled());
    assert_eq!(rig.media.log.lock().unwrap().configures, 0);
    assert!(rig.player.teardown(|_| {}).settled);
}

/// A plain cancel is still cleared by the next launch (the FFI's behaviour is unchanged); a
/// shutdown is not.
#[test]
fn a_launch_clears_a_cancel_but_never_a_shutdown() {
    let mut rig = Rig::signed_in(running_control());
    let token = rig.player.cancellation();
    token.cancel();
    rig.launch();
    assert_eq!(rig.control.lock().unwrap().launches.len(), 1);
    assert!(!token.is_cancelled(), "a launch starts with a fresh token");

    let shut = quasar_client_core::player::CancellationToken::new();
    shut.begin_shutdown();
    shut.cancel();
    assert!(
        shut.is_shutting_down(),
        "a cancel does not downgrade a shutdown"
    );
}

// --- the input router over the real InputSink ------------------------------------------------

#[test]
fn the_input_router_drives_the_real_input_sink() {
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot, InputPlatform, RawInput};
    use quasar_client_core::input_capture::{EngageMode, InputRouter};
    use quasar_client_core::keymap::{MACOS_FLAG_CONTROL, MACOS_FLAG_OPTION, MACOS_FLAG_SHIFT};

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().set_active(false);
    let before = rig.media.log.lock().unwrap().sent_input().len();
    let key = |keycode, pressed, flags| RawInput::Key {
        platform: InputPlatform::Macos,
        keycode,
        pressed,
        repeat: false,
        flags,
    };

    let mut router = InputRouter::new(rig.player.input_sink(), EngageMode::DESKTOP);
    router.set_window_key(true);
    router.handle(key(0x00, true, 0)); // released: the UI's
    router.engage();
    assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    router.handle(key(0x00, true, 0)); // A down, to the host
    let now = Instant::now();
    router.gamepads(now, &[GamepadSnapshot::new(9)]); // announced at rest
    let mut pressed = GamepadSnapshot::new(9);
    pressed.set(GamepadButton::South, 1.0);
    router.gamepads(now + Duration::from_millis(10), &[pressed]);
    // ⌃⌥⇧Z: released, and the core's burst releases A and zeroes the pad.
    router.handle(key(
        0x06,
        true,
        MACOS_FLAG_CONTROL | MACOS_FLAG_OPTION | MACOS_FLAG_SHIFT,
    ));
    assert_eq!(router.capture_state(), CaptureState::Released);
    router.handle(key(0x00, false, 0)); // the UI's now

    let mut buttons = vec![0.0; STANDARD_GAMEPAD_BUTTONS];
    let zero_pad = InputEvent::gamepad_zero_state(0);
    let rest = zero_pad.clone();
    buttons[0] = 1.0;
    assert_eq!(
        sent_since(&rig, before),
        vec![
            InputEvent::Key {
                code: 30,
                pressed: true
            },
            rest,
            InputEvent::Gamepad {
                index: 0,
                buttons,
                axes: vec![0.0; STANDARD_GAMEPAD_AXES],
            },
            InputEvent::Key {
                code: 30,
                pressed: false
            },
            zero_pad,
        ]
    );
}

/// The `gp` messages the engine was given from `before` on, as the JSON on the wire.
fn gp_json_since(rig: &Rig, before: usize) -> Vec<serde_json::Value> {
    let log = rig.media.log.lock().unwrap();
    log.commands
        .iter()
        .filter_map(|command| match command {
            CandidateCommand::SendInput(payload) => Some(payload),
            _ => None,
        })
        .skip(before)
        .map(|payload| serde_json::from_slice(payload).expect("JSON"))
        .filter(|message: &serde_json::Value| message["t"] == "gp")
        .collect()
}

#[test]
fn controllers_go_on_the_wire_numbered_from_zero_and_never_above_three() {
    // Amendment 80: `gp.i` is the controller number, 0 to 3. The host drops the numbers it has no
    // pad for and Photon is not told how many it has, so every controller up to four is sent.
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};
    use quasar_client_core::input_capture::{EngageMode, InputRouter};
    use serde_json::json;

    let numbers = |messages: &[serde_json::Value]| -> Vec<u64> {
        messages.iter().map(|m| m["i"].as_u64().unwrap()).collect()
    };
    for (connected, expected) in [(1, 0..1), (2, 0..2), (4, 0..4), (5, 0..4)] {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        let mut router = InputRouter::new(rig.player.input_sink(), EngageMode::DESKTOP);
        router.set_window_key(true);
        router.sync();
        let before = rig.media.log.lock().unwrap().sent_input().len();
        let expected: Vec<u64> = expected.collect();
        let t = Instant::now();
        // Ids as sparse as a platform's.
        let mut pads: Vec<_> = (0..connected)
            .map(|n| GamepadSnapshot::new(100 + 7 * n))
            .collect();
        router.gamepads(t, &pads);
        assert_eq!(numbers(&gp_json_since(&rig, before)), expected, "at rest");
        let before = rig.media.log.lock().unwrap().sent_input().len();
        for pad in &mut pads {
            pad.set(GamepadButton::South, 1.0);
        }
        router.gamepads(t + Duration::from_millis(10), &pads);
        let sent = gp_json_since(&rig, before);
        assert_eq!(numbers(&sent), expected, "pressed");
        let mut buttons = vec![0.0; STANDARD_GAMEPAD_BUTTONS];
        buttons[0] = 1.0;
        for (message, i) in sent.iter().zip(&expected) {
            assert_eq!(
                *message,
                json!({ "t": "gp", "i": i, "buttons": buttons, "axes": [0.0, 0.0, 0.0, 0.0] })
            );
        }
    }
}

#[test]
fn a_controller_leaving_renumbers_the_held_survivor_on_the_wire() {
    // The erratum's order through the real sink: 1 rests, then the survivor's state as 0.
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};
    use quasar_client_core::input_capture::{EngageMode, InputRouter};
    use serde_json::json;

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut router = InputRouter::new(rig.player.input_sink(), EngageMode::DESKTOP);
    router.set_window_key(true);
    router.sync();
    let t = Instant::now();
    let first = GamepadSnapshot::new(1);
    let mut second = GamepadSnapshot::new(2);
    router.gamepads(t, &[first, second]);
    second.set(GamepadButton::East, 1.0);
    router.gamepads(t + Duration::from_millis(10), &[first, second]);
    let before = rig.media.log.lock().unwrap().sent_input().len();
    router.gamepads(t + Duration::from_millis(20), &[second]);
    let rest = vec![0.0; STANDARD_GAMEPAD_BUTTONS];
    let mut held = rest.clone();
    held[1] = 1.0;
    let axes = [0.0; STANDARD_GAMEPAD_AXES];
    assert_eq!(
        gp_json_since(&rig, before),
        vec![
            json!({ "t": "gp", "i": 1, "buttons": rest, "axes": axes }),
            json!({ "t": "gp", "i": 0, "buttons": held, "axes": axes }),
        ]
    );
}

fn macos_key(keycode: u32, pressed: bool) -> quasar_client_core::input::RawInput {
    quasar_client_core::input::RawInput::Key {
        platform: quasar_client_core::input::InputPlatform::Macos,
        keycode,
        pressed,
        repeat: false,
        flags: 0,
    }
}

#[test]
fn a_key_held_through_a_refused_release_and_a_reattach_is_released_by_its_key_up() {
    // PR #333 review: hold W (sent); the transport drops and the release burst is refused; the
    // session reattaches. The router used to forget W when the shell said "not playing", so the
    // physical key-up went to the UI and the host kept W down. The one record of what the host
    // holds is the sink's, and a release it holds is sent whatever the capture state.
    use quasar_client_core::input_capture::{Disposition, EngageMode, InputRouter};
    const VK_W: u32 = 0x0D;

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.player.capture_sink().set_active(false);
    let mut router = InputRouter::new(rig.player.input_sink(), EngageMode::DESKTOP);
    router.set_window_key(true);
    router.sync();
    assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    router.handle(macos_key(VK_W, true));

    *rig.media.fail_input.lock().unwrap() = true;
    let mut now = 1_000u64;
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    now += 100;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    router.sync();
    *rig.media.fail_input.lock().unwrap() = false;
    now += 10_000;
    rig.tick(now);
    rig.media.emit([CandidateEvent::Reattached]);
    now += 100;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    router.sync();
    assert_eq!(
        router.capture_state(),
        CaptureState::Released,
        "a reattach does not capture again"
    );

    let before = rig.media.log.lock().unwrap().sent_input().len();
    assert_eq!(
        router.handle(macos_key(VK_W, false)).disposition,
        Disposition::Swallow
    );
    assert_eq!(
        sent_since(&rig, before),
        vec![InputEvent::Key {
            code: 17,
            pressed: false
        }],
        "the host held W, so its release is sent"
    );
}

#[test]
fn a_pad_keeps_flowing_through_a_signaling_only_recovery() {
    // Core keeps input open while the picture keeps moving during a signaling recovery
    // (`background_media_active`); the shell used to say "not playing" there, wiping the pads
    // and stopping the poll for the whole recovery.
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};
    use quasar_client_core::input_capture::{EngageMode, InputRouter, GAMEPAD_MIN_INTERVAL};

    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut router = InputRouter::new(rig.player.input_sink(), EngageMode::DESKTOP);
    router.set_window_key(true);
    router.sync();
    let t = Instant::now();
    let at = |ms| t + Duration::from_millis(ms);
    let rest = GamepadSnapshot::new(9);
    let mut a = rest;
    a.set(GamepadButton::South, 1.0);
    let mut b = rest;
    b.set(GamepadButton::East, 1.0);
    router.gamepads(at(0), &[rest]);
    router.gamepads(at(10), &[a]);

    rig.media.emit_metrics([metric(
        MetricName::PresentIntervalMs,
        MeasurementSource::PresentationAdapter,
        0,
        16.7,
    )]);
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    assert!(
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .background_media_active
    );
    assert_eq!(
        router.poll_interval(),
        Some(GAMEPAD_MIN_INTERVAL),
        "the pad poll keeps running"
    );

    let before = rig.media.log.lock().unwrap().sent_input().len();
    // The drop's release burst zeroed the pad on the host, so the still-held A waits for rest.
    router.gamepads(at(20), &[a]);
    router.gamepads(at(30), &[rest]);
    router.gamepads(at(40), &[b]);
    assert_eq!(router.gamepad_index(9), Some(0), "the pad keeps its slot");
    let (buttons, axes) = b.wire_state();
    assert_eq!(
        sent_since(&rig, before),
        vec![InputEvent::Gamepad {
            index: 0,
            buttons,
            axes
        }],
        "forwarded while the session is still reattaching"
    );
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
}

/// U7: the loader's signals, each set by its own event and kept once set.
mod launch_progress {
    use super::*;
    use quasar_client_core::launch_outcome::LaunchOutcomeKind;
    use quasar_client_core::player::{
        LaunchProgress, LaunchWait, RecordLaunch, ServerFailure, APP_PRESENT_REVEAL_MAX,
    };

    fn progress(rig: &Rig) -> LaunchProgress {
        rig.player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .progress
            .clone()
    }

    #[test]
    fn each_signal_is_set_by_its_own_event_in_order() {
        let mut rig = Rig::signed_in(running_control());
        rig.launch();
        rig.tick(100);
        let start = progress(&rig);
        assert!(start.host_assigned && start.server_running, "{start:?}");
        assert!(!start.signaling_open && !start.peer_connected, "{start:?}");

        rig.media.emit([CandidateEvent::SignalingOpened]);
        rig.tick(200);
        assert!(progress(&rig).signaling_open);
        assert!(!progress(&rig).peer_connected);

        rig.media.emit([
            CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::HostOffer,
                signature: video_signature("H264"),
            },
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Audio,
            },
        ]);
        rig.tick(300);
        assert!(
            !progress(&rig).peer_connected,
            "only the video peer is the loader's step"
        );
        rig.media.emit([CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        }]);
        rig.tick(400);
        assert!(progress(&rig).peer_connected);
        assert!(!progress(&rig).first_frame);

        rig.media.emit([CandidateEvent::FirstFrame]);
        rig.tick(500);
        assert!(progress(&rig).first_frame);
        assert!(!progress(&rig).input_open);

        rig.media.emit([CandidateEvent::InputChannelReady {
            ordered: true,
            reliable: true,
        }]);
        rig.tick(600);
        let done = progress(&rig);
        assert!(done.input_open, "{done:?}");
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    #[test]
    fn a_paced_refusal_publishes_its_wait_and_the_resubmit_clears_it() {
        let mut rig = Rig::signed_in(
            FakeControl::new()
                .with_launch(Err(ControlFailure::NoHost {
                    retry_after_secs: Some(7),
                    refusal: LaunchRefusal::CapacityExhausted,
                    message: Some("full".into()),
                }))
                .with_launch(Ok(LaunchResult {
                    session: record(ServerSessionState::Running),
                    signaling: signaling(),
                    webtransport: None,
                })),
        );
        rig.tick(1_000);
        rig.launch();
        assert_eq!(
            progress(&rig).retry,
            Some(LaunchWait {
                kind: LaunchOutcomeKind::CapacityExhausted,
                delay_ms: 7_000,
                due_at_ms: 8_000,
                remaining_ms: 7_000,
                attempt: 1,
            })
        );
        rig.tick(8_000);
        assert_eq!(progress(&rig).retry, None, "the retry went");
    }

    #[test]
    fn a_booting_record_and_a_failed_one_reach_the_loader() {
        let booting = SessionRecord {
            launch: RecordLaunch {
                app_booting: true,
                shader_percent: Some(42),
                ..RecordLaunch::default()
            },
            ..record(ServerSessionState::Running)
        };
        let failed = SessionRecord {
            error_message: Some("the game crashed on start".into()),
            state_detail: Some("app_exited_early".into()),
            launch: RecordLaunch {
                failure_code: Some("app_exited_early".into()),
                app_log_tail: Some("line one\nline two".into()),
                ..RecordLaunch::default()
            },
            ..record(ServerSessionState::Failed)
        };
        let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
            session: record(ServerSessionState::Running),
            signaling: signaling(),
            webtransport: None,
        }));
        control.sessions.push_back(Ok(booting));
        control.sessions.push_back(Ok(failed));
        let mut rig = Rig::signed_in(control);
        rig.launch();
        rig.tick(100);
        let booted = progress(&rig);
        assert!(booted.app_booting, "{booted:?}");
        assert_eq!(booted.shader_percent, Some(42));
        rig.tick(200);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert_eq!(problem.message, "the game crashed on start");
        assert_eq!(
            problem.server_failure,
            Some(Box::new(ServerFailure {
                failure_code: Some("app_exited_early".into()),
                app_log_tail: Some("line one\nline two".into()),
                state_detail: Some("app_exited_early".into()),
            }))
        );
    }

    /// #484 §3.2: the reveal waits for the app, not the engine's first frame.
    mod app_presented {
        use super::*;

        fn booting() -> SessionRecord {
            SessionRecord {
                state_detail: Some("app booting".into()),
                launch: RecordLaunch {
                    app_booting: true,
                    ..RecordLaunch::default()
                },
                ..record(ServerSessionState::Running)
            }
        }

        fn presented() -> SessionRecord {
            SessionRecord {
                state_detail: Some("app presented".into()),
                ..record(ServerSessionState::Running)
            }
        }

        fn control(reads: Vec<SessionRecord>) -> FakeControl {
            let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
                session: booting(),
                signaling: signaling(),
                webtransport: None,
            }));
            control.sessions.extend(reads.into_iter().map(Ok));
            control
        }

        #[test]
        fn a_first_frame_while_the_app_boots_does_not_present_it() {
            let mut rig = Rig::signed_in(control(vec![booting(); 4]));
            rig.play();
            let now = progress(&rig);
            assert!(now.first_frame && now.app_booting, "{now:?}");
            assert!(!now.app_presented, "{now:?}");
        }

        #[test]
        fn app_presented_presents_and_stays_presented() {
            let mut reads = vec![booting(), presented()];
            reads.extend(vec![booting(); 4]);
            let mut rig = Rig::signed_in(control(reads));
            rig.play();
            assert!(!progress(&rig).app_presented);
            rig.tick(2_000);
            assert!(progress(&rig).app_presented, "{:?}", progress(&rig));
            rig.tick(3_000);
            let later = progress(&rig);
            assert!(
                later.app_booting,
                "the record says booting again: {later:?}"
            );
            assert!(
                later.app_presented,
                "but the reveal never walks back: {later:?}"
            );
        }

        #[test]
        fn a_running_session_that_never_says_booting_presents_on_its_first_tick() {
            // No app container, or an older agent (fail-open rule 1).
            let mut rig = Rig::signed_in(running_control());
            rig.launch();
            rig.tick(100);
            assert!(progress(&rig).app_presented, "{:?}", progress(&rig));
        }

        #[test]
        fn a_new_generation_reporting_running_before_booting_has_not_presented() {
            // A resume that lands mid-swap: `swapping`, then the new generation's plain
            // `running` (node-agent #749 emits it before that generation's `app booting`).
            let swapping = SessionRecord {
                state_detail: Some("swapping".into()),
                ..record(ServerSessionState::Running)
            };
            let plain = record(ServerSessionState::Running);
            let reads = vec![
                swapping.clone(),
                plain.clone(),
                booting(),
                plain.clone(),
                presented(),
                plain,
            ];
            let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
                session: swapping,
                signaling: signaling(),
                webtransport: None,
            }));
            control.sessions.extend(reads.into_iter().map(Ok));
            let mut rig = Rig::signed_in(control);
            rig.launch();
            for at in [100, 200, 300, 400] {
                rig.tick(at);
                assert!(
                    !progress(&rig).app_presented,
                    "at {at}: {:?}",
                    progress(&rig)
                );
            }
            rig.tick(500);
            assert!(progress(&rig).app_presented, "{:?}", progress(&rig));
        }

        fn swap_detail(detail: &str) -> SessionRecord {
            SessionRecord {
                state_detail: Some(detail.into()),
                ..record(ServerSessionState::Running)
            }
        }

        fn launch_on(first: SessionRecord, reads: Vec<SessionRecord>) -> Rig {
            let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
                session: first,
                signaling: signaling(),
                webtransport: None,
            }));
            control.sessions.extend(reads.into_iter().map(Ok));
            let mut rig = Rig::signed_in(control);
            rig.launch();
            rig
        }

        #[test]
        fn a_rolled_back_or_rejected_swap_presents_the_app_still_up() {
            for end in ["swap failed; rolled back: the app crashed", "swap rejected"] {
                let mut rig = launch_on(
                    swap_detail("swapping"),
                    vec![swap_detail("swapping"), swap_detail(end), swap_detail(end)],
                );
                rig.tick(100);
                assert!(!progress(&rig).app_presented, "{end}");
                rig.tick(200);
                assert!(progress(&rig).app_presented, "{end}: {:?}", progress(&rig));
            }
        }

        #[test]
        fn a_swap_that_boots_its_app_presents_on_swap_complete() {
            let mut rig = launch_on(
                swap_detail("swapping"),
                vec![
                    swap_detail("swapping"),
                    booting(),
                    swap_detail("swap complete"),
                ],
            );
            rig.tick(100);
            rig.tick(200);
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
            rig.tick(300);
            assert!(progress(&rig).app_presented, "{:?}", progress(&rig));
        }

        #[test]
        fn the_cap_counts_from_running_not_from_play() {
            // A long admission (the session not running for over the cap) is not the app's boot.
            let cap = APP_PRESENT_REVEAL_MAX.as_millis() as u64;
            let mut reads = vec![record(ServerSessionState::Starting); 3];
            reads.extend(vec![booting(); 4]);
            let mut rig = launch_on(record(ServerSessionState::Starting), reads);
            rig.tick(cap / 2);
            rig.tick(cap - 1);
            rig.tick(cap + 10);
            let first_running = cap + 1_000;
            rig.media.emit_playing();
            rig.tick(first_running);
            assert!(progress(&rig).server_running, "{:?}", progress(&rig));
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
            rig.tick(first_running + cap - 1);
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
            rig.tick(first_running + cap);
            assert!(
                progress(&rig).app_presented,
                "{:?} {:?}",
                rig.phase(),
                progress(&rig)
            );
        }

        #[test]
        fn a_session_not_yet_running_has_not_presented() {
            let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
                session: record(ServerSessionState::Starting),
                signaling: signaling(),
                webtransport: None,
            }));
            control.sessions.extend(
                [ServerSessionState::Assigned, ServerSessionState::Starting].map(|s| Ok(record(s))),
            );
            let mut rig = Rig::signed_in(control);
            rig.launch();
            rig.tick(100);
            rig.tick(200);
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
        }

        #[test]
        fn an_app_that_never_presents_is_revealed_at_the_cap() {
            let cap = APP_PRESENT_REVEAL_MAX.as_millis() as u64;
            let mut rig = Rig::signed_in(control(vec![booting(); 8]));
            rig.play();
            rig.tick(cap - 1);
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
            rig.tick(cap);
            assert!(progress(&rig).app_presented, "{:?}", progress(&rig));
        }
    }
}

// --- client trace events (ST-01, Phase 2 telemetry parity) ------------------------------------

fn trace_types(rig: &Rig) -> Vec<String> {
    rig.control
        .lock()
        .unwrap()
        .trace_posts
        .iter()
        .flatten()
        .map(|event| event.kind.to_string())
        .collect()
}

#[test]
fn trace_events_are_posted_on_the_stats_cadence_and_flushed_at_stop() {
    use quasar_client_core::player::PresentationContext;
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    // The video peer connected during `play`: queued, not yet posted.
    assert!(rig.control.lock().unwrap().trace_posts.is_empty());

    rig.media.emit_metrics(vec![
        metric(
            MetricName::JitterTargetMs,
            MeasurementSource::CandidateInternal,
            1_100,
            40.0,
        ),
        metric(
            MetricName::FreezeCount,
            MeasurementSource::PresentationAdapter,
            1_100,
            0.0,
        ),
    ]);
    rig.tick(1_500);
    rig.media.emit_metrics(vec![
        metric(
            MetricName::JitterTargetMs,
            MeasurementSource::CandidateInternal,
            2_100,
            60.0,
        ),
        metric(
            MetricName::FreezeCount,
            MeasurementSource::PresentationAdapter,
            2_100,
            1.0,
        ),
    ]);
    rig.tick(2_500);
    rig.player
        .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
            hidden: true,
            display_refresh_hz: Some(120.0),
        }));
    rig.tick(3_000);
    assert!(
        rig.control.lock().unwrap().trace_posts.is_empty(),
        "nothing is posted before the 5 s cadence"
    );

    rig.tick(6_100);
    let posts = rig.control.lock().unwrap().trace_posts.len();
    assert_eq!(posts, 1, "one post once the oldest event is 5 s old");
    assert_eq!(
        trace_types(&rig),
        vec![
            "webrtc.state_changed",
            "client.freeze_detected",
            "playout.changed",
            "client.visibility_changed",
        ]
    );
    {
        let log = rig.control.lock().unwrap();
        let events = &log.trace_posts[0];
        assert_eq!(events[2].payload["reason"], serde_json::json!("degrade"));
        assert_eq!(events[3].payload["hidden"], serde_json::json!(true));
        // The automatic samples after the change say hidden, with the display's rate.
        let last = log.health_samples.last().expect("samples were posted");
        assert!(last.inputs.is_hidden);
        assert_eq!(last.telemetry.display_refresh_hz, Some(120.0));
    }

    // Visible again, then Stop: the tail goes out with the forced flush, not 5 s later.
    rig.player
        .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
            hidden: false,
            display_refresh_hz: Some(120.0),
        }));
    rig.player.dispatch(PlayerAction::Stop);
    rig.tick(6_200);
    let types = trace_types(&rig);
    // The tail: visible again, then the peer connection closed at the stop (recorded before the
    // forced flush, since the engine's own `Stopped` is drained after it).
    assert_eq!(
        types[types.len() - 2..],
        ["client.visibility_changed", "webrtc.state_changed"]
    );
    let log = rig.control.lock().unwrap();
    assert_eq!(log.trace_posts.len(), 2);
    let closed = log.trace_posts[1].last().unwrap();
    assert_eq!(closed.payload["to"], serde_json::json!("closed"));
    assert_eq!(closed.payload["from"], serde_json::json!("connected"));
}

#[test]
fn no_trace_event_is_queued_without_a_session() {
    use quasar_client_core::player::PresentationContext;
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
            hidden: true,
            display_refresh_hz: None,
        }));
    rig.tick(10_000);
    // The launch that follows starts with the shell's last word (hidden) and reports no change.
    rig.play();
    rig.tick(20_000);
    assert_eq!(trace_types(&rig), vec!["webrtc.state_changed"]);
}

// --- bench mode (Phase 2) ----------------------------------------------------------------------

#[test]
fn a_bench_tap_reaches_the_engine_and_its_windows_become_trace_events() {
    use quasar_client_core::bench::BenchTap;
    let mut rig = Rig::signed_in(running_control());
    let tap = BenchTap::new();
    // Set before the session: the engine is told when it is configured.
    rig.player
        .dispatch(PlayerAction::SetBenchTap(Some(tap.clone())));
    rig.play();
    {
        let log = rig.media.log.lock().unwrap();
        assert_eq!(
            log.count(|c| matches!(c, CandidateCommand::SetBenchTap(Some(t)) if *t == tap)),
            1
        );
    }
    // Two closed seconds in the meter (an engine feeding frames would close them).
    tap.with(|meter| {
        meter.advance(10_000.0);
        meter.advance(12_100.0);
    });
    rig.media.emit_metrics(clock_metrics(1_500, 4.0, 1.0));
    rig.tick(2_000);
    // The player handed the tap the clock offset.
    assert_eq!(tap.report().offset_ms, Some(4.0));
    rig.tick(7_100);
    let windows: Vec<serde_json::Value> = rig
        .control
        .lock()
        .unwrap()
        .trace_posts
        .iter()
        .flatten()
        .filter(|event| event.kind.to_string() == "bench.window")
        .map(|event| serde_json::Value::Object(event.payload.clone()))
        .collect();
    assert_eq!(windows.len(), 2, "{windows:?}");
    assert_eq!(windows[0]["t_start_ms"], serde_json::json!(10_000.0));
    assert_eq!(windows[0]["n"], serde_json::json!(0));

    // Off: the engine is told.
    rig.player.dispatch(PlayerAction::SetBenchTap(None));
    let log = rig.media.log.lock().unwrap();
    assert_eq!(
        log.count(|c| matches!(c, CandidateCommand::SetBenchTap(None))),
        1
    );
}

#[test]
fn a_playing_session_posts_its_stats_every_five_seconds() {
    // The web client posts on a 5 s interval. Counting each batch from its first sample put a
    // second's gap between batches (a post every ~6 s); counted from the last post, it is 5.
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut posted_at = Vec::new();
    let mut seen = rig.control.lock().unwrap().health_batches.len();
    for now in (1_500..=21_000).step_by(500) {
        rig.tick(now);
        let batches = rig.control.lock().unwrap().health_batches.len();
        if batches > seen {
            posted_at.push(now);
            seen = batches;
        }
    }
    let gaps: Vec<u64> = posted_at.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(gaps.len() >= 2, "{posted_at:?}");
    assert!(
        gaps.iter().all(|gap| *gap == 5_000),
        "posts at {posted_at:?}"
    );
}

#[test]
fn trace_events_go_out_on_the_stats_tick() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut ticks_with_stats = Vec::new();
    let mut ticks_with_traces = Vec::new();
    let (mut stats, mut traces) = (0, 0);
    for now in (1_500..=12_000).step_by(500) {
        rig.tick(now);
        let log = rig.control.lock().unwrap();
        if log.health_batches.len() > stats {
            stats = log.health_batches.len();
            ticks_with_stats.push(now);
        }
        if log.trace_posts.len() > traces {
            traces = log.trace_posts.len();
            ticks_with_traces.push(now);
        }
    }
    assert!(!ticks_with_traces.is_empty());
    for tick in &ticks_with_traces {
        assert!(
            ticks_with_stats.contains(tick),
            "traces {ticks_with_traces:?} stats {ticks_with_stats:?}"
        );
    }
}

#[test]
fn the_queued_samples_stay_bounded_while_the_stats_endpoint_backs_off() {
    let mut rig = Rig::signed_in(
        running_control().with_health_failures(1, ControlFailure::other("server error", true)),
    );
    rig.play();
    // The 64th fills a request and fails: the endpoint backs off, and the rest queue behind it.
    for _ in 0..400 {
        rig.player.dispatch(PlayerAction::ReportHealth {
            observed_at_unix_ms: 1,
            inputs: HealthInputs::default(),
            telemetry: StreamTelemetry::default(),
        });
    }
    rig.tick(20_000);
    let log = rig.control.lock().unwrap();
    assert_eq!(
        log.health_batches.iter().max(),
        Some(&128),
        "never more than two requests' worth held: {:?}",
        log.health_batches
    );
}

/// The web client's `holdAudio`: a hold asked for before anything is attached is kept, said to the
/// engine the moment it attaches, and published only once the engine has been told; a release
/// goes straight through.
#[test]
fn a_held_stream_audio_reaches_every_engine_attached_while_it_lasts() {
    let mut rig = Rig::signed_in(running_control());
    let held = |rig: &Rig| {
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::HoldStreamAudio(true)))
    };
    // Held at Play, before the engine exists: nothing to tell yet.
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: true });
    assert_eq!(held(&rig), 0);
    assert!(!rig.player.state().stream_audio_held);

    rig.play();
    assert_eq!(held(&rig), 1, "the attach must say the hold");
    assert!(rig.player.state().stream_audio_held);

    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: false });
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::HoldStreamAudio(false))),
        1
    );
    assert!(!rig.player.state().stream_audio_held);
}

fn holds(rig: &Rig, held: bool) -> usize {
    rig.media
        .log
        .lock()
        .unwrap()
        .count(|c| matches!(c, CandidateCommand::HoldStreamAudio(h) if *h == held))
}

/// Review (PR #380): a release the engine refuses is said again on the next heartbeat, so the
/// sound can never stay silent; the state says held until a release is accepted.
#[test]
fn a_refused_release_is_said_again_until_the_engine_takes_it() {
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: true });
    rig.play();
    assert!(rig.player.state().stream_audio_held);
    *rig.media.hold_failures.lock().unwrap() = 2;
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: false });
    assert_eq!(holds(&rig, false), 0, "refused");
    assert!(
        rig.player.state().stream_audio_held,
        "still held as far as anyone knows"
    );
    rig.tick(1_500);
    assert_eq!(holds(&rig, false), 0, "refused again");
    rig.tick(2_000);
    assert_eq!(holds(&rig, false), 1, "the heartbeat said it again");
    assert!(!rig.player.state().stream_audio_held);
    rig.tick(2_500);
    assert_eq!(holds(&rig, false), 1, "once accepted, not again");
}

/// A release asked for with nothing attached is kept and said at the attach, a release too.
#[test]
fn a_release_while_detached_is_said_at_the_attach() {
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: true });
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: false });
    assert_eq!(
        holds(&rig, true) + holds(&rig, false),
        0,
        "nothing attached"
    );
    rig.play();
    assert_eq!(holds(&rig, false), 1, "the attach says the release");
    assert_eq!(holds(&rig, true), 0);
    assert!(!rig.player.state().stream_audio_held);
}

/// A re-attached engine (a full drop's recovery) is told the hold again whatever it is: a
/// release reaches an engine that may still hold what it was told before the drop.
#[test]
fn a_reattach_says_the_hold_again_a_release_included() {
    let mut rig = Rig::signed_in(running_control());
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: true });
    rig.play();
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: false });
    let released = holds(&rig, false);
    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(2_000);
    rig.tick(2_600);
    assert_eq!(
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Reattach { .. })),
        1
    );
    assert_eq!(
        holds(&rig, false),
        released + 1,
        "the reattach says the release"
    );
    assert!(!rig.player.state().stream_audio_held);
    // Held over a drop: the reattach says the hold.
    rig.player
        .dispatch(PlayerAction::HoldStreamAudio { held: true });
    let held = holds(&rig, true);
    rig.media.emit_playing();
    rig.tick(4_000);
    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(6_000);
    rig.tick(9_000);
    assert!(
        holds(&rig, true) > held,
        "the second reattach says the hold"
    );
}

/// Amendment 108: a server that serves the lifecycle typed drives the reveal, the end and the swap
/// from those fields, never from `state_detail` or the client's own reveal clock.
mod typed_lifecycle {
    use super::*;
    use quasar_client_core::player::lifecycle::{
        Budgets, LastSwap, LaunchPhase, Reconnectable, RevealReason, SwapOutcome,
    };
    use quasar_client_core::player::{
        LaunchProgress, RecordLaunch, SessionLifecycle, SwapRefusal, APP_PRESENT_REVEAL_MAX,
    };

    fn progress(rig: &Rig) -> LaunchProgress {
        rig.player
            .state()
            .session
            .as_ref()
            .expect("a session")
            .progress
            .clone()
    }

    fn lifecycle(revision: u64, phase: Option<LaunchPhase>) -> SessionLifecycle {
        let ready = phase == Some(LaunchPhase::Ready);
        SessionLifecycle {
            revision,
            generation: 1,
            last_swap: None,
            launch_phase: phase,
            ready_to_reveal: ready,
            reveal_reason: ready.then_some(RevealReason::AppDrawn),
            needs_user: None,
            end_reason: None,
            failure_code: None,
            reconnectable: Reconnectable {
                signaling: true,
                transport: false,
            },
            budgets: Budgets::default(),
        }
    }

    fn typed(state: ServerSessionState, lifecycle: SessionLifecycle) -> SessionRecord {
        SessionRecord {
            launch: RecordLaunch {
                app_booting: lifecycle.launch_phase == Some(LaunchPhase::Booting),
                lifecycle: Some(lifecycle),
                ..RecordLaunch::default()
            },
            ..record(state)
        }
    }

    fn booting(revision: u64) -> SessionRecord {
        typed(
            ServerSessionState::Running,
            lifecycle(revision, Some(LaunchPhase::Booting)),
        )
    }

    fn ready(revision: u64) -> SessionRecord {
        typed(
            ServerSessionState::Running,
            lifecycle(revision, Some(LaunchPhase::Ready)),
        )
    }

    fn launch_on(first: SessionRecord, reads: Vec<SessionRecord>) -> Rig {
        let mut control = FakeControl::new().with_launch(Ok(LaunchResult {
            session: first,
            signaling: signaling(),
            webtransport: None,
        }));
        control.sessions.extend(reads.into_iter().map(Ok));
        let mut rig = Rig::signed_in(control);
        rig.launch();
        rig
    }

    #[test]
    fn the_reveal_is_the_servers_and_the_client_keeps_no_cap() {
        let cap = APP_PRESENT_REVEAL_MAX.as_millis() as u64;
        let mut reads: Vec<_> = (2..=6).map(booting).collect();
        reads.push(ready(7));
        let mut rig = launch_on(booting(1), reads);
        rig.media.emit_playing();
        rig.tick(100);
        assert!(progress(&rig).app_booting);
        // Well past the legacy cap: an older server's client would reveal here on its own clock.
        for (step, at) in [cap, cap * 2, cap * 3, cap * 4].into_iter().enumerate() {
            rig.tick(at);
            assert!(
                !progress(&rig).app_presented,
                "read {step} at {at} ms: {:?}",
                progress(&rig)
            );
        }
        rig.tick(cap * 5);
        let revealed = progress(&rig);
        assert!(
            revealed.app_presented && !revealed.app_booting,
            "{revealed:?}"
        );
    }

    /// #240: a control plane before 0.6.9 serves `reveal_cap_s: 0` for a host whose Steam reveal cap
    /// is off. The launch proceeds, the loader times the app's boot on its own clock, and the
    /// reveal stays the server's.
    #[test]
    fn a_launch_on_a_host_with_the_reveal_cap_off_proceeds_on_the_clients_own_clock() {
        use quasar_client_core::api::LaunchResponse;
        use quasar_client_core::session_view::loader;

        let launch: LaunchResponse = serde_json::from_str(include_str!(
            "../../fixtures/session-lifecycle/launch-response-reveal-cap-off.json"
        ))
        .expect("the launch response decodes");
        let assigned = SessionLifecycle::from_wire(&launch.session).expect("a typed record");
        let at = |revision, phase| SessionLifecycle {
            budgets: assigned.budgets,
            ..lifecycle(revision, Some(phase))
        };
        let boot = |revision| {
            typed(
                ServerSessionState::Running,
                at(revision, LaunchPhase::Booting),
            )
        };
        let mut reads: Vec<_> = (2..=4).map(boot).collect();
        reads.push(typed(
            ServerSessionState::Running,
            at(5, LaunchPhase::Ready),
        ));
        let mut rig = launch_on(typed(ServerSessionState::Assigned, assigned.clone()), reads);
        rig.media.emit_playing();
        let cap = APP_PRESENT_REVEAL_MAX.as_millis() as u64;
        for at in [100, cap, cap * 2] {
            rig.tick(at);
            let waiting = progress(&rig);
            assert!(
                waiting.app_booting && !waiting.app_presented,
                "at {at} ms: {waiting:?}"
            );
            let budgets = waiting.lifecycle.expect("typed").budgets;
            assert_eq!(budgets, Budgets::default());
            assert_eq!(
                loader::LaunchPhase::App.stall_budget_ms(Some(&budgets)),
                loader::LaunchPhase::App.stall_ms(),
                "no cap from the server: the loader's own budget"
            );
        }
        rig.tick(cap * 3);
        let revealed = progress(&rig);
        assert!(
            revealed.app_presented && !revealed.app_booting,
            "{revealed:?}"
        );
    }

    #[test]
    fn detail_prose_is_not_read_on_a_typed_record() {
        // `app presented` in the prose of a record whose server has not revealed: no reveal.
        let prose = |revision| SessionRecord {
            state_detail: Some("app presented".into()),
            ..booting(revision)
        };
        let mut rig = launch_on(prose(1), (2..=5).map(prose).collect());
        for at in [100, 200, 300] {
            rig.tick(at);
            assert!(!progress(&rig).app_presented, "{:?}", progress(&rig));
        }
    }

    #[test]
    fn a_record_with_a_lower_revision_is_dropped() {
        let mut rig = launch_on(ready(5), vec![booting(4), booting(3), booting(6)]);
        rig.tick(100);
        let after_stale = progress(&rig);
        assert!(after_stale.app_presented, "{after_stale:?}");
        assert!(!after_stale.app_booting, "revision 4 must not apply over 5");
        assert_eq!(after_stale.lifecycle.as_ref().map(|l| l.revision), Some(5));
        rig.tick(200);
        assert_eq!(progress(&rig).lifecycle.map(|l| l.revision), Some(5));
        rig.tick(300);
        let newer = progress(&rig);
        assert_eq!(newer.lifecycle.as_ref().map(|l| l.revision), Some(6));
        assert!(newer.app_booting, "a higher revision applies: {newer:?}");
    }

    #[test]
    fn a_host_lost_end_reason_is_the_host_lost_card() {
        let mut failed = lifecycle(3, None);
        failed.end_reason = Some(SessionEndReason::HostLost);
        let failed = SessionRecord {
            error_message: Some("the host went away".into()),
            ..typed(ServerSessionState::Failed, failed)
        };
        let mut rig = launch_on(ready(1), vec![ready(2), failed]);
        rig.tick(100);
        rig.tick(200);
        assert_eq!(rig.problem_kind(), Some(ProblemKind::HostLost));
    }

    fn app_exited(revision: u64, failure_code: Option<&str>) -> SessionRecord {
        let mut ended = lifecycle(revision, None);
        ended.end_reason = Some(SessionEndReason::AppExited);
        let mut record = SessionRecord {
            error_message: Some("app exited with code 124".into()),
            end_reason: Some(SessionEndReason::AppExited),
            ..typed(ServerSessionState::Failed, ended)
        };
        record.launch.failure_code = failure_code.map(str::to_owned);
        record
    }

    #[test]
    fn a_game_that_closes_after_it_played_ends_without_a_problem() {
        // #35: the server fails the session with `end_reason: app_exited` when the app exits by
        // itself; after it played, that is the game's end (ACC-129), not a failure card.
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(ready(1)));
        control
            .sessions
            .extend((2..=12).map(|r| Ok(app_exited(r, None))));
        let mut rig = Rig::signed_in(control);
        rig.play();
        poll_from(&mut rig, 2_000, 4);
        assert_eq!(rig.problem_kind(), None);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::AppExited)
        );
    }

    #[test]
    fn an_app_that_exits_before_any_video_is_still_a_launch_failure() {
        let mut rig = launch_on(
            booting(1),
            vec![booting(2), app_exited(3, Some("app_exited_early"))],
        );
        rig.tick(100);
        rig.tick(200);
        assert_eq!(rig.problem_kind(), Some(ProblemKind::Control));
    }

    fn failed_with_reason(
        revision: u64,
        reason: Option<SessionEndReason>,
        message: &str,
    ) -> SessionRecord {
        let mut ended = lifecycle(revision, None);
        ended.end_reason = reason;
        SessionRecord {
            error_message: Some(message.into()),
            end_reason: reason,
            ..typed(ServerSessionState::Failed, ended)
        }
    }

    fn stopping_with_reason(revision: u64, reason: SessionEndReason) -> SessionRecord {
        let mut ending = lifecycle(revision, None);
        ending.end_reason = Some(reason);
        SessionRecord {
            end_reason: Some(reason),
            state_detail: Some("tearing down".into()),
            ..typed(ServerSessionState::Stopping, ending)
        }
    }

    /// A session whose record says `stopping`, one heartbeat before the engine is taken down.
    fn stopping_with_the_engine_up(control: FakeControl) -> Rig {
        let mut control = control;
        control.sessions.clear();
        control.sessions.push_back(Ok(ready(1)));
        control
            .sessions
            .push_back(Ok(stopping_with_reason(2, SessionEndReason::IdleTimeout)));
        let mut rig = Rig::signed_in(control);
        rig.play();
        // A sample the session has not posted yet when it ends.
        rig.media.emit_metrics(vec![metric(
            MetricName::JitterTargetMs,
            MeasurementSource::CandidateInternal,
            1_900,
            40.0,
        )]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);
        assert_eq!(engine_stops(&rig), 0, "the engine is still up");
        rig
    }

    fn engine_stops(rig: &Rig) -> usize {
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::Stop))
    }

    /// The server's record says `stopping`, and the person signs out before the next heartbeat
    /// has taken the engine down. The sign-out does that itself: the engine is stopped, the
    /// session's last health samples and trace events are sent, then the release, then the
    /// revoke, in that order.
    #[test]
    fn a_sign_out_right_after_a_stopping_record_ends_the_engine_and_sends_what_is_owed_in_order() {
        let mut rig = stopping_with_the_engine_up(running_control());
        let traces = rig.control.lock().unwrap().trace_posts.len();
        let samples = rig.control.lock().unwrap().health_samples.len();

        let state = rig.player.dispatch(PlayerAction::SignOut);

        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert!(state.session.is_none());
        assert_eq!(engine_stops(&rig), 1, "the engine was stopped");
        {
            let log = rig.control.lock().unwrap();
            assert!(log.trace_posts.len() > traces, "the last trace events");
            assert!(
                log.health_samples.len() > samples,
                "the last health samples"
            );
            assert_eq!(log.stops.len(), 1, "one DELETE");
            assert_eq!(log.sign_outs, 1);
            let at = |what| log.calls.iter().rposition(|call| *call == what);
            assert!(at("trace").is_some(), "{:?}", log.calls);
            assert!(at("health").is_some(), "{:?}", log.calls);
            assert!(at("health") < at("trace"), "{:?}", log.calls);
            assert!(at("trace") < at("stop"), "{:?}", log.calls);
            assert!(at("stop") < at("sign_out"), "{:?}", log.calls);
        }
        assert!(
            rig.player.check_invariants().is_empty(),
            "{:?}",
            rig.player.check_invariants()
        );
        // The engine is not stopped a second time, and nothing more is sent for that session.
        for now in (2_500..=6_000).step_by(500) {
            rig.tick(now);
        }
        assert_eq!(engine_stops(&rig), 1);
        assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
    }

    /// The same, and the server's version gate refuses the release (`426`): the person is signed
    /// out all the same, the release is not tried again, and no session is said to be left
    /// behind; what can be done about it is to update.
    #[test]
    fn a_sign_out_right_after_a_stopping_record_whose_release_is_gated_still_signs_out() {
        let mut rig =
            stopping_with_the_engine_up(running_control().with_stop_reply(client_too_old()));

        let state = rig.player.dispatch(PlayerAction::SignOut);

        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert!(state.session.is_none());
        assert_eq!(engine_stops(&rig), 1);
        assert_eq!(rig.control.lock().unwrap().sign_outs, 1);
        assert_eq!(rig.control.lock().unwrap().stops.len(), 1, "one DELETE");
        let message = state
            .problem
            .map(|problem| problem.message)
            .unwrap_or_default();
        assert!(
            !message.contains("may still hold") && !message.contains("attempts"),
            "a gated release is no leak report: {message}"
        );
        assert!(rig.player.check_invariants().is_empty());
        for now in (2_500..=6_000).step_by(500) {
            rig.tick(now);
        }
        assert_eq!(
            rig.control.lock().unwrap().stops.len(),
            1,
            "no second DELETE"
        );
    }

    /// The engine refuses to stop at the sign-out: the person is told nothing of it, and the log
    /// says once what kind of failure it was, without the engine's text.
    #[test]
    fn an_engine_that_will_not_stop_at_a_sign_out_is_in_the_log_by_kind() {
        let mut rig = stopping_with_the_engine_up(running_control());
        *rig.media.stop_failures.lock().unwrap() = 100;

        let state = rig.player.dispatch(PlayerAction::SignOut);

        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert_eq!(state.problem, None);
        let log = the_log(&mut rig);
        let about_the_stop = log.iter().filter(|line| line.contains("engine stop"));
        assert_eq!(
            about_the_stop.collect::<Vec<_>>(),
            ["engine stop failed: media error"],
            "{log:?}"
        );
        assert!(
            !log.iter().any(|line| line.contains("stop refused")),
            "the engine's own text: {log:?}"
        );
    }

    fn diagnostics_logs_contain(rig: &mut Rig, needle: &str) -> bool {
        rig.player.dispatch(PlayerAction::BuildDiagnostics);
        let bundle = rig.player.diagnostics().expect("diagnostics bundle");
        let json: serde_json::Value =
            serde_json::from_str(&bundle.json).expect("valid diagnostics json");
        json["engine_log"]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["line"].as_str())
            .any(|line| line.contains(needle))
    }

    /// The diagnostics log says that the server failed the record, with the end reason as a value
    /// and the length of the server's message, which is not in the bundle.
    fn the_end_is_logged_without_the_servers_words(rig: &mut Rig, reason: &str) {
        let line = format!(
            "server ended played session as failed (end_reason={reason}): no failure code, \
             a message of 20 characters"
        );
        assert!(diagnostics_logs_contain(rig, &line), "{line}");
        let bundle = rig.player.diagnostics().expect("diagnostics bundle");
        assert!(!bundle.json.contains("transport lost"), "{}", bundle.json);
    }

    #[test]
    fn a_played_session_ended_by_idle_timeout_failed_record_stops_without_a_problem() {
        // #144: when the host's idle deadline ends a played session whose transport dropped, the
        // server's terminal record is `failed` with `end_reason: idle_timeout` and an
        // `error_message` ("idle: transport lost"). That is a clean end with no problem card. The
        // app's own log has the server's words, and the diagnostics that a record failed and why.
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(ready(1)));
        control.sessions.extend((2..=6).map(|r| {
            Ok(failed_with_reason(
                r,
                Some(SessionEndReason::IdleTimeout),
                "idle: transport lost",
            ))
        }));
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig.media.emit([CandidateEvent::Disconnected]);
        poll_from(&mut rig, 2_000, 4);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(
            rig.player.state().problem.is_none(),
            "no problem card: {:?}",
            rig.player.state().problem
        );
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );
        the_end_is_logged_without_the_servers_words(&mut rig, "IdleTimeout");
    }

    #[test]
    fn a_played_session_ended_by_client_disconnected_failed_record_stops_without_a_problem() {
        // #144: `client_disconnected` on a played session's `failed` record behaves the same way,
        // including when the end reason arrives only in `launch.lifecycle.end_reason`.
        let mut ended = lifecycle(2, None);
        ended.end_reason = Some(SessionEndReason::ClientDisconnected);
        let failed = SessionRecord {
            error_message: Some("idle: transport lost".into()),
            end_reason: None,
            ..typed(ServerSessionState::Failed, ended)
        };
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(ready(1)));
        control.sessions.push_back(Ok(failed));
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(
            rig.player.state().problem.is_none(),
            "no problem card: {:?}",
            rig.player.state().problem
        );
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::ClientDisconnected)
        );
        the_end_is_logged_without_the_servers_words(&mut rig, "ClientDisconnected");
    }

    #[test]
    fn a_played_session_stopping_with_idle_timeout_then_failed_stops_without_a_problem() {
        // #144: when the client sees `stopping` (`end_reason: idle_timeout`, `state_detail:
        // "tearing down"`) before the terminal `failed` record, it also ends `Stopped` with
        // `idle_timeout` and no problem; and when `bye` triggers an end-reason wait that reads
        // `failed` (`idle_timeout`), it adopts `idle_timeout` too.
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(ready(1)));
        control
            .sessions
            .push_back(Ok(stopping_with_reason(2, SessionEndReason::IdleTimeout)));
        control.sessions.push_back(Ok(failed_with_reason(
            3,
            Some(SessionEndReason::IdleTimeout),
            "idle: transport lost",
        )));
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopping);
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );
        rig.tick(3_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(rig.player.state().problem.is_none());
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );

        // `bye` (`CloseCode::Normal`) waiting for the end reason reads `failed` (`idle_timeout`).
        // With no 202 body on the release, the reason can come only from that `failed` read.
        let control = FakeControl {
            stop_body: Some(None),
            ..running_control()
        };
        let armed = control.armed.clone();
        let mut rig = Rig::signed_in(control);
        rig.play();
        armed.lock().unwrap().session_reads = [
            Ok(ready(1)),
            Ok(failed_with_reason(
                2,
                Some(SessionEndReason::IdleTimeout),
                "idle: transport lost",
            )),
        ]
        .into();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        rig.tick(2_000);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert!(rig.player.state().problem.is_none());
        assert_eq!(
            rig.player.state().session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );
    }

    #[test]
    fn a_never_played_session_failed_with_idle_timeout_stays_a_launch_failure() {
        // #144: if the session never played, an idle-timeout or client-disconnected `failed`
        // record ("idle: transport never established") stays a launch failure with its card.
        for reason in [
            SessionEndReason::IdleTimeout,
            SessionEndReason::ClientDisconnected,
        ] {
            let mut rig = launch_on(
                booting(1),
                vec![
                    booting(2),
                    failed_with_reason(3, Some(reason), "idle: transport never established"),
                ],
            );
            rig.tick(100);
            rig.tick(200);
            assert_eq!(rig.phase(), PlaybackPhase::Failed, "{reason:?}");
            let problem = rig.player.state().problem.clone().expect("a failure card");
            assert_eq!(problem.kind, ProblemKind::Control, "{reason:?}");
            assert_eq!(
                problem.message, "idle: transport never established",
                "{reason:?}"
            );
            assert!(problem.retryable, "{reason:?}");
        }
    }

    #[test]
    fn a_played_session_failed_for_other_reasons_stays_a_failure() {
        // #144 regression guards: `host_lost`, `launch_failed`, and a `failed` record with no end
        // reason all remain failures even after the session has played.
        let cases = [
            (
                Some(SessionEndReason::HostLost),
                "the host went away",
                ProblemKind::HostLost,
            ),
            (
                Some(SessionEndReason::LaunchFailed),
                "failed to launch",
                ProblemKind::Control,
            ),
            (None, "encoder crashed", ProblemKind::Control),
        ];
        for (reason, message, expected_kind) in cases {
            let mut control = running_control();
            control.sessions.clear();
            control.sessions.push_back(Ok(ready(1)));
            control
                .sessions
                .push_back(Ok(failed_with_reason(2, reason, message)));
            let mut rig = Rig::signed_in(control);
            rig.play();
            rig.tick(2_000);
            assert_eq!(rig.phase(), PlaybackPhase::Failed, "{reason:?}");
            let problem = rig.player.state().problem.clone().expect("a failure card");
            assert_eq!(problem.kind, expected_kind, "{reason:?}");
            assert_eq!(problem.message, message, "{reason:?}");
        }
    }

    #[test]
    fn host_lost_prose_on_a_typed_live_record_is_not_a_host_loss() {
        let prose = |revision| SessionRecord {
            state_detail: Some("host_lost".into()),
            ..ready(revision)
        };
        let mut rig = Rig::signed_in({
            let mut control = running_control();
            control.sessions.clear();
            control.sessions.extend((1..=12).map(|r| Ok(prose(r))));
            control
        });
        rig.play();
        poll_from(&mut rig, 1_000, 6);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(rig.problem_kind(), None);
    }

    fn poll_from(rig: &mut Rig, from: u64, polls: u64) {
        for step in 1..=polls {
            rig.tick(from + step * 1_000);
        }
    }

    fn with_swap(
        revision: u64,
        app: Uuid,
        swap: Option<(u128, Uuid, SwapOutcome)>,
    ) -> SessionRecord {
        let mut typed_lifecycle = lifecycle(revision, Some(LaunchPhase::Ready));
        typed_lifecycle.last_swap = swap.map(|(id, target, outcome)| LastSwap {
            swap_id: Uuid::from_u128(id),
            target_app_id: target,
            outcome,
            generation: 1,
        });
        SessionRecord {
            app_id: app,
            ..typed(ServerSessionState::Running, typed_lifecycle)
        }
    }

    fn swap_rig(before: SessionRecord, reads: Vec<SessionRecord>) -> Rig {
        let mut control = running_control();
        control.sessions.clear();
        control.sessions.push_back(Ok(before));
        control.sessions.extend(reads.into_iter().map(Ok));
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig
    }

    fn announced(rig: &Rig) -> usize {
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::SourceSwapped { .. }))
    }

    #[test]
    fn a_completed_last_swap_finishes_the_swap_once() {
        let next = Uuid::from_u128(0xB101);
        let mut reads = vec![with_swap(
            2,
            app_id(),
            Some((1, next, SwapOutcome::InProgress)),
        )];
        reads.extend((3..=14).map(|r| with_swap(r, next, Some((1, next, SwapOutcome::Completed)))));
        let mut rig = swap_rig(with_swap(1, app_id(), None), reads);
        rig.player.dispatch(PlayerAction::SwapApp { app_id: next });
        assert_eq!(rig.phase(), PlaybackPhase::Swapping);
        poll_from(&mut rig, 2_000, 8);
        assert_eq!(announced(&rig), 1, "told once, after the server committed");
        rig.media.emit([CandidateEvent::SwapContinuous]);
        rig.tick(20_000);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(rig.player.state().session.as_ref().unwrap().app_id, next);
    }

    #[test]
    fn the_session_names_the_swap_core_follows_until_it_is_over() {
        // #32: the phase reads `Playing` again at the next poll while the old app plays on, so
        // a shell learns that a swap is still followed from `swap_target`, not from the phase.
        let next = Uuid::from_u128(0xB104);
        let mut reads: Vec<_> = (2..=6)
            .map(|r| with_swap(r, app_id(), Some((1, next, SwapOutcome::InProgress))))
            .collect();
        reads.extend((7..=20).map(|r| with_swap(r, next, Some((1, next, SwapOutcome::Completed)))));
        let mut rig = swap_rig(with_swap(1, app_id(), None), reads);
        let target = |rig: &Rig| rig.player.state().session.as_ref().unwrap().swap_target;
        rig.player.dispatch(PlayerAction::SwapApp { app_id: next });
        assert_eq!(target(&rig), Some(next));
        poll_from(&mut rig, 2_000, 3);
        assert_eq!(
            target(&rig),
            Some(next),
            "still followed while the server swaps"
        );
        poll_from(&mut rig, 5_000, 6);
        assert_eq!(announced(&rig), 1);
        rig.media.emit([CandidateEvent::SwapContinuous]);
        rig.tick(20_000);
        assert_eq!(target(&rig), None);
        assert_eq!(rig.player.state().session.as_ref().unwrap().app_id, next);
    }

    #[test]
    fn a_refused_swap_clears_the_target() {
        let next = Uuid::from_u128(0xB105);
        let reads = (2..=14)
            .map(|r| with_swap(r, app_id(), Some((1, next, SwapOutcome::RolledBack))))
            .collect();
        let mut rig = swap_rig(with_swap(1, app_id(), None), reads);
        rig.player.dispatch(PlayerAction::SwapApp { app_id: next });
        poll_from(&mut rig, 2_000, 4);
        let session = rig.player.state().session.clone().unwrap();
        assert_eq!(session.swap_target, None);
        assert_eq!(session.app_id, app_id());
    }

    #[test]
    fn a_rolled_back_last_swap_ends_it_and_the_view_says_so() {
        let next = Uuid::from_u128(0xB102);
        let reads = (2..=14)
            .map(|r| with_swap(r, app_id(), Some((1, next, SwapOutcome::RolledBack))))
            .collect();
        let mut rig = swap_rig(with_swap(1, app_id(), None), reads);
        rig.player.dispatch(PlayerAction::SwapApp { app_id: next });
        poll_from(&mut rig, 2_000, 6);
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "not stuck swapping");
        assert_eq!(announced(&rig), 0);
        let session = rig.player.state().session.clone().unwrap();
        assert_eq!(session.app_id, app_id());
        assert_eq!(
            session.swap_refusal(),
            Some(SwapRefusal::RolledBack { reason: None })
        );
    }

    #[test]
    fn an_earlier_completed_swap_is_not_this_swap_done() {
        // The session already swapped to `next` once (swap 1) and back; a new swap to `next`
        // must wait for its own swap id, not finish on swap 1's `completed`.
        let next = Uuid::from_u128(0xB103);
        let earlier = Some((1, next, SwapOutcome::Completed));
        let mut reads: Vec<_> = (2..=4).map(|r| with_swap(r, next, earlier)).collect();
        reads.extend((5..=16).map(|r| with_swap(r, next, Some((2, next, SwapOutcome::Completed)))));
        let mut rig = swap_rig(with_swap(1, app_id(), earlier), reads);
        rig.player.dispatch(PlayerAction::SwapApp { app_id: next });
        poll_from(&mut rig, 2_000, 3);
        assert_eq!(announced(&rig), 0, "swap 1's outcome is fenced off");
        poll_from(&mut rig, 5_000, 6);
        assert_eq!(announced(&rig), 1);
    }
}

/// #49: each "PeerConnection loss" rebuild is one attempt of the ordinary reattach budget, so an
/// engine whose rebuilt ladder keeps running out ends the session at the budget, as any other
/// unrecoverable drop does, and every re-attach on the way was a rebuild.
#[test]
fn rebuilding_the_peer_connections_spends_the_reattach_budget() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    let mut now = 1_000u64;
    for _ in 0..40 {
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        now += 10_000;
        rig.tick(now);
        if rig.phase().is_terminal() {
            break;
        }
    }
    assert_eq!(rig.phase(), PlaybackPhase::Failed);
    let modes = rig.media.log.lock().unwrap().reattach_modes();
    assert_eq!(
        modes,
        vec![ReattachMode::Rebuild; 5],
        "one rebuild per attempt of the budget"
    );
}

#[test]
fn status_poll_does_not_walk_reconnecting_back_to_playing_while_video_recovers() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Video,
        attempt: 1,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // Advance past several status-poll intervals while video ICE recovery is still in flight.
    for now in (5_000..=20_000).step_by(3_000) {
        rig.tick(now);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Reconnecting,
            "server Running poll must not walk Reconnecting back to Playing over a frozen frame"
        );
    }

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(21_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "ICE recovery alone without a new frame must stay Reconnecting (#151)"
    );

    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        21_100,
        1.0,
    )]);
    rig.tick(21_100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn browser_ice_ladder_exhaustion_rebuilds_and_returns_to_playing_on_first_frame() {
    use quasar_client_core::ice_recovery::{IceRecoveryAction, IceRecoveryLadder};
    use quasar_client_core::timing::{Duration, Instant};

    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let mut ladder = IceRecoveryLadder::new(CandidateConfig {
        ice_restart_attempts: 2,
        ice_restart_timeout: Duration::from_secs(8),
        ice_restart_backoff: Duration::from_secs(5),
        ..CandidateConfig::default()
    });
    let t0 = Instant::now();
    ladder.on_signaling_opened(t0);

    let emit_ladder = |rig: &mut Rig, actions: Vec<IceRecoveryAction>| {
        let events: Vec<_> = actions
            .into_iter()
            .filter_map(|a| match a {
                IceRecoveryAction::Event(ev) => Some(ev),
                IceRecoveryAction::SendRestartIce(_) => None,
            })
            .collect();
        rig.media.emit(events);
    };

    // Disconnected -> attempt 1 -> Reconnecting, stays Reconnecting across polls.
    emit_ladder(
        &mut rig,
        ladder.on_ice_disconnected(PeerConnection::Video, t0),
    );
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // Attempt 2 at +8s, then exhausted at +21s.
    emit_ladder(&mut rig, ladder.tick(t0 + Duration::from_secs(8)));
    rig.tick(10_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    emit_ladder(&mut rig, ladder.tick(t0 + Duration::from_secs(21)));
    rig.tick(22_000);
    // Advance past reattach backoff so policy mints and sends ReattachMode::Rebuild.
    rig.tick(30_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild],
        "exhausted ladder must trigger ReattachMode::Rebuild"
    );

    // Browser opens replacement socket (emits SignalingOpened, NOT Reattached) and then FirstFrame.
    rig.media.emit([CandidateEvent::SignalingOpened]);
    rig.tick(31_000);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "must wait for new FirstFrame after video re-offer"
    );
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(32_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
}

#[test]
fn audio_peer_trouble_and_exhaustion_do_not_interrupt_or_tear_down_healthy_video() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Audio ICE blip / recovery attempt keeps healthy video Playing and issues no reattach.
    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Audio,
        attempt: 1,
    }]);
    rig.tick(2_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "audio recovery attempt must not interrupt healthy video"
    );

    // Audio exhaustion surfaces a non-fatal "continuing without sound" problem without tearing down video.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(3_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "audio exhaustion must not trigger Reattaching or teardown"
    );
    let problem = rig
        .player
        .state()
        .problem
        .clone()
        .expect("non-fatal audio problem");
    assert!(
        problem.message.contains("continuing without sound"),
        "expected 'continuing without sound' problem, got: {}",
        problem.message
    );
    assert!(problem.retryable, "audio loss is non-fatal");
    let log = rig.media.log.lock().unwrap();
    assert!(
        log.reattach_modes().is_empty(),
        "audio exhaustion must not trigger a reattach"
    );
    assert_eq!(log.count(|c| matches!(c, CandidateCommand::Stop)), 0);
    drop(log);

    // Diagnostics recorded the audio attempt and exhaustion.
    rig.player.dispatch(PlayerAction::BuildDiagnostics);
    let bundle = rig.player.diagnostics().expect("diagnostics bundle");
    let json: serde_json::Value =
        serde_json::from_str(&bundle.json).expect("valid diagnostics json");
    let recoveries = json["recovery"]["items"]
        .as_array()
        .expect("diagnostics recovery items array");
    assert!(
        recoveries
            .iter()
            .any(|r| r["peer"] == "Audio" && r["attempt"] == 1 && r["exhausted"] == false),
        "expected audio attempt 1 in diagnostics: {recoveries:?}"
    );
    assert!(
        recoveries
            .iter()
            .any(|r| r["peer"] == "Audio" && r["attempt"] == 3 && r["exhausted"] == true),
        "expected audio exhaustion in diagnostics: {recoveries:?}"
    );
}

#[test]
fn peer_connections_lost_clears_when_rebuilt_attach_confirms_via_connected_or_first_frame() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Exhaust video ICE recovery so policy triggers a Rebuild reattach.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    rig.tick(2_000);
    rig.tick(10_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild]
    );

    // Browser rebuild path reports SignalingOpened, PeerConnected{Video}, FirstFrame (no Recovered/Reattached).
    rig.media.emit([
        CandidateEvent::SignalingOpened,
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
        CandidateEvent::FirstFrame,
    ]);
    rig.tick(12_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    // A signaling-only drop after the rebuild must reattach in place, never Rebuild.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(14_000);
    rig.tick(20_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild, ReattachMode::InPlace],
        "signaling-only drop after rebuild must reattach in place"
    );

    // Reattached restores Playing; a subsequent full drop (Disconnected) must use REQUEST_ALL, not Rebuild.
    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(22_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::Disconnected]);
    rig.tick(24_000);
    rig.tick(32_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![
            ReattachMode::Rebuild,
            ReattachMode::InPlace,
            ReattachMode::REQUEST_ALL,
        ],
        "peer_connections_lost must be cleared after rebuild confirmation so a later drop does not force Rebuild"
    );
}

#[test]
fn audio_warning_is_informational_clears_on_recovery_and_does_not_hide_server_end_reason() {
    // Part 1: audio recovers -> informational "continuing without sound" warning clears.
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(3_000);
    assert!(rig
        .player
        .state()
        .problem
        .as_ref()
        .is_some_and(|p| p.message.contains("continuing without sound")));

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(4_000);
    assert!(
        rig.player.state().problem.is_none(),
        "audio recovery must clear the informational continuing-without-sound warning"
    );

    // Part 2: while audio warning is shown, a server failure reason is NOT hidden by it.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(5_000);
    assert!(rig
        .player
        .state()
        .problem
        .as_ref()
        .is_some_and(|p| p.message.contains("continuing without sound")));

    armed.lock().unwrap().session_reads = [Ok(SessionRecord {
        error_message: Some("host hardware fault".into()),
        ..record(ServerSessionState::Failed)
    })]
    .into();
    rig.tick(10_000);
    let problem = rig
        .player
        .state()
        .problem
        .clone()
        .expect("server failure problem");
    assert_eq!(
        problem.message, "host hardware fault",
        "informational audio warning must not hide a later server failure reason"
    );
}

#[test]
fn audio_exhaustion_schedules_bounded_delayed_retries_and_restores_on_reattach() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    let audio_restarts = |rig: &Rig| {
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|c| matches!(c, CandidateCommand::RestartIce(PeerConnection::Audio)))
    };

    // Exhaustion at t = 3_000 schedules retry 1 at +15_000 (18_000).
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(3_000);
    rig.tick(17_000);
    assert_eq!(audio_restarts(&rig), 0, "retry must wait for backoff");

    // At 18_000, retry 1 goes out; while unanswered, no second retry is sent.
    rig.tick(18_000);
    assert_eq!(audio_restarts(&rig), 1);
    rig.tick(50_000);
    assert_eq!(
        audio_restarts(&rig),
        1,
        "must not send a second unanswered audio restart while one is in flight"
    );

    // Retry 1 exhausts -> retry 2 at +30_000 (80_000).
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(50_000);
    rig.tick(80_000);
    assert_eq!(audio_restarts(&rig), 2);

    // Retry 2 exhausts -> retry 3 at +60_000 (140_000).
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(80_000);
    rig.tick(140_000);
    assert_eq!(audio_restarts(&rig), 3);

    // Retry 3 exhausts -> bounded at 3 retries; no 4th RestartIce even much later.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Audio,
        attempts: 3,
    }]);
    rig.tick(140_000);
    rig.tick(400_000);
    assert_eq!(audio_restarts(&rig), 3, "delayed audio retries are bounded");

    // A signaling-only drop while audio is lost asks for a fresh audio offer on reattach.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(401_000);
    rig.tick(410_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::RequestOffers {
            video: false,
            audio: true,
        }],
        "next reattach must request a fresh audio offer to restore lost sound"
    );

    // Once audio connects on the new socket, the warning clears and later reattaches go back to InPlace.
    rig.media.emit([
        CandidateEvent::Reattached,
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Audio,
        },
    ]);
    rig.tick(412_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(
        rig.player.state().problem.is_none(),
        "audio PeerConnected after reattach must clear the continuing-without-sound warning"
    );

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(414_000);
    rig.tick(420_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![
            ReattachMode::RequestOffers {
                video: false,
                audio: true,
            },
            ReattachMode::InPlace,
        ]
    );
}

#[test]
fn host_lost_problem_clears_once_rebuild_and_reattach_reach_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Video ICE ladder exhausts -> full drop into Reattaching, then policy issues Rebuild.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    rig.tick(10_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild],
    );

    // RelayUnavailable (4500) while the media path is down enters HostLost and raises the
    // recoverable HostLost problem.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4500 }]);
    rig.tick(11_000);
    assert_eq!(rig.phase(), PlaybackPhase::HostLost);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::HostLost));

    // Backoff elapses -> policy re-attaches; Reattached + FirstFrame bring the session back to
    // Playing, which must withdraw the HostLost problem that announced the outage (#136).
    rig.tick(20_000);
    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    rig.tick(21_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.player.state().problem,
        None,
        "HostLost problem raised during recovery must clear once playback resumes"
    );
}

#[test]
fn unrelated_standing_problem_is_not_cleared_when_recovery_reaches_playing() {
    // Part 1: an Authentication problem raised after HostLost (replacing it) survives recovery.
    let control = running_control();
    let armed = control.armed.clone();
    let mut rig = Rig::signed_in(control);
    rig.play();

    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    rig.tick(2_000);
    rig.tick(10_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild],
    );

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4500 }]);
    rig.tick(11_000);
    assert_eq!(rig.phase(), PlaybackPhase::HostLost);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::HostLost));

    armed
        .lock()
        .unwrap()
        .session_reads
        .push_back(Err(ControlFailure::Authentication));
    rig.tick(12_000);
    assert_eq!(rig.problem_kind(), Some(ProblemKind::Authentication));

    rig.tick(20_000);
    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    rig.tick(21_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.problem_kind(),
        Some(ProblemKind::Authentication),
        "recovery reaching Playing must not clear an unrelated Authentication problem"
    );

    // Part 2: an Authentication problem already standing before a Rebuild recovery also survives.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    rig.tick(22_000);
    rig.tick(30_000);
    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    rig.tick(31_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert_eq!(
        rig.problem_kind(),
        Some(ProblemKind::Authentication),
        "Rebuild recovery reaching Playing must leave a standing Authentication problem intact"
    );
}

/// Issue #151 (1): after a video stall/interruption, an in-place ICE `Recovered { Video }` that
/// carries no video frames must NOT return the phase to `Playing` (including across subsequent
/// server `Running` polls and non-video metrics). Only once video media actually flows again
/// (a decoded/presented frame metric or `FirstFrame`) does the phase return to `Playing`.
#[test]
fn video_recovery_without_frames_stays_reconnecting_until_a_frame_arrives() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Part A: engine ladder path (`RecoveryAttempt`) -> `Recovered` with 0 frames.
    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Video,
        attempt: 1,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // A buffered frame draining *before* ICE recovers must not satisfy the later `Recovered`.
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        2_050,
        1.0,
    )]);
    rig.tick(2_100);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // Outage lifts on ICE, but no video frames arrive (only STUN / non-video metrics).
    rig.media.emit([
        CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        },
        CandidateEvent::PeerConnected {
            peer: PeerConnection::Video,
        },
    ]);
    rig.media.emit_metrics([
        metric(
            MetricName::RecoveryMs,
            MeasurementSource::CandidateInternal,
            42_000,
            40_000.0,
        ),
        metric(
            MetricName::InputRttMs,
            MeasurementSource::CandidateInternal,
            42_000,
            12.0,
        ),
    ]);
    rig.tick(42_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "ICE Recovered with 0 video frames must not return to Playing"
    );

    // Server status polls reporting `Running` while still at 0 fps must not walk it to `Playing`.
    for now in (45_000..=54_000).step_by(3_000) {
        rig.tick(now);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Reconnecting,
            "server Running poll after Recovered with 0 frames must keep Reconnecting"
        );
    }

    // A decoded video frame arrives -> Playing immediately.
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        55_000,
        1.0,
    )]);
    rig.tick(55_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "phase must return to Playing once decoded video flows again"
    );
    assert!(rig.player.check_invariants().is_empty());

    // Part B: non-ladder path (`Interrupted`) -> `Recovered` with 0 frames -> `FirstFrame` -> Playing.
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(60_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(61_000);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "Interrupted -> Recovered with 0 frames must stay Reconnecting"
    );

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(61_100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #151 (2): an in-place video recovery that *does* bring frames back returns to `Playing`
/// promptly — both when a frame lands in the same drain as `Recovered` and on the next tick.
#[test]
fn video_recovery_followed_promptly_by_a_frame_returns_to_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Case 1: frame arrives in the very next tick after `Recovered`.
    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Video,
        attempt: 1,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_200);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit_metrics([metric(
        MetricName::DecodeMs,
        MeasurementSource::CandidateInternal,
        2_220,
        3.5,
    )]);
    rig.tick(2_220);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "a decoded frame right after Recovered must restore Playing promptly"
    );

    // Case 2: frame arrives in the same drain as `Recovered` (e.g. engine completed recovery on
    // decoded frames).
    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Video,
        attempt: 1,
    }]);
    rig.tick(5_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        5_200,
        1.0,
    )]);
    rig.tick(5_200);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "Recovered with frames in the same drain must return to Playing immediately"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #151 (3): when no video frame follows an in-place `Recovered { Video }`, the session
/// stays `Reconnecting` and still triggers the exact same `ReattachMode::Rebuild` when
/// `RecoveryExhausted` fires.
#[test]
fn video_recovery_without_frames_still_rebuilds_on_recovery_exhausted() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Video,
        attempt: 1,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(10_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // Still 0 frames; the engine's silence/host-ICE-lost ladder exhausts and asks for a rebuild.
    rig.media.emit([CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    }]);
    rig.tick(25_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    // Same backoff timing -> policy mints fresh signaling and issues `ReattachMode::Rebuild`.
    rig.tick(30_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::Rebuild],
        "rebuild must still trigger on RecoveryExhausted after a frameless Recovered"
    );

    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    rig.tick(31_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #151 (4): audio-only ICE trouble and `Recovered { Audio }` must not touch video
/// readiness or pull a playing video session out of `Playing`.
#[test]
fn audio_only_recovered_leaves_playing_video_session_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(2_500);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "audio-only Recovered must leave a playing video session Playing"
    );

    rig.media.emit([CandidateEvent::RecoveryAttempt {
        peer: PeerConnection::Audio,
        attempt: 1,
    }]);
    rig.tick(3_000);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(3_500);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #151 (5): an in-place signaling re-attach where video frames never stopped (`video_kept`)
/// returns to `Playing` immediately on `Reattached` without waiting for a new frame.
#[test]
fn in_place_reattached_with_frames_never_stopped_returns_to_playing_immediately() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    rig.tick(10_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace],
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(10_100);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "in-place signaling Reattached with video_kept must return to Playing immediately"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #151: a short ICE blip where video never stopped (either `Recovered { Video }` on an
/// already-playing session, or `Interrupted` + `Recovered` while frames keep arriving in the same
/// drain) stays `Playing` without getting stranded in `Reconnecting`.
#[test]
fn short_ice_blip_with_frames_never_stopped_stays_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    // Stray/uninterrupted `Recovered { Video }` while already Playing -> stays Playing, no flap.
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    // Same-drain blip (`Interrupted` + `Recovered`) with video frames flowing -> stays Playing.
    rig.media.emit([
        CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        },
        CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        },
    ]);
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        3_000,
        1.0,
    )]);
    rig.tick(3_000);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #159 (1): a signaling socket drop during the frameless post-recovery window
/// (`Interrupted` -> `Recovered { Video }` with no frame yet) must not treat video as kept on
/// re-attach. The replacement socket asks for a video offer and `Reattached` alone must NOT
/// return the session to `Playing` until `FirstFrame` arrives.
#[test]
fn frameless_recovery_followed_by_socket_drop_waits_for_frame_before_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_500);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Reconnecting,
        "Recovered with 0 frames must stay Reconnecting"
    );

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    assert!(
        !rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .background_media_active,
        "a frameless post-recovery socket drop must not report background media active"
    );
    assert!(rig.player.check_invariants().is_empty());

    // Backoff fires: the replacement socket must request a video offer rather than InPlace.
    rig.tick(11_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::RequestOffers {
            video: true,
            audio: false,
        }],
        "re-attaching while awaiting a post-recovery video frame must request a video offer"
    );
    assert!(rig.player.check_invariants().is_empty());

    // `Reattached` alone (no frame yet) must NOT return the session to `Playing`.
    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "Reattached after a frameless recovery must not enter Playing without a frame"
    );
    assert!(rig.player.check_invariants().is_empty());

    // Subsequent server `Running` polls must also stay out of `Playing` until a frame arrives.
    rig.tick(14_000);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "server Running poll before FirstFrame must not enter Playing"
    );

    // Once a video frame actually lands (`FirstFrame`), the session returns to `Playing`.
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(14_100);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "FirstFrame after the post-recovery re-attach must restore Playing"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #159 regression guard: once decoded video frames have resumed after `Recovered { Video }`
/// (clearing the post-recovery frame gate), a subsequent signaling drop still re-attaches
/// `InPlace` and returns to `Playing` immediately on `Reattached`.
#[test]
fn in_place_reattach_after_frames_resumed_returns_to_playing_immediately() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_500);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        2_600,
        1.0,
    )]);
    rig.tick(2_600);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    rig.tick(11_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace],
        "once frames resumed after recovery, a later socket drop must stay InPlace"
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "in-place Reattached after the frame gate cleared must return to Playing immediately"
    );
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #159: pins that `CandidateEvent::FirstFrame` clears `awaiting_video_after_recovery`.
/// Without that clear, a later signaling drop after `FirstFrame` restored `Playing` would still
/// think video was awaiting a post-recovery frame, ask for a video offer instead of `InPlace`,
/// and fail to return to `Playing` on `Reattached`.
#[test]
fn first_frame_after_recovery_clears_gate_for_subsequent_in_place_reattach() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_500);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

    // `FirstFrame` (with no frame metrics) restores `Playing` and must clear the gate.
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(2_600);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

    rig.tick(11_000);
    assert_eq!(
        rig.media.log.lock().unwrap().reattach_modes(),
        vec![ReattachMode::InPlace],
        "FirstFrame must have cleared the post-recovery gate so the later reattach is InPlace"
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_eq!(
        rig.phase(),
        PlaybackPhase::Playing,
        "in-place Reattached after FirstFrame cleared the gate must return to Playing immediately"
    );
    assert!(rig.player.check_invariants().is_empty());
}

fn enter_frameless_video_recovery(rig: &mut Rig) {
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_500);
    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
}

fn recorded_reattach_modes(rig: &Rig) -> Vec<ReattachMode> {
    rig.media.log.lock().unwrap().reattach_modes()
}

const VIDEO_OFFER_ONLY: ReattachMode = ReattachMode::RequestOffers {
    video: true,
    audio: false,
};

/// Issue #159 item 1b: a second `Recovered { Video }` arriving during the re-attach backoff
/// clears `media_recovery_in_flight[Video]`, but video still owes a frame since it stopped;
/// the replacement socket must still request a video offer and `Reattached` alone must not
/// enter `Playing` until `FirstFrame` arrives.
#[test]
fn recovered_again_during_reattach_backoff_still_waits_for_frame() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(3_200);
    rig.tick(11_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![VIDEO_OFFER_ONLY],
        "Recovered during backoff without a frame must still request a video offer"
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "frameless recovery + 1006 + Recovered during backoff must not reach Playing without a frame"
    );
    assert!(rig.player.check_invariants().is_empty());

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #159 item 1b sibling: `Interrupted { Video }` followed directly by a 1006 socket drop
/// (no `Recovered` before the drop) and then `Recovered { Video }` during the backoff must
/// still ask for a video offer and withhold `Playing` on `Reattached` until a frame arrives.
#[test]
fn interrupted_then_drop_then_recovered_in_backoff_waits_for_frame() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();

    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Video,
    }]);
    rig.tick(2_000);
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Video,
    }]);
    rig.tick(3_200);
    rig.tick(11_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![VIDEO_OFFER_ONLY],
        "Interrupted -> 1006 -> Recovered during backoff without a frame must request a video offer"
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "Interrupted -> 1006 -> Recovered during backoff must not reach Playing without a frame"
    );
    assert!(rig.player.check_invariants().is_empty());

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Issue #159 item 1b: `PeerConnected { Video }` arriving during the re-attach backoff clears
/// `media_recovery_in_flight[Video]` just like `Recovered { Video }`, so it must not clear the
/// video frame debt or allow `Reattached` without a frame to enter `Playing`.
#[test]
fn peer_connected_during_reattach_backoff_still_waits_for_frame() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.media.emit([CandidateEvent::PeerConnected {
        peer: PeerConnection::Video,
    }]);
    rig.tick(3_200);
    rig.tick(11_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![VIDEO_OFFER_ONLY],
        "PeerConnected during backoff without a frame must still request a video offer"
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(
        rig.phase(),
        PlaybackPhase::Playing,
        "frameless recovery + 1006 + PeerConnected during backoff must not reach Playing without a frame"
    );
    assert!(rig.player.check_invariants().is_empty());

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: GStreamer order (`Reattached` + `FirstFrame` together) returns to `Playing`
/// and leaves no frame debt or recovery in flight for a subsequent `InPlace` re-attach.
#[test]
fn frameless_recovery_reattach_gst_order_plays_and_leaves_in_place_clean() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(recorded_reattach_modes(&rig), vec![VIDEO_OFFER_ONLY]);

    rig.media
        .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
    rig.tick(11_100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());

    // Nothing left owed: a later drop is InPlace and Reattached alone plays.
    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(80_000);
    rig.tick(100_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![VIDEO_OFFER_ONLY, ReattachMode::InPlace]
    );
    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(100_100);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: web order (`SignalingOpened` then `FirstFrame`, no `Reattached`) returns
/// to `Playing` on `FirstFrame` and clears the frame debt for subsequent drops.
#[test]
fn frameless_recovery_reattach_web_order_plays_on_first_frame() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(recorded_reattach_modes(&rig), vec![VIDEO_OFFER_ONLY]);

    rig.media.emit([CandidateEvent::SignalingOpened]);
    rig.tick(11_100);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(80_000);
    rig.tick(100_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![VIDEO_OFFER_ONLY, ReattachMode::InPlace]
    );
}

/// Regression guard: decoded frame metrics arriving across the re-attach window still allow
/// the session to return to `Playing` cleanly without invariant violations.
#[test]
fn frameless_recovery_reattach_metrics_during_window_still_reaches_playing() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    // During backoff:
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        3_500,
        1.0,
    )]);
    rig.tick(3_500);
    rig.tick(11_000);
    // After re-attach command, before Reattached:
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        11_050,
        1.0,
    )]);
    rig.tick(11_050);
    rig.media.emit([CandidateEvent::Reattached]);
    rig.media.emit_metrics([metric(
        MetricName::FramesDecoded,
        MeasurementSource::CandidateInternal,
        11_100,
        1.0,
    )]);
    rig.tick(11_100);
    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: repeated 1006 drops while video owes a frame keep requesting a video offer
/// on every replacement socket and still withhold `Playing` until `FirstFrame`.
#[test]
fn frameless_recovery_repeated_socket_drops_keep_requesting_video_offer() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    let mut now = 3_000;
    for _ in 0..4 {
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(now);
        now += 9_000;
        rig.tick(now);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        assert!(rig.player.check_invariants().is_empty());
    }
    assert!(
        recorded_reattach_modes(&rig)
            .iter()
            .all(|mode| *mode == VIDEO_OFFER_ONLY),
        "{:?}",
        recorded_reattach_modes(&rig)
    );

    rig.media.emit([CandidateEvent::Reattached]);
    now += 100;
    rig.tick(now);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::FirstFrame]);
    now += 100;
    rig.tick(now);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: an active audio interruption combined with a frameless video recovery
/// requests offers for both peers on a 1006 drop and waits for `FirstFrame`.
#[test]
fn frameless_video_recovery_with_audio_interruption_requests_both_offers() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(1_500);
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![ReattachMode::RequestOffers {
            video: true,
            audio: true,
        }]
    );

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: once audio recovers while video is still frameless, a 1006 drop asks only
/// for a video offer.
#[test]
fn frameless_video_recovery_with_audio_recovered_requests_video_only() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    rig.media.emit([CandidateEvent::Interrupted {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(1_500);
    enter_frameless_video_recovery(&mut rig);
    rig.media.emit([CandidateEvent::Recovered {
        peer: PeerConnection::Audio,
    }]);
    rig.tick(2_600);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 1006 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(recorded_reattach_modes(&rig), vec![VIDEO_OFFER_ONLY]);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: a terminal 4410 (taken over) close while video owes a frame ends the
/// session without minting or re-attaching.
#[test]
fn frameless_recovery_close_4410_is_terminal_and_never_reattaches() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);
    let mints = rig.control.lock().unwrap().mints;

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4410 }]);
    rig.tick(3_000);
    rig.tick(30_000);
    assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
    assert_eq!(rig.control.lock().unwrap().mints, mints);
    assert!(recorded_reattach_modes(&rig).is_empty());
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: a 4500 close while video owes a frame re-attaches in place asking for a
/// video offer and waits for `FirstFrame`.
#[test]
fn frameless_recovery_close_4500_reattaches_in_place_asking_for_video() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4500 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(recorded_reattach_modes(&rig), vec![VIDEO_OFFER_ONLY]);

    rig.media.emit([CandidateEvent::Reattached]);
    rig.tick(11_100);
    assert_ne!(rig.phase(), PlaybackPhase::Playing);

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: a 4401 close while video owes a frame escalates to a full drop asking for
/// both peers (`REQUEST_ALL`).
#[test]
fn frameless_recovery_close_4401_falls_back_to_full_drop_request_all() {
    let mut rig = Rig::signed_in(running_control());
    rig.play();
    enter_frameless_video_recovery(&mut rig);

    rig.media
        .emit([CandidateEvent::CloseObserved { code: 4401 }]);
    rig.tick(3_000);
    rig.tick(11_000);
    assert_eq!(
        recorded_reattach_modes(&rig),
        vec![ReattachMode::REQUEST_ALL]
    );

    rig.media.emit([CandidateEvent::FirstFrame]);
    rig.tick(11_200);
    assert_eq!(rig.phase(), PlaybackPhase::Playing);
    assert!(rig.player.check_invariants().is_empty());
}

/// Regression guard: detaching while video owes a frame (either in `Reconnecting` or during
/// `Reattaching`) clears the frame debt so a rejoined session does not inherit it.
#[test]
fn frameless_recovery_detach_and_rejoin_clears_frame_debt() {
    for during_reattach in [false, true] {
        let mut control = running_control();
        control.listed = vec![record(ServerSessionState::Running)];
        for _ in 0..8 {
            control
                .sessions
                .push_back(Ok(record(ServerSessionState::Running)));
        }
        let mut rig = Rig::signed_in(control);
        rig.play();
        enter_frameless_video_recovery(&mut rig);
        if during_reattach {
            rig.media
                .emit([CandidateEvent::CloseObserved { code: 1006 }]);
            rig.tick(3_000);
        }

        let state = rig.player.dispatch(PlayerAction::Detach);
        assert!(state.session.is_none());
        rig.tick(20_000);
        rig.player.dispatch(PlayerAction::DiscoverSessions);
        rig.player.dispatch(PlayerAction::RejoinTo(session_id()));
        rig.tick(20_100);
        rig.media.emit_playing();
        rig.tick(21_000);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Playing,
            "during_reattach={during_reattach}"
        );
        assert!(rig.player.check_invariants().is_empty());

        // Frame debt must not leak into the rejoined attach.
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(22_000);
        rig.tick(40_000);
        let modes = recorded_reattach_modes(&rig);
        assert_eq!(
            modes.last(),
            Some(&ReattachMode::InPlace),
            "during_reattach={during_reattach} modes={modes:?}"
        );
        rig.media.emit([CandidateEvent::Reattached]);
        rig.tick(40_100);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert!(rig.player.check_invariants().is_empty());
    }
}

/// #159 1b gate follow-ups (#170): the set point for "video stopped during an open in-place
/// episode" fires only in the backoff before the in-place attempt, and a healthy blip in that
/// backoff with frames flowing stays in place.
mod reattach_backoff_frame_debt {
    use super::*;

    fn frames(rig: &mut Rig, at: u64) {
        rig.media.emit_metrics([metric(
            MetricName::FramesDecoded,
            MeasurementSource::CandidateInternal,
            at,
            1.0,
        )]);
    }

    fn modes(rig: &Rig) -> Vec<ReattachMode> {
        rig.media.log.lock().unwrap().reattach_modes()
    }

    /// Tick from `from` (exclusive) to `to` (inclusive) every 100 ms, with a frame metric each
    /// tick when `with_frames`, checking invariants each time.
    fn run(rig: &mut Rig, from: u64, to: u64, with_frames: bool) {
        let mut t = from + 100;
        while t <= to {
            if with_frames {
                frames(rig, t);
            }
            rig.tick(t);
            let violations = rig.player.check_invariants();
            assert!(violations.is_empty(), "t={t}: {violations:?}");
            t += 100;
        }
    }

    #[test]
    fn an_ice_blip_in_the_backoff_with_frames_flowing_still_reattaches_in_place() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        run(&mut rig, 1_000, 3_000, true);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(3_000);
        rig.media.emit([CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        }]);
        run(&mut rig, 3_000, 3_400, true);
        rig.media.emit([CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        }]);
        run(&mut rig, 3_400, 20_000, true);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        rig.media.emit([CandidateEvent::Reattached]);
        rig.tick(20_100);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    #[test]
    fn an_ice_blip_after_the_in_place_attempt_is_sent_does_not_strand_the_session() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        run(&mut rig, 1_000, 3_000, true);
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        run(&mut rig, 3_000, 20_000, true);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        rig.media.emit([CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        }]);
        frames(&mut rig, 20_050);
        rig.tick(20_050);
        rig.media.emit([CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        }]);
        frames(&mut rig, 20_100);
        rig.tick(20_100);
        rig.media.emit([CandidateEvent::Reattached]);
        frames(&mut rig, 20_200);
        rig.tick(20_200);
        run(&mut rig, 20_200, 25_000, true);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    #[test]
    fn a_frameless_interruption_in_the_backoff_asks_for_video_and_waits_for_a_frame() {
        let mut rig = Rig::signed_in(running_control());
        rig.play();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1006 }]);
        rig.tick(3_000);
        rig.media.emit([CandidateEvent::Interrupted {
            peer: PeerConnection::Video,
        }]);
        rig.tick(3_100);
        rig.media.emit([CandidateEvent::Recovered {
            peer: PeerConnection::Video,
        }]);
        rig.tick(3_200);
        rig.tick(20_000);
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::RequestOffers {
                video: true,
                audio: false
            }]
        );
        rig.media.emit([CandidateEvent::Reattached]);
        rig.tick(20_100);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        assert!(rig.player.check_invariants().is_empty());
        rig.media.emit([CandidateEvent::FirstFrame]);
        rig.tick(20_200);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }
}

/// The stall clocks (#172, #159 items 2 and 3): `Playing` with the video peer unheard returns
/// to `Reconnecting`; a session that left `Playing` and gets no frame is escalated through the
/// re-attach ladder; and neither ever costs a healthy session showing a static picture.
///
/// The bounds are `player::stall_watch`'s (crate-private), restated here so a change to them is
/// a deliberate change to these tests.
mod stall_clocks {
    use super::*;
    use quasar_client_core::session_view::lifecycle::Life;

    /// `PLAYING_STALL_AFTER_MS`.
    const STALL_MS: u64 = 20_000;
    /// `RECOVERY_FRAME_DEADLINE_MS`.
    const DEADLINE_MS: u64 = 20_000;
    /// The session heartbeat (`SESSION_HEARTBEAT_INTERVAL`).
    const BEAT_MS: u64 = 500;

    /// What the engine reports on each heartbeat of a [`run`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Feed {
        /// Nothing: no frame, and the video peer unheard.
        Silent,
        /// The video peer heard and no frame: a static picture.
        Heard,
        /// Frames (and so the peer heard).
        Frames,
    }

    fn sample(rig: &Rig, name: MetricName, at: u64) {
        rig.media
            .emit_metrics([metric(name, MeasurementSource::CandidateInternal, at, 1.0)]);
    }

    fn feed(rig: &Rig, what: Feed, at: u64) {
        match what {
            Feed::Silent => {}
            Feed::Heard => sample(rig, MetricName::VideoPeerHeard, at),
            Feed::Frames => {
                sample(rig, MetricName::FramesDecoded, at);
                sample(rig, MetricName::VideoPeerHeard, at);
            }
        }
    }

    /// The measurement clock of this module's rigs, set to the heartbeat's own time by
    /// [`beat`]. A sample is stamped with the time it is fed at, so a frame fed with a stop is
    /// as old as the stop, as it is in an engine (decoded before the drain that reports both),
    /// and a frame fed at a later heartbeat is newer. One per test thread.
    #[derive(Default)]
    struct ManualClock(std::sync::atomic::AtomicU64);

    impl MeasurementClock for ManualClock {
        fn now_ns(&self) -> u64 {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    thread_local! {
        static CLOCK: Arc<ManualClock> = Arc::new(ManualClock::default());
    }

    fn set_clock(at_ms: u64) {
        CLOCK.with(|clock| {
            clock
                .0
                .store(at_ms * 1_000_000, std::sync::atomic::Ordering::SeqCst)
        });
    }

    /// A signed-in rig on this module's clock.
    fn rig_on(control: FakeControl) -> Rig {
        set_clock(0);
        Rig::signed_in_on(control, CLOCK.with(|clock| clock.clone()))
    }

    /// The player's own invariants, and this module's: **no stall clock ends a session.**
    /// Checked after every heartbeat of every test here, so no path through either clock, or
    /// through the re-attach ladder they start, sends a `DELETE` or reaches a terminal phase.
    fn invariants(rig: &Rig, at: u64) {
        let violations = rig.player.check_invariants();
        assert!(violations.is_empty(), "t={at}: {violations:?}");
        let stops = rig.control.lock().unwrap().stops.len();
        assert_eq!(
            stops,
            0,
            "t={at}: a DELETE was sent; phase {:?}: {}",
            rig.phase(),
            problem_message(rig)
        );
        assert!(rig.phase().is_live(), "t={at}: {:?}", rig.phase());
    }

    /// One heartbeat at `at` with `what` reported, checking the invariants.
    fn beat(rig: &mut Rig, at: u64, what: Feed) {
        set_clock(at);
        feed(rig, what, at);
        rig.tick(at);
        invariants(rig, at);
    }

    /// Heartbeats every `step` ms from `from` (exclusive) to `to` (inclusive).
    fn run_every(rig: &mut Rig, step: u64, from: u64, to: u64, what: Feed) {
        let mut at = from + step;
        while at <= to {
            beat(rig, at, what);
            at += step;
        }
    }

    fn run(rig: &mut Rig, from: u64, to: u64, what: Feed) {
        run_every(rig, BEAT_MS, from, to, what);
    }

    /// Heartbeats from `from` until `done`, at most to `cap`: the time it came true at.
    fn run_until(
        rig: &mut Rig,
        from: u64,
        cap: u64,
        what: Feed,
        done: impl Fn(&Rig) -> bool,
    ) -> u64 {
        let mut at = from;
        while at < cap {
            at += BEAT_MS;
            beat(rig, at, what);
            if done(rig) {
                return at;
            }
        }
        panic!(
            "not reached by t={cap}: phase {:?}, modes {:?}",
            rig.phase(),
            modes(rig)
        );
    }

    fn modes(rig: &Rig) -> Vec<ReattachMode> {
        rig.media.log.lock().unwrap().reattach_modes()
    }

    fn restarts(rig: &Rig) -> usize {
        rig.media
            .log
            .lock()
            .unwrap()
            .count(|command| matches!(command, CandidateCommand::RestartIce(_)))
    }

    fn video(event: fn(PeerConnection) -> CandidateEvent) -> CandidateEvent {
        event(PeerConnection::Video)
    }

    fn interrupted(peer: PeerConnection) -> CandidateEvent {
        CandidateEvent::Interrupted { peer }
    }

    fn attempt(peer: PeerConnection) -> CandidateEvent {
        CandidateEvent::RecoveryAttempt { peer, attempt: 1 }
    }

    fn recovered(peer: PeerConnection) -> CandidateEvent {
        CandidateEvent::Recovered { peer }
    }

    fn connected(peer: PeerConnection) -> CandidateEvent {
        CandidateEvent::PeerConnected { peer }
    }

    const DROPPED: CandidateEvent = CandidateEvent::CloseObserved { code: 1006 };

    /// The engine's answer to a re-attach it serves on the peer connections it had.
    const KEPT: CandidateEvent = CandidateEvent::AttachServed {
        new_peer_connections: false,
    };

    /// And on new ones.
    const REPLACED: CandidateEvent = CandidateEvent::AttachServed {
        new_peer_connections: true,
    };

    /// Playing at 1 s, on an engine that has reported its video peer heard (at 1.5 s).
    fn playing() -> Rig {
        let mut rig = rig_on(running_control());
        rig.play();
        beat(&mut rig, 1_500, Feed::Heard);
        rig
    }

    fn problem_message(rig: &Rig) -> String {
        rig.player
            .state()
            .problem
            .as_ref()
            .map(|problem| problem.message.clone())
            .unwrap_or_default()
    }

    // --- rule 1: `Playing` is heard -------------------------------------------------

    /// #172 item 2, the invariant: a `Playing` session whose video peer goes unheard returns to
    /// `Reconnecting` at the bound, owing a frame. Nothing is asked of the engine, and the first
    /// frame plays again.
    #[test]
    fn playing_with_the_video_peer_unheard_returns_to_reconnecting_at_the_bound() {
        let mut rig = playing();
        run(&mut rig, 1_500, 1_500 + STALL_MS - BEAT_MS, Feed::Silent);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Playing,
            "half a second short of the bound"
        );
        beat(&mut rig, 1_500 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(restarts(&rig), 0, "policy sends the engine no restart_ice");
        assert_eq!(modes(&rig), vec![], "and no re-attach yet");

        // `Recovered` is not what it waits for, nor a `Running` poll: a frame is.
        rig.media.emit([video(recovered)]);
        run(&mut rig, 1_500 + STALL_MS, 25_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        beat(&mut rig, 25_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![]);
    }

    /// The static picture: no frame for ten minutes, the input channel answering throughout.
    /// It stays `Playing` and nothing is re-attached.
    #[test]
    fn a_static_picture_stays_playing_for_as_long_as_its_peer_is_heard() {
        let mut rig = playing();
        run(&mut rig, 1_500, 600_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![]);
        assert_eq!(restarts(&rig), 0);
        assert!(rig.player.state().problem.is_none());
    }

    /// A pong every nineteen seconds is still a peer that answers.
    #[test]
    fn a_peer_heard_just_inside_the_bound_keeps_playing() {
        let mut rig = playing();
        let mut at = 1_500;
        for _ in 0..10 {
            run(&mut rig, at, at + STALL_MS - 2 * BEAT_MS, Feed::Silent);
            at += STALL_MS - BEAT_MS;
            beat(&mut rig, at, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "t={at}");
        }
    }

    /// An engine that reports frames but never `VideoPeerHeard` cannot tell a static picture
    /// from a dead one, so the `Playing` clock stays off for it.
    #[test]
    fn an_engine_that_never_reports_the_peer_heard_is_not_timed_while_playing() {
        let mut rig = rig_on(running_control());
        rig.play();
        sample(&rig, MetricName::FramesDecoded, 1_500);
        sample(&rig, MetricName::InputRttMs, 1_500);
        rig.tick(1_500);
        run(&mut rig, 1_500, 300_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![]);
    }

    /// A suspended process, a sleeping machine or a heartbeat blocked on the control plane: the
    /// time policy did not observe is not charged to the stream. The clock starts over.
    #[test]
    fn time_the_heartbeat_did_not_observe_is_not_charged_to_the_stream() {
        let mut rig = playing();
        run(&mut rig, 1_500, 16_500, Feed::Silent);
        // An hour passes between two heartbeats.
        let resumed = 16_500 + 3_600_000;
        beat(&mut rig, resumed, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(
            &mut rig,
            resumed,
            resumed + STALL_MS - BEAT_MS,
            Feed::Silent,
        );
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Playing,
            "a full bound after the resume, not the five seconds that were left"
        );
        beat(&mut rig, resumed + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// A picture the shell reports hidden is not watched; shown again, it gets a full bound.
    #[test]
    fn a_hidden_picture_is_not_watched_for_stalls() {
        use quasar_client_core::player::PresentationContext;
        let hide = |rig: &mut Rig, hidden: bool| {
            rig.player
                .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
                    hidden,
                    display_refresh_hz: None,
                }));
        };
        let mut rig = playing();
        run(&mut rig, 1_500, 11_500, Feed::Silent);
        hide(&mut rig, true);
        run(&mut rig, 11_500, 120_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        hide(&mut rig, false);
        run(&mut rig, 120_000, 120_000 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        beat(&mut rig, 120_500 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// A socket lost after the stall is a re-attach that asks for the video: the stalled video
    /// is not counted as kept.
    #[test]
    fn a_socket_drop_after_a_stall_asks_for_the_video_offer() {
        let mut rig = playing();
        run(&mut rig, 1_500, 1_500 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        rig.media.emit([DROPPED]);
        run(&mut rig, 21_500, 24_000, Feed::Silent);
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::RequestOffers {
                video: true,
                audio: false
            }]
        );
        rig.media.emit([CandidateEvent::Reattached]);
        beat(&mut rig, 24_500, Feed::Silent);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, 25_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    // --- rule 2: a frame, or the ladder ---------------------------------------------

    /// The whole ladder on a silent path: the stall, then a full drop, then new peer connections,
    /// each a deadline apart. There it stops: the clocks end no session, however long the
    /// silence lasts.
    #[test]
    fn a_stall_that_never_shows_a_frame_gets_both_recoveries_and_is_never_ended() {
        let mut rig = playing();
        let stalled = 1_500 + STALL_MS;
        run(&mut rig, 1_500, stalled, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

        // The frame deadline counts from the heartbeat after the stall.
        let first = stalled + BEAT_MS + DEADLINE_MS;
        run(&mut rig, stalled, first - BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(modes(&rig), vec![]);
        beat(&mut rig, first, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

        let attached = run_until(&mut rig, first, first + 5_000, Feed::Silent, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);

        let rebuilt = run_until(
            &mut rig,
            attached,
            attached + DEADLINE_MS + 5_000,
            Feed::Silent,
            |rig| modes(rig).len() == 2,
        );
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
        );
        assert!(
            rebuilt >= attached + DEADLINE_MS,
            "a whole deadline after the re-attach: {attached} -> {rebuilt}"
        );

        // Ten more minutes of nothing at all.
        run(&mut rig, rebuilt, rebuilt + 600_000, Feed::Silent);
        assert!(rig.phase().is_live(), "{:?}", rig.phase());
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig).len(), 2, "no third re-attach");
        assert!(
            rig.player.state().problem.is_none(),
            "{}",
            problem_message(&rig)
        );

        // The engine's own word still ends it the way it always did.
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, rebuilt + 600_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// #159 item 2: `Recovered` and then no frame does not stay `Reconnecting` for good. Here on
    /// a path that is alive (the peer heard throughout, as on a static screen after an ICE
    /// blip): it gets both recoveries, is never ended, and plays on the frame the re-attach
    /// brings.
    #[test]
    fn a_frameless_recovery_on_a_heard_peer_is_escalated_and_never_ended() {
        let mut rig = playing();
        rig.media.emit([video(interrupted)]);
        beat(&mut rig, 2_000, Feed::Heard);
        rig.media.emit([video(recovered)]);
        beat(&mut rig, 2_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

        run(&mut rig, 2_500, 2_000 + DEADLINE_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "19.5 s on");
        beat(&mut rig, 2_500 + DEADLINE_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

        let rebuilt = run_until(&mut rig, 22_500, 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
        );
        // Ten more minutes with the peer heard and no frame: still waiting, never ended.
        run(&mut rig, rebuilt, rebuilt + 600_000, Feed::Heard);
        assert!(rig.phase().is_live(), "{:?}", rig.phase());
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig).len(), 2, "both recoveries, once each");

        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, rebuilt + 600_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// #159 item 2 on an engine with no ladder and no `VideoPeerHeard` (the fake engine): the
    /// same two recoveries, and the session is not ended.
    #[test]
    fn a_frameless_recovery_on_an_engine_that_reports_nothing_is_escalated_and_never_ended() {
        let mut rig = rig_on(running_control());
        rig.play();
        rig.media.emit([video(interrupted)]);
        beat(&mut rig, 2_000, Feed::Silent);
        rig.media.emit([video(recovered)]);
        beat(&mut rig, 2_500, Feed::Silent);
        let dropped = run_until(&mut rig, 2_500, 30_000, Feed::Silent, |rig| {
            rig.phase() == PlaybackPhase::Reattaching
        });
        assert_eq!(dropped, 2_500 + DEADLINE_MS);
        let rebuilt = run_until(&mut rig, dropped, 60_000, Feed::Silent, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
        );
        run(&mut rig, rebuilt, rebuilt + 300_000, Feed::Silent);
        assert!(rig.phase().is_live(), "{:?}", rig.phase());
        assert_eq!(modes(&rig).len(), 2);
    }

    /// The first rung is forgiven only by playing on a frame: a second frameless recovery later
    /// in the session starts again from a full drop, not from the rebuild.
    #[test]
    fn playing_on_a_frame_forgives_the_rungs_already_climbed() {
        let mut rig = playing();
        for round in 0..2u64 {
            let start = 2_000 + round * 100_000;
            rig.media.emit([video(interrupted)]);
            beat(&mut rig, start, Feed::Silent);
            rig.media.emit([video(recovered)]);
            beat(&mut rig, start + BEAT_MS, Feed::Silent);
            let attached = run_until(&mut rig, start + BEAT_MS, start + 30_000, Feed::Silent, {
                let want = round as usize + 1;
                move |rig| modes(rig).len() == want
            });
            assert_eq!(
                modes(&rig).last(),
                Some(&ReattachMode::REQUEST_ALL),
                "round {round}"
            );
            rig.media.emit([CandidateEvent::FirstFrame]);
            beat(&mut rig, attached + BEAT_MS, Feed::Frames);
            assert_eq!(rig.phase(), PlaybackPhase::Playing);
            run(&mut rig, attached + BEAT_MS, start + 99_500, Feed::Frames);
        }
    }

    /// While the engine reports a video recovery in flight, the time is its ladder's: policy
    /// does not escalate over it. The deadline starts when the engine says it recovered.
    #[test]
    fn a_recovery_the_engine_has_in_flight_holds_the_frame_deadline() {
        let mut rig = playing();
        rig.media.emit([video(attempt)]);
        beat(&mut rig, 2_000, Feed::Silent);
        run(&mut rig, 2_000, 120_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(modes(&rig), vec![]);

        rig.media.emit([video(recovered)]);
        beat(&mut rig, 120_500, Feed::Silent);
        run(&mut rig, 120_500, 120_000 + DEADLINE_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        beat(&mut rig, 120_500 + DEADLINE_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    }

    /// The engine's own `RecoveryExhausted` still rebuilds at once, on its own trigger.
    #[test]
    fn the_engines_exhaustion_still_rebuilds_without_waiting_for_a_deadline() {
        let mut rig = playing();
        rig.media.emit([video(attempt)]);
        beat(&mut rig, 2_000, Feed::Silent);
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        beat(&mut rig, 2_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        run(&mut rig, 2_500, 5_000, Feed::Silent);
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
    }

    /// A signaling-only re-attach keeps its video and waits for a socket, not a frame: on a
    /// static screen it shows no frame for as long as the socket takes, and is left alone.
    #[test]
    fn a_signaling_only_reattach_of_a_static_picture_is_not_a_frame_wait() {
        let mut rig = playing();
        rig.media.emit([DROPPED]);
        beat(&mut rig, 2_000, Feed::Heard);
        run(&mut rig, 2_000, 90_000, Feed::Heard);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([CandidateEvent::Reattached]);
        beat(&mut rig, 90_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
    }

    /// A `takeover_rate_limited` window (amendment 42) lets no answer land for a minute: the
    /// frame deadline is held while policy waits it out.
    #[test]
    fn a_takeover_rate_limit_wait_holds_the_frame_deadline() {
        let mut rig = playing();
        rig.media.emit([video(interrupted)]);
        beat(&mut rig, 2_000, Feed::Silent);
        rig.media.emit([video(recovered)]);
        beat(&mut rig, 2_500, Feed::Silent);
        rig.media.emit([CandidateEvent::SignalingError {
            peer: PeerConnection::Video,
            code: Some(SignalingErrorCode::TakeoverRateLimited),
            message: "too many".into(),
        }]);
        beat(&mut rig, 3_000, Feed::Silent);
        // 55 s of the 60 s window: no escalation.
        run(&mut rig, 3_000, 58_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(modes(&rig), vec![]);
    }

    // --- #172: the window after the in-place attempt is sent ------------------------

    /// Playing with frames, the socket dropped at 3 s, the in-place attempt sent, `Reattached`
    /// not in yet. `what` is reported through the backoff and after; the time is 5 s.
    fn in_place_attempt_sent(what: Feed) -> Rig {
        let mut rig = playing();
        run_every(&mut rig, 100, 1_500, 3_000, Feed::Frames);
        rig.media.emit([DROPPED]);
        beat(&mut rig, 3_000, what);
        run_every(&mut rig, 100, 3_000, 5_000, what);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig
    }

    /// Emit `events` one heartbeat (100 ms) apart from 5 s, `what` reported with each.
    fn one_per_beat(rig: &mut Rig, events: &[CandidateEvent], what: Feed) -> u64 {
        let mut at = 5_000;
        for event in events {
            at += 100;
            rig.media.emit([event.clone()]);
            beat(rig, at, what);
        }
        at
    }

    /// Probes A and B (#172 item 1): video stops after the in-place attempt was sent, then
    /// `Reattached`, then `Recovered`, frames flowing throughout. Stayed `Reconnecting` for good
    /// (`media_attached && !media_ready`); now plays.
    #[test]
    fn probes_a_and_b_a_blip_before_reattached_with_frames_flowing_plays() {
        for (probe, stop) in [("A", video(interrupted)), ("B", video(attempt))] {
            // One event per heartbeat, and all three in one drain.
            for together in [false, true] {
                let mut rig = in_place_attempt_sent(Feed::Frames);
                let events = [stop.clone(), CandidateEvent::Reattached, video(recovered)];
                let at = if together {
                    rig.media.emit(events);
                    beat(&mut rig, 5_100, Feed::Frames);
                    5_100
                } else {
                    one_per_beat(&mut rig, &events, Feed::Frames)
                };
                run_every(&mut rig, 100, at, at + 2_000, Feed::Frames);
                assert_eq!(
                    rig.phase(),
                    PlaybackPhase::Playing,
                    "probe {probe}, together={together}"
                );
                assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
                // And nothing is left owed: the next drop is in place and plays on `Reattached`.
                rig.media.emit([DROPPED]);
                run_every(&mut rig, 100, at + 2_000, at + 6_000, Feed::Frames);
                assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 2]);
                rig.media.emit([CandidateEvent::Reattached]);
                beat(&mut rig, at + 6_100, Feed::Frames);
                assert_eq!(rig.phase(), PlaybackPhase::Playing);
            }
        }
    }

    /// Probes C and D (#172 item 2): video stops after the in-place attempt was sent, then
    /// `Recovered`, then `Reattached`, and no frame. Reached `Playing` with no frame; now waits
    /// for one, and escalates at the deadline if none comes.
    #[test]
    fn probes_c_and_d_a_frameless_blip_before_reattached_does_not_play() {
        for (probe, stop) in [("C", video(interrupted)), ("D", video(attempt))] {
            for together in [false, true] {
                let mut rig = in_place_attempt_sent(Feed::Silent);
                let events = [stop.clone(), video(recovered), CandidateEvent::Reattached];
                let at = if together {
                    rig.media.emit(events);
                    beat(&mut rig, 5_100, Feed::Silent);
                    5_100
                } else {
                    one_per_beat(&mut rig, &events, Feed::Silent)
                };
                let case = format!("probe {probe}, together={together}");
                assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "{case}");
                run(&mut rig, at, at + 10_000, Feed::Silent);
                assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "{case}");

                if probe == "C" {
                    // The frame it was waiting for.
                    beat(&mut rig, at + 10_500, Feed::Frames);
                    assert_eq!(rig.phase(), PlaybackPhase::Playing, "{case}");
                } else {
                    // None ever comes: the deadline, then a re-attach that asks for offers.
                    run_until(&mut rig, at + 10_000, at + 30_000, Feed::Silent, |rig| {
                        modes(rig).len() == 2
                    });
                    assert_eq!(
                        modes(&rig),
                        vec![ReattachMode::InPlace, ReattachMode::REQUEST_ALL],
                        "{case}"
                    );
                }
            }
        }
    }

    /// The same with `PeerConnected` as the engine's word that ICE is back (no `Recovered`): it
    /// ends the recovery in flight and proves no frame either.
    #[test]
    fn a_frameless_blip_ended_by_peer_connected_before_reattached_does_not_play() {
        for stop in [video(interrupted), video(attempt)] {
            let mut rig = in_place_attempt_sent(Feed::Silent);
            let events = [stop, video(connected), CandidateEvent::Reattached];
            let at = one_per_beat(&mut rig, &events, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            run(&mut rig, at, at + 10_000, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            beat(&mut rig, at + 10_500, Feed::Frames);
            assert_eq!(rig.phase(), PlaybackPhase::Playing);
        }
    }

    /// Frames that resume after a blip in that window prove the video: the session plays on
    /// them, before `Reattached` and with the picture static afterwards. `Reattached` then
    /// closes the episode, and nothing is left owed.
    #[test]
    fn frames_after_a_blip_before_reattached_play_and_stay_played_on_a_static_picture() {
        let mut rig = in_place_attempt_sent(Feed::Frames);
        let at = one_per_beat(
            &mut rig,
            &[video(interrupted), video(connected)],
            Feed::Silent,
        );
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "no frame yet");
        beat(&mut rig, at + 100, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run_every(&mut rig, 100, at + 100, at + 1_000, Feed::Heard);
        rig.media.emit([CandidateEvent::Reattached]);
        run(&mut rig, at + 1_000, at + 60_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        // The next drop is a new in-place episode that plays on `Reattached` alone.
        rig.media.emit([DROPPED]);
        run(&mut rig, at + 60_000, at + 63_000, Feed::Heard);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 2]);
        rig.media.emit([CandidateEvent::Reattached]);
        beat(&mut rig, at + 63_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// The browser candidate holds `Reattached` back while its video ladder is recovering, so
    /// `Recovered` is the last word policy gets for that attach. With frames flowing the session
    /// plays; without, it waits for one.
    #[test]
    fn a_blip_before_reattached_plays_on_frames_when_reattached_never_comes() {
        let mut rig = in_place_attempt_sent(Feed::Frames);
        let at = one_per_beat(&mut rig, &[video(attempt), video(recovered)], Feed::Frames);
        run_every(&mut rig, 100, at, at + 1_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);

        let mut rig = in_place_attempt_sent(Feed::Silent);
        let at = one_per_beat(&mut rig, &[video(attempt), video(recovered)], Feed::Silent);
        run(&mut rig, at, at + 10_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, at + 10_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    // --- #159 item 3: what clears the debt ------------------------------------------

    /// `FirstFrame` pays the debt wherever it was set, and leaves nothing owed: after it a
    /// socket drop re-attaches in place and plays on `Reattached` alone.
    #[test]
    fn first_frame_pays_the_debt_in_every_window_and_leaves_nothing_owed() {
        #[derive(Clone, Copy, Debug)]
        enum Window {
            Reconnecting,
            Backoff,
            AttemptSent,
            AfterReattached,
        }
        for window in [
            Window::Reconnecting,
            Window::Backoff,
            Window::AttemptSent,
            Window::AfterReattached,
        ] {
            let mut rig = playing();
            let stop = [video(interrupted), video(recovered)];
            let at = match window {
                Window::Reconnecting => {
                    rig.media.emit(stop);
                    beat(&mut rig, 2_000, Feed::Silent);
                    2_000
                }
                Window::Backoff => {
                    rig.media.emit([DROPPED]);
                    beat(&mut rig, 2_000, Feed::Silent);
                    rig.media.emit(stop);
                    beat(&mut rig, 2_100, Feed::Silent);
                    // The attempt goes out asking for the video, and is answered.
                    run(&mut rig, 2_100, 4_000, Feed::Silent);
                    4_000
                }
                Window::AttemptSent | Window::AfterReattached => {
                    rig.media.emit([DROPPED]);
                    beat(&mut rig, 2_000, Feed::Silent);
                    run(&mut rig, 2_000, 4_000, Feed::Silent);
                    rig.media.emit(stop);
                    beat(&mut rig, 4_100, Feed::Silent);
                    if matches!(window, Window::AfterReattached) {
                        rig.media.emit([CandidateEvent::Reattached]);
                        beat(&mut rig, 4_200, Feed::Silent);
                    }
                    4_200
                }
            };
            assert_ne!(rig.phase(), PlaybackPhase::Playing, "{window:?}");
            rig.media.emit([CandidateEvent::FirstFrame]);
            beat(&mut rig, at + 500, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{window:?}");

            let before = modes(&rig).len();
            rig.media.emit([DROPPED]);
            run(&mut rig, at + 500, at + 20_000, Feed::Silent);
            let after = modes(&rig);
            assert_eq!(
                after[before..],
                [ReattachMode::InPlace],
                "{window:?}: nothing owed after FirstFrame"
            );
            rig.media.emit([CandidateEvent::Reattached]);
            beat(&mut rig, at + 20_500, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{window:?}");
        }
    }

    /// The `Reattached`/`video_kept` clear: frames that resume in the backoff settle the debt,
    /// so the attempt goes out in place and `Reattached` alone plays, with nothing left owed.
    /// Without those frames the same `Reattached` does not play.
    #[test]
    fn reattached_counts_the_video_as_kept_only_once_frames_settled_the_debt() {
        for frames_resume in [true, false] {
            let mut rig = playing();
            rig.media.emit([video(interrupted), video(recovered)]);
            beat(&mut rig, 2_000, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            rig.media.emit([DROPPED]);
            beat(&mut rig, 2_100, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
            if frames_resume {
                beat(&mut rig, 2_200, Feed::Frames);
            }
            run(&mut rig, 2_200, 5_000, Feed::Silent);
            rig.media.emit([CandidateEvent::Reattached]);
            beat(&mut rig, 5_500, Feed::Silent);
            if frames_resume {
                assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
                assert_eq!(rig.phase(), PlaybackPhase::Playing);
                // The gate is clear: a `Running` poll and a later in-place drop both play.
                rig.media.emit([DROPPED]);
                run(&mut rig, 5_500, 9_000, Feed::Silent);
                assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 2]);
                rig.media.emit([CandidateEvent::Reattached]);
                beat(&mut rig, 9_500, Feed::Silent);
                assert_eq!(rig.phase(), PlaybackPhase::Playing);
            } else {
                assert_eq!(
                    modes(&rig),
                    vec![ReattachMode::RequestOffers {
                        video: true,
                        audio: false
                    }]
                );
                assert_ne!(rig.phase(), PlaybackPhase::Playing);
            }
        }
    }

    // --- adversarial orderings ------------------------------------------------------

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Report {
        /// Video stopped: `Interrupted`, or the engine's own `RecoveryAttempt`.
        Stop,
        Recovered,
        Reattached,
        PeerConnected,
        /// The signaling socket closes 1006.
        Drop,
    }

    /// Every order of the four engine reports: all 24, including the ones that end in a stop
    /// the engine never answers.
    fn orderings() -> Vec<Vec<Report>> {
        let reports = [
            Report::Stop,
            Report::Recovered,
            Report::Reattached,
            Report::PeerConnected,
        ];
        let mut out = Vec::new();
        for a in 0..4 {
            for b in 0..4 {
                for c in 0..4 {
                    for d in 0..4 {
                        let order = [a, b, c, d];
                        let mut seen = [false; 4];
                        order.iter().for_each(|index| seen[*index] = true);
                        if seen == [true; 4] {
                            out.push(order.iter().map(|i| reports[*i]).collect());
                        }
                    }
                }
            }
        }
        out
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Window {
        /// Playing, nothing dropped.
        Playing,
        /// The socket just dropped: the reports land across the backoff and the attempt.
        Backoff,
        /// The in-place attempt is out, `Reattached` not in.
        AttemptSent,
    }

    /// Answer every `Reattach` the engine has been sent and not yet answered, as a healthy
    /// engine does: `Reattached`, and a `FirstFrame` when the video was asked for.
    fn answer_reattaches(rig: &Rig, answered: &mut usize) {
        let sent = modes(rig);
        for mode in &sent[*answered..] {
            rig.media.emit([CandidateEvent::Reattached]);
            if mode.requests(PeerConnection::Video) || *mode == ReattachMode::Rebuild {
                rig.media.emit([CandidateEvent::FirstFrame]);
            }
        }
        *answered = sent.len();
    }

    /// `Interrupted`, `RecoveryAttempt`, `Recovered`, `Reattached` and `PeerConnected` in every
    /// order (all 24), in each window, with a 1006 at every position and without, with frames
    /// flowing and without: 1,728 cases. Three things hold in all of them:
    ///
    /// - **No frame, no `Playing`.** Once video has stopped, the session does not read
    ///   `Playing` until a frame arrives, whatever the engine reports.
    /// - **Frames flowing, not stranded.** With frames flowing and an engine that answers its
    ///   re-attaches, the session plays again, whichever completion event the order left out
    ///   (a stop the engine never answers included).
    /// - **No session is ended**, and none is sent a `DELETE` (`invariants`, every heartbeat).
    #[test]
    fn every_order_of_stop_recovered_reattached_connected_and_1006() {
        let mut cases = 0;
        for window in [Window::Playing, Window::Backoff, Window::AttemptSent] {
            for ladder in [false, true] {
                for order in orderings() {
                    for drop_at in std::iter::once(None).chain((0..=order.len()).map(Some)) {
                        for frames in [false, true] {
                            let mut sequence = order.clone();
                            if let Some(index) = drop_at {
                                sequence.insert(index, Report::Drop);
                            }
                            let case =
                                format!("{window:?} ladder={ladder} frames={frames} {sequence:?}");
                            ordering_case(window, ladder, &sequence, frames, &case);
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 3 * 2 * 24 * 6 * 2);
        assert_eq!(cases, 1_728);
    }

    fn ordering_case(window: Window, ladder: bool, sequence: &[Report], frames: bool, case: &str) {
        let what = if frames { Feed::Frames } else { Feed::Silent };
        let mut rig = playing();
        run_every(&mut rig, 100, 1_500, 3_000, Feed::Frames);
        let mut at = 3_000;
        match window {
            Window::Playing => {}
            Window::Backoff => {
                rig.media.emit([DROPPED]);
                beat(&mut rig, 3_100, what);
                at = 3_100;
            }
            Window::AttemptSent => {
                rig.media.emit([DROPPED]);
                run_every(&mut rig, 100, 3_000, 4_000, what);
                assert_eq!(modes(&rig), vec![ReattachMode::InPlace], "{case}");
                at = 4_000;
            }
        }

        let mut stopped = false;
        for report in sequence {
            at += 100;
            rig.media.emit([match report {
                Report::Stop if ladder => video(attempt),
                Report::Stop => video(interrupted),
                Report::Recovered => video(recovered),
                Report::Reattached => CandidateEvent::Reattached,
                Report::PeerConnected => video(connected),
                Report::Drop => DROPPED,
            }]);
            stopped |= *report == Report::Stop;
            beat(&mut rig, at, what);
            if stopped && !frames {
                assert_ne!(rig.phase(), PlaybackPhase::Playing, "{case} at {report:?}");
            }
        }

        if !frames {
            // Three more seconds, and the engine answering the re-attaches it was sent with
            // `Reattached` alone: still no frame, still not `Playing`.
            let mut answered = 0;
            let until = at + 3_000;
            while at < until {
                at += 100;
                let sent = modes(&rig).len();
                if sent > answered {
                    rig.media.emit([CandidateEvent::Reattached]);
                    answered = sent;
                }
                beat(&mut rig, at, Feed::Silent);
                assert_ne!(rig.phase(), PlaybackPhase::Playing, "{case} t={at}");
            }
        }

        // A healthy engine from here: frames, and every re-attach answered.
        let mut answered = modes(&rig).len();
        if window != Window::Playing && answered > 0 && rig.phase() != PlaybackPhase::Playing {
            // The attach in flight when the reports ended is answered too.
            answered -= 1;
        }
        let until = at + 20_000;
        while at < until {
            at += 100;
            answer_reattaches(&rig, &mut answered);
            beat(&mut rig, at, Feed::Frames);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "{case}: stranded");
        assert!(rig.phase().is_live());
    }

    // --- #213 review: regression tests, one group per finding -------------------------

    fn stops(rig: &Rig) -> usize {
        rig.control.lock().unwrap().stops.len()
    }

    fn mints(rig: &Rig) -> usize {
        rig.control.lock().unwrap().mints
    }

    /// Finding 1. An in-place attempt whose socket opens (`SignalingOpened`), then a video
    /// recovery, then frames, and no `Reattached`: the session plays, and that closes the
    /// episode. Left open, its 120 s budget kept running under the playback, and a socket lost
    /// two minutes later failed the session and sent a `DELETE`.
    #[test]
    fn playing_again_on_a_confirmed_socket_closes_the_episode_and_its_budget() {
        let mut rig = in_place_attempt_sent(Feed::Frames);
        let at = one_per_beat(
            &mut rig,
            &[
                CandidateEvent::SignalingOpened,
                video(attempt),
                video(recovered),
            ],
            Feed::Frames,
        );
        run(&mut rig, at, 130_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([DROPPED]);
        beat(&mut rig, 130_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        assert_eq!(stops(&rig), 0, "{}", problem_message(&rig));
        // A new episode: in place, and it plays on `Reattached`.
        run(&mut rig, 130_500, 133_000, Feed::Frames);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 2]);
        rig.media.emit([CandidateEvent::Reattached]);
        beat(&mut rig, 133_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 1, the socket never confirmed: the session still plays on its frames (finding
    /// 5), the episode stays open, and its budget is put down rather than left running. A
    /// socket lost minutes later is a retry inside the episode with the budget whole, not a
    /// failure.
    #[test]
    fn playing_again_on_an_unconfirmed_socket_puts_the_episode_budget_down() {
        let mut rig = in_place_attempt_sent(Feed::Frames);
        let at = one_per_beat(&mut rig, &[video(attempt), video(recovered)], Feed::Frames);
        run(&mut rig, at, 400_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        // Minutes later the socket is lost. With the budget left running from the first drop
        // this failed the session here.
        rig.media.emit([DROPPED]);
        beat(&mut rig, 400_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        // A retry inside the same episode, in place, with the budget whole: a second loss a
        // hundred seconds on is still inside it.
        run(&mut rig, 400_500, 500_000, Feed::Frames);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 2]);
        rig.media.emit([DROPPED]);
        run(&mut rig, 500_000, 503_000, Feed::Frames);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace; 3]);
        rig.media.emit([CandidateEvent::Reattached]);
        beat(&mut rig, 503_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 2. The frame deadline's re-attach has its own budget. After the first rung, four
    /// mints are refused and the fifth lands; the second rung must still be a rebuild, not the
    /// attempt that exhausts the ordinary budget and ends the session.
    #[test]
    fn a_deadline_reattach_does_not_spend_the_budget_that_fails_a_session() {
        let mut control = running_control();
        control.mints = (0..4).map(|_| Err(agent_not_connected())).collect();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 90_000, Feed::Heard);
        assert_eq!(stops(&rig), 0, "{}", problem_message(&rig));
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
        );
        assert_eq!(mints(&rig), 6, "four refused, then one for each rung");
        // Each rung starts the attempt count afresh: the rebuild is its first attempt, at the
        // first attempt's backoff, not the sixth of one long recovery.
        let attempt = rig
            .player
            .state()
            .session
            .as_ref()
            .unwrap()
            .reconnect_attempt;
        assert_eq!(attempt, 1);
    }

    /// Finding 2, a control plane that refuses every mint after the first rung: the stall clock
    /// started that re-attach over a path that may be healthy (a static picture), so no number
    /// of refusals ends the session. Round 3, finding D: nor does it ask for ever. It asks at
    /// the ladder's pace for 120 s from the rung, then stops, and the session stays as it is.
    #[test]
    fn a_deadline_reattach_whose_mints_all_fail_stops_asking_and_ends_nothing() {
        let mut control = running_control();
        control.mints = (0..200).map(|_| Err(agent_not_connected())).collect();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        // The rung fires at 21 s; its bound is 120 s later, and the last mint inside it is
        // answered within one backoff of that.
        run(&mut rig, 1_000, 160_000, Feed::Heard);
        let asked = mints(&rig);
        assert!(
            (8..40).contains(&asked),
            "retried at the ladder's pace, not every heartbeat: {asked}"
        );
        run(&mut rig, 160_000, 600_000, Feed::Heard);
        assert_eq!(mints(&rig), asked, "no mint after the bound");
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        assert_eq!(stops(&rig), 0);
        // What the replaced socket still reports changes nothing about a session left there.
        rig.media.emit([
            CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::HostOffer,
                signature: video_signature("H264"),
            },
            CandidateEvent::Reattached,
        ]);
        run(&mut rig, 600_000, 610_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        assert_eq!(mints(&rig), asked);
    }

    /// The ordinary budget still bounds a real transport failure: the same refusals after an
    /// engine-reported drop end the session as before.
    #[test]
    fn a_transport_drop_whose_mints_all_fail_still_exhausts_the_ordinary_budget() {
        let mut control = running_control();
        control.mints = (0..200).map(|_| Err(agent_not_connected())).collect();
        let mut rig = Rig::signed_in(control);
        rig.play();
        rig.media.emit([CandidateEvent::Disconnected]);
        let mut at = 1_000;
        while at < 120_000 && rig.phase() != PlaybackPhase::Failed {
            at += BEAT_MS;
            rig.tick(at);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed, "t={at}");
        assert_eq!(rig.control.lock().unwrap().stops.len(), 1);
    }

    /// Finding 3. A full drop schedules its re-attach; an `SdpObserved` the old socket reports
    /// late, before the retry is dispatched, moved `Reattaching` to `Signaling`, where the
    /// retry is never performed. It is ignored: the re-attach goes out and the session plays.
    #[test]
    fn late_negotiation_progress_does_not_cancel_a_scheduled_reattach() {
        let mut rig = playing();
        run(&mut rig, 1_500, 42_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        rig.media.emit([
            CandidateEvent::SdpObserved {
                peer: PeerConnection::Video,
                role: SdpRole::HostOffer,
                signature: video_signature("H264"),
            },
            CandidateEvent::TrackReady {
                track: TrackKind::Video,
            },
        ]);
        beat(&mut rig, 42_500, Feed::Silent);
        assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);
        rig.media.emit([KEPT]);
        run(&mut rig, 42_500, 46_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 4. A rebuilt peer has a new input channel: what the old one proved about being
    /// heard is forgotten. A replacement that shows its first frame and then a static picture,
    /// on a host that answers no ping, is not timed: it stays `Playing`, with no re-attach.
    #[test]
    fn a_rebuilt_peer_that_answers_no_ping_is_not_timed_by_the_old_peers_pongs() {
        let mut rig = playing();
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        run(&mut rig, 1_500, 3_500, Feed::Silent);
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, 4_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, 4_000, 300_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
        // Once the new peer is reported heard, its silence means something again.
        beat(&mut rig, 300_500, Feed::Heard);
        run(&mut rig, 300_500, 300_000 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        beat(&mut rig, 300_500 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// Finding 4, the samples themselves. After a rebuild is sent, frame and `VideoPeerHeard`
    /// samples still arriving from the replaced run are no evidence about the replacement: they
    /// neither play the session nor arm the `Playing` clock. Its `FirstFrame` is the fence.
    #[test]
    fn samples_from_a_replaced_run_are_no_evidence_before_the_first_frame() {
        let mut rig = playing();
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        run(&mut rig, 1_500, 3_500, Feed::Silent);
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
        // The old run, still tearing down: frames and heard samples for five seconds.
        run(&mut rig, 3_500, 8_500, Feed::Frames);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, 9_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        // Nothing the old run reported armed the clock for the new peer.
        run(&mut rig, 9_000, 200_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
    }

    /// Finding 5. `RecoveryAttempt`, then `PeerConnected` as the engine's last word (no
    /// `Recovered`, no `Reattached`, no socket confirmation), frames flowing: it plays.
    #[test]
    fn connected_video_with_frames_flowing_plays_without_recovered_or_reattached() {
        let mut rig = in_place_attempt_sent(Feed::Frames);
        let at = one_per_beat(&mut rig, &[video(attempt), video(connected)], Feed::Frames);
        run_every(&mut rig, 100, at, at + 1_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, at + 1_000, 180_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
    }

    /// Finding 5, no completion event at all: `RecoveryAttempt` and then frames for good. One
    /// frame is not proof while the engine still reports the recovery in flight (a buffered
    /// frame can drain); two seconds of them is, and the session plays.
    #[test]
    fn frames_that_keep_flowing_end_a_recovery_the_engine_never_reports_complete() {
        for stop in [video(attempt), video(interrupted)] {
            let mut rig = playing();
            rig.media.emit([stop]);
            beat(&mut rig, 2_000, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            // One frame, then nothing: a frame from before draining late.
            beat(&mut rig, 2_500, Feed::Frames);
            run(&mut rig, 2_500, 10_000, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "one frame");
            // Frames that keep coming.
            run(&mut rig, 10_000, 11_500, Feed::Frames);
            assert_eq!(
                rig.phase(),
                PlaybackPhase::Reconnecting,
                "a second and a half"
            );
            run(&mut rig, 11_500, 12_500, Feed::Frames);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "two seconds of frames");
            assert_eq!(modes(&rig), vec![]);
            // And the recovery is over as far as policy goes: a drop now is in place.
            rig.media.emit([DROPPED]);
            run(&mut rig, 12_500, 15_000, Feed::Frames);
            assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        }
    }

    /// Finding 5, the full-drop window: a frameless recovery, a 1006, the deadline's full drop,
    /// then `Reattached` alone and frames. The engine sends no `FirstFrame`; frames play it.
    #[test]
    fn frames_after_a_full_drop_reattach_play_once_the_engine_says_it_kept_its_peers() {
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered), DROPPED]);
        run(&mut rig, 1_500, 23_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "the deadline");
        // A `Reattached` the replaced socket reports late, before the retry is dispatched, is
        // not the retry's: it neither marks the engine attached nor cancels the attempt.
        rig.media.emit([CandidateEvent::Reattached]);
        run(&mut rig, 23_000, 24_500, Feed::Silent);
        assert_eq!(modes(&rig).last(), Some(&ReattachMode::REQUEST_ALL));
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([KEPT, CandidateEvent::Reattached]);
        run(&mut rig, 24_500, 26_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, 26_000, 180_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 6, from policy's side: after both rungs the session waits in `Connecting` for as
    /// long as nothing arrives, and the session model still shows the rejoin, then the stalled
    /// state with its two actions.
    #[test]
    fn the_wait_after_both_rungs_keeps_its_rejoin_presentation_and_then_reads_stalled() {
        use quasar_client_core::session_view::lifecycle::{
            Life, LifeInputs, StalledAction, State, REJOIN_GRACE_MS,
        };
        let mut control = running_control();
        control.listed = vec![record(ServerSessionState::Running)];
        let mut rig = rig_on(control);
        rig.play();
        beat(&mut rig, 1_500, Feed::Heard);
        let mut life = Life::default();
        let mut dropped_at = None;
        for at in (2_000..=400_000u64).step_by(BEAT_MS as usize) {
            beat(&mut rig, at, Feed::Silent);
            let state = rig.player.state().clone();
            life.observe(&state, None, None, false, false, at);
            let view = life.view(LifeInputs {
                state: &state,
                card_shown: None,
                loader_up: false,
                session_shown: state.session.as_ref(),
                offer_scope: None,
                now_ms: at,
            });
            if rig.phase() == PlaybackPhase::Playing {
                assert_eq!(view.state, State::Playing, "t={at}");
                continue;
            }
            let since = *dropped_at.get_or_insert(at);
            let expected = if at - since >= REJOIN_GRACE_MS {
                State::RejoinStalled
            } else {
                State::Rejoining
            };
            assert_eq!(view.state, expected, "t={at} in {:?}", rig.phase());
            assert!(
                life.rejoin_alert(at).is_some(),
                "t={at} in {:?}",
                rig.phase()
            );
        }
        assert_eq!(dropped_at, Some(1_500 + STALL_MS));
        assert_eq!(rig.phase(), PlaybackPhase::Connecting);
        assert_eq!(modes(&rig).len(), 2);

        // The stalled state's Rejoin, dispatched as core says: no DELETE, a fresh attach.
        for action in StalledAction::Rejoin.actions(session_id()) {
            rig.player.dispatch(action);
        }
        assert_eq!(stops(&rig), 0);
        rig.media.emit_playing();
        beat(&mut rig, 400_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 7. Rungs are forgiven by playing on a frame, watched or not: both rungs spent,
    /// then a `FirstFrame` while the picture is hidden. Shown again, a new frameless recovery
    /// gets both rungs again.
    #[test]
    fn rungs_spent_are_forgiven_by_playback_while_the_picture_is_hidden() {
        use quasar_client_core::player::PresentationContext;
        let hide = |rig: &mut Rig, hidden: bool| {
            rig.player
                .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
                    hidden,
                    display_refresh_hz: None,
                }));
        };
        let mut rig = playing();
        run(&mut rig, 1_500, 90_000, Feed::Silent);
        assert_eq!(modes(&rig).len(), 2);
        hide(&mut rig, true);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, 90_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        hide(&mut rig, false);
        run(&mut rig, 90_500, 100_000, Feed::Heard);
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 100_000, 220_000, Feed::Heard);
        assert_eq!(modes(&rig).len(), 4, "{:?}", modes(&rig));
    }

    /// Finding 8. `Reattached` says the socket is up, not that a video recovery the engine has
    /// in flight is over. The frame deadline stays held: no competing full drop at 20 s.
    #[test]
    fn reattached_does_not_end_a_video_recovery_the_engine_has_in_flight() {
        let mut rig = in_place_attempt_sent(Feed::Silent);
        rig.media.emit([video(attempt), CandidateEvent::Reattached]);
        run(&mut rig, 5_000, 120_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        // The engine ends it; from there the deadline runs, and a frame plays.
        rig.media.emit([video(recovered)]);
        beat(&mut rig, 120_500, Feed::Silent);
        beat(&mut rig, 121_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Finding 9 (#159 item 4). A frame from before the stop, delivered with it, proves nothing
    /// about the video since: with only pongs after it, the session does not play.
    #[test]
    fn a_frame_from_before_the_stop_does_not_pay_the_debt() {
        // Delivered in the same drain as the attempt, `Recovered` and `Reattached`.
        let mut rig = in_place_attempt_sent(Feed::Silent);
        sample(&rig, MetricName::FramesDecoded, 4_900);
        rig.media
            .emit([video(attempt), video(recovered), CandidateEvent::Reattached]);
        beat(&mut rig, 5_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        run(&mut rig, 5_500, 20_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);

        // The same on a playing session: stop, recovery and a frame stamped with the stop's
        // own time, all in one drain.
        let mut rig = playing();
        rig.media.emit([video(interrupted), video(recovered)]);
        beat(&mut rig, 2_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        // Delivered a drain late, stamped before the stop: still from before.
        sample(&rig, MetricName::FramesDecoded, 1_900);
        beat(&mut rig, 2_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        // A frame observed after it plays.
        beat(&mut rig, 3_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// A short blip on a picture that keeps moving costs one heartbeat out of `Playing`: the
    /// frames of the next drain are from after it.
    #[test]
    fn a_blip_with_frames_never_stopping_plays_again_at_the_next_frames() {
        let mut rig = playing();
        run(&mut rig, 1_500, 3_000, Feed::Frames);
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 3_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        beat(&mut rig, 4_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, 4_000, 180_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig), vec![]);
    }

    // --- pins the review asked for ---------------------------------------------------

    /// A `takeover_rate_limited` on video while `Playing` means no video arrives on that peer.
    /// The `Playing` clock is not held for it: with the peer unheard the session reads
    /// `Reconnecting` at the bound. The frame deadline is held, so nothing is re-attached while
    /// the host's window passes.
    #[test]
    fn a_takeover_wait_while_playing_still_stalls_and_holds_the_deadline() {
        let mut rig = playing();
        rig.media.emit([CandidateEvent::SignalingError {
            peer: PeerConnection::Video,
            code: Some(SignalingErrorCode::TakeoverRateLimited),
            message: "too many".into(),
        }]);
        run(&mut rig, 1_500, 1_000 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        beat(&mut rig, 1_500 + STALL_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        run(&mut rig, 1_500 + STALL_MS, 58_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        assert_eq!(modes(&rig), vec![]);
    }

    /// The gap that counts as unobserved is over five seconds between two heartbeats: at 4.9 s
    /// the silence is charged and the session stalls, at 5.1 s the clock starts over each time.
    #[test]
    fn heartbeats_up_to_five_seconds_apart_are_observed_time() {
        for (step, expected) in [
            (4_900, PlaybackPhase::Reconnecting),
            (5_100, PlaybackPhase::Playing),
        ] {
            let mut rig = playing();
            run_every(&mut rig, step, 1_500, 1_500 + step * 5, Feed::Silent);
            assert_eq!(rig.phase(), expected, "step {step}");
        }
    }

    /// An app swap may pause the stream on purpose: neither clock runs while one is in flight.
    #[test]
    fn a_swap_in_flight_is_not_watched() {
        let mut rig = playing();
        rig.player.dispatch(PlayerAction::SwapApp {
            app_id: Uuid::from_u128(0xb002),
        });
        run(&mut rig, 1_500, 90_000, Feed::Silent);
        assert!(modes(&rig).is_empty());
        rig.media.emit([CandidateEvent::SwapContinuous]);
        beat(&mut rig, 90_500, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// The GStreamer order after a deadline's full drop: `Reattached` then `FirstFrame`.
    #[test]
    fn a_deadline_reattach_answered_in_the_gstreamer_order_plays() {
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered), DROPPED]);
        run(&mut rig, 1_500, 24_000, Feed::Silent);
        assert_eq!(modes(&rig).last(), Some(&ReattachMode::REQUEST_ALL));
        rig.media
            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
        run(&mut rig, 24_000, 180_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    // --- #213 review, round 2 ------------------------------------------------------

    /// Raw heartbeats, with no zero-DELETE check: for the tests below in which a real failure,
    /// or the server's own verdict, is allowed to end the session.
    fn run_unchecked(rig: &mut Rig, from: u64, to: u64, what: Feed) {
        let mut at = from + BEAT_MS;
        while at <= to {
            set_clock(at);
            feed(rig, what, at);
            rig.tick(at);
            at += BEAT_MS;
        }
    }

    /// A frameless recovery on a heard peer whose deadline re-attach is refused four mints and
    /// lands on the fifth: playing at 1 s, the rig at the time the re-attach went out.
    fn deadline_reattach_after_four_refused_mints() -> (Rig, u64) {
        let mut control = running_control();
        control.mints = (0..4).map(|_| Err(agent_not_connected())).collect();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);
        assert_eq!(mints(&rig), 5);
        // The refused mints are not carried into what follows the attach.
        let attempt = rig
            .player
            .state()
            .session
            .as_ref()
            .unwrap()
            .reconnect_attempt;
        assert_eq!(attempt, 1);
        (rig, at)
    }

    /// H1, path A. The mints the deadline's re-attach was refused are not attempts of the next
    /// real failure: after four refusals and an attach, one transport failure of any kind is a
    /// first failure, re-attached, and not the one that exhausts the budget and sends a
    /// `DELETE`.
    #[test]
    fn a_real_failure_after_a_refused_deadline_reattach_is_a_first_failure() {
        let failures = [
            ("1006", DROPPED),
            ("4409", CandidateEvent::CloseObserved { code: 4409 }),
            ("4401", CandidateEvent::CloseObserved { code: 4401 }),
            ("Disconnected", CandidateEvent::Disconnected),
        ];
        for (kind, failure) in failures {
            let (mut rig, at) = deadline_reattach_after_four_refused_mints();
            rig.media.emit([failure]);
            beat(&mut rig, at + BEAT_MS, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{kind}");
            // It is re-attached, and plays on the frame that brings.
            let again = run_until(&mut rig, at + BEAT_MS, at + 10_000, Feed::Heard, |rig| {
                modes(rig).len() == 2
            });
            rig.media
                .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
            beat(&mut rig, again + BEAT_MS, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{kind}");
        }
    }

    /// H1, path A with `4500` (the relay is down): the host-lost ladder starts from its first
    /// attempt and gets its failover tries.
    #[test]
    fn a_relay_loss_after_a_refused_deadline_reattach_gets_its_failover_attempts() {
        let (mut rig, at) = deadline_reattach_after_four_refused_mints();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4500 }]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        let before = mints(&rig);
        run(&mut rig, at + BEAT_MS, at + 3_000, Feed::Silent);
        assert!(mints(&rig) > before, "a failover attempt is made");
    }

    /// H1, path B. The poll reports the host lost while the deadline's re-attach is still being
    /// refused its mints: the failover starts with the attempt budget whole, instead of failing
    /// on that heartbeat with no attempt made. A host that stays lost still ends the session
    /// after the ordinary five.
    #[test]
    fn host_lost_during_a_refused_deadline_reattach_gets_its_failover_attempts() {
        let mut control = running_control();
        control.mints = (0..200).map(|_| Err(agent_not_connected())).collect();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        // The deadline at 21 s, then refusals at the ladder's pace until four are spent.
        let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| mints(rig) == 4);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);

        let mut lost = record(ServerSessionState::Running);
        lost.state_detail = Some("host_lost".into());
        armed.lock().unwrap().session_reads.push_back(Ok(lost));
        beat(&mut rig, at + BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        assert_eq!(stops(&rig), 0);
        let before = mints(&rig);
        run(&mut rig, at + BEAT_MS, at + 3_000, Feed::Silent);
        assert!(mints(&rig) > before, "a failover attempt is made");

        // The host never comes back: the ordinary bound ends it.
        let mut now = at + 3_000;
        while now < at + 120_000 && rig.phase() != PlaybackPhase::Failed {
            now += BEAT_MS;
            let mut lost = record(ServerSessionState::Running);
            lost.state_detail = Some("host_lost".into());
            armed.lock().unwrap().session_reads.push_back(Ok(lost));
            set_clock(now);
            rig.tick(now);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
    }

    /// M1. A re-attach that asks for both offers may be served on new peer connections, and
    /// policy cannot tell from the command: until the engine says, nothing is evidence. Frames
    /// the replaced run is still decoding do not play the new attach.
    #[test]
    fn a_request_all_reattach_is_unproven_until_the_engine_reports_its_run() {
        for answer in [None, Some(REPLACED), Some(KEPT)] {
            let mut rig = playing();
            rig.media.emit([CandidateEvent::Disconnected]);
            run(&mut rig, 1_500, 3_000, Feed::Frames);
            assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);
            assert_ne!(
                rig.phase(),
                PlaybackPhase::Playing,
                "{answer:?}: unanswered"
            );
            let case = format!("{answer:?}");
            match answer {
                // New peer connections, or an engine that never says: only a `FirstFrame`.
                None
                | Some(CandidateEvent::AttachServed {
                    new_peer_connections: true,
                }) => {
                    rig.media.emit(answer.clone());
                    run(&mut rig, 3_000, 30_000, Feed::Frames);
                    assert_ne!(rig.phase(), PlaybackPhase::Playing, "{case}");
                    rig.media.emit([CandidateEvent::FirstFrame]);
                    beat(&mut rig, 30_500, Feed::Silent);
                    assert_eq!(rig.phase(), PlaybackPhase::Playing, "{case}");
                    // The new peer has not been reported heard: its static picture is left alone.
                    run(&mut rig, 30_500, 200_000, Feed::Silent);
                    assert_eq!(rig.phase(), PlaybackPhase::Playing, "{case}");
                }
                // Kept: its frames are the video flowing.
                Some(_) => {
                    rig.media.emit(answer.clone());
                    run(&mut rig, 3_000, 4_000, Feed::Frames);
                    assert_eq!(rig.phase(), PlaybackPhase::Playing, "{case}");
                }
            }
        }
    }

    /// M1, the other way round: an in-place re-attach the engine could only serve on new peer
    /// connections (its own engine had ended). The report fences it like a rebuild: no sample
    /// is evidence before the `FirstFrame`, and the old peer's pongs are forgotten.
    #[test]
    fn an_in_place_reattach_served_on_new_peers_is_fenced_like_a_rebuild() {
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered), DROPPED]);
        run(&mut rig, 1_500, 4_000, Feed::Silent);
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::RequestOffers {
                video: true,
                audio: false
            }]
        );
        rig.media.emit([REPLACED]);
        run(&mut rig, 4_000, 10_000, Feed::Frames);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media
            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
        beat(&mut rig, 10_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, 10_500, 200_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// M2. After a rung, the attach it sent is as tolerant of a control-plane restart as an
    /// in-place episode: a 1006 and then refused mints are retried for the same 120 s, not
    /// ended at the fifth attempt.
    #[test]
    fn a_socket_lost_after_a_rung_is_retried_for_the_in_place_budget() {
        let mut control = running_control();
        // The rung's own mint, then a restart that refuses eight.
        control.mints = std::iter::once(Ok(signaling()))
            .chain((0..8).map(|_| Err(agent_not_connected())))
            .collect();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        rig.media.emit([DROPPED]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        // Eight refusals later it is still trying, and the ninth mint lands.
        let again = run_until(&mut rig, at + BEAT_MS, at + 100_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(mints(&rig), 10);
        rig.media
            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
        beat(&mut rig, again + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// M2, the bound: a control plane that never comes back ends the session when that budget
    /// is spent, as it ends an in-place episode. This one is a real failure, and it may.
    #[test]
    fn a_socket_lost_after_a_rung_ends_when_the_in_place_budget_is_spent() {
        let mut control = running_control();
        control.mints = std::iter::once(Ok(signaling()))
            .chain((0..400).map(|_| Err(agent_not_connected())))
            .collect();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        rig.media.emit([DROPPED]);
        run_unchecked(&mut rig, at, at + 110_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "110 s in");
        run_unchecked(&mut rig, at + 110_000, at + 140_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
        assert!(
            problem_message(&rig).contains("could not be re-attached within 120 s"),
            "{}",
            problem_message(&rig)
        );
    }

    /// M3. On the rung path refused mints are retried without a bound, but the server saying
    /// the session is gone is not a refusal to wait out. A `404` on the mint reads the session
    /// once: one the server has ended ends here with the server's state and no failure.
    #[test]
    fn a_session_the_server_has_ended_ends_the_deadline_reattach() {
        let mut control = running_control();
        control.mints = (0..50).map(|_| Err(ControlFailure::SessionGone)).collect();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 1_000, 30_000, Feed::Heard, |rig| {
            rig.phase() == PlaybackPhase::Reattaching
        });
        // The read `end_on_session_not_found` makes: the server stopped it.
        armed.lock().unwrap().session_reads.extend([
            Ok(record(ServerSessionState::Running)),
            Ok(record(ServerSessionState::Stopped)),
        ]);
        run_unchecked(&mut rig, at, at + 2_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(mints(&rig), 1, "one mint, not a retry loop");
    }

    /// M3, a session the server no longer has at all (the mint and the read both `404`): it
    /// ends, as a `4404` ends it, instead of re-attaching for good.
    #[test]
    fn a_session_the_server_no_longer_has_ends_the_deadline_reattach() {
        for gone in [
            ControlFailure::SessionGone,
            ControlFailure::SessionNotReconnectable,
        ] {
            let mut control = running_control();
            control.mints = (0..50).map(|_| Err(gone.clone())).collect();
            let armed = control.armed.clone();
            let mut rig = rig_on(control);
            rig.play();
            rig.media.emit([video(attempt), video(recovered)]);
            let at = run_until(&mut rig, 1_000, 30_000, Feed::Heard, |rig| {
                rig.phase() == PlaybackPhase::Reattaching
            });
            armed.lock().unwrap().session_reads.extend([
                Ok(record(ServerSessionState::Running)),
                Err(ControlFailure::SessionGone),
            ]);
            run_unchecked(&mut rig, at, at + 2_000, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Failed, "{gone:?}");
            assert!(
                problem_message(&rig).contains("no longer available"),
                "{}",
                problem_message(&rig)
            );
            assert_eq!(mints(&rig), 1, "{gone:?}: one mint, not a retry loop");
        }
    }

    /// The same verdict as the server words it. Every released control plane answers the mint
    /// for an ended session with `409 conflict`, not the contract's
    /// `409 session_not_reconnectable`: built through the mint's own mapping, either ends the
    /// deadline re-attach after one mint.
    #[test]
    fn a_409_mint_of_either_code_ends_the_deadline_reattach() {
        for code in ["conflict", "session_not_reconnectable"] {
            let refused = || {
                ControlFailure::from_signaling_mint(ApiError::from_status(
                    409,
                    ErrorDetails {
                        code: Some(code.to_owned()),
                        ..ErrorDetails::default()
                    },
                ))
            };
            let mut control = running_control();
            control.mints = (0..50).map(|_| Err(refused())).collect();
            let armed = control.armed.clone();
            let mut rig = rig_on(control);
            rig.play();
            rig.media.emit([video(attempt), video(recovered)]);
            let at = run_until(&mut rig, 1_000, 30_000, Feed::Heard, |rig| {
                rig.phase() == PlaybackPhase::Reattaching
            });
            // The poll still says running, so only the mint's verdict can end it; the read it
            // prompts finds the session gone.
            armed.lock().unwrap().session_reads.extend([
                Ok(record(ServerSessionState::Running)),
                Err(ControlFailure::SessionGone),
            ]);
            run_unchecked(&mut rig, at, at + 2_000, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Failed, "{code}");
            assert!(
                problem_message(&rig).contains("no longer available"),
                "{code}: {}",
                problem_message(&rig)
            );
            assert_eq!(mints(&rig), 1, "{code}: one mint, not a retry loop");
        }
    }

    /// One confirmed drop: 1006, the in-place attempt, a blip and frames, and the replacement
    /// socket reported open either before the session plays again (`socket_first`) or after.
    /// Either way the socket is confirmed and the session plays, so the episode is closed.
    fn confirmed_drop(rig: &mut Rig, at: u64, socket_first: bool) {
        let tick = |rig: &mut Rig, now: u64, what: Feed| {
            set_clock(now);
            feed(rig, what, now);
            rig.tick(now);
        };
        rig.media.emit([DROPPED]);
        tick(rig, at, Feed::Silent);
        for step in 1..=20 {
            tick(rig, at + step * 100, Feed::Silent);
        }
        if socket_first {
            rig.media.emit([CandidateEvent::SignalingOpened]);
        }
        rig.media.emit([video(attempt), video(recovered)]);
        for step in 1..=5 {
            tick(rig, at + 2_000 + step * 100, Feed::Frames);
        }
        if !socket_first {
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "on its frames");
            rig.media.emit([CandidateEvent::SignalingOpened]);
            tick(rig, at + 2_600, Feed::Frames);
        }
    }

    /// The confirmed close is a real close: each such outage is an episode of its own, so the
    /// cap on episodes without a minute of stable signaling applies. Twelve in quick succession
    /// are allowed and the thirteenth ends the session; twenty a minute and a half apart are
    /// all forgiven. (Left open with only the budget put down, the fast run never ends.)
    #[test]
    fn confirmed_episodes_count_against_the_cap_and_are_forgiven_after_a_stable_minute() {
        for socket_first in [true, false] {
            let mut rig = playing();
            let mut at = 2_000;
            for drop in 1..=12 {
                confirmed_drop(&mut rig, at, socket_first);
                assert_eq!(rig.phase(), PlaybackPhase::Playing, "drop {drop}");
                at += 3_000;
            }
            rig.media.emit([DROPPED]);
            set_clock(at);
            rig.tick(at);
            assert_eq!(
                rig.phase(),
                PlaybackPhase::Failed,
                "the thirteenth, socket_first={socket_first}"
            );
            assert!(
                problem_message(&rig).contains("signaling kept dropping"),
                "{}",
                problem_message(&rig)
            );

            let mut rig = playing();
            let mut at = 2_000;
            for drop in 1..=20 {
                confirmed_drop(&mut rig, at, socket_first);
                assert_eq!(rig.phase(), PlaybackPhase::Playing, "slow drop {drop}");
                run(&mut rig, at + 3_000, at + 90_000, Feed::Frames);
                at += 90_000;
            }
            assert_eq!(rig.phase(), PlaybackPhase::Playing);
        }
    }

    /// L2 at policy's level: a heartbeat held up for three seconds delivers three seconds of
    /// frames in one drain, and that is the flow proven. One frame per three-second heartbeat
    /// is not.
    #[test]
    fn frames_delivered_late_in_one_drain_still_prove_the_flow() {
        let mut rig = playing();
        rig.media.emit([video(attempt)]);
        beat(&mut rig, 2_000, Feed::Silent);
        // Sparse: one frame at each three-second heartbeat.
        for at in [5_000, 8_000, 11_000, 14_000] {
            beat(&mut rig, at, Feed::Frames);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting, "t={at}");
        }
        // One late drain carrying every frame of the last three seconds.
        for stamp in (14_100..=17_000).step_by(100) {
            sample(&rig, MetricName::FramesDecoded, stamp);
        }
        beat(&mut rig, 17_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// L1, the known cost of fencing at the drain: a blip, its recovery and its only frame in
    /// one drain, then a static picture. The frame is as old as the stop, so it does not pay
    /// the debt; nothing fresher arrives, and the deadline's full drop is what plays it again.
    #[test]
    fn a_blip_whose_only_frame_shares_its_drain_costs_a_reattach_on_a_static_picture() {
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 2_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        let at = run_until(&mut rig, 2_000, 30_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert!(at >= 2_000 + DEADLINE_MS);
        rig.media
            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    // --- #213 review, round 3 ------------------------------------------------------

    /// Heartbeats from `from` (exclusive) to `to` with every mint refused
    /// (`503 agent_not_connected`), checking the invariants on each.
    fn run_refused(rig: &mut Rig, armed: &Arc<Mutex<Armed>>, from: u64, to: u64, what: Feed) {
        let mut at = from + BEAT_MS;
        while at <= to {
            armed.lock().unwrap().mint = Some(agent_not_connected());
            beat(rig, at, what);
            at += BEAT_MS;
        }
        armed.lock().unwrap().mint = None;
    }

    /// A played session, a frameless recovery on a heard peer, and the frame deadline's first
    /// rung sent (at about 21 s): the rig, its control's switches, and the time.
    fn after_rung_one() -> (Rig, Arc<Mutex<Armed>>, u64) {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);
        (rig, armed, at)
    }

    fn attempts(rig: &Rig) -> u8 {
        rig.player
            .state()
            .session
            .as_ref()
            .unwrap()
            .reconnect_attempt
    }

    /// The next session read says the host is lost.
    fn host_lost(armed: &Arc<Mutex<Armed>>) {
        let mut lost = record(ServerSessionState::Running);
        lost.state_detail = Some("host_lost".into());
        armed.lock().unwrap().session_reads.push_back(Ok(lost));
    }

    /// Finding A, sequence 1. After the first rung one real failure, its mints refused for
    /// 100 s and then answered: the re-attach is made. Twenty frameless seconds later the
    /// second rung is due, more than 120 s after that failure. A rung is not a failure: it is
    /// not charged the failure budget of the one before it, and the rebuild goes out.
    #[test]
    fn a_rung_is_not_charged_the_budget_of_a_failure_before_it() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        let failed = at + BEAT_MS;
        beat(&mut rig, failed, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        run_refused(&mut rig, &armed, failed, failed + 100_000, Feed::Heard);
        let landed = run_until(
            &mut rig,
            failed + 100_000,
            failed + 110_000,
            Feed::Heard,
            |rig| modes(rig).len() == 2,
        );
        let rebuilt = run_until(&mut rig, landed, landed + 30_000, Feed::Heard, |rig| {
            modes(rig).len() == 3
        });
        assert!(rebuilt - failed > 120_000, "the rung came {rebuilt}");
        assert_eq!(modes(&rig)[2], ReattachMode::Rebuild);
        // Nor is the failure after it: a 1006 five seconds into the rebuild's attach is a
        // first failure with its budget whole, not one found 130 s into the old one.
        run(&mut rig, rebuilt, rebuilt + 5_000, Feed::Heard);
        rig.media.emit([DROPPED]);
        run_until(
            &mut rig,
            rebuilt + 5_000,
            rebuilt + 15_000,
            Feed::Heard,
            |rig| modes(rig).len() == 4,
        );
        // And a rung whose own mints are then refused parks; it ends nothing either.
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        let at = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        run(&mut rig, at, at + 15_000, Feed::Heard);
        run_refused(&mut rig, &armed, at + 15_000, at + 300_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    }

    /// Finding A, sequence 2. Both rungs spent, a 1006 re-attached at once, and a second 1006
    /// two and a half minutes later: the first one's clock is not still running. The second is
    /// a new outage, re-attached, with a budget of its own.
    #[test]
    fn a_failure_minutes_after_a_recovered_one_gets_a_budget_of_its_own() {
        let (mut rig, armed, at) = after_rung_one();
        let at = run_until(&mut rig, at, at + 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(modes(&rig)[1], ReattachMode::Rebuild);
        rig.media.emit([DROPPED]);
        let at = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
            modes(rig).len() == 3
        });
        // 150 s attached with no frame: the session reads stalled, and is alive.
        run(&mut rig, at, at + 150_000, Feed::Heard);
        rig.media.emit([DROPPED]);
        let second = at + 150_000 + BEAT_MS;
        beat(&mut rig, second, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        // Its mints refused for 100 s are waited out, as the first failure's would be.
        run_refused(&mut rig, &armed, second, second + 100_000, Feed::Heard);
        run_until(
            &mut rig,
            second + 100_000,
            second + 110_000,
            Feed::Heard,
            |rig| modes(rig).len() == 4,
        );
    }

    /// Finding A, sequence 2's other form: one rung, a 1006 re-attached with no frame, five
    /// minutes attached (the second rung fires in them), then one more 1006. Re-attached.
    #[test]
    fn a_blip_five_minutes_after_a_recovered_one_is_retried() {
        let (mut rig, _armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        let at = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        run(&mut rig, at, at + 300_000, Feed::Heard);
        let sent = modes(&rig).len();
        assert_eq!(sent, 3, "the second rung, and nothing after it");
        rig.media.emit([DROPPED]);
        run_until(&mut rig, at + 300_000, at + 310_000, Feed::Heard, |rig| {
            modes(rig).len() == sent + 1
        });
    }

    /// Finding A, sequence 3. After the first rung a 1006 whose mints are refused until the
    /// count is past the ordinary five (bounded by time, it may be), then the poll says the
    /// host is lost. The failover starts with the attempt budget whole, instead of failing on
    /// that heartbeat with no attempt made; a host that stays lost still ends the session.
    #[test]
    fn host_lost_during_a_failure_after_a_rung_gets_its_failover_attempts() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        let mut now = at + BEAT_MS;
        beat(&mut rig, now, Feed::Heard);
        let limit = now + 60_000;
        while attempts(&rig) < 7 {
            assert!(now < limit, "the refused mints were not retried");
            run_refused(&mut rig, &armed, now, now + BEAT_MS, Feed::Heard);
            now += BEAT_MS;
        }
        host_lost(&armed);
        armed.lock().unwrap().mint = Some(agent_not_connected());
        beat(&mut rig, now + BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        let before = mints(&rig);
        run(&mut rig, now + BEAT_MS, now + 4_000, Feed::Silent);
        assert!(mints(&rig) > before, "a failover attempt is made");

        // The host never comes back: the ordinary bound ends it.
        let mut at = now + 4_000;
        while at < now + 120_000 && rig.phase() != PlaybackPhase::Failed {
            at += BEAT_MS;
            host_lost(&armed);
            armed.lock().unwrap().mint = Some(agent_not_connected());
            set_clock(at);
            rig.tick(at);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
    }

    /// Finding A, sequence 3 with `4500` on a current server: after the first rung a 1006,
    /// seven refused mints, a mint that lands, and then the relay goes. The host-lost ladder
    /// gets its failover attempts.
    #[test]
    fn a_relay_loss_after_a_failure_after_a_rung_gets_its_failover_attempts() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        let mut now = at + BEAT_MS;
        beat(&mut rig, now, Feed::Heard);
        let limit = now + 60_000;
        while attempts(&rig) < 8 {
            assert!(now < limit, "the refused mints were not retried");
            run_refused(&mut rig, &armed, now, now + BEAT_MS, Feed::Heard);
            now += BEAT_MS;
        }
        let landed = run_until(&mut rig, now, now + 20_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4500 }]);
        beat(&mut rig, landed + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        let before = mints(&rig);
        run(&mut rig, landed + BEAT_MS, landed + 4_000, Feed::Silent);
        assert!(mints(&rig) > before, "a failover attempt is made");
    }

    /// Finding A, the other side: the budget after a rung still ends a session whose path is
    /// really dead. Every re-attach is dropped again ten seconds later, so no attach holds for
    /// a stable minute and the failures share one budget: the session fails 120 s after the
    /// first of them, with its `DELETE`.
    #[test]
    fn failures_that_follow_one_another_inside_a_minute_share_one_budget() {
        let (mut rig, _armed, at) = after_rung_one();
        let first = at + BEAT_MS;
        let mut now = at;
        let mut sent = modes(&rig).len();
        let mut drop_at = first;
        while now < first + 200_000 && rig.phase() != PlaybackPhase::Failed {
            now += BEAT_MS;
            if modes(&rig).len() > sent {
                sent = modes(&rig).len();
                drop_at = now + 10_000;
            }
            if now == drop_at {
                rig.media.emit([DROPPED]);
            }
            set_clock(now);
            feed(&rig, Feed::Heard, now);
            rig.tick(now);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed, "t={now}");
        assert!(
            (120_000..=135_000).contains(&(now - first)),
            "ended {} ms after the first failure",
            now - first
        );
        assert_eq!(stops(&rig), 1);
        assert!(sent >= 5, "re-attached {sent} times on the way");
    }

    /// Finding D. A real failure while a rung's re-attach is still being refused its mints is
    /// not retried without end: 120 s after the rung the mints stop. The session is not ended
    /// and no `DELETE` is sent; it stays as it is until the player or the server says more.
    #[test]
    fn a_real_failure_inside_a_refused_deadline_reattach_stops_asking_and_ends_nothing() {
        let failures = [
            ("Disconnected", CandidateEvent::Disconnected),
            ("1006", DROPPED),
            ("4409", CandidateEvent::CloseObserved { code: 4409 }),
            ("4401", CandidateEvent::CloseObserved { code: 4401 }),
        ];
        for (kind, failure) in failures {
            let control = running_control();
            let armed = control.armed.clone();
            let mut rig = rig_on(control);
            rig.play();
            rig.media.emit([video(attempt), video(recovered)]);
            run(&mut rig, 1_000, 20_000, Feed::Heard);
            run_refused(&mut rig, &armed, 20_000, 24_000, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{kind}");
            rig.media.emit([failure]);
            run_refused(&mut rig, &armed, 24_000, 160_000, Feed::Silent);
            let asked = mints(&rig);
            assert!((8..40).contains(&asked), "{kind}: {asked}");
            run_refused(&mut rig, &armed, 160_000, 620_000, Feed::Silent);
            assert_eq!(mints(&rig), asked, "{kind}: no mint after the bound");
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{kind}");
            // The same failure reported again does not start the asking over.
            rig.media.emit([CandidateEvent::Disconnected, DROPPED]);
            run_refused(&mut rig, &armed, 620_000, 640_000, Feed::Silent);
            assert_eq!(mints(&rig), asked, "{kind}");
        }
    }

    /// Finding D, what the player has then. The session left there reads stalled, End ends it
    /// with its one `DELETE`, and the server saying the host is lost starts a failover with
    /// its attempts whole.
    #[test]
    fn a_session_left_after_refused_deadline_mints_reads_stalled_and_can_be_ended_or_failed_over() {
        use quasar_client_core::session_view::lifecycle::{Life, LifeInputs, StalledAction, State};
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        let mut life = Life::default();
        let mut view_state = State::Playing;
        for at in (1_500..=200_000u64).step_by(BEAT_MS as usize) {
            // Seen playing once, then the frameless recovery; every mint of the rung's
            // re-attach (it fires 20 s on) is refused.
            if at == 2_000 {
                rig.media.emit([video(attempt), video(recovered)]);
            }
            armed.lock().unwrap().mint = (at > 20_000).then(agent_not_connected);
            beat(&mut rig, at, Feed::Heard);
            let state = rig.player.state().clone();
            life.observe(&state, None, None, false, false, at);
            view_state = life
                .view(LifeInputs {
                    state: &state,
                    card_shown: None,
                    loader_up: false,
                    session_shown: state.session.as_ref(),
                    offer_scope: None,
                    now_ms: at,
                })
                .state;
        }
        assert_eq!(view_state, State::RejoinStalled);
        let (_, message, figure) = life.rejoin_alert(200_000).expect("the stalled alert");
        assert!(message.contains("End the session"), "{message}");
        assert_eq!(figure, "stalled");
        for action in StalledAction::End.actions(session_id()) {
            rig.player.dispatch(action);
        }
        run_unchecked(&mut rig, 200_000, 210_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Stopped);
        assert_eq!(stops(&rig), 1);

        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 20_000, Feed::Heard);
        run_refused(&mut rig, &armed, 20_000, 200_000, Feed::Heard);
        let asked = mints(&rig);
        host_lost(&armed);
        beat(&mut rig, 200_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        run(&mut rig, 200_500, 204_000, Feed::Silent);
        assert!(mints(&rig) > asked, "a failover attempt is made");
    }

    // --- engine doubles (#213 gates, T1) ---------------------------------------------
    //
    // The rig's candidate answers nothing by itself. These answer as the real engines do, so a
    // test of an outage is a test of what an engine would really report during it:
    //
    // - the GStreamer engine reports `Reattached` at socket open only when the video was not
    //   asked for; when it was, `Reattached` and `FirstFrame` come with the first frame, never
    //   before (`media_gstreamer/mod.rs`, `CandidateObserver::on_conn_event`);
    // - with no first frame its start-up timer restarts ICE after 4 s, and its ladder gives each
    //   restart 8 s and a growing back-off: a `RecoveryAttempt` at about 4, 12 and 25 s, then
    //   `RecoveryExhausted` at about 43 s ([`GSTREAMER_LADDER`]), and **its run ends there**: it reports
    //   nothing more until policy sends a `Reattach`, which starts a new run
    //   (`RecoveryExhaustedStop`);
    // - the browser reports `Reattached` only when video stayed in place, and `FirstFrame`
    //   (with no `Reattached`) when the video was asked for again; its silence watch and ICE
    //   ladder are the real ones ([`Page`]).

    /// When the GStreamer engine reports its three attempts and its exhaustion, from the
    /// re-attach: the start-up timer (`STARTUP_VIDEO_RESTART_AFTER`, 4 s), then the ladder's
    /// `ice_restart_timeout` (8 s) plus `ice_restart_backoff` (5 s) times the attempts before.
    const GSTREAMER_LADDER: [u64; 4] = [4_000, 12_000, 25_000, 43_000];

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum EngineKind {
        Gstreamer,
        Browser,
    }

    /// The browser candidate's own recovery: the **real** silence watch and ICE ladder
    /// (`media_silence::StallRecovery`, `ice_recovery::IceRecoveryLadder`), wired as
    /// `shells/photon-web/src/media.rs` wires them, behind a page this double plays. So what
    /// the browser double reports during an outage is what those two machines report, at
    /// their own times: the watch is armed when the video peer connects, a peer that stays
    /// quiet for 6 s is reported (`RecoveryAttempt`, and `Recovered` once the host answers
    /// the restart), and an ICE that reads `failed` is `RecoveryExhausted` at once.
    struct Page {
        base: Instant,
        ladder: IceRecoveryLadder,
        stall: StallRecovery,
        /// The page's cumulative media count for the video peer.
        count: u64,
        /// New peer connections were made: the video peer connects on the next report.
        connect_due: bool,
        /// The ladder sent a `restart_ice` for video: the host answers it by the next report.
        restart_due: bool,
    }

    impl Page {
        /// A page whose video peer went quiet five seconds before the rig's clock started,
        /// and has said so once at 1 s (the `RecoveryAttempt` and `Recovered` that
        /// [`stalled_on`] reports for it).
        fn quiet() -> Self {
            let base = Instant::now();
            let mut page = Page {
                base,
                ladder: IceRecoveryLadder::default(),
                stall: StallRecovery::default(),
                count: 1,
                connect_due: false,
                restart_due: false,
            };
            let _ = page.ladder.on_signaling_opened(base);
            page.stall.connected(base);
            let _ = page.ladder.on_ice_connected(PeerConnection::Video);
            let _ = page.stall.media(&mut page.ladder, page.count, base);
            let said = page.at(1_000);
            let _ = page.stall.tick(&mut page.ladder, Vec::new(), said, true);
            page.stall.connected(said);
            let _ = page.ladder.on_ice_recovered(PeerConnection::Video, said);
            page
        }

        fn at(&self, at_ms: u64) -> Instant {
            self.base + Duration::from_millis(5_000 + at_ms)
        }

        /// Perform the ladder's actions as the candidate does. Returns whether the video
        /// peer's recovery was reported exhausted.
        fn apply(&mut self, rig: &Rig, actions: Vec<IceRecoveryAction>) -> bool {
            let mut exhausted = false;
            for action in self.stall.filter(actions) {
                match action {
                    IceRecoveryAction::SendRestartIce(PeerConnection::Video) => {
                        self.restart_due = true;
                    }
                    IceRecoveryAction::SendRestartIce(PeerConnection::Audio) => {}
                    IceRecoveryAction::Event(event) => {
                        exhausted |= matches!(
                            event,
                            CandidateEvent::RecoveryExhausted {
                                peer: PeerConnection::Video,
                                ..
                            }
                        );
                        rig.media.emit([event]);
                    }
                }
            }
            exhausted
        }
    }

    /// A test engine that reports what the real one would, driven by the commands policy
    /// sends and by one fact about the host: from when it shows video again.
    struct Engine {
        kind: EngineKind,
        /// The host shows a frame to whatever run is waiting for one from this time on.
        host_back_ms: u64,
        /// The `Reattach` commands already answered.
        answered: usize,
        /// The run is alive: it has not ended with its own exhaustion.
        alive: bool,
        /// A first frame is awaited since this time (the first-frame timers are armed).
        waiting_since: Option<u64>,
        /// The run shows video: frames are reported on every heartbeat.
        showing: bool,
        /// GStreamer: the first-frame timers that have fired in this wait. They fire when
        /// their time is crossed, so a suspend fires all that came due at the wake.
        steps: u32,
        /// GStreamer: how long the start-up timer is deferred after a re-attach. The real
        /// engine puts it off by 4 s, three times at most, while its answer is outstanding.
        defer_ms: u64,
        /// A broken engine: it reports `RecoveryExhausted` this long after every re-attach
        /// that waits for video.
        exhausts_after: Option<u64>,
        /// Browser: the video peer's ICE reads `failed` at this time.
        ice_fails_at: Option<u64>,
        /// Browser: the page behind it.
        page: Option<Page>,
        /// `RecoveryExhausted` reports made.
        exhaustions: u32,
    }

    impl Engine {
        /// An engine whose video has stopped without it noticing (the test says how), on a
        /// host that shows video again from `host_back_ms` (`u64::MAX`: never).
        fn stalled(kind: EngineKind, host_back_ms: u64) -> Self {
            Engine {
                kind,
                host_back_ms,
                answered: 0,
                alive: true,
                waiting_since: None,
                showing: false,
                steps: 0,
                defer_ms: 0,
                exhausts_after: None,
                ice_fails_at: None,
                page: (kind == EngineKind::Browser).then(Page::quiet),
                exhaustions: 0,
            }
        }

        fn exhausted(&self) -> bool {
            !self.alive
        }

        fn exhaust(&mut self) {
            self.alive = false;
            self.waiting_since = None;
            self.exhaustions += 1;
        }

        /// The signaling socket closed with a 1006, as the engine reports it.
        fn dropped(&mut self, rig: &Rig) {
            if let Some(page) = self.page.as_mut() {
                page.ladder.on_signaling_closed();
            }
            rig.media.emit([DROPPED]);
        }

        /// Answer a `Reattach` policy sent, as the engine would.
        fn reattach(&mut self, rig: &Rig, at: u64, mode: ReattachMode) {
            let video = mode.requests(PeerConnection::Video);
            // GStreamer: a run that ended is replaced whatever the mode; so is one told to
            // rebuild. The page replaces its peer connections only when told to.
            let new_run = match self.kind {
                EngineKind::Gstreamer => !self.alive || mode == ReattachMode::Rebuild,
                EngineKind::Browser => mode == ReattachMode::Rebuild,
            };
            self.alive = true;
            self.showing = false;
            self.steps = 0;
            rig.media.emit([
                CandidateEvent::AttachServed {
                    new_peer_connections: new_run,
                },
                CandidateEvent::SignalingOpened,
            ]);
            if let Some(page) = self.page.as_mut() {
                let now = page.at(at);
                page.ladder
                    .on_reattach_started(new_run, [video, mode.requests(PeerConnection::Audio)]);
                page.stall.reattach_started(new_run, video, now);
                page.restart_due = false;
                page.connect_due = new_run;
                let opened = page.ladder.on_signaling_opened(now);
                if page.apply(rig, opened) {
                    self.exhaust();
                }
            }
            if new_run || video {
                // The video was asked for: nothing more until a frame, and the timers run.
                self.waiting_since = Some(at);
            } else {
                // Video kept: the socket is all there is to report.
                self.waiting_since = None;
                rig.media.emit([CandidateEvent::Reattached]);
            }
        }

        /// What the engine reports at `at`, before policy's heartbeat there.
        fn report(&mut self, rig: &Rig, at: u64) -> Feed {
            // What the page learned since its last report, before the commands of this one.
            let mut exhausted = false;
            if let Some(page) = self.page.as_mut().filter(|_| self.alive) {
                let now = page.at(at);
                if std::mem::take(&mut page.connect_due) {
                    page.stall.connected(now);
                    for peer in [PeerConnection::Video, PeerConnection::Audio] {
                        let connected = page.ladder.on_ice_connected(peer);
                        exhausted |= page.apply(rig, connected);
                    }
                }
                if std::mem::take(&mut page.restart_due) {
                    page.stall.connected(now);
                    let recovered = page.ladder.on_ice_recovered(PeerConnection::Video, now);
                    exhausted |= page.apply(rig, recovered);
                }
            }
            let sent = modes(rig);
            while self.answered < sent.len() {
                let mode = sent[self.answered];
                self.answered += 1;
                exhausted = false;
                self.reattach(rig, at, mode);
            }
            if exhausted {
                self.exhaust();
            }
            if !self.alive {
                return Feed::Silent;
            }
            // The run whose video stopped, never re-attached: its frames resume by themselves.
            if self.waiting_since.is_none() && !self.showing && at >= self.host_back_ms {
                self.showing = true;
            }
            if let Some(since) = self.waiting_since {
                if at >= self.host_back_ms {
                    self.waiting_since = None;
                    self.showing = true;
                    match self.kind {
                        EngineKind::Gstreamer => rig
                            .media
                            .emit([CandidateEvent::Reattached, CandidateEvent::FirstFrame]),
                        EngineKind::Browser => rig.media.emit([CandidateEvent::FirstFrame]),
                    }
                } else if self
                    .exhausts_after
                    .is_some_and(|after| at.saturating_sub(since) >= after)
                {
                    rig.media.emit([CandidateEvent::RecoveryExhausted {
                        peer: PeerConnection::Video,
                        attempts: 3,
                    }]);
                    self.exhaust();
                } else if self.kind == EngineKind::Gstreamer
                    && self.exhausts_after.is_none()
                    && at >= since + self.defer_ms
                {
                    let waited = at - since - self.defer_ms;
                    while self.steps < 3 && waited >= GSTREAMER_LADDER[self.steps as usize] {
                        self.steps += 1;
                        rig.media.emit([CandidateEvent::RecoveryAttempt {
                            peer: PeerConnection::Video,
                            attempt: self.steps,
                        }]);
                    }
                    if self.steps == 3 && waited >= GSTREAMER_LADDER[3] {
                        rig.media.emit([EXHAUSTED]);
                        self.exhaust();
                    }
                }
            }
            if let Some(page) = self.page.as_mut().filter(|_| self.alive) {
                let now = page.at(at);
                let mut exhausted = false;
                if self.ice_fails_at.is_some_and(|fails| at >= fails) {
                    self.ice_fails_at = None;
                    let failed = page.stall.ice_failed(&mut page.ladder);
                    exhausted |= page.apply(rig, failed);
                }
                if self.showing {
                    page.count += 1;
                    let heard = page.stall.media(&mut page.ladder, page.count, now);
                    exhausted |= page.apply(rig, heard);
                }
                let ticked = page.ladder.tick(now);
                let ticked = page.stall.tick(&mut page.ladder, ticked, now, true);
                exhausted |= page.apply(rig, ticked);
                if exhausted {
                    self.exhaust();
                }
            }
            if self.showing && self.alive {
                Feed::Frames
            } else {
                Feed::Silent
            }
        }

        /// One heartbeat at `at`: the engine reports, policy ticks, and the player's own
        /// invariants are checked. No `DELETE` check: [`Self::run`] makes that one.
        fn tick(&mut self, rig: &mut Rig, at: u64) {
            let what = self.report(rig, at);
            set_clock(at);
            feed(rig, what, at);
            rig.tick(at);
            let violations = rig.player.check_invariants();
            assert!(violations.is_empty(), "t={at}: {violations:?}");
        }

        /// Heartbeats from `from` (exclusive) to `to`, checking on each that no stall clock
        /// ended the session. Stops early once `done`. Returns the time it stopped at.
        fn run(&mut self, rig: &mut Rig, from: u64, to: u64, done: impl Fn(&Rig) -> bool) -> u64 {
            let mut at = from;
            while at < to {
                at += BEAT_MS;
                self.tick(rig, at);
                invariants(rig, at);
                if done(rig) {
                    break;
                }
            }
            at
        }
    }

    /// A played session whose video stopped with the engine reporting a recovery that brought
    /// no frame (`RecoveryAttempt`, `Recovered`): the stall the frame deadline exists for.
    fn stalled_on(kind: EngineKind, host_back_ms: u64) -> (Rig, Arc<Mutex<Armed>>, Engine) {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 1_500, Feed::Silent);
        (rig, armed, Engine::stalled(kind, host_back_ms))
    }

    /// Gate finding H2, end to end on the engine as it is. The first rung at about 21 s; the
    /// GStreamer run, asked for the video again, exhausts 43 s later and ends; policy answers
    /// with new peer connections, whose run exhausts and ends too. Policy then waited,
    /// attached, on a run that no longer existed: a host that showed video again at 130 s was
    /// never asked, and the session never played. It is re-attached after each exhaustion
    /// until 120 s after the first rung, so the host that is back at 130 s plays.
    #[test]
    fn gstreamer_exhausting_after_both_rungs_is_reattached_and_plays_when_the_host_is_back() {
        let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, 130_000);
        let played = engine.run(&mut rig, 1_500, 3_600_000, |rig| {
            rig.phase() == PlaybackPhase::Playing
        });
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "t={played}");
        assert_eq!(played, 130_000, "at the frame, on the run that was waiting");
        assert_eq!(
            modes(&rig),
            vec![
                ReattachMode::REQUEST_ALL,
                ReattachMode::Rebuild,
                ReattachMode::Rebuild
            ],
            "the rung, the rebuild after its exhaustion, and the one after that"
        );
        // And it stays played: the stall recovery is over.
        engine.run(&mut rig, played, played + 60_000, |_| false);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(modes(&rig).len(), 3);
    }

    /// The other half of H2, and what finding C was about: a host that never shows video
    /// again. The engine exhausts after every re-attach; each is answered with new peer
    /// connections until 120 s after the first rung; then the re-attach is parked. The session
    /// is detached (no run exists to be attached to), live, out of `Playing`, and never ended:
    /// no `DELETE`, a bounded number of mints, and nothing more for the rest of the hour.
    #[test]
    fn gstreamer_exhausting_on_a_host_that_never_comes_back_is_parked_and_never_ended() {
        let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, u64::MAX);
        let rung = engine.run(&mut rig, 1_500, 60_000, |rig| modes(rig).len() == 1);
        assert!((21_000..23_000).contains(&rung), "the first rung: {rung}");
        // Every exhaustion inside the bound is answered; the one after it is not.
        let end = engine.run(&mut rig, rung, 600_000, |_| false);
        assert!(engine.exhausted(), "the last run ended");
        let sent = modes(&rig);
        assert_eq!(sent[0], ReattachMode::REQUEST_ALL);
        assert!(sent[1..].iter().all(|mode| *mode == ReattachMode::Rebuild));
        assert_eq!(
            sent.len(),
            3,
            "re-attached at about 21, 65 and 109 s: {sent:?}"
        );
        assert_eq!(mints(&rig), 3);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Reattaching,
            "detached, not waiting attached"
        );
        // Nothing more for the rest of the hour.
        engine.run(&mut rig, end, 3_600_000, |_| false);
        assert_eq!(mints(&rig), 3);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
    }

    /// T1, the sweep: the same stall on each engine double, for a host that shows video again
    /// after 10 s, 30 s, 70 s and 130 s, and for one that never does. Whenever the host is
    /// back the session plays at that moment, with no `DELETE` on the way; when it never is,
    /// the session is not ended for the hour and the mints are bounded.
    #[test]
    fn a_stall_plays_when_the_host_is_back_and_is_never_ended_on_either_engine() {
        for kind in [EngineKind::Gstreamer, EngineKind::Browser] {
            for back in [10_000u64, 30_000, 70_000, 130_000] {
                let (mut rig, _armed, mut engine) = stalled_on(kind, back);
                let played = engine.run(&mut rig, 1_500, 1_200_000, |rig| {
                    rig.phase() == PlaybackPhase::Playing
                });
                assert_eq!(played, back, "{kind:?}, host back at {back}");
                engine.run(&mut rig, played, played + 60_000, |_| false);
                assert_eq!(rig.phase(), PlaybackPhase::Playing, "{kind:?}, {back}");
            }
            let (mut rig, _armed, mut engine) = stalled_on(kind, u64::MAX);
            engine.run(&mut rig, 1_500, 3_600_000, |_| false);
            assert_ne!(rig.phase(), PlaybackPhase::Playing, "{kind:?}");
            assert!(
                mints(&rig) <= 4,
                "{kind:?}: {} mints in the hour",
                mints(&rig)
            );
            match kind {
                // Its run ended: detached, the re-attach parked.
                EngineKind::Gstreamer => assert_eq!(rig.phase(), PlaybackPhase::Reattaching),
                // Six seconds after the rebuild its silence watch restarted ICE, and it reports
                // nothing more: attached, waiting for a frame, `Reconnecting`.
                EngineKind::Browser => {
                    assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
                    assert_eq!(
                        modes(&rig),
                        vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
                    );
                }
            }
        }
    }

    /// The same outage with the engine speaking first and no rung in it is not this PR's: the
    /// exhaustion goes to the ordinary path, as before. Pinned so that the two are told apart.
    #[test]
    fn an_exhaustion_with_no_rung_before_it_takes_the_ordinary_path() {
        let mut rig = playing();
        rig.media.emit([video(attempt)]);
        beat(&mut rig, 2_000, Feed::Silent);
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        beat(&mut rig, 2_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        let mut engine = Engine::stalled(EngineKind::Gstreamer, 20_000);
        engine.alive = false;
        let played = engine.run(&mut rig, 2_500, 60_000, |rig| {
            rig.phase() == PlaybackPhase::Playing
        });
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
        assert_eq!(played, 20_000);
    }

    /// An exhaustion the engine reports while a rung's re-attach is still on its way is about
    /// the path that re-attach replaces. It is not another rung: the re-attach that goes out is
    /// still the first rung's (offers on the kept peers), and the deadline still has its
    /// second.
    #[test]
    fn an_exhaustion_reported_while_a_rungs_reattach_is_pending_is_not_another_rung() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 20_000, Feed::Heard);
        run_refused(&mut rig, &armed, 20_000, 24_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        assert_eq!(modes(&rig), vec![]);
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        run_refused(&mut rig, &armed, 24_000, 26_000, Feed::Heard);
        let at = run_until(&mut rig, 26_000, 40_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(modes(&rig), vec![ReattachMode::REQUEST_ALL]);
        run_until(&mut rig, at, at + 30_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(modes(&rig)[1], ReattachMode::Rebuild);
    }

    /// Finding C, sequence 3's GStreamer route: a rung, the engine's exhaustion, the mints of
    /// the rebuild that follows refused, then `4500`. The failover gets its attempts.
    #[test]
    fn a_relay_loss_after_the_engines_exhaustion_after_a_rung_gets_its_failover_attempts() {
        let (mut rig, armed, mut engine) = stalled_on(EngineKind::Gstreamer, u64::MAX);
        let mut now = 1_500;
        while !engine.exhausted() {
            now += BEAT_MS;
            assert!(now < 200_000, "the engine never exhausted");
            engine.tick(&mut rig, now);
        }
        let before = mints(&rig);
        let limit = now + 60_000;
        while mints(&rig) < before + 3 {
            assert!(now < limit, "the exhaustion started no rebuild");
            run_refused(&mut rig, &armed, now, now + BEAT_MS, Feed::Silent);
            now += BEAT_MS;
        }
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4500 }]);
        beat(&mut rig, now + BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        let before = mints(&rig);
        run(&mut rig, now + BEAT_MS, now + 4_000, Feed::Silent);
        assert!(mints(&rig) > before, "a failover attempt is made");
    }

    /// The GStreamer engine's real order for a recovery it runs itself: up to three
    /// `RecoveryAttempt`s, `RecoveryExhausted` (its run ends), then for the rebuild policy
    /// sends the new run's report and its socket, and `Reattached` and `FirstFrame` together
    /// at the first frame. No `Interrupted`: no engine sends one for video. The session plays
    /// at the frame and not before.
    #[test]
    fn the_gstreamer_order_of_an_exhausted_recovery_and_its_rebuild_plays_at_the_first_frame() {
        let mut rig = playing();
        let mut at = 2_000;
        for number in 1..=3u32 {
            rig.media.emit([CandidateEvent::RecoveryAttempt {
                peer: PeerConnection::Video,
                attempt: number,
            }]);
            beat(&mut rig, at, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            at += 5_000;
        }
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        beat(&mut rig, at, Feed::Silent);
        let mut engine = Engine::stalled(EngineKind::Gstreamer, at + 8_000);
        engine.alive = false;
        // The replaced run's frames are still draining: no evidence about the new one.
        let mut now = at;
        while now < at + 7_500 {
            now += BEAT_MS;
            engine.report(&rig, now);
            beat(&mut rig, now, Feed::Frames);
            assert_ne!(rig.phase(), PlaybackPhase::Playing, "t={now}");
        }
        assert_eq!(modes(&rig), vec![ReattachMode::Rebuild]);
        engine.tick(&mut rig, at + 8_000);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// The GStreamer order of a signaling-only re-attach: the report that the peers were kept,
    /// the socket, `Reattached`, and no frame, because the frames never stopped.
    #[test]
    fn the_gstreamer_order_of_a_signaling_only_reattach_plays_at_reattached() {
        let mut rig = playing();
        rig.media.emit([DROPPED]);
        let at = run_until(&mut rig, 1_500, 10_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(modes(&rig), vec![ReattachMode::InPlace]);
        rig.media.emit([
            KEPT,
            CandidateEvent::SignalingOpened,
            CandidateEvent::Reattached,
        ]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// The browser's order for a re-attach that asks for both offers (seat D's table): it
    /// keeps its peer connections and says so, opens the socket, takes the offer, and sends no
    /// `Reattached` (that comes only when video stays in place). Its `FirstFrame` plays the
    /// session; so do fresh frames alone when the page's latch does not fire again.
    #[test]
    fn the_browser_order_of_a_reattach_for_offers_plays_without_reattached() {
        for first_frame in [true, false] {
            let (mut rig, _armed, at) = after_rung_one();
            rig.media.emit([
                KEPT,
                CandidateEvent::SignalingOpened,
                CandidateEvent::SdpObserved {
                    peer: PeerConnection::Video,
                    role: SdpRole::HostOffer,
                    signature: video_signature("H264"),
                },
                video(connected),
            ]);
            beat(&mut rig, at + BEAT_MS, Feed::Heard);
            assert_ne!(rig.phase(), PlaybackPhase::Playing);
            if first_frame {
                rig.media.emit([CandidateEvent::FirstFrame]);
                beat(&mut rig, at + 2 * BEAT_MS, Feed::Heard);
            } else {
                beat(&mut rig, at + 2 * BEAT_MS, Feed::Frames);
            }
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{first_frame}");
        }
    }

    /// The native WebTransport engine's first attach reports no `AttachServed` at all (seat
    /// D's table). Nothing waits on one: the attach is unproven until its `FirstFrame`, plays
    /// on it, and its control stream's replies arm the `Playing` clock.
    #[test]
    fn a_first_attach_that_reports_no_attach_served_plays_and_is_timed() {
        let mut rig = rig_on(running_control());
        rig.play();
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        beat(&mut rig, 1_500, Feed::Heard);
        run(&mut rig, 1_500, 1_500 + STALL_MS - BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(
            &mut rig,
            1_500 + STALL_MS - BEAT_MS,
            1_500 + STALL_MS + BEAT_MS,
            Feed::Silent,
        );
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// Finding B. A session that has played and falls back from WebTransport lost its picture
    /// with its transport: it reads `Reconnecting` and owes a frame, like any video that
    /// stopped. Left `Playing`, it stayed so for as long as no frame came. What the replaced
    /// transport still reports is no evidence; the WebRTC peers' `FirstFrame` plays it.
    #[test]
    fn a_played_session_that_falls_back_from_webtransport_owes_a_frame() {
        for needs_signaling in [false, true] {
            let mut rig = playing();
            rig.media.emit([CandidateEvent::TransportFallback {
                reason: "stream_lost".into(),
                cause: "the session closed".into(),
                needs_signaling,
            }]);
            beat(&mut rig, 2_000, Feed::Frames);
            assert_eq!(
                rig.phase(),
                PlaybackPhase::Reconnecting,
                "{needs_signaling}"
            );
            assert_eq!(
                modes(&rig),
                if needs_signaling {
                    vec![ReattachMode::REQUEST_ALL]
                } else {
                    vec![]
                }
            );
            run(&mut rig, 2_000, 8_000, Feed::Frames);
            assert_eq!(
                rig.phase(),
                PlaybackPhase::Reconnecting,
                "{needs_signaling}"
            );
            // Both engines start WebRTC on new peer connections and say so.
            rig.media.emit([
                REPLACED,
                CandidateEvent::SignalingOpened,
                CandidateEvent::FirstFrame,
            ]);
            beat(&mut rig, 8_500, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{needs_signaling}");
        }

        // No frame ever: both rungs, and ten minutes on it is neither playing nor ended.
        let mut rig = playing();
        rig.media.emit([CandidateEvent::TransportFallback {
            reason: "stream_lost".into(),
            cause: "the session closed".into(),
            needs_signaling: false,
        }]);
        run(&mut rig, 1_500, 600_000, Feed::Silent);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL, ReattachMode::Rebuild]
        );
    }

    /// Finding E. After a host-lost failover the engine is attached afresh on the new host: a
    /// launch there, which may take as long as one. The frame deadline is for a stream that
    /// was running and does not run over it: a host that shows its frame after 45 s is not
    /// re-attached at 20 s and rebuilt at 40 s. Once it has played there the clocks are back.
    #[test]
    fn the_frame_deadline_does_not_run_over_a_failovers_first_attach() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        beat(&mut rig, 1_500, Feed::Heard);
        host_lost(&armed);
        beat(&mut rig, 2_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::HostLost);
        run(&mut rig, 2_000, 47_000, Feed::Silent);
        let attaches = rig
            .media
            .log
            .lock()
            .unwrap()
            .count(|command| matches!(command, CandidateCommand::Attach(_)));
        assert_eq!(attaches, 2, "the launch's attach and the failover's");
        assert_eq!(
            modes(&rig),
            vec![],
            "no re-attach over the new host's launch"
        );
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit_playing();
        beat(&mut rig, 47_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);

        rig.media.emit([video(attempt), video(recovered)]);
        let at = run_until(&mut rig, 47_500, 80_000, Feed::Heard, |rig| {
            modes(rig).len() == 1
        });
        assert!(at >= 47_500 + DEADLINE_MS);
    }

    /// An `AttachServed` that says "new peer connections" late or twice, after the attach has
    /// played, is about nothing policy still waits on. Taken, it forgot that the peer had been
    /// heard, and a `Playing` session lost the clock that bounds it.
    #[test]
    fn a_late_new_peers_report_does_not_disarm_a_session_that_plays() {
        let mut rig = playing();
        rig.media.emit([REPLACED, REPLACED]);
        beat(&mut rig, 2_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        // Its frames are still evidence: a blip with frames flowing plays again at once.
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 2_500, Feed::Frames);
        beat(&mut rig, 3_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        // And its silence still means something.
        rig.media.emit([REPLACED]);
        run(&mut rig, 3_000, 3_000 + STALL_MS + BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// An engine that reports frames in batches (the browser reads `getStats` twice a second)
    /// stamps a decode time or a present interval when the report arrives, though the frame
    /// behind it can be a whole interval older. A sample stamped inside that interval of a stop
    /// is not a frame since the stop; one stamped more than an interval after it is.
    #[test]
    fn a_sample_inside_the_engines_report_interval_of_a_stop_is_not_a_frame_since_it() {
        let mut rig = playing();
        *rig.media.frame_sample_span_ns.lock().unwrap() = 500_000_000;
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 2_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        sample(&rig, MetricName::DecodeMs, 2_400);
        beat(&mut rig, 2_500, Feed::Silent);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Reconnecting,
            "a frame from before"
        );
        sample(&rig, MetricName::DecodeMs, 2_600);
        beat(&mut rig, 3_000, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);

        // An engine that stamps each frame as it is decoded needs no such margin.
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 2_000, Feed::Silent);
        sample(&rig, MetricName::DecodeMs, 2_400);
        beat(&mut rig, 2_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// The mint ruling, on every path that re-attaches (an in-place episode, a full drop, a
    /// rung of the stall ladder). A refused signaling-token mint is retried after the back-off
    /// only for what a wait can change: a network error, an answer that cannot be read, a
    /// `5xx`, a `429`. A `404` ends the session and any other `4xx` fails it, at once: one
    /// mint, and no more behind a frozen picture.
    #[test]
    fn a_reattach_mint_is_retried_only_on_what_a_wait_can_change() {
        // What the mint answered, built as the server sends it, and whether it is retried.
        type Case = (&'static str, fn() -> ApiError, bool);
        let cases: [Case; 10] = [
            (
                "404",
                || ApiError::from_status(404, ErrorDetails::default()),
                false,
            ),
            (
                "401",
                || ApiError::from_status(401, ErrorDetails::default()),
                false,
            ),
            (
                "403",
                || ApiError::from_status(403, ErrorDetails::default()),
                false,
            ),
            (
                "400",
                || ApiError::from_status(400, ErrorDetails::default()),
                false,
            ),
            (
                "422",
                || ApiError::from_status(422, ErrorDetails::default()),
                false,
            ),
            (
                "429",
                || ApiError::from_status(429, ErrorDetails::default()),
                true,
            ),
            (
                "503",
                || ApiError::from_status(503, ErrorDetails::default()),
                true,
            ),
            (
                "500",
                || ApiError::from_status(500, ErrorDetails::default()),
                true,
            ),
            (
                "a network error",
                || ApiError::Transport(TransportError::words_only("connection reset")),
                true,
            ),
            (
                "an unreadable answer",
                || ApiError::Decode("empty body".into()),
                true,
            ),
        ];
        for path in ["in place", "full drop", "rung"] {
            for (label, error, retried) in cases {
                let control = running_control();
                let armed = control.armed.clone();
                let mut rig = rig_on(control);
                rig.play();
                beat(&mut rig, 1_500, Feed::Heard);
                match path {
                    "in place" => rig.media.emit([DROPPED]),
                    "full drop" => rig.media.emit([CandidateEvent::Disconnected]),
                    _ => rig.media.emit([video(attempt), video(recovered)]),
                }
                // The first mint of the recovery is refused.
                let before = mints(&rig);
                let mut at = 1_500;
                while mints(&rig) == before {
                    at += BEAT_MS;
                    assert!(at < 60_000, "{path}, {label}: no mint was made");
                    armed.lock().unwrap().mint = Some(ControlFailure::from_signaling_mint(error()));
                    set_clock(at);
                    feed(&rig, Feed::Heard, at);
                    rig.tick(at);
                }
                armed.lock().unwrap().mint = None;
                if retried {
                    assert!(rig.phase().is_live(), "{path}, {label}: {:?}", rig.phase());
                    assert_eq!(stops(&rig), 0, "{path}, {label}");
                    let sent = modes(&rig).len();
                    run_unchecked(&mut rig, at, at + 20_000, Feed::Heard);
                    assert!(
                        modes(&rig).len() > sent,
                        "{path}, {label}: the next mint re-attaches"
                    );
                } else {
                    assert!(
                        rig.phase().is_terminal(),
                        "{path}, {label}: {:?}",
                        rig.phase()
                    );
                    run_unchecked(&mut rig, at, at + 30_000, Feed::Heard);
                    assert_eq!(mints(&rig), before + 1, "{path}, {label}: no further mint");
                    // What the ending sends. A refusal ends the stream with its one `DELETE`.
                    // A `401` sends none (the only token there is was just refused) and is
                    // shown as the sign-in prompt, not as a media failure.
                    let problem = rig.player.state().problem.clone().expect("a problem");
                    if label == "401" {
                        assert_eq!(stops(&rig), 0, "{path}, {label}");
                        assert_eq!(problem.kind, ProblemKind::Authentication, "{path}");
                    } else {
                        assert_eq!(stops(&rig), 1, "{path}, {label}");
                        assert_ne!(problem.kind, ProblemKind::Authentication, "{path}");
                    }
                }
            }
        }
    }

    // --- #213 review, round 4 (gate seats 1 and 2) ----------------------------------

    /// One heartbeat at any time (not only on the 500 ms grid), with the player's own
    /// invariants checked and no `DELETE` check.
    fn raw_tick(rig: &mut Rig, at: u64, what: Feed) {
        set_clock(at);
        feed(rig, what, at);
        rig.tick(at);
        let violations = rig.player.check_invariants();
        assert!(violations.is_empty(), "t={at}: {violations:?}");
    }

    /// Both rungs of the frame deadline spent on an engine that reports nothing: the rig at the
    /// rebuild's attach (about 42 s), attached and waiting for a frame.
    fn both_rungs_spent() -> (Rig, Arc<Mutex<Armed>>, u64) {
        let (mut rig, armed, at) = after_rung_one();
        let at = run_until(&mut rig, at, at + 60_000, Feed::Heard, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(modes(&rig)[1], ReattachMode::Rebuild);
        (rig, armed, at)
    }

    /// Heartbeats on the grid from `from` up to the last one before `until`.
    fn run_up_to(rig: &mut Rig, from: u64, until: u64, what: Feed) {
        let mut at = from;
        while at + BEAT_MS < until {
            at += BEAT_MS;
            beat(rig, at, what);
        }
    }

    /// The holds the hold rule is pinned at: just under and just over the stable minute, and
    /// the two the gate seats found a session dying after.
    const HOLDS: [(u64, bool); 4] = [
        (59_900, false),
        (60_100, true),
        (130_000, true),
        (600_000, true),
    ];

    /// Gate finding H1, through the full-drop branch. Both rungs spent, a 1006 re-attached at
    /// once, the attach held, a second 1006. Held a stable minute, the second is a new outage:
    /// its budget and its attempt count are whole. Held less, it shares the first one's.
    /// Either way it is re-attached. (At 130 s and 600 s the old clock, still running under
    /// the held attach, failed the session on that heartbeat with no mint.)
    #[test]
    fn a_failure_after_an_attach_that_held_a_minute_is_a_new_outage_on_a_full_drop() {
        for (held, new_outage) in HOLDS {
            let (mut rig, _armed, at) = both_rungs_spent();
            rig.media.emit([DROPPED]);
            let attached = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
                modes(rig).len() == 3
            });
            // The count of the first failure (the rung's attach left it at one).
            let counted = attempts(&rig);
            assert_eq!(counted, 2);
            run_up_to(&mut rig, attached, attached + held, Feed::Heard);
            rig.media.emit([DROPPED]);
            raw_tick(&mut rig, attached + held, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "held {held}");
            assert_eq!(stops(&rig), 0, "held {held}");
            assert_eq!(
                attempts(&rig),
                if new_outage { 1 } else { counted + 1 },
                "held {held}"
            );
            run_until(
                &mut rig,
                attached + held,
                attached + held + 10_000,
                Feed::Heard,
                |rig| modes(rig).len() == 4,
            );
        }
    }

    /// Gate finding H1, through the in-place branch, which is where the rule was missing: the
    /// seats' sequence. Both rungs spent, a 1006 re-attached at once (the failure clock
    /// starts), the engine reports a recovery (`Reconnecting`: a media path worth keeping),
    /// the attach held, a 1006 re-attached **in place**, and just under a minute later one
    /// more 1006, more than 120 s after the first.
    ///
    /// Held a stable minute before the in-place entry, the first failure's clock is over and
    /// the last failure is re-attached. With the in-place entry not counted, that clock was
    /// still running at the last one: `Failed`, a `DELETE`, no mint, ten minutes into a held
    /// attach. Held less (59.9 s), the three failures do share one budget, and it is spent.
    #[test]
    fn a_failure_after_an_attach_that_held_a_minute_is_a_new_outage_in_place() {
        for (held, new_outage) in HOLDS {
            let (mut rig, _armed, at) = both_rungs_spent();
            rig.media.emit([DROPPED]);
            let first = at + BEAT_MS;
            let attached = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
                modes(rig).len() == 3
            });
            rig.media.emit([video(attempt), video(recovered)]);
            beat(&mut rig, attached + BEAT_MS, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
            run_up_to(&mut rig, attached + BEAT_MS, attached + held, Feed::Heard);
            rig.media.emit([DROPPED]);
            raw_tick(&mut rig, attached + held, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "held {held}");
            let again = run_until(
                &mut rig,
                attached + held,
                attached + held + 10_000,
                Feed::Heard,
                |rig| modes(rig).len() == 4,
            );
            assert_ne!(modes(&rig)[3], ReattachMode::Rebuild, "in place");
            rig.media.emit([
                KEPT,
                CandidateEvent::SignalingOpened,
                CandidateEvent::Reattached,
            ]);
            // Just under a minute on (this attach did not hold one), the socket drops again.
            let last = again + 59_500;
            assert!(last - first >= 120_000, "past the first failure's budget");
            run_up_to(&mut rig, again, last, Feed::Heard);
            let before = mints(&rig);
            rig.media.emit([DROPPED]);
            raw_tick(&mut rig, last, Feed::Heard);
            if new_outage {
                assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "held {held}");
                assert_eq!(stops(&rig), 0, "held {held}");
                run_until(&mut rig, last, last + 15_000, Feed::Heard, |rig| {
                    modes(rig).len() == 5
                });
                assert!(mints(&rig) > before);
            } else {
                assert_eq!(
                    rig.phase(),
                    PlaybackPhase::Failed,
                    "held {held}: one budget"
                );
                assert_eq!(stops(&rig), 1);
            }
        }
    }

    /// Gate finding M1. A new outage starts the attempt count afresh with the clock. Left
    /// counted, the back-off of the old failures (up to 8 s) delayed each re-attach, so
    /// attaches a little over a minute apart stopped holding a minute: a 1006 every 61 s
    /// failed the session at the fourth, every 65 s at the sixth. At these rhythms each
    /// failure is its own outage, for the hour.
    #[test]
    fn failures_a_little_over_a_minute_apart_are_each_a_new_outage() {
        for every in [61_000u64, 65_000, 68_000] {
            let (mut rig, _armed, at) = both_rungs_spent();
            let mut now = at;
            let mut next_drop = at + every;
            while now < at + 3_600_000 {
                now += BEAT_MS;
                if now == next_drop {
                    rig.media.emit([DROPPED]);
                    next_drop += every;
                }
                beat(&mut rig, now, Feed::Silent);
                assert!(attempts(&rig) <= 1, "every {every}: t={now}");
            }
            assert!(
                modes(&rig).len() > 50,
                "every {every}: re-attached each time"
            );
        }
    }

    /// Gate finding M2, a rung pending. Its mints refused for two seconds, the machine asleep
    /// for ten minutes, one network error on waking. The ten minutes were not observed and
    /// are not charged: the re-attach is not parked, and goes out when the control plane
    /// answers.
    #[test]
    fn unobserved_time_does_not_park_a_pending_rung() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 21_000, Feed::Heard);
        run_refused(&mut rig, &armed, 21_000, 23_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        let asked = mints(&rig);
        assert!(asked >= 1);
        let wake = 23_000 + 600_000;
        armed.lock().unwrap().mint = Some(ControlFailure::from_signaling_mint(
            ApiError::Transport(TransportError::words_only("the network is not up yet")),
        ));
        raw_tick(&mut rig, wake, Feed::Silent);
        armed.lock().unwrap().mint = None;
        assert_eq!(mints(&rig), asked + 1);
        run_until(&mut rig, wake, wake + 20_000, Feed::Silent, |rig| {
            modes(rig).len() == 1
        });
    }

    /// Gate finding M2, a failure after a rung. The same sleep, one refused mint on waking:
    /// the budget of the failure is not found spent, and the session is not failed with its
    /// `DELETE`.
    #[test]
    fn unobserved_time_does_not_spend_the_budget_of_a_failure_after_a_rung() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([DROPPED]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        let wake = at + 600_000;
        armed.lock().unwrap().mint = Some(agent_not_connected());
        raw_tick(&mut rig, wake, Feed::Silent);
        armed.lock().unwrap().mint = None;
        assert!(rig.phase().is_live(), "{:?}", rig.phase());
        assert_eq!(stops(&rig), 0);
        run_until(&mut rig, wake, wake + 20_000, Feed::Silent, |rig| {
            modes(rig).len() == 2
        });
        // And observed time is still charged: refused for two minutes more, it ends.
        let mut now = wake + 20_000;
        rig.media.emit([DROPPED]);
        while now < wake + 200_000 && rig.phase() != PlaybackPhase::Failed {
            now += BEAT_MS;
            armed.lock().unwrap().mint = Some(agent_not_connected());
            raw_tick(&mut rig, now, Feed::Silent);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
    }

    /// Gate finding M3. Any close of a re-attach's socket before it shows a frame is a failed
    /// attach, whatever its code: after a rung a `1000` is not the session ending (it stopped
    /// one and sent its `DELETE`), and a `4404` while the server still runs the session is not
    /// the session gone (it failed one). Both are re-attached. `4410` is another client's
    /// and stays what it was.
    #[test]
    fn a_reattachs_socket_closing_before_a_frame_is_a_failed_attach_whatever_the_code() {
        for code in [1000u16, 4404] {
            let (mut rig, _armed, at) = both_rungs_spent();
            rig.media.emit([CandidateEvent::CloseObserved { code }]);
            beat(&mut rig, at + BEAT_MS, Feed::Heard);
            assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{code}");
            run_until(&mut rig, at + BEAT_MS, at + 10_000, Feed::Heard, |rig| {
                modes(rig).len() == 3
            });
        }
        let (mut rig, _armed, at) = both_rungs_spent();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 4410 }]);
        raw_tick(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::TakenOver);
        assert_eq!(stops(&rig), 0);
        // And outside a stall recovery the two codes mean what they say.
        let mut rig = playing();
        rig.media
            .emit([CandidateEvent::CloseObserved { code: 1000 }]);
        raw_tick(&mut rig, 2_000, Feed::Heard);
        assert!(
            matches!(
                rig.phase(),
                PlaybackPhase::Stopping | PlaybackPhase::Stopped
            ),
            "{:?}",
            rig.phase()
        );
    }

    /// Gate finding M4, a launch's own re-attach. A `4xx` on its mint ends it as the launch it
    /// is, with the stage it never got past, not as a stream that had been playing.
    #[test]
    fn a_refused_mint_in_a_launchs_own_reattach_ends_it_as_a_launch() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.launch();
        raw_tick(&mut rig, 1_000, Feed::Silent);
        assert!(rig.phase().is_live());
        rig.media.emit([CandidateEvent::Disconnected]);
        let mut at = 1_000;
        let before = mints(&rig);
        while mints(&rig) == before {
            at += BEAT_MS;
            assert!(at < 30_000, "no mint was made");
            armed.lock().unwrap().mint = Some(ControlFailure::from_signaling_mint(
                ApiError::from_status(403, ErrorDetails::default()),
            ));
            raw_tick(&mut rig, at, Feed::Silent);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed);
        let problem = rig.player.state().problem.clone().expect("a problem");
        assert!(
            problem.launch_failure.is_some(),
            "no launch stage: {problem:?}"
        );
    }

    /// Gate finding M5. A parked re-attach, and a picture that came back on the peers it was
    /// to replace: the rung at about 21 s, its mints refused until 160 s, frames flowing from
    /// 30 s. Parked, the session ignored them: still `Reattaching` ten minutes later with a
    /// healthy control plane. Two seconds of flowing frames start the re-attach once more; it
    /// goes out on the kept peers, and the session plays.
    #[test]
    fn a_parked_session_whose_picture_came_back_is_reattached_once_and_plays() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 21_000, Feed::Heard);
        run_refused(&mut rig, &armed, 21_000, 30_000, Feed::Heard);
        run_refused(&mut rig, &armed, 30_000, 160_000, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        let at = run_until(&mut rig, 160_000, 180_000, Feed::Frames, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(
            modes(&rig),
            vec![ReattachMode::REQUEST_ALL],
            "the kept peers"
        );
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        beat(&mut rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);

        // With the control plane still down the second bound parks it again. From there it is
        // asked once a minute while the picture moves, and never faster. When the control
        // plane is back it is found: the session used to stay parked over a moving picture
        // for good (#213 gate 6, L2).
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 21_000, Feed::Heard);
        run_refused(&mut rig, &armed, 21_000, 30_000, Feed::Heard);
        run_refused(&mut rig, &armed, 30_000, 300_000, Feed::Frames);
        assert_eq!(stand(&rig), RecoveryStand::Parked);
        let asked = mints(&rig);
        assert!((16..80).contains(&asked), "two bounds of mints: {asked}");
        run_refused(&mut rig, &armed, 300_000, 900_000, Feed::Frames);
        let later = mints(&rig) - asked;
        assert!((8..=10).contains(&later), "ten minutes, {later} mints");
        assert_eq!(modes(&rig), vec![]);
        // The same with requests that take any time at all: a bound of one millisecond stood
        // for "one attempt", and the poll of the same heartbeat had used it up.
        for takes in [1u64, 5, 700, 10_000] {
            let asked = mints(&rig);
            slow_requests(&armed, takes);
            let from = clock_ms();
            let mut at = from;
            while at < from + 600_000 {
                let last = at;
                at = after_slow(at);
                armed.lock().unwrap().mint = Some(agent_not_connected());
                set_clock(at);
                // The picture moved all through the last heartbeat, however long it took.
                for shown in (last + 250..=at).step_by(250) {
                    feed(&rig, Feed::Frames, shown);
                }
                rig.tick(at);
                invariants(&rig, at);
            }
            let later = mints(&rig) - asked;
            assert!(
                (5..=10).contains(&later),
                "requests of {takes}: ten minutes, {later} mints"
            );
            armed.lock().unwrap().on_request = None;
            armed.lock().unwrap().mint = None;
        }
        let now = clock_ms();
        // Not while the picture is still: nothing says the re-attach may work.
        let asked = mints(&rig);
        run_refused(&mut rig, &armed, now, now + 600_000, Feed::Heard);
        assert!(mints(&rig) <= asked + 1, "nothing asks for it");
        let at = run_until(
            &mut rig,
            now + 600_000,
            now + 665_000,
            Feed::Frames,
            |rig| modes(rig).len() == 1,
        );
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        beat(&mut rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Gate finding L1. Parked, and then the engine leaves WebTransport and asks for
    /// signaling. Minted for directly, the `Reattach` went to the engine with policy detached
    /// and knowing nothing of it: the engine played and the session stayed `Reattaching`.
    /// The ask starts the parked re-attach again instead, and that one is policy's own.
    #[test]
    fn a_fallback_that_asks_for_signaling_while_parked_restarts_the_reattach() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        rig.media.emit([video(attempt), video(recovered)]);
        run(&mut rig, 1_000, 21_000, Feed::Heard);
        run_refused(&mut rig, &armed, 21_000, 200_000, Feed::Heard);
        let asked = mints(&rig);
        assert_eq!(modes(&rig), vec![]);
        rig.media.emit([CandidateEvent::TransportFallback {
            reason: "stream_lost".into(),
            cause: "the session closed".into(),
            needs_signaling: true,
        }]);
        let at = run_until(&mut rig, 200_000, 220_000, Feed::Silent, |rig| {
            modes(rig).len() == 1
        });
        assert_eq!(mints(&rig), asked + 1, "one mint, by the ladder");
        assert_eq!(rig.phase(), PlaybackPhase::Connecting, "attached by policy");
        rig.media.emit([
            REPLACED,
            CandidateEvent::SignalingOpened,
            CandidateEvent::FirstFrame,
        ]);
        beat(&mut rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Gate finding L2. A rebuild was commanded: the run it starts is new whatever is
    /// reported. A report that says the peers were kept is not about it, and taken, it let
    /// the replaced run's samples play the new one. Only the new run's `FirstFrame` does.
    #[test]
    fn a_kept_report_after_a_rebuild_command_does_not_unfence_the_new_run() {
        let (mut rig, _armed, at) = both_rungs_spent();
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        run(&mut rig, at, at + 5_000, Feed::Frames);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, at + 5_000 + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    /// Gate finding L3. The engine's exhaustion reported in the back-off of a transport
    /// failure (no rung's re-attach is pending) is not the replaced path's: the run the owed
    /// re-attach would re-use has ended. It goes out on new peer connections.
    #[test]
    fn an_exhaustion_in_a_failures_back_off_makes_the_reattach_a_rebuild() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        beat(&mut rig, at + BEAT_MS, Feed::Silent);
        rig.media.emit([DROPPED]);
        run_refused(&mut rig, &armed, at + BEAT_MS, at + 3_000, Feed::Silent);
        rig.media.emit([CandidateEvent::RecoveryExhausted {
            peer: PeerConnection::Video,
            attempts: 3,
        }]);
        run_until(&mut rig, at + 3_000, at + 30_000, Feed::Silent, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(modes(&rig)[1], ReattachMode::Rebuild);
    }

    /// Before the first frame of a first attach nothing of the stall watch runs: the launch
    /// watchdog bounds that wait. (A mutant that dropped the `ever_played` gate sent the frame
    /// deadline's re-attach into a launch at 20 s.)
    #[test]
    fn nothing_of_the_stall_watch_runs_before_a_first_attachs_first_frame() {
        let mut rig = rig_on(running_control());
        rig.launch();
        let mut at = 500;
        while at < 45_000 && rig.phase().is_live() {
            at += BEAT_MS;
            raw_tick(&mut rig, at, Feed::Heard);
            assert_eq!(modes(&rig), vec![], "t={at}: a re-attach into a launch");
        }
        assert!(
            at >= 30_000,
            "the launch was live past the frame deadline: {at}"
        );
    }

    /// The frame deadline does not run over a picture nobody is shown, like the `Playing`
    /// clock: hidden for two minutes while waiting for a frame, no rung; shown again, the
    /// deadline runs from there.
    #[test]
    fn the_frame_deadline_does_not_run_while_the_picture_is_hidden() {
        use quasar_client_core::player::PresentationContext;
        let hide = |rig: &mut Rig, hidden: bool| {
            rig.player
                .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
                    hidden,
                    display_refresh_hz: None,
                }));
        };
        let mut rig = playing();
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 2_000, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        hide(&mut rig, true);
        run(&mut rig, 2_000, 122_000, Feed::Heard);
        assert_eq!(modes(&rig), vec![], "no rung over a hidden picture");
        hide(&mut rig, false);
        run(
            &mut rig,
            122_000,
            122_000 + DEADLINE_MS - BEAT_MS,
            Feed::Heard,
        );
        assert_eq!(modes(&rig), vec![]);
        run_until(
            &mut rig,
            122_000 + DEADLINE_MS - BEAT_MS,
            122_000 + DEADLINE_MS + 5_000,
            Feed::Heard,
            |rig| modes(rig).len() == 1,
        );
    }

    /// Playing again ends the stall recovery, and with it the budgets that belong to one: a
    /// transport failure after that, its mints all refused, is bounded by the ordinary five
    /// attempts (about 16 s of back-off), not waited out for two minutes.
    #[test]
    fn playing_again_ends_the_stall_recovery_and_its_budgets() {
        let (mut rig, armed, at) = after_rung_one();
        rig.media.emit([KEPT, CandidateEvent::FirstFrame]);
        beat(&mut rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, at + BEAT_MS, at + 5_000, Feed::Frames);
        rig.media.emit([CandidateEvent::Disconnected]);
        let mut now = at + 5_000;
        while now < at + 60_000 && rig.phase() != PlaybackPhase::Failed {
            now += BEAT_MS;
            armed.lock().unwrap().mint = Some(agent_not_connected());
            raw_tick(&mut rig, now, Feed::Silent);
        }
        assert_eq!(rig.phase(), PlaybackPhase::Failed, "t={now}");
        assert!(
            now - at < 45_000,
            "ended on the attempt budget: {} ms",
            now - at
        );
    }

    /// A `FirstFrame` is a frame for the stall clocks too, with no frame metric beside it: the
    /// session that plays on one has its rungs forgiven, and its next stall starts the ladder
    /// from the first rung.
    #[test]
    fn playing_on_a_first_frame_alone_forgives_the_rungs() {
        let (mut rig, _armed, at) = both_rungs_spent();
        rig.media.emit([CandidateEvent::FirstFrame]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(&mut rig, at + BEAT_MS, at + 5_000, Feed::Heard);
        rig.media.emit([video(attempt), video(recovered)]);
        run_until(&mut rig, at + 5_000, at + 40_000, Feed::Heard, |rig| {
            modes(rig).len() == 3
        });
        assert_eq!(
            modes(&rig)[2],
            ReattachMode::REQUEST_ALL,
            "the first rung again, not nothing"
        );
    }

    /// A frame that does not play the session forgives nothing. After the first rung, one
    /// frame arrives while the engine still reports its recovery in flight (it proves little
    /// and the session stays out of `Playing`); the engine then reports recovered and no more
    /// frames come. The next rung is the second, new peer connections, not the first again.
    #[test]
    fn a_frame_that_does_not_play_the_session_forgives_no_rung() {
        let (mut rig, _armed, at) = after_rung_one();
        rig.media.emit([KEPT, video(attempt)]);
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        beat(&mut rig, at + 2 * BEAT_MS, Feed::Frames);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        rig.media.emit([video(recovered)]);
        beat(&mut rig, at + 3 * BEAT_MS, Feed::Heard);
        assert_ne!(rig.phase(), PlaybackPhase::Playing);
        run_until(
            &mut rig,
            at + 3 * BEAT_MS,
            at + 40_000,
            Feed::Heard,
            |rig| modes(rig).len() == 2,
        );
        assert_eq!(modes(&rig)[1], ReattachMode::Rebuild);
    }

    /// A full drop is a video stop: a frame observed before it is no evidence about the
    /// re-attach that follows, even when the engine says that re-attach kept its peers.
    #[test]
    fn a_frame_from_before_a_full_drop_does_not_play_the_reattach() {
        let mut rig = playing();
        run(&mut rig, 1_500, 5_000, Feed::Frames);
        rig.media.emit([CandidateEvent::Disconnected]);
        beat(&mut rig, 5_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Reattaching);
        let at = run_until(&mut rig, 5_500, 15_000, Feed::Silent, |rig| {
            modes(rig).len() == 1
        });
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        // Decoded before the drop, delivered after the re-attach.
        sample(&rig, MetricName::FramesDecoded, 5_400);
        beat(&mut rig, at + BEAT_MS, Feed::Silent);
        assert_ne!(
            rig.phase(),
            PlaybackPhase::Playing,
            "an old frame played it"
        );
        beat(&mut rig, at + 2 * BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
    }

    // --- #213 gate 3: the two forgiveness rules, at policy level ----------------------
    //
    // The rules are properties of `RecoveryBudget` and are pinned there for every clock. These
    // pin that every way into a budget reaches them.

    fn stand(rig: &Rig) -> RecoveryStand {
        rig.player.state().session.as_ref().unwrap().recovery
    }

    const EXHAUSTED: CandidateEvent = CandidateEvent::RecoveryExhausted {
        peer: PeerConnection::Video,
        attempts: 3,
    };

    fn network_error() -> ControlFailure {
        ControlFailure::from_signaling_mint(ApiError::Transport(TransportError::words_only(
            "the network is not up",
        )))
    }

    /// The ways into a timed budget. Each has one clock of its own.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Entry {
        /// In place, both rungs spent: the engine restarted without a frame, then a 1006.
        InPlace,
        /// In place with no stall recovery at all: the picture is hidden, so no stall clock
        /// runs, and the re-attach waits for its frame for as long as it is.
        InPlaceNoStall,
        /// A full drop after both rungs.
        FullDrop,
        /// The engine's exhaustion after both rungs: bounded from the ladder's start.
        Exhaustion,
        /// A rung's own re-attach, its mints refused.
        RungPending,
        /// A parked re-attach that a picture started again.
        Unpark,
    }

    /// Bring a session into `entry`'s budget with its first mint refused if `refused`: the
    /// rig, the time its clock started, and the time now.
    fn entered(entry: Entry, refused: bool) -> (Rig, Arc<Mutex<Armed>>, u64, u64) {
        let refuse = |armed: &Arc<Mutex<Armed>>| {
            armed.lock().unwrap().mint = refused.then(agent_not_connected);
        };
        match entry {
            Entry::InPlace => {
                let (mut rig, armed, at) = both_rungs_spent();
                run(&mut rig, at, at + 2_000, Feed::Heard);
                rig.media.emit([video(attempt), video(recovered)]);
                beat(&mut rig, at + 2_500, Feed::Heard);
                assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
                refuse(&armed);
                rig.media.emit([DROPPED]);
                beat(&mut rig, at + 3_000, Feed::Heard);
                (rig, armed, at + 3_000, at + 3_000)
            }
            Entry::InPlaceNoStall => {
                use quasar_client_core::player::PresentationContext;
                let control = running_control();
                let armed = control.armed.clone();
                let mut rig = rig_on(control);
                rig.play();
                beat(&mut rig, 1_500, Feed::Heard);
                rig.player
                    .dispatch(PlayerAction::SetPresentationContext(PresentationContext {
                        hidden: true,
                        display_refresh_hz: None,
                    }));
                rig.media.emit([video(attempt), video(recovered)]);
                beat(&mut rig, 2_000, Feed::Heard);
                refuse(&armed);
                rig.media.emit([DROPPED]);
                beat(&mut rig, 2_500, Feed::Heard);
                (rig, armed, 2_500, 2_500)
            }
            Entry::FullDrop => {
                let (mut rig, armed, at) = both_rungs_spent();
                refuse(&armed);
                rig.media.emit([DROPPED]);
                beat(&mut rig, at + 500, Feed::Heard);
                (rig, armed, at + 500, at + 500)
            }
            Entry::Exhaustion => {
                let (_, _, rung) = after_rung_one();
                let (mut rig, armed, at) = both_rungs_spent();
                refuse(&armed);
                rig.media.emit([EXHAUSTED]);
                beat(&mut rig, at + 500, Feed::Heard);
                (rig, armed, rung, at + 500)
            }
            Entry::RungPending => {
                let control = running_control();
                let armed = control.armed.clone();
                let mut rig = rig_on(control);
                rig.play();
                rig.media.emit([video(attempt), video(recovered)]);
                let at = run_until(&mut rig, 1_000, 60_000, Feed::Heard, |rig| {
                    rig.phase() == PlaybackPhase::Reattaching
                });
                refuse(&armed);
                (rig, armed, at, at)
            }
            Entry::Unpark => {
                let (mut rig, armed, _, at) = entered(Entry::RungPending, true);
                run_refused(&mut rig, &armed, at, at + 140_000, Feed::Heard);
                assert_eq!(stand(&rig), RecoveryStand::Parked);
                let at = run_until(&mut rig, at + 140_000, at + 150_000, Feed::Frames, |rig| {
                    stand(rig) != RecoveryStand::Parked
                });
                refuse(&armed);
                (rig, armed, at, at)
            }
        }
    }

    /// Every mint refused from `from`: when the budget ends (the stream failed, or the
    /// re-attach parked), and how many mints it took.
    fn budget_ends(rig: &mut Rig, armed: &Arc<Mutex<Armed>>, from: u64) -> (u64, usize) {
        let before = mints(rig);
        let mut at = from;
        while at < from + 400_000 {
            at += BEAT_MS;
            armed.lock().unwrap().mint = Some(agent_not_connected());
            raw_tick(rig, at, Feed::Silent);
            if !rig.phase().is_live() || stand(rig) == RecoveryStand::Parked {
                return (at, mints(rig) - before);
            }
        }
        panic!("the budget did not end by {at}: {:?}", rig.phase());
    }

    /// The bound of every timed budget, and how late it can be noticed: it is read when an
    /// attempt is scheduled, so up to one back-off (8 s) and a beat after it.
    fn assert_ends(end: u64, clock: u64, case: &str) {
        let due = clock + 120_000;
        assert!(
            (due - 1_000..=due + 9_000).contains(&end),
            "{case}: ended at {end}, the clock started at {clock} is due at {due}"
        );
    }

    /// **R1 at policy level** (H1′ and M-B). For every budget an attach can hold inside: the
    /// failure after an attach that held 59.9 s is the same outage and the budget still ends
    /// where it would have; after 60.1, 121 or 600 s it is a new one and the budget is whole.
    /// Either way it is retried, with a mint. (At 339d2ae8 the in-place rows at 121 and 600 s
    /// failed the session on that beat, with its `DELETE` and no mint; the exhaustion rows
    /// parked it with none.)
    #[test]
    fn a_failure_after_a_held_attach_is_retried_and_its_budget_is_whole_on_every_entry() {
        for entry in [
            Entry::InPlace,
            Entry::InPlaceNoStall,
            Entry::FullDrop,
            Entry::Exhaustion,
        ] {
            for (held, new_outage) in [
                (59_900u64, false),
                (60_100, true),
                (121_000, true),
                (600_000, true),
            ] {
                let case = format!("{entry:?}, held {held}");
                // The attach the first entry was answered with. An exhaustion's clock has run
                // since the first rung, so it needs no first one: the rebuild's attach holds.
                let (mut rig, armed, clock, attached) = if entry == Entry::Exhaustion {
                    let (_, _, rung) = after_rung_one();
                    let (rig, armed, at) = both_rungs_spent();
                    (rig, armed, rung, at)
                } else {
                    let (mut rig, armed, clock, at) = entered(entry, false);
                    let sent = modes(&rig).len();
                    let at = run_until(&mut rig, at, at + 10_000, Feed::Heard, |rig| {
                        modes(rig).len() == sent + 1
                    });
                    (rig, armed, clock, at)
                };
                let failed = attached + held;
                run_up_to(&mut rig, attached, failed, Feed::Heard);
                rig.media.emit([if entry == Entry::Exhaustion {
                    EXHAUSTED
                } else {
                    DROPPED
                }]);
                raw_tick(&mut rig, failed, Feed::Heard);
                assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{case}");
                assert_eq!(stand(&rig), RecoveryStand::Retrying, "{case}");
                assert_eq!(stops(&rig), 0, "{case}");
                let (end, asked) = budget_ends(&mut rig, &armed, failed);
                assert!(asked > 0, "{case}: retried with a mint");
                assert_ends(end, if new_outage { failed } else { clock }, &case);
                // Only a transport budget ends the stream; a rung's parks.
                let parks = entry == Entry::Exhaustion;
                assert_eq!(stand(&rig) == RecoveryStand::Parked, parks, "{case}");
                assert_eq!(stops(&rig), usize::from(!parks), "{case}");
            }
        }
    }

    /// **R2 at policy level** (M-A). For every timed budget: two seconds of refused mints, ten
    /// minutes asleep, one network error on the waking mint. The gap ends nothing and parks
    /// nothing: the next mint is made and the stream re-attached. And the budget goes on where
    /// it was: with every mint refused after the wake it ends 120 observed seconds from its
    /// start. (At 339d2ae8 both in-place rows failed the session on the waking beat.)
    #[test]
    fn a_sleep_is_charged_to_no_budget_on_any_entry() {
        const ASLEEP: u64 = 600_000;
        for entry in [
            Entry::InPlace,
            Entry::InPlaceNoStall,
            Entry::FullDrop,
            Entry::Exhaustion,
            Entry::RungPending,
            Entry::Unpark,
        ] {
            for heals in [true, false] {
                let case = format!("{entry:?}, heals {heals}");
                let (mut rig, armed, clock, at) = entered(entry, true);
                run_refused(&mut rig, &armed, at, at + 2_000, Feed::Silent);
                let sent = modes(&rig).len();
                let asked = mints(&rig);
                let wake = at + 2_000 + ASLEEP;
                armed.lock().unwrap().mint = Some(network_error());
                raw_tick(&mut rig, wake, Feed::Silent);
                assert_eq!(mints(&rig), asked + 1, "{case}: the waking mint");
                assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{case}");
                assert_eq!(stand(&rig), RecoveryStand::Retrying, "{case}");
                assert_eq!(stops(&rig), 0, "{case}");
                if heals {
                    armed.lock().unwrap().mint = None;
                    run_until(&mut rig, wake, wake + 10_000, Feed::Silent, |rig| {
                        modes(rig).len() == sent + 1
                    });
                } else {
                    let (end, _) = budget_ends(&mut rig, &armed, wake);
                    assert_ends(end, clock + ASLEEP, &case);
                }
            }
        }
    }

    // --- gate 3's sequences on the engine doubles --------------------------------------

    /// Both rungs of a stall spent on `kind`'s double, on a host that shows no frame.
    fn rungs_spent_on(
        kind: EngineKind,
        host_back_ms: u64,
    ) -> (Rig, Arc<Mutex<Armed>>, Engine, u64) {
        let (mut rig, armed, mut engine) = stalled_on(kind, host_back_ms);
        let at = engine.run(&mut rig, 1_500, 120_000, |rig| modes(rig).len() == 2);
        assert_eq!(modes(&rig).len(), 2, "{kind:?}: both rungs by {at}");
        (rig, armed, engine, at)
    }

    /// H1′ on the browser as it is. Both rungs spent; the page's silence watch restarts ICE six
    /// seconds after each attach with no frame behind it, so every later 1006 is an in-place
    /// episode that never closes. A 1006 every 61, 65, 68, 100 and 130 s for an hour: each is
    /// re-attached, and the session is never ended. (At 339d2ae8: `Failed` and a `DELETE` at
    /// 226 to 343 s.)
    ///
    /// And gate finding L3: what the player reads meanwhile. While core re-attaches a path that
    /// drops every 61 s, the words say so, but for the beat or two a minute the attach has
    /// held; they were "it isn't coming back on its own" on 6,986 of 7,044 beats.
    #[test]
    fn a_1006_on_any_rhythm_over_a_minute_is_reattached_for_the_hour_and_the_words_say_so() {
        for every in [61_000u64, 65_000, 68_000, 100_000, 130_000] {
            let (mut rig, _armed, mut engine, spent) =
                rungs_spent_on(EngineKind::Browser, u64::MAX);
            let mut words = Words::default();
            words.see_playing(&rig);
            let mut drops = 0;
            let mut at = spent;
            let mut in_place = 0;
            while at < spent + 3_600_000 {
                at += BEAT_MS;
                if (at - spent).is_multiple_of(every) {
                    in_place += usize::from(rig.phase() == PlaybackPhase::Reconnecting);
                    engine.dropped(&rig);
                    drops += 1;
                }
                engine.tick(&mut rig, at);
                invariants(&rig, at);
                words.see(&rig, at);
            }
            assert_eq!(
                in_place, drops,
                "every {every}: the in-place path is the one taken"
            );
            assert!(
                modes(&rig).len() > drops,
                "every {every}: {} re-attaches for {drops} drops",
                modes(&rig).len() - 2
            );
            // Past the grace the words split at the stable minute of each attach.
            let held = (every - 60_000) as f64 / every as f64;
            let share = words.stopped as f64 / (words.stopped + words.trying) as f64;
            assert!(
                (share - held).abs() < 0.03,
                "every {every}: {} beats stalled, {} still trying",
                words.stopped,
                words.trying
            );
        }
    }

    /// What the session model says over the picture, beat by beat.
    #[derive(Default)]
    struct Words {
        life: Life,
        trying: u32,
        stopped: u32,
    }

    impl Words {
        /// The model has seen this session play (its state, one second in).
        fn see_playing(&mut self, rig: &Rig) {
            let mut state = rig.player.state().clone();
            if let Some(session) = state.session.as_mut() {
                session.phase = PlaybackPhase::Playing;
            }
            self.life.observe(&state, None, None, false, false, 1_000);
        }

        fn see(&mut self, rig: &Rig, at: u64) {
            let state = rig.player.state().clone();
            self.life.observe(&state, None, None, false, false, at);
            match self.life.rejoin_alert(at).map(|(_, _, figure)| figure) {
                Some(figure) if figure == "stalled" => self.stopped += 1,
                Some(figure) if figure == "still trying" => self.trying += 1,
                _ => {}
            }
        }
    }

    /// M-B on the browser: both rungs spent, attached and waiting, the video peer's ICE reads
    /// `failed` at 100 s or 300 s, and the host is back at 400 s. Either way one rebuild goes
    /// out at once and the session plays at the frame. (At 339d2ae8 the exhaustion at 300 s
    /// was already past the ladder's bound: parked with no mint, and it never played.)
    #[test]
    fn an_exhaustion_long_after_the_rungs_is_rebuilt_and_plays_when_the_host_is_back() {
        for fails in [100_000u64, 300_000] {
            let (mut rig, _armed, mut engine, at) = rungs_spent_on(EngineKind::Browser, 400_000);
            engine.ice_fails_at = Some(fails);
            let at = engine.run(&mut rig, at, fails + 5_000, |_| false);
            assert_eq!(engine.exhaustions, 1);
            assert_eq!(modes(&rig).len(), 3, "failed at {fails}: one rebuild");
            assert_eq!(modes(&rig)[2], ReattachMode::Rebuild);
            let played = engine.run(&mut rig, at, 3_600_000, |rig| {
                rig.phase() == PlaybackPhase::Playing
            });
            assert_eq!(played, 400_000, "failed at {fails}");
            assert_eq!(modes(&rig).len(), 3, "failed at {fails}");
        }
    }

    /// Gate finding L1. An engine that exhausts moments after every attach is rebuilt with a
    /// back-off that grows (0.5, 1, 2, 4, then 8 s) until the ladder's bound, and then parked.
    /// The count was cleared at every exhaustion: 80, 40 and 10 rebuilds, each with a mint, for
    /// one that exhausted 0.5, 2 and 12 s after its attach.
    #[test]
    fn an_engine_that_keeps_exhausting_is_rebuilt_with_a_growing_back_off() {
        for (after, most) in [(500u64, 17), (2_000, 15), (12_000, 9)] {
            let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, u64::MAX);
            engine.exhausts_after = Some(after);
            let mut sent = Vec::new();
            let mut at = 1_500;
            while at < 600_000 {
                at += BEAT_MS;
                engine.tick(&mut rig, at);
                invariants(&rig, at);
                if modes(&rig).len() > sent.len() {
                    sent.push(at);
                }
            }
            assert_eq!(stand(&rig), RecoveryStand::Parked, "after {after}");
            assert!(
                (5..=most).contains(&sent.len()),
                "after {after}: {} re-attaches at {sent:?}",
                sent.len()
            );
            assert_eq!(mints(&rig), sent.len());
            let gaps: Vec<u64> = sent[1..].windows(2).map(|w| w[1] - w[0]).collect();
            assert!(
                gaps.windows(2).all(|w| w[1] >= w[0]),
                "after {after}: the back-off never shortens: {gaps:?}"
            );
            assert!(*gaps.last().unwrap() >= after + 8_000, "{gaps:?}");
        }
    }

    /// Gate finding L2. Parked, then an hour of everything a detached or ended engine can
    /// still say. Nothing is asked of it, nothing is minted, and the attempts are not counted:
    /// they were 212 after the hour, with 48 `RestartIce` commands sent to an engine that had
    /// no run.
    #[test]
    fn late_events_on_a_parked_session_ask_nothing_and_count_nothing() {
        let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, u64::MAX);
        let parked = engine.run(&mut rig, 1_500, 400_000, |rig| {
            stand(rig) == RecoveryStand::Parked
        });
        assert_eq!(stand(&rig), RecoveryStand::Parked);
        let before = (
            attempts(&rig),
            restarts(&rig),
            mints(&rig),
            modes(&rig).len(),
        );
        let late = [
            DROPPED,
            CandidateEvent::Disconnected,
            EXHAUSTED,
            CandidateEvent::FirstFrame,
            REPLACED,
            KEPT,
            CandidateEvent::Reattached,
            video(recovered),
            video(connected),
            CandidateEvent::SignalingOpened,
            video(attempt),
            video(interrupted),
        ];
        for step in 1..=7_200u64 {
            let at = parked + step * BEAT_MS;
            if step % 10 == 0 {
                rig.media
                    .emit([late[(step as usize / 10) % late.len()].clone()]);
            }
            beat(&mut rig, at, Feed::Heard);
            assert_eq!(stand(&rig), RecoveryStand::Parked, "t={at}");
        }
        assert_eq!(
            (
                attempts(&rig),
                restarts(&rig),
                mints(&rig),
                modes(&rig).len()
            ),
            before,
            "attempts, RestartIce, mints, re-attaches"
        );
    }

    /// T2. A run ends with its exhaustion, on either arm of it. Everything a run can still be
    /// said to report after that changes nothing: the session is detached, stays in
    /// `Reattaching`, and its rebuild goes out at its back-off and starts from nothing.
    #[test]
    fn nothing_reported_of_a_run_that_ended_attaches_or_plays_the_session() {
        let connected_both = [
            video(connected),
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Audio,
            },
        ];
        let track = CandidateEvent::TrackReady {
            track: TrackKind::Video,
        };
        let late = [
            vec![CandidateEvent::FirstFrame],
            vec![video(recovered)],
            vec![CandidateEvent::Reattached],
            connected_both.to_vec(),
            vec![track.clone()],
            vec![KEPT],
            vec![REPLACED],
        ];
        for stalled in [true, false] {
            for events in late.iter().cloned().chain([late.concat()]) {
                let case = format!("stalled {stalled}, {events:?}");
                let (mut rig, at) = if stalled {
                    let (rig, _armed, at) = both_rungs_spent();
                    (rig, at)
                } else {
                    (playing(), 1_500)
                };
                let sent = modes(&rig).len();
                rig.media.emit([EXHAUSTED]);
                beat(&mut rig, at + 500, Feed::Silent);
                rig.media.emit(events);
                beat(&mut rig, at + 600, Feed::Silent);
                assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{case}");
                let at = run_until(&mut rig, at + 600, at + 5_000, Feed::Silent, |rig| {
                    modes(rig).len() == sent + 1
                });
                assert_eq!(modes(&rig)[sent], ReattachMode::Rebuild, "{case}");
                rig.media.emit([track.clone()]);
                beat(&mut rig, at + 500, Feed::Silent);
                assert_eq!(rig.phase(), PlaybackPhase::Connecting, "{case}");
            }
        }
    }

    /// T2. What starts a parked re-attach again is a picture that flows for two seconds, not a
    /// frame: 1.5 s of frames, then none, asks for nothing; 2.5 s asks once.
    #[test]
    fn a_parked_reattach_is_started_again_by_two_seconds_of_frames_not_by_one() {
        for (flow, asked) in [(0u64, 0), (1_500, 0), (2_500, 1)] {
            let (mut rig, armed, _, at) = entered(Entry::RungPending, true);
            run_refused(&mut rig, &armed, at, at + 140_000, Feed::Heard);
            assert_eq!(stand(&rig), RecoveryStand::Parked);
            let from = at + 140_000;
            let before = mints(&rig);
            run_every(&mut rig, 100, from, from + 100 + flow, Feed::Frames);
            run_every(&mut rig, 100, from + 100 + flow, from + 15_000, Feed::Heard);
            assert_eq!(mints(&rig) - before, asked, "frames for {flow} ms");
        }
    }

    /// T1. The real GStreamer engine puts its start-up timer off by up to 12 s while its answer
    /// is outstanding, so a run lives 43 to 55 s. The H2 sweep with each deferral: the host
    /// that is back while a run waits for it is played at once, and one that never comes back
    /// ends nothing: every run is under the stable minute, so they share the ladder's bound and
    /// the session is parked.
    #[test]
    fn a_stall_plays_when_the_host_is_back_however_long_gstreamer_defers_its_timers() {
        for defer in [0u64, 4_000, 8_000, 12_000] {
            for back in [10_000u64, 30_000, 70_000, 130_000] {
                let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, back);
                engine.defer_ms = defer;
                let played = engine.run(&mut rig, 1_500, 1_200_000, |rig| {
                    rig.phase() == PlaybackPhase::Playing
                });
                assert!(
                    (back..=back + 1_500).contains(&played),
                    "defer {defer}, host back at {back}: played at {played}"
                );
            }
            let (mut rig, _armed, mut engine) = stalled_on(EngineKind::Gstreamer, u64::MAX);
            engine.defer_ms = defer;
            let parked = engine.run(&mut rig, 1_500, 600_000, |rig| {
                stand(rig) == RecoveryStand::Parked
            });
            assert!(
                (141_000..=200_000).contains(&parked),
                "defer {defer}: parked at {parked}"
            );
            engine.run(&mut rig, parked, 3_600_000, |_| false);
            assert_eq!(stand(&rig), RecoveryStand::Parked, "defer {defer}");
            assert!(mints(&rig) <= 4, "defer {defer}: {} mints", mints(&rig));
        }
    }

    /// How the engine woke to its control plane in the suspend matrix.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Wake {
        Works,
        OneNetworkError,
        RefusedForThirtySeconds,
    }

    /// One case of the suspend matrix: how it ended, twenty minutes after the wake at most.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        Played,
        /// Live to the end; whether the re-attach was parked.
        Live {
            parked: bool,
        },
        /// Ended with a `DELETE`: the problem shown, and the exhaustions the engine reported.
        Ended {
            why: String,
            exhaustions: u32,
        },
    }

    fn suspend_case(
        kind: EngineKind,
        point: u64,
        drop_before: bool,
        asleep: u64,
        wake_mint: Wake,
        back_after_wake: u64,
    ) -> Outcome {
        let (mut rig, armed, mut engine) = stalled_on(kind, u64::MAX);
        let mut at = engine.run(&mut rig, 1_500, point, |_| false);
        if drop_before {
            engine.dropped(&rig);
            for _ in 0..4 {
                at += BEAT_MS;
                armed.lock().unwrap().mint = Some(agent_not_connected());
                engine.tick(&mut rig, at);
            }
        }
        let wake = at + BEAT_MS + asleep;
        engine.host_back_ms = wake.saturating_add(back_after_wake);
        for beat in 0..2_400u64 {
            armed.lock().unwrap().mint = match wake_mint {
                Wake::Works => None,
                Wake::OneNetworkError => (beat == 0).then(network_error),
                Wake::RefusedForThirtySeconds => (beat < 60).then(agent_not_connected),
            };
            engine.tick(&mut rig, wake + beat * BEAT_MS);
            if stops(&rig) > 0 || !rig.phase().is_live() {
                return Outcome::Ended {
                    why: problem_message(&rig),
                    exhaustions: engine.exhaustions,
                };
            }
            if rig.phase() == PlaybackPhase::Playing {
                return Outcome::Played;
            }
        }
        Outcome::Live {
            parked: stand(&rig) == RecoveryStand::Parked,
        }
    }

    /// The gate seat's suspend matrix (264 cases): a stalled session put to sleep for ten
    /// minutes at eleven points of its recovery, in the back-off of a 1006 or not, on either
    /// engine, waking to a mint that works, that fails once with a network error, or that
    /// answers 503 for 30 s; the host back a minute after the wake, or never.
    ///
    /// **No `DELETE` whose only cause is a stall or a sleep.** One cause is neither, and is not
    /// this PR's (#232): the GStreamer engine giving up first, before any rung of policy's has
    /// fired, goes to the ordinary attempt budget, which ends the stream after five rebuilds
    /// that each exhausted. Those cases are told apart by what they are, not listed: the
    /// engine reported six exhaustions, the budget named is that one, and **the same case with
    /// no sleep in it ends the same way**.
    #[test]
    fn a_stall_and_a_sleep_end_no_session_at_any_point_of_the_recovery() {
        let mut cases = 0;
        let mut engine_first = Vec::new();
        let mut wrong = Vec::new();
        for kind in [EngineKind::Gstreamer, EngineKind::Browser] {
            for back in [u64::MAX, 60_000] {
                for wake_mint in [
                    Wake::Works,
                    Wake::OneNetworkError,
                    Wake::RefusedForThirtySeconds,
                ] {
                    for drop_before in [false, true] {
                        for point in [
                            5_000u64, 15_000, 21_000, 22_500, 30_000, 43_500, 60_000, 100_000,
                            130_000, 145_000, 200_000,
                        ] {
                            cases += 1;
                            let case = format!(
                                "{kind:?} asleep at {point}, drop before {drop_before}, \
                                 {wake_mint:?}, host back {back} after the wake"
                            );
                            let outcome =
                                suspend_case(kind, point, drop_before, 600_000, wake_mint, back);
                            match &outcome {
                                Outcome::Played => {}
                                Outcome::Live { parked } => {
                                    // A host that is back is played, unless the re-attach was
                                    // parked before it was.
                                    if back != u64::MAX && !parked {
                                        wrong.push(format!("{case}: never played"));
                                    }
                                }
                                Outcome::Ended { why, exhaustions } => {
                                    let awake =
                                        suspend_case(kind, point, drop_before, 0, wake_mint, back);
                                    let same = awake == outcome;
                                    if kind == EngineKind::Gstreamer
                                        && *exhaustions == 6
                                        && why.contains("exhausted its bounded retry budget")
                                        && same
                                    {
                                        engine_first.push(case);
                                    } else {
                                        wrong.push(format!("{case}: {outcome:?}; awake {awake:?}"));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 264);
        assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
        // A 1006 before the first rung (which is due at about 21 s), and a host that never comes
        // back: three points, by each of the three mints.
        assert_eq!(engine_first.len(), 9, "{engine_first:#?}");
        assert!(engine_first
            .iter()
            .all(|case| case.contains("drop before true")));
    }

    // --- #213 gate 6: heartbeats that block in their requests ---------------------------

    fn clock_ms() -> u64 {
        CLOCK.with(|clock| clock.now_ns() / 1_000_000)
    }

    /// Every session read and mint takes `takes_ms` from here on.
    fn slow_requests(armed: &Arc<Mutex<Armed>>, takes_ms: u64) {
        let clock = CLOCK.with(|clock| clock.clone());
        armed.lock().unwrap().on_request = Some(Box::new(move || {
            clock
                .0
                .fetch_add(takes_ms * 1_000_000, std::sync::atomic::Ordering::SeqCst);
        }));
    }

    /// The next heartbeat after the one at `at`, as the shell's loop runs them: 500 ms after
    /// it started, or as soon as it is over if it took longer.
    fn after_slow(at: u64) -> u64 {
        (at + BEAT_MS).max(clock_ms())
    }

    /// One heartbeat at `at` against a server that answers nothing.
    fn unreachable_beat(rig: &mut Rig, armed: &Arc<Mutex<Armed>>, at: u64, what: Feed) {
        {
            let mut armed = armed.lock().unwrap();
            armed.session = Some(network_error());
            armed.mint = Some(network_error());
        }
        raw_tick(rig, at, what);
    }

    /// **#213 gate 6, H1.** The server is unreachable and every request blocks for 2, 4, 10 or
    /// 30 s before it fails. That time is policy's own and is charged. (At 54ac5efa it was
    /// taken for a suspend: from 4 s up no budget ended, in hours.)
    ///
    /// Three outages: a 1006 on a playing session whose engine says nothing without its
    /// socket; a 1006 after both rungs; and a rung whose own re-attach must park. The first is
    /// held against `integration/0.6.9` at 36844267, measured with this loop: never later.
    #[test]
    fn a_budget_ends_on_time_when_every_request_blocks() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Outage {
            Playing,
            AfterBothRungs,
            RungPending,
        }
        for outage in [Outage::Playing, Outage::AfterBothRungs, Outage::RungPending] {
            for (takes, base) in [
                (0u64, 128_000u64),
                (2_000, 130_500),
                (4_000, 132_500),
                (10_000, 150_500),
                (30_000, 210_500),
            ] {
                for telemetry in [false, true] {
                    let case = format!("{outage:?}, requests of {takes} ms, stats {telemetry}");
                    let (mut rig, armed, from) = match outage {
                        Outage::Playing => {
                            let control = running_control();
                            let armed = control.armed.clone();
                            let mut rig = rig_on(control);
                            rig.play();
                            beat(&mut rig, 1_500, Feed::Heard);
                            rig.media.emit([DROPPED]);
                            (rig, armed, 1_500)
                        }
                        Outage::AfterBothRungs => {
                            let (rig, armed, at) = both_rungs_spent();
                            rig.media.emit([DROPPED]);
                            (rig, armed, at)
                        }
                        Outage::RungPending => {
                            let (rig, armed, _, at) = entered(Entry::RungPending, true);
                            (rig, armed, at)
                        }
                    };
                    slow_requests(&armed, takes);
                    let mut at = from;
                    loop {
                        at = after_slow(at);
                        assert!(at < from + 600_000, "{case}: not ended by {at}");
                        if telemetry {
                            // A stats post that fails too, in the same heartbeats.
                            armed.lock().unwrap().stats = Some(network_error());
                            rig.player.dispatch(PlayerAction::ReportHealth {
                                observed_at_unix_ms: i64::try_from(at).unwrap(),
                                inputs: HealthInputs::default(),
                                telemetry: StreamTelemetry::default(),
                            });
                        }
                        unreachable_beat(&mut rig, &armed, at, Feed::Silent);
                        if !rig.phase().is_live() || stand(&rig) == RecoveryStand::Parked {
                            break;
                        }
                    }
                    let took = clock_ms().max(at) - from;
                    eprintln!("ENDS {case}: {took}");
                    // One back-off, and the requests of the heartbeat it is noticed in.
                    let requests = if telemetry { 3 } else { 2 };
                    assert!(
                        (120_000..=120_000 + 9_000 + requests * takes).contains(&took),
                        "{case}: ended after {took}"
                    );
                    if outage == Outage::Playing && !telemetry {
                        assert!(took <= base, "{case}: {took}, the base {base}");
                    }
                    let parks = outage == Outage::RungPending;
                    assert_eq!(stand(&rig) == RecoveryStand::Parked, parks, "{case}");
                    assert_eq!(stops(&rig) > 0, !parks, "{case}");
                }
            }
        }
    }

    /// The same requests, and an attach. A mint that took 30 s did not hold for them: a path
    /// that drops the moment it is re-attached is one outage however slow the requests are,
    /// and still ends.
    #[test]
    fn a_slow_mint_is_not_a_held_attach() {
        for takes in [2_000u64, 10_000, 30_000] {
            let (mut rig, armed, from) = both_rungs_spent();
            slow_requests(&armed, takes);
            rig.media.emit([DROPPED]);
            let mut at = from;
            let mut attached = modes(&rig).len();
            while rig.phase().is_live() {
                at = after_slow(at);
                assert!(
                    at < from + 900_000,
                    "requests of {takes}: not ended by {at}"
                );
                raw_tick(&mut rig, at, Feed::Silent);
                if modes(&rig).len() > attached {
                    attached = modes(&rig).len();
                    rig.media.emit([DROPPED]);
                }
            }
            assert_eq!(rig.phase(), PlaybackPhase::Failed, "requests of {takes}");
        }
    }

    /// A ten-minute sleep is charged to no budget wherever it falls: between two heartbeats, or
    /// inside a request of one (the read, or the mint), on requests that are fast or slow. A
    /// sleep inside a request cannot be told from a slow one, so the request is charged what it
    /// can take by its own timeout, 30 s, and no more; the session is still there, not parked,
    /// and the next mint brings it back.
    #[test]
    fn a_sleep_between_heartbeats_or_inside_a_request_ends_nothing() {
        const ASLEEP: u64 = 600_000;
        for entry in [
            Entry::InPlace,
            Entry::InPlaceNoStall,
            Entry::FullDrop,
            Entry::RungPending,
            Entry::Unpark,
        ] {
            for takes in [0u64, 4_000, 10_000] {
                // The request of the waking heartbeat it sleeps in; `None`: before it.
                for inside in [None, Some(0), Some(1)] {
                    let case = format!("{entry:?}, requests of {takes}, asleep in {inside:?}");
                    let (mut rig, armed, _, at) = entered(entry, true);
                    slow_requests(&armed, takes);
                    let mut at = after_slow(at);
                    unreachable_beat(&mut rig, &armed, at, Feed::Silent);
                    at = after_slow(at);
                    match inside {
                        None => at += ASLEEP,
                        Some(request) => {
                            let clock = CLOCK.with(|clock| clock.clone());
                            let mut made = 0;
                            armed.lock().unwrap().on_request = Some(Box::new(move || {
                                let slept = if made == request { ASLEEP } else { takes };
                                made += 1;
                                clock.0.fetch_add(
                                    slept * 1_000_000,
                                    std::sync::atomic::Ordering::SeqCst,
                                );
                            }));
                        }
                    }
                    // Beats until the mint has been made, so that it is the one slept in.
                    let asked = mints(&rig);
                    let sent = modes(&rig).len();
                    unreachable_beat(&mut rig, &armed, at, Feed::Silent);
                    slow_requests(&armed, takes);
                    for _ in 0..4 {
                        if mints(&rig) > asked {
                            break;
                        }
                        at = after_slow(at);
                        unreachable_beat(&mut rig, &armed, at, Feed::Silent);
                    }
                    assert!(rig.phase().is_live(), "{case}: {:?}", rig.phase());
                    assert_eq!(stand(&rig), RecoveryStand::Retrying, "{case}");
                    assert_eq!(stops(&rig), 0, "{case}");
                    // The server is back.
                    {
                        let mut armed = armed.lock().unwrap();
                        armed.on_request = None;
                        armed.session = None;
                        armed.mint = None;
                    }
                    let mut beats = 0;
                    while modes(&rig).len() == sent {
                        beats += 1;
                        assert!(beats < 40, "{case}: not re-attached");
                        at = after_slow(at);
                        raw_tick(&mut rig, at, Feed::Silent);
                    }
                    assert_eq!(stops(&rig), 0, "{case}");
                }
            }
        }
    }

    /// The stall clocks charge the same time. `Playing` on a server that answers nothing: with
    /// the peer heard the session plays on, for ten minutes, whatever its requests take (what
    /// the engine said during a blocked read is drained after it); with the peer silent it
    /// leaves `Playing` at the bound, where from 5 s a request the clock restarted at every
    /// heartbeat and never got there.
    #[test]
    fn the_playing_clock_runs_through_blocked_requests() {
        // 30,005: a request that runs into its timeout comes back a little after it.
        for takes in [2_000u64, 4_000, 10_000, 30_000, 30_005] {
            let control = running_control();
            let armed = control.armed.clone();
            let mut rig = rig_on(control);
            rig.play();
            beat(&mut rig, 1_500, Feed::Heard);
            slow_requests(&armed, takes);
            let mut at = 1_500;
            while at < 600_000 {
                at = after_slow(at);
                unreachable_beat(&mut rig, &armed, at, Feed::Heard);
                assert_eq!(rig.phase(), PlaybackPhase::Playing, "{takes}: t={at}");
            }
            // The server answers again: a quick heartbeat right after a slow one, in which the
            // peer has not been heard yet, is not a silence of the slow one's length.
            armed.lock().unwrap().on_request = None;
            armed.lock().unwrap().session = None;
            at = after_slow(at);
            raw_tick(&mut rig, at, Feed::Silent);
            assert_eq!(rig.phase(), PlaybackPhase::Playing, "{takes}: a quick beat");

            slow_requests(&armed, takes);
            let silent = at;
            while rig.phase() == PlaybackPhase::Playing {
                at = after_slow(at);
                assert!(at < silent + 90_000, "{takes}: still playing at {at}");
                unreachable_beat(&mut rig, &armed, at, Feed::Silent);
            }
            let took = clock_ms() - silent;
            assert!(
                (STALL_MS..=STALL_MS + takes + 2 * BEAT_MS).contains(&took),
                "{takes}: left Playing after {took}"
            );
        }
    }

    /// A sleep inside the session read, on a session that plays. The read is charged its own
    /// timeout, 30 s, which is over the 20 s bound of the `Playing` clock: the peer was not
    /// silent for them, the machine was asleep. The clock starts over, and a peer that stays
    /// silent after the wake is still noticed.
    #[test]
    fn a_sleep_inside_the_session_read_is_not_a_silent_peer() {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        run(&mut rig, 1_000, 10_000, Feed::Heard);
        slow_requests(&armed, 600_000);
        raw_tick(&mut rig, 10_500, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "the waking heartbeat");
        armed.lock().unwrap().on_request = None;
        let woke = clock_ms();
        assert_eq!(woke, 610_500);
        run(&mut rig, woke, woke + STALL_MS - BEAT_MS, Feed::Silent);
        assert_eq!(rig.phase(), PlaybackPhase::Playing);
        run(
            &mut rig,
            woke + STALL_MS - BEAT_MS,
            woke + STALL_MS + 2_000,
            Feed::Silent,
        );
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
    }

    /// The picture that starts a parked re-attach again is on the peers it was to replace: it
    /// goes out on those. Here the parked one is the second rung's, a rebuild: sent as that,
    /// it would tear down the connections that are showing the picture.
    #[test]
    fn a_parked_rebuild_whose_picture_came_back_keeps_the_peers() {
        let (mut rig, armed, at) = after_rung_one();
        // The engine served the first rung on the peers it had, and still has them.
        rig.media.emit([KEPT, CandidateEvent::SignalingOpened]);
        run_refused(&mut rig, &armed, at, at + 160_000, Feed::Heard);
        assert_eq!(stand(&rig), RecoveryStand::Parked);
        assert_eq!(modes(&rig).len(), 1, "the rebuild never went out");
        run_until(&mut rig, at + 160_000, at + 170_000, Feed::Frames, |rig| {
            modes(rig).len() == 2
        });
        assert_eq!(modes(&rig)[1], ReattachMode::REQUEST_ALL);
    }

    // --- the cap on signaling episodes, and what forgives it (#213 follow-up) ------------

    /// One signaling outage from `at` that is re-attached in place at once: when it plays again.
    fn blip(rig: &mut Rig, at: u64) -> u64 {
        let sent = modes(rig).len();
        rig.media.emit([DROPPED]);
        let at = run_until(rig, at, at + 10_000, Feed::Frames, |rig| {
            modes(rig).len() == sent + 1
        });
        rig.media
            .emit([CandidateEvent::SignalingOpened, CandidateEvent::Reattached]);
        beat(rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Playing, "t={at}");
        at + BEAT_MS
    }

    /// `count` such outages, three seconds apart from 2 s on.
    fn blips(count: u64) -> (Rig, Arc<Mutex<Armed>>, u64) {
        let control = running_control();
        let armed = control.armed.clone();
        let mut rig = rig_on(control);
        rig.play();
        beat(&mut rig, 1_500, Feed::Frames);
        beat(&mut rig, 2_000, Feed::Frames);
        let mut at = 2_000;
        for drop in 0..count {
            let due = 2_000 + drop * 3_000;
            run(&mut rig, at, due, Feed::Frames);
            at = blip(&mut rig, due.max(at));
        }
        (rig, armed, at)
    }

    /// The gate seat's sequence. Eleven outages at 2 to 32 s, each recovered. Video stops at
    /// 35 s and a twelfth 1006 with it; the replacement socket opens, no frame comes, and the
    /// two rungs replace it (at about 57 and 78 s). ICE comes back, the peer is heard. Returns
    /// the rig at the rebuild's open socket, and when that opened.
    fn twelve_episodes_and_both_rungs() -> (Rig, u64) {
        let (mut rig, _armed, at) = blips(11);
        run(&mut rig, at, 35_000, Feed::Frames);
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, 35_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        rig.media.emit([DROPPED]);
        let mut at = 35_500;
        for attach in 12..=14 {
            at = run_until(&mut rig, at, at + 30_000, Feed::Heard, |rig| {
                modes(rig).len() == attach
            });
            let served = if attach == 14 { REPLACED } else { KEPT };
            rig.media.emit([served, CandidateEvent::SignalingOpened]);
        }
        assert_eq!(
            modes(&rig)[11..],
            [
                ReattachMode::RequestOffers {
                    video: true,
                    audio: false
                },
                ReattachMode::REQUEST_ALL,
                ReattachMode::Rebuild
            ],
            "the twelfth episode, and the two rungs"
        );
        assert!((76_000..80_000).contains(&at), "the rebuild at {at}");
        beat(&mut rig, at + BEAT_MS, Feed::Heard);
        run(&mut rig, at + BEAT_MS, at + 7_000, Feed::Heard);
        rig.media.emit([video(attempt), video(recovered)]);
        beat(&mut rig, at + 7_500, Feed::Heard);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        (rig, at + BEAT_MS)
    }

    /// **The High.** The rebuild's socket has been up for 67 s when it drops. That is a stable
    /// minute, so the row of twelve is over and this is a first outage: it is re-attached, with
    /// a mint, and no `DELETE`. (The rung had closed the episode, so nothing timed the socket:
    /// `Failed` on that heartbeat, as the thirteenth in a row.)
    #[test]
    fn a_stable_socket_after_a_rung_forgives_the_episodes_before_it() {
        let (mut rig, opened) = twelve_episodes_and_both_rungs();
        run(&mut rig, opened + 7_000, opened + 67_000, Feed::Heard);
        let asked = mints(&rig);
        rig.media.emit([DROPPED]);
        raw_tick(&mut rig, opened + 67_500, Feed::Heard);
        assert_eq!(
            rig.phase(),
            PlaybackPhase::Reattaching,
            "{}",
            problem_message(&rig)
        );
        assert_eq!(stops(&rig), 0);
        run(&mut rig, opened + 67_500, opened + 69_500, Feed::Heard);
        assert_eq!(mints(&rig), asked + 1);
    }

    /// Its counterpart. The same twelve, and signaling that was never up for a minute between
    /// two losses: 20 s before the first rung, 20 s before the second, 15 s after it. The
    /// thirteenth ends the session. Ten seconds more and the three sockets, none of which
    /// failed, add up to a stable minute: it does not.
    #[test]
    fn episodes_without_a_stable_minute_between_them_still_end_the_session() {
        for (after, ends) in [(15_000u64, true), (25_000, false)] {
            let (mut rig, opened) = twelve_episodes_and_both_rungs();
            run(&mut rig, opened + 7_000, opened + after, Feed::Heard);
            rig.media.emit([DROPPED]);
            raw_tick(&mut rig, opened + after + BEAT_MS, Feed::Heard);
            if ends {
                assert_eq!(rig.phase(), PlaybackPhase::Failed, "{after}");
                assert!(
                    problem_message(&rig).contains("signaling kept dropping"),
                    "{}",
                    problem_message(&rig)
                );
            } else {
                assert_eq!(rig.phase(), PlaybackPhase::Reattaching, "{after}");
                assert_eq!(stops(&rig), 0, "{after}");
            }
        }
    }

    /// The same on the browser double, whose page asks for nothing and opens its own sockets.
    #[test]
    fn a_stable_socket_after_a_rung_forgives_the_episodes_on_the_browser_too() {
        let (mut rig, _armed, at) = blips(11);
        run(&mut rig, at, 35_000, Feed::Frames);
        let mut engine = Engine::stalled(EngineKind::Browser, u64::MAX);
        engine.answered = modes(&rig).len();
        rig.media.emit([video(attempt), video(recovered)]);
        engine.tick(&mut rig, 35_500);
        assert_eq!(rig.phase(), PlaybackPhase::Reconnecting);
        engine.dropped(&rig);
        let rebuilt = engine.run(&mut rig, 35_500, 120_000, |rig| modes(rig).len() == 14);
        assert_eq!(modes(&rig)[13], ReattachMode::Rebuild, "by {rebuilt}");
        let at = engine.run(&mut rig, rebuilt, rebuilt + 67_000, |_| false);
        assert_eq!(modes(&rig).len(), 14, "nothing re-attached it meanwhile");
        engine.dropped(&rig);
        engine.run(&mut rig, at, at + 3_000, |_| false);
        assert_eq!(modes(&rig).len(), 15, "re-attached");
    }

    /// The gap rule on the count. Asleep for ten minutes with the socket up, the 1006 found at
    /// the wake: no proof that signaling was stable, and none that the control plane drops
    /// every attach. It is not counted, and it does not forgive: the next quick one is still
    /// the thirteenth. And a machine put to sleep over and over, never awake for a minute, is
    /// never ended by it.
    #[test]
    fn a_sleep_neither_counts_nor_forgives_a_signaling_episode() {
        const ASLEEP: u64 = 600_000;
        let (mut rig, _armed, at) = blips(12);
        let at = blip(&mut rig, at + ASLEEP);
        rig.media.emit([DROPPED]);
        raw_tick(&mut rig, at + BEAT_MS, Feed::Frames);
        assert_eq!(rig.phase(), PlaybackPhase::Failed, "the thirteenth");

        let (mut rig, _armed, mut at) = blips(1);
        for _ in 0..20 {
            run(&mut rig, at, at + 5_000, Feed::Frames);
            at = blip(&mut rig, at + 5_000 + ASLEEP);
        }
        assert_eq!(modes(&rig).len(), 21);
    }

    /// A full drop that is the socket's own loss (a `4401`, which ends an in-place path) starts
    /// the minute over, as a 1006 does. Twelve outages, 30 s up, the `4401`, 40 s up: signaling
    /// was never stable, and the next loss is the thirteenth. If the socket the `4401` closed
    /// had been up for a minute, the twelve were forgiven then.
    #[test]
    fn a_full_drop_that_is_the_sockets_own_loss_starts_the_minute_over() {
        for (before, ends) in [(30_000u64, true), (65_000, false)] {
            let (mut rig, _armed, at) = blips(12);
            run(&mut rig, at, at + before, Feed::Frames);
            let sent = modes(&rig).len();
            rig.media
                .emit([CandidateEvent::CloseObserved { code: 4401 }]);
            let at = run_until(
                &mut rig,
                at + before,
                at + before + 10_000,
                Feed::Silent,
                |rig| modes(rig).len() == sent + 1,
            );
            assert_eq!(modes(&rig)[sent], ReattachMode::REQUEST_ALL, "a full drop");
            rig.media.emit([
                REPLACED,
                CandidateEvent::SignalingOpened,
                CandidateEvent::Reattached,
                CandidateEvent::FirstFrame,
            ]);
            beat(&mut rig, at + BEAT_MS, Feed::Frames);
            assert_eq!(rig.phase(), PlaybackPhase::Playing);
            run(&mut rig, at + BEAT_MS, at + 40_000, Feed::Frames);
            rig.media.emit([DROPPED]);
            raw_tick(&mut rig, at + 40_500, Feed::Frames);
            let expected = if ends {
                PlaybackPhase::Failed
            } else {
                PlaybackPhase::Reattaching
            };
            assert_eq!(rig.phase(), expected, "up for {before} before the 4401");
        }
    }
}
