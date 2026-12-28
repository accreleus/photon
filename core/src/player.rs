//! Deterministic shared player policy.
//!
//! Native shells dispatch semantic [`PlayerAction`] values and render immutable [`PlayerState`]
//! snapshots. They never order HTTP calls, signaling retries, media recovery, or teardown. The
//! platform runtime supplies the two justified adapters: a Quasar [`ControlPlane`] and a
//! replaceable [`MediaCandidate`]. Neither adapter moves decoded frames, PCM, native surfaces, nor
//! OS event objects through this interface.
//!
//! ## One phase authority
//! [`next_playback_phase`] is the *only* writer of [`ActiveSession::phase`]. Every input — a
//! server `state`, a media event, a close code, a user action — is projected into a
//! [`PlaybackEvent`] and run through that table. The previous design had a second, independent
//! mapping that overwrote the table's result at the end of nearly every dispatch, which made
//! `Reconnecting` literally unobservable and turned the table's own tests into decoration
//! (POL-01).
//!
//! ## One media seam
//! Policy drives [`MediaCandidate`] directly. It is the seam the shipping GStreamer engine and the
//! conformance harness already implement, and the only one wide enough to express ICE restart,
//! microphone, app swap, reattach, and close codes — every recovery behaviour the spec asks for
//! (POL-10). Engines observe; they do not decide.
//!
//! ## Two kinds of drop
//! A transient ICE blip keeps the PeerConnection, so it is recovered in place with
//! [`CandidateCommand::RestartIce`]: no new token, no new session, and the cheap path stays cheap.
//! A full drop spends the signaling token, so it needs a freshly minted one and a
//! [`CandidateCommand::Reattach`]. Collapsing the two either wastes a teardown or hangs forever
//! (POL-25).
//!
//! ## Input is not an action
//! [`Player::send_input`] is a separate entry point that returns no snapshot, clones nothing,
//! and does not bump `revision`. At a 1000 Hz mouse, routing input through `dispatch` cloned the
//! whole library a thousand times a second and published a problem for every sample that arrived
//! before playback started (POL-04).

use crate::api::{
    BrowserMetrics, Codec as ApiCodec, StatsRequestSamplesItem,
    StatsRequestSamplesItemClientHealth, Transport as ApiTransport,
};
use crate::capability::{Capabilities, ProfileCertification};
use crate::control::{
    ApiError, Client as ControlClient, HttpTransport, LaunchError, LaunchRequest,
    SessionState as ApiSessionState, SignalingCoords, StatsRequest, MAX_STATS_SAMPLES_PER_REQUEST,
};
use crate::diagnostics::{
    DiagnosticBundle, DiagnosticsRecorder, LogLevel, PhaseTransition, RecoveryRecord,
};
use crate::failure_cause::{
    EngineCause, ProblemCause, RequestCause, ServerFailureCode, StreamCause,
};
use crate::health::{classify, ClientHealth, HealthInputs};
use crate::input::InputEvent;
use crate::input_capture::{
    CaptureEvent, CaptureOutcome, CapturePolicy, CaptureState, HeldInput, InputFlow,
};
use crate::launch_outcome::{
    launch_outcome, HomeInUseReason, LaunchOutcome, LaunchOutcomeKind, LaunchRefusal, LaunchRetry,
    CLOSING_WAIT, RETRY_AFTER_MAX,
};
use crate::log_text::{LogText, Part};
use crate::media_candidate::{
    CandidateCommand, CandidateEvent, CandidateFailure, CandidateOutput, CandidateRuntime,
    FailureKind, MediaCandidate, PeerConnection, ReattachMode, SdpRole,
};
use crate::signaling::CloseCode;
use crate::stream_health::{StreamHealth, StreamHealthAggregator};
use crate::sync::Mutex;
use crate::timing::{Duration, Instant};
use crate::wire::SignalingErrorCode;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use uuid::Uuid;

mod account;
mod home_layout;
pub(crate) mod legacy_lifecycle;
pub mod lifecycle;
pub(crate) mod recovery_budget;
mod settings;
mod shell_rules;
mod sign_out;
pub(crate) mod signaling_episodes;
pub(crate) mod stall_watch;
pub use account::PasswordChangeError;
pub use account::{
    profile_preferences_patch, region_input_patch, ui_preferences_patch, AccountAction,
    AccountResource, AccountState, AccountStatus, DeviceRecord, DisplayUpdate, FieldUpdate,
    InputSettings, KeyboardLayout, MatchCursor, PasswordChange, PasswordChangeFailure,
    PasswordChangeState, PlayHistoryEntry, ProfilePreferences, ProfilePreferencesPatch,
    RegionInput, RegionInputPatch, RegionSettings, SessionDisplay, SessionHistory,
    SessionOverlayPreferences, SessionVerdict, SteamDialogs, StorageItem, StripAutoHide,
    StripItems, StripPosition, StripPreset, UiPreferences, UiPreferencesEdit, UserProfile,
    VerdictFalsifier,
};
pub use home_layout::{
    parse_home_layout, HomeLayoutError, HomeLayoutState, HomeSection, HomeSectionKind,
};
use legacy_lifecycle::LegacyReveal;
use lifecycle::SwapSignal;
pub use lifecycle::{SessionEndReason, SessionLifecycle, SwapRefusal};
use recovery_budget::{Budget, RecoveryBudget};
pub use settings::{
    BoundValue, DescribedSettings, DescriptorError, FieldKind, RegionInputField, SettingBinding,
    SettingValue, SettingsDescriptor, SettingsEditError, SettingsField, SettingsGroup,
    SettingsOption, SettingsPattern,
};
pub use shell_rules::{
    can_start_sessions, AfterSignIn, HostHold, PacingArm, PacingKey, PlayerScreen, PresentPacing,
    SignInEdge, FALLBACK_PRESENT_FPS,
};
pub use sign_out::SignOutFailure;
use signaling_episodes::SignalingEpisodes;
use stall_watch::{Escalation, FrameFlow, Seen, StallVerdict, StallWatch, Watched};

/// How many times recovery re-attaches before the stream is declared failed.
const MAX_REATTACH_ATTEMPTS: u8 = 5;
/// First reattach delay; each further attempt doubles it.
const REATTACH_BASE_BACKOFF_MS: u64 = 500;
/// Ceiling on the exponential backoff, so a long outage still retries at a sane cadence.
const MAX_REATTACH_BACKOFF_MS: u64 = 8_000;

/// The most one request is charged to the recovery clocks ([`Player::observe_gap`]): what it can
/// take by its own timeout. What it took beyond that the machine slept through.
const REQUEST_CHARGE_MAX_MS: u64 = 30_000;
#[cfg(feature = "http-client")]
const _: () = assert!(
    REQUEST_CHARGE_MAX_MS as u128 == crate::control_http::REQUEST_TIMEOUT.as_millis(),
    "a request's own timeout"
);
/// How long one in-place re-attach episode keeps retrying before the session is ended.
///
/// `control-api.md` §`POST /v1/sessions/{id}/signaling-token`: during a control-plane restart the
/// mint answers `503 agent_not_connected` until the host agent reconnects, and "a client's retry
/// budget should outlast it (`QUASAR_SESSION_GRACE_SECS`, 90 s by default)"; past that window the
/// mint answers `409`, which ends the episode at once. 120 s is the web client's
/// `MINT_RETRY_BUDGET_MS` (quasar `web/src/pages/app/sessionRuntime.ts`), which clears the 90 s
/// grace with room for one capped backoff.
const SIGNALING_REATTACH_BUDGET_MS: u64 = 120_000;
/// How long a client waits after `takeover_rate_limited` before it offers the host a new peer
/// again. The host's bound is amendment 27's "6 in 60 s" per PeerConnection (`signaling.md`,
/// amendment 42), so a full window guarantees the next answer is counted against a fresh one.
const TAKEOVER_RATE_LIMIT_BACKOFF_MS: u64 = 60_000;
/// Base delay before policy retries an exhausted audio peer connection with a fresh `restart_ice`.
const AUDIO_RETRY_BACKOFF_MS: u64 = 15_000;
/// Maximum number of delayed audio `restart_ice` retries policy schedules after audio exhaustion.
const MAX_AUDIO_RETRIES: u8 = 3;
/// Informational warning shown while the session continues on healthy video without audio.
const AUDIO_LOST_MESSAGE: &str = "the audio connection failed; continuing without sound";
/// How many times a failing teardown is retried before the engine instance is abandoned.
const MAX_CLEANUP_ATTEMPTS: u8 = 3;
/// How long [`Player::attach_if_possible`] waits for a shell to call [`Player::attach_surface`]
/// before attaching anyway against the headless placeholder [`CandidateRuntime`] is built with.
///
/// Only armed for a `Player` built with [`Player::expect_shell_surface`] — a shell that mounts a
/// real presentation surface asynchronously after `dispatch(Launch)` returns (every native shell
/// today: `PlayView`/`MetalLayerView` only exist once the session this same `Launch` call
/// publishes flips the shell's route, so the surface cannot possibly be attached before that call
/// returns). Without this gate, `attach_if_possible` ran synchronously inside `Launch` and could
/// issue `Attach` against the constructor's literal `NativeSurface::headless(1, 1)` before the
/// shell had any chance to hand over its real layer — the engine then built a null presentation
/// sink for the life of the session (decode and audio kept working; nothing ever reached the
/// screen), and the shell's real surface, arriving moments later, had no effect because
/// `attach_if_possible` short-circuits once `media_attached` is already true. 3 s is generous next
/// to a real shell's surface-mount latency (one SwiftUI layout pass) and short next to a user
/// noticing a black screen.
const SURFACE_ATTACH_GRACE_MS: u64 = 3_000;

/// How often a shell's runtime dispatches [`PlayerAction::Synchronize`] while there is no session.
/// Polling a server nobody is watching faster than this is just load.
pub const IDLE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);

/// How often a shell's runtime dispatches [`PlayerAction::Synchronize`] while a session exists, in
/// any phase: launch, recovery and teardown need prompt lifecycle transitions.
pub const SESSION_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(500);
/// How many times the server slot's `DELETE` is retried before the client gives up and says so.
///
/// Bounded because the alternative is worse in both directions: retrying forever pins the session
/// in `Stopping` and the user in an "Ending session…" spinner that never resolves, while giving up
/// silently leaks an encode reservation and the user's quota until the server's reaper notices.
const MAX_STOP_ATTEMPTS: u8 = 10;
/// The least a release request on a deadline ([`Player::release_within`]) is given when the budget
/// is already spent: long enough for one `DELETE` on a working network to answer.
const MIN_BOUNDED_RELEASE: Duration = Duration::from_millis(100);
/// First `DELETE` retry delay; each further attempt doubles it up to [`STOP_BACKOFF_CEILING_MS`].
/// The ten attempts span roughly 28 s in total.
const STOP_BACKOFF_MS: u64 = 250;
/// Longest gap between `DELETE` retries.
const STOP_BACKOFF_CEILING_MS: u64 = 4_000;

/// How long a host `bye` waits for the session record to leave `running` before the client
/// releases the session itself (ACC-144).
///
/// The host closes signaling before the server records the end: `agent-api.md` has the old
/// viewer's `bye` go out ahead of the agent's `stopped` report, so a read made at the close can
/// still say `running`. The client's own `DELETE` must wait too: it moves the row to `stopping`
/// (`control-api.md`), after which the server drops every `session_metrics` sample
/// (`agent-api.md`), the only source of `app_launch_state`. Sent first, it would freeze the record
/// before a `game_exited` sample still in flight could land. Short, because the shell sits in
/// "Ending session…" meanwhile; at the deadline the `DELETE` goes out regardless.
const END_REASON_WAIT_MS: u64 = 2_000;
/// Gap between those reads; the shells' heartbeat is 500 ms.
const END_REASON_READ_INTERVAL_MS: u64 = 500;
/// Most reads one wait makes, the one at the close included.
const END_REASON_MAX_READS: u8 = 4;

/// A host `bye` arrived and the client is reading the record before it releases the session
/// (ACC-144). Media is torn down at the close; the `DELETE` and the move to `Stopped` wait until
/// the record leaves `running` or the wait runs out, so the reason arrives with the end rather
/// than after the shell has already shown the ended card.
#[derive(Debug, Clone, Copy)]
struct EndReasonWait {
    /// No read is made at or after this monotonic time.
    deadline_ms: u64,
    /// The next read is not made before this monotonic time.
    next_read_at_ms: u64,
    reads: u8,
    /// The reads are over. The wait stays armed until the session is `Stopped` so the release's
    /// `202` body can still supply the reason: a host-ended session takes it from there too.
    settled: bool,
}

/// Whether the session may finish now or is still waiting on [`EndReasonWait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndReason {
    Settled,
    Pending,
}

/// Delay before stop attempt `attempt` (1-based): 250 ms, 500 ms, 1 s, 2 s, then 4 s.
fn stop_backoff_delay_ms(attempt: u8) -> u64 {
    let shift = u32::from(attempt.saturating_sub(1)).min(16);
    STOP_BACKOFF_MS
        .saturating_mul(1_u64 << shift)
        .min(STOP_BACKOFF_CEILING_MS)
}

/// What one attempt at releasing the server slot left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerRelease {
    /// The server no longer holds the session — either it accepted the `DELETE` or it had already
    /// forgotten it.
    Released,
    /// Not yet. The caller must leave the session where it is and try again on a later heartbeat.
    Retrying,
    /// The budget is spent. The session is finished locally with a problem that says the server
    /// may still be holding it.
    GaveUp,
    /// The version gate (a 426) refused the `DELETE`. Not a leak report: no retry will be
    /// accepted by this build, and the user is told to update instead. `raised_problem` says
    /// whether this very attempt published the update-required problem (the slot was free), as
    /// opposed to leaving a standing one in place.
    GaveUpGated { raised_problem: bool },
}

/// What a `configure` attempt left behind, which decides who owns the pending signaling token.
///
/// A bool cannot say this: "not configured" covers both "try again with the same token" and "the
/// session is already over, and putting the token back would restart the failure on every
/// heartbeat".
enum MediaConfigured {
    Ready,
    /// Configuration failed but could succeed later. The caller keeps the token.
    Retryable,
    /// Configuration can never succeed; the stream has already been failed and torn down. The
    /// token is spent and must not be restored.
    Terminal,
}
/// Token lifetime remaining at which the shell is told to re-authenticate. There is no refresh
/// endpoint, so this window is the entire mitigation for a mid-stream expiry.
const TOKEN_EXPIRY_WARNING_MS: i64 = 5 * 60 * 1_000;

/// Authentication data safe for a shell to render. The bearer token remains inside the control
/// adapter and is intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: Uuid,
    pub email: String,
    pub username: String,
}

/// Presentation-only library classification (`AppKind` on the wire — UI-P1). Nothing in
/// scheduling, admission, or profile/codec resolution reads it; it exists so a shell can group or
/// filter tiles the way the web client's Library route does (by kind) without inventing its own
/// keyword heuristic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryItemKind {
    Game,
    Desktop,
    Launcher,
    /// A `kind` this build does not recognize (POL-07). An additive server release must not make
    /// a tile undecodable; the original string is kept so a shell can still show *something*
    /// rather than silently dropping the app.
    Unknown(String),
}

impl From<crate::api::AppKind> for LibraryItemKind {
    fn from(kind: crate::api::AppKind) -> Self {
        match kind {
            crate::api::AppKind::Game => LibraryItemKind::Game,
            crate::api::AppKind::Desktop => LibraryItemKind::Desktop,
            crate::api::AppKind::Launcher => LibraryItemKind::Launcher,
            crate::api::AppKind::Unknown(other) => LibraryItemKind::Unknown(other),
        }
    }
}

/// A player-facing library item. Generated transport models are projected at the policy boundary
/// so additive server fields do not churn every native shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryItem {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub cover_url: Option<String>,
    pub hero_url: Option<String>,
    /// The game's logo (`logo_url`), drawn over a hero instead of the name when present; `None`
    /// when the catalogue has none.
    pub logo_url: Option<String>,
    /// The stream the library advertises for this app — the launch profile's top rung, or the
    /// app's defaults when no profile resolves. Advertised, not resolved: a launch may land on a
    /// lower rung, and the session's own stream is the truth. Carried so a shell can label a tile
    /// without asking the control plane a second question.
    pub advertised_stream: Option<StreamDescription>,
    /// Whether the caller has favourited this app (UI-P1). Resolved per bearer identity
    /// server-side; toggled through [`PlayerAction::SetFavourite`].
    pub favourite: bool,
    /// Presentation-only classification (`AppKind` on the wire).
    pub kind: LibraryItemKind,
    /// The app's genres, as the catalogue names them (`genres`; empty when it has none). The
    /// library's genre filter and the search results' line read them.
    pub genres: Vec<String>,
    /// When the app joined the catalogue (`added_at`), Unix ms; `None` when the server does not
    /// say. The library's "Recently added" sort reads it.
    pub added_at_unix_ms: Option<i64>,
    /// The provider the app was discovered through (`external_source`, `""` for none; the wire
    /// vocabulary is `"steam"` today). The library groups by it.
    pub external_source: String,
    /// The app this tile was derived from (`parent_app_id`), `None` for a normal app. The library
    /// names a provider group after it when it can.
    pub parent_app_id: Option<Uuid>,
    /// The game page's facts: credits and the app's launch-profile pin.
    pub details: AppDetails,
}

/// What a game page says about an app beyond its tile (amendment 38's store facts, and the app's
/// launch-profile policy). Every text is the server's, verbatim; `None` when it does not know.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppDetails {
    /// The store's developers (`developer`, already joined with ", ").
    pub developer: Option<String>,
    /// The store's publishers (`publisher`).
    pub publisher: Option<String>,
    /// The store's release-date text as given (`release_date`, e.g. "9 Jul, 2013"): for display,
    /// not a parseable date.
    pub release_date: Option<String>,
    /// `controller_support`: `"full"`, `"partial"`, or another value the store gave.
    pub controller_support: Option<String>,
    /// The launch profile a launch with no profile starts first: the app's `default_profile_id`
    /// when its `profile_policy` is not `inherit` (the server's `ResolveDefaultProfile`).
    pub profile_pin: Option<String>,
    /// `profile_policy` is `force`: the server refuses any other profile.
    pub profile_forced: bool,
}

/// One app's launch menu (`GET /v1/me/profiles?app_id=`: its allow-list intersected with this
/// device's eligibility), kept per app for the life of the sign-in: the game page's cache. A
/// refetch keeps the last good answer on show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppProfiles {
    /// `Loading` while a read is out, `Ready` after a good one, `Failed` after a failed one.
    pub status: AccountStatus,
    /// The last good answer, eligibility resolved against this device's decoders.
    pub profiles: Option<Vec<ProfileOption>>,
    /// When the last read was asked for (the caller's clock), so a shell can throttle refetches.
    pub requested_at_unix_ms: i64,
    /// The last good answer's `confidence`: `Some(true)` when the server measured this device's
    /// network (`high`), `Some(false)` when it did not (`low`, the estimates are conservative),
    /// `None` when the adapter does not say.
    pub network_measured: Option<bool>,
}

/// One app's launch menu as an adapter read it: the profiles, and whether the server measured the
/// network they were rated against (`ProfilesResponse.confidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileMenu {
    pub profiles: Vec<ProfileOption>,
    /// `Some(true)` for `confidence: high`, `Some(false)` for `low`, `None` when not known.
    pub network_measured: Option<bool>,
}

/// A launch profile's advertised size and rate (`nominal` on the wire): what the profile is called
/// for in a picker before a rung is chosen (its top rung's, as the server reports it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileNominal {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// One rung of a launch profile's ordered chain (`ProfileEvaluation` on the wire) — a single real
/// (codec, resolution, fps) combination with its own eligibility verdict. A shell derives a
/// 3-axis (codec / frame rate / resolution) launch-options picker by walking every profile's
/// rungs the way the web client's `launchOptions.ts`/`launchOptionRules.ts` do; the server does
/// not pre-compute the three axes; it only returns rungs grouped by profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRung {
    /// Preference order within the profile, 1 = tried first.
    pub position: u64,
    /// `None` for a codec this build does not recognize (POL-07).
    pub codec: Option<PlayerCodec>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub eligible: bool,
    /// `true` when the server flags this specific rung as risky rather than cleanly eligible.
    pub risky: bool,
    pub reasons: Vec<String>,
    /// Each reason's stable code (`bandwidth_too_low`, …), index for index with `reasons`: a
    /// shell words a reason from its code and falls back to the server's message.
    pub reason_codes: Vec<String>,
}

/// One selectable stream profile with the server's eligibility verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileOption {
    pub id: String,
    pub name: String,
    /// `false` when the server says this device cannot sustain the profile. A shell shows it
    /// disabled with `reasons` rather than hiding it, so the user learns why.
    ///
    /// For a [`risky`](Self::risky) profile this is the policy's resolution, not the server's
    /// word: `true` only while at least one rung is cleanly eligible and in a codec this device
    /// has confirmed it decodes (ACC-141).
    pub eligible: bool,
    /// `true` when the server rated the profile as a whole `risky` rather than `eligible` or
    /// `ineligible`. Quasar rates a profile by its top rung, so an AV1-first ladder is `risky` on a
    /// device without AV1 even when its HEVC and H.264 rungs are clean; the player then derives
    /// [`eligible`](Self::eligible) from the rungs and the device's decoders instead.
    pub risky: bool,
    pub reasons: Vec<String>,
    /// Each reason's stable code, index for index with `reasons`.
    pub reason_codes: Vec<String>,
    /// The profile's advertised size, rate and bitrate (`nominal`).
    pub nominal: ProfileNominal,
    /// The server's recommendation for this device.
    pub recommended: bool,
    /// This profile's ordered rung chain, each with its own per-combination eligibility — the raw
    /// material for a 3-axis launch-options UI (NEEDS CORE #4).
    pub rungs: Vec<ProfileRung>,
    /// What the Launch options Codec list's Ultra-low latency (PyroWave) entry says for this
    /// profile (`GET /v1/me/profiles` amendment 58). `None` from a server without it.
    pub pyrowave: Option<ProfilePyroWave>,
}

/// A launch profile's PyroWave entry (`control-api.md` §Launch options, amendment 58): advisory,
/// computed before placement; the launch decides (`Session.pyrowave`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePyroWave {
    /// `off`, `allow` or `prefer`.
    pub mode: String,
    /// Whether the entry is enabled.
    pub available: bool,
    /// The first failing check when not: `profile_disallows`, `host_no_pyrowave`,
    /// `device_no_webgpu`, `device_no_webtransport`, or an open string.
    pub reason: Option<String>,
    /// Whether an Auto launch would pick it, and why not.
    pub auto: bool,
    pub auto_reason: Option<String>,
}

/// How close the bearer token is to expiring. There is no refresh endpoint on the server, so
/// expiry is a hard cliff: the only safe handling is to see it coming (POL-27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenExpiry {
    /// Comfortably valid, or the server declared no expiry.
    Fresh,
    /// Inside [`TOKEN_EXPIRY_WARNING_MS`] of the deadline — re-authenticate before launching.
    Expiring,
    /// Past the deadline. Every authenticated call will now fail.
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthenticationState {
    SignedOut,
    SigningIn,
    SignedIn {
        account: Account,
        /// `LoginResponse.expires_at` in UNIX ms, when the server supplied it.
        expires_at_unix_ms: Option<i64>,
        /// Recomputed on every [`PlayerAction::Synchronize`] from the wall clock the caller
        /// supplies.
        expiry: TokenExpiry,
    },
    Failed,
}

impl AuthenticationState {
    /// The signed-in account, if any.
    pub fn account(&self) -> Option<&Account> {
        match self {
            AuthenticationState::SignedIn { account, .. } => Some(account),
            _ => None,
        }
    }

    fn is_signed_in(&self) -> bool {
        matches!(self, AuthenticationState::SignedIn { .. })
    }
}

fn expiry_at(expires_at_unix_ms: Option<i64>, now_unix_ms: i64) -> TokenExpiry {
    let Some(deadline) = expires_at_unix_ms else {
        return TokenExpiry::Fresh;
    };
    let remaining = deadline.saturating_sub(now_unix_ms);
    if remaining <= 0 {
        TokenExpiry::Expired
    } else if remaining <= TOKEN_EXPIRY_WARNING_MS {
        TokenExpiry::Expiring
    } else {
        TokenExpiry::Fresh
    }
}

/// Whether the account's running sessions have been read ([`PlayerAction::DiscoverSessions`]),
/// by the last answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionsList {
    /// Not asked, or not answered, since the sign-in.
    #[default]
    Unread,
    Read,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryState {
    Unloaded,
    Loading,
    Ready {
        items: Vec<LibraryItem>,
        /// Wall-clock time the library finished loading, from the caller-supplied clock on
        /// the `LoadLibrary` action — lets a shell show a "last refreshed Nm ago" staleness
        /// badge without inventing its own notion of freshness.
        loaded_at_unix_ms: i64,
    },
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfilesState {
    Unloaded,
    Loading,
    Ready(Vec<ProfileOption>),
    Failed,
}

/// WHY an app is on the featured rail (UI-Home, `GET /v1/me/highlights`). The server ranks and
/// labels; a shell renders the kicker this implies and never re-derives the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighlightReason {
    /// A session for this app is live right now.
    Live,
    MostPlayed,
    /// Resume where the caller left off.
    Resume,
    RecentlyAdded,
    /// A reason this build does not recognize (POL-07). A shell must fall through to a neutral
    /// kicker rather than dropping the item.
    Unknown(String),
}

impl From<crate::api::HighlightReason> for HighlightReason {
    fn from(reason: crate::api::HighlightReason) -> Self {
        match reason {
            crate::api::HighlightReason::Live => HighlightReason::Live,
            crate::api::HighlightReason::MostPlayed => HighlightReason::MostPlayed,
            crate::api::HighlightReason::Resume => HighlightReason::Resume,
            crate::api::HighlightReason::RecentlyAdded => HighlightReason::RecentlyAdded,
            crate::api::HighlightReason::Unknown(other) => HighlightReason::Unknown(other),
        }
    }
}

/// One entry on the server-ranked featured rail. `app_id` joins against
/// [`LibraryState::Ready`]'s items — name, art and `kind` are deliberately not duplicated here,
/// so there is exactly one source of truth for presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightItem {
    pub app_id: Uuid,
    pub reason: HighlightReason,
    /// The live session, when `reason` is [`HighlightReason::Live`]; `None` otherwise.
    pub session_id: Option<Uuid>,
    /// When the live session started, UNIX ms, so a shell can render an elapsed clock without
    /// polling. `None` unless `reason` is [`HighlightReason::Live`].
    pub session_started_at_unix_ms: Option<i64>,
    /// Total play time in the server's requested window, seconds. `0` when not applicable to
    /// `reason`.
    pub play_seconds: i64,
    /// UNIX ms of the most recent completed session, or `None` if this app has never been played
    /// to completion.
    pub last_played_at_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighlightsState {
    Unloaded,
    Loading,
    Ready {
        items: Vec<HighlightItem>,
        /// Wall-clock time the rail finished loading, from the caller-supplied clock on the
        /// `LoadHighlights` action — mirrors [`LibraryState::Ready::loaded_at_unix_ms`].
        loaded_at_unix_ms: i64,
    },
    Failed,
}

/// Quasar's authoritative session state, retained beside the richer player phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerSessionState {
    Pending,
    Assigned,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    /// A `state` this build does not recognize (POL-07). An additive server release must not kill
    /// the session, so the unmodelled value is carried verbatim and policy treats it as "still
    /// settling" — the same handling as `Pending`.
    Unknown(String),
}

impl ServerSessionState {
    fn is_resumable(&self) -> bool {
        matches!(
            self,
            ServerSessionState::Pending
                | ServerSessionState::Assigned
                | ServerSessionState::Starting
                | ServerSessionState::Running
        )
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self,
            ServerSessionState::Stopped | ServerSessionState::Failed
        )
    }

    /// A short, stable label for a message a user reads — never `Debug`, which is not a format
    /// this crate promises to keep stable for anything outside it.
    fn label(&self) -> &str {
        match self {
            ServerSessionState::Pending => "pending",
            ServerSessionState::Assigned => "assigned",
            ServerSessionState::Starting => "starting",
            ServerSessionState::Running => "running",
            ServerSessionState::Stopping => "stopping",
            ServerSessionState::Stopped => "stopped",
            ServerSessionState::Failed => "failed",
            ServerSessionState::Unknown(other) => other,
        }
    }
}

/// Declare a fieldless lifecycle enum together with the index map the exhaustive sweeps need.
///
/// **The variant list is written once.** `ALL`, `COUNT`, `ordinal` and `from_ordinal` are all
/// generated from it, so a new variant reaches every one of them or none — there is no second
/// list to forget. That matters because the transition tests sweep `PlaybackPhase::ALL ×
/// PlaybackEvent::ALL` and call themselves exhaustive: hand-written arrays make that claim only
/// as true as the last person to add a variant remembered to make it.
///
/// `ordinal` is `self as usize` rather than a generated match: for a fieldless enum with default
/// discriminants that *is* the declaration index, so there is nothing to keep in step. The
/// generated enum therefore must not carry explicit discriminants; the round-trip test pins the
/// correspondence in case one is ever added.
macro_rules! lifecycle_enum {
    (
        $(#[$enum_meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident
            ),+ $(,)?
        }
    ) => {
        $(#[$enum_meta])*
        $vis enum $name {
            $(
                $(#[$variant_meta])*
                $variant,
            )+
        }

        impl $name {
            /// Every variant, in declaration order. Generated, so it cannot omit one.
            pub const ALL: [$name; Self::COUNT] = [$($name::$variant,)+];

            /// How many variants there are. Derived from [`Self::ALL`], never restated.
            pub const COUNT: usize = [$(stringify!($variant),)+].len();

            /// This variant's index in [`Self::ALL`].
            pub const fn ordinal(self) -> usize {
                self as usize
            }

            /// The variant at `index`, inverse of [`Self::ordinal`].
            pub const fn from_ordinal(index: usize) -> Option<Self> {
                if index < Self::COUNT {
                    Some(Self::ALL[index])
                } else {
                    None
                }
            }

            /// The variant's own name, for a log line or a diagnostic bundle (NCR-15).
            ///
            /// Generated from the same list, so it cannot name a variant something the source does
            /// not call it — and a `Debug` format, the alternative, is not a thing a document
            /// consumed outside this crate should be pinned to.
            pub const fn name(self) -> &'static str {
                const NAMES: [&str; $name::COUNT] = [$(stringify!($variant),)+];
                NAMES[self.ordinal()]
            }
        }
    };
}

lifecycle_enum! {
    /// User-visible stream lifecycle. Terminal phases absorb every subsequent action.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PlaybackPhase {
        Launching,
        Queued,
        Assigned,
        Starting,
        /// The engine has been attached and is bringing the signaling transport up. Nothing has been
        /// negotiated yet.
        Connecting,
        /// Offer/answer is in flight. Entered on the first SDP either peer connection observes, so it
        /// separates "the WebSocket is up" from "the session is actually negotiating" — a launch that
        /// stalls here is a signaling failure, not a slow host (NCR-11).
        Signaling,
        /// Both peer connections are up and the tracks are ready; the only thing left is a frame.
        /// Distinct from [`Self::Signaling`] because the watchdog blames a different stage for each.
        WaitingForFirstFrame,
        /// Media is flowing. This is the "running" state of the NCR-11 ladder.
        Playing,
        /// A transient ICE drop, recovering **over the existing PeerConnection**. No new token is
        /// minted and no server session is touched.
        Reconnecting,
        /// A full transport drop. The old signaling token is spent, so recovery mints a new one and
        /// re-attaches; the server session survives.
        Reattaching,
        /// The host went away (`host_lost`, or `4500 relay unavailable`). Not recoverable over the
        /// existing session — it needs failover or a re-launch.
        HostLost,
        /// The scheduler is moving the session to another host; it resolves back through
        /// `Assigned → Starting → Playing`.
        Failover,
        /// An app swap is in flight. Media is continuous throughout — no renegotiation.
        Swapping,
        Stopping,
        Stopped,
        Failed,
        /// The server refused the launch — no host, quota, an incompatible client, or the home
        /// already in use. Terminal and distinct from [`Self::Failed`]: nothing broke, the answer was
        /// no, and the affordance a shell offers differs accordingly (NCR-11).
        Rejected,
        TakenOver,
    }
}

impl PlaybackPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Stopped | Self::Failed | Self::Rejected | Self::TakenOver
        )
    }

    /// The launch ladder, in order, up to and including [`Self::Playing`]. A phase not on it is
    /// either mid-session recovery or terminal.
    pub fn is_launching(self) -> bool {
        matches!(
            self,
            Self::Launching
                | Self::Queued
                | Self::Assigned
                | Self::Starting
                | Self::Connecting
                | Self::Signaling
                | Self::WaitingForFirstFrame
        )
    }

    /// `true` while media is expected to be flowing or recovering, i.e. the phases in which a
    /// server session exists and should be kept alive.
    pub fn is_live(self) -> bool {
        !self.is_terminal() && self != Self::Stopping
    }
}

lifecycle_enum! {
    /// The one vocabulary of things that can move the lifecycle. Every input the policy accepts is
    /// projected into one of these before it can touch a phase.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PlaybackEvent {
        Queued,
        Assigned,
        Starting,
        Connecting,
        /// The first SDP crossed either peer connection.
        SignalingStarted,
        /// Both peer connections are up and their tracks are ready; only a frame is missing.
        AwaitingFirstFrame,
        Ready,
        /// Transient ICE loss; the PeerConnection is alive.
        Interrupted,
        /// The transport is gone and the signaling token is spent.
        FullDrop,
        HostLost,
        FailoverStarted,
        SwapStarted,
        SwapCompleted,
        StopRequested,
        Stopped,
        Failed,
        /// The server refused admission.
        Rejected,
        TakenOver,
    }
}

/// Whether a control failure is the server *declining* the launch rather than something going
/// wrong.
///
/// The distinction is the user's next move, not the severity: a declined launch has a specific
/// remedy (wait, free a session, upgrade the client, try later), while a transport error has
/// none beyond retrying. `Authentication` is deliberately a failure, not a rejection — it is a
/// client-state problem that sign-in fixes, and routing it to a "no host available" style card
/// would be actively misleading.
fn is_admission_rejection(error: &ControlFailure) -> bool {
    match error {
        ControlFailure::NoHost { .. }
        | ControlFailure::QuotaExceeded
        | ControlFailure::SessionInUse { .. }
        | ControlFailure::Incompatible { .. } => true,
        // A retryable failure carrying the server's own `Retry-After` is a capacity refusal —
        // `503 capacity_exhausted` reaching us through the generic arm rather than as a typed
        // `LaunchError`, which happens whenever the 503 is raised outside the launch endpoint.
        // "Full right now, come back in N seconds" is the server declining with a remedy, and it
        // belongs on the capacity card, not the "something went wrong" one.
        //
        // The `Retry-After` is what makes it a refusal rather than an outage: a transport error
        // or a bare gateway 503 carries no hint and stays a failure.
        ControlFailure::Other {
            retryable: true,
            retry_after_secs: Some(_),
            ..
        } => true,
        // A session the server has already forgotten is not an admission refusal; it is a
        // stale handle, and on the launch path it is an ordinary failure.
        ControlFailure::SessionGone
        | ControlFailure::SessionNotReconnectable
        | ControlFailure::Other { .. }
        | ControlFailure::NoDeviceKey
        | ControlFailure::HttpsRequired { .. }
        | ControlFailure::Authentication => false,
    }
}

/// The single lifecycle table. One dispatch may perform several transitions, but no adapter,
/// server state, or close code can invent a path outside it.
pub fn next_playback_phase(current: PlaybackPhase, event: PlaybackEvent) -> PlaybackPhase {
    use PlaybackEvent as E;
    use PlaybackPhase as P;

    if current.is_terminal() {
        return current;
    }
    // Teardown is committed: only the outcomes of teardown itself still apply. Otherwise a late
    // server poll could pull a stopping session back into Playing.
    if current == P::Stopping {
        return match event {
            E::Stopped => P::Stopped,
            E::Failed => P::Failed,
            E::Rejected => P::Rejected,
            E::TakenOver => P::TakenOver,
            _ => current,
        };
    }
    match event {
        E::StopRequested => return P::Stopping,
        E::Stopped => return P::Stopped,
        E::Failed => return P::Failed,
        E::Rejected => return P::Rejected,
        E::TakenOver => return P::TakenOver,
        E::HostLost => return P::HostLost,
        E::FailoverStarted => return P::Failover,
        _ => {}
    }
    match (current, event) {
        (P::Launching, E::Queued) => P::Queued,
        (P::Launching | P::Queued, E::Assigned) => P::Assigned,
        (P::Launching | P::Queued | P::Assigned, E::Starting) => P::Starting,
        (
            P::Launching
            | P::Queued
            | P::Assigned
            | P::Starting
            | P::Reattaching
            | P::HostLost
            | P::Failover,
            E::Connecting,
        ) => P::Connecting,
        // Negotiation can begin from any rung the engine may be attached on, including a
        // recovery phase re-negotiating over a fresh token.
        (
            P::Launching
            | P::Queued
            | P::Assigned
            | P::Starting
            | P::Connecting
            | P::Reattaching
            | P::HostLost
            | P::Failover,
            E::SignalingStarted,
        ) => P::Signaling,
        // Only forward, and only from a rung where negotiation actually happened: a stray
        // `TrackReady` must never pull a queued session into a first-frame wait.
        (P::Connecting | P::Signaling, E::AwaitingFirstFrame) => P::WaitingForFirstFrame,
        (
            P::Starting
            | P::Connecting
            | P::Signaling
            | P::WaitingForFirstFrame
            | P::Reconnecting
            | P::Reattaching
            | P::Swapping,
            E::Ready,
        ) => P::Playing,
        (P::Connecting | P::Signaling | P::WaitingForFirstFrame | P::Playing, E::Interrupted) => {
            P::Reconnecting
        }
        (
            P::Connecting
            | P::Signaling
            | P::WaitingForFirstFrame
            | P::Playing
            | P::Reconnecting
            | P::Failover,
            E::FullDrop,
        ) => P::Reattaching,
        (P::Playing, E::SwapStarted) => P::Swapping,
        (P::Swapping, E::SwapCompleted) => P::Playing,
        _ => current,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerCodec {
    H264,
    H265,
    Av1,
}

/// Who currently owns the live external (encoded/streamed) size — the wire's `external_owner`
/// (`Stream.external_owner`, present only while the external size differs from the launch size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalOwner {
    /// The host's ABR resolution ladder.
    Auto,
    /// A `PATCH /v1/sessions/{id}/display` pinned the size, suspending the ladder.
    Pinned,
    /// A value this build does not know (POL-07).
    Unknown(String),
}

impl From<crate::api::StreamExternalOwner> for ExternalOwner {
    fn from(owner: crate::api::StreamExternalOwner) -> Self {
        match owner {
            crate::api::StreamExternalOwner::Auto => ExternalOwner::Auto,
            crate::api::StreamExternalOwner::Pinned => ExternalOwner::Pinned,
            crate::api::StreamExternalOwner::Unknown(other) => ExternalOwner::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDescription {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: Option<PlayerCodec>,
    pub microphone_granted: bool,
    /// The fixed table of `(width, height)` pairs `stream_width`/`stream_height` may be set to
    /// via `PATCH /v1/sessions/{id}/display` (session-display-stream amendment). Always present
    /// on a running session's own stream; empty on an app's advertised (pre-launch) stream, which
    /// carries no rung table.
    pub rungs: Vec<(u32, u32)>,
    /// `false` when the assigned host's encoder cannot live-resize the stream at all. `None`
    /// means unknown (a pre-amendment agent, or no report yet) — never assume `true`.
    pub external_resize_supported: Option<bool>,
    /// Current external (encoded) width, when the control plane has seen one — present even when
    /// it equals the launch width. `None` means unknown, not "at launch size".
    pub external_width: Option<u32>,
    /// Pairs with `external_width`.
    pub external_height: Option<u32>,
    /// Who owns the live external size, present only while it differs from the launch size.
    pub external_owner: Option<ExternalOwner>,
    /// The session's current render size (the app-facing mode in the compositor), from the
    /// control plane's cache (amendment 84). Present whenever it is known, including at the
    /// pinned stream size; `None` means unknown, so a client keeps its own last-acked value.
    pub render_width: Option<u32>,
    /// Pairs with `render_width`.
    pub render_height: Option<u32>,
    /// The session's current UI scale (amendment 84); `None` means unknown, not `1.0`.
    pub ui_scale: Option<UiScale>,
    /// AS-02: tier-selected initial receiver playout target (ms) on `session.stream`;
    /// `None` on an app's `display_stream` or when absent/negative.
    pub playout0_ms: Option<u32>,
}

/// A UI scale, held to the thousandth so a [`StreamDescription`] stays `Eq`: the wire's scales
/// are short decimals (`1.0`, `1.25`, `1.5`, `2.0`), and nothing reads a finer step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiScale(u32);

impl UiScale {
    /// `None` for a scale that is not a finite positive number.
    pub fn from_f64(scale: f64) -> Option<Self> {
        (scale.is_finite() && scale > 0.0 && scale < 1000.0)
            .then(|| UiScale((scale * 1000.0).round() as u32))
            .filter(|scale| scale.0 > 0)
    }

    pub fn get(self) -> f64 {
        f64::from(self.0) / 1000.0
    }
}

/// What core is doing about a stream that is not playing: what a shell may honestly say of it.
///
/// A state, not an event: it does not flicker with the back-off between two attempts. Past
/// the model's rejoin grace the words over the picture follow it ("still trying" only while
/// [`Self::Retrying`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecoveryStand {
    /// Nothing of core's own is under way: the session plays, is being launched, has ended,
    /// or the engine is recovering by itself.
    #[default]
    Idle,
    /// core is bringing the stream back: a re-attach is scheduled or being made, or the one it
    /// made has not held a stable minute (a failure now is retried inside the same outage).
    Retrying,
    /// The stream is attached and shows no picture, and core has no further step of its own:
    /// it waits for the host's frames. A failure of the path is still retried.
    Waiting,
    /// core stopped asking: the re-attach could not be made within its bound. The session is
    /// left live and detached until the player ends or rejoins it, or the server says
    /// something about it.
    Parked,
}

/// No `Eq`: the stream summary carries measured floats.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveSession {
    /// The MIME type of the video the engine is decoding (`video/H264`, `video/pyrowave`, …),
    /// once it says so; the HUD shows PyroWave from it (OF2-P).
    pub decoded_codec: Option<String>,
    /// The engine left WebTransport for WebRTC in this session (`CandidateEvent::TransportFallback`):
    /// the contract's reason (`connect_failed`, `connect_timeout`, `decode_error`, …). A shell
    /// says so, without stopping the stream (OF2-P §9).
    pub transport_fallback: Option<String>,
    pub id: Option<Uuid>,
    pub app_id: Uuid,
    pub phase: PlaybackPhase,
    pub server_state: Option<ServerSessionState>,
    pub stream: Option<StreamDescription>,
    pub state_detail: Option<String>,
    /// How many recovery attempts have been spent on this session.
    pub reconnect_attempt: u8,
    /// Monotonic-clock deadline (same clock `synchronize`'s `now_monotonic_ms` reads) for the
    /// next scheduled reattach, when recovery is backing off (NCR-12: reconnect/reattach progress
    /// -- a shell renders "retrying in Ns" by subtracting its own current `now_monotonic_ms` from
    /// this). Mirrors `Player::next_attempt_at_ms`, which stays the source of truth `advance_recovery`
    /// itself reads; this field exists only so the shell can see it too.
    pub next_attempt_at_ms: Option<u64>,
    /// What core is doing about the stream while it is not playing ([`RecoveryStand`]).
    pub recovery: RecoveryStand,
    /// `true` while the microphone is negotiated and unmuted.
    pub microphone: bool,
    /// How the stream is behaving over the last [`crate::stream_health::WINDOW_MS`], reduced from
    /// the engine's metric samples (#101).
    ///
    /// Session-scoped rather than player-scoped on purpose: cadence belongs to the stream that
    /// produced it, so a new session starts from nothing instead of inheriting the last one's
    /// percentiles.
    pub stream_health: StreamHealth,
    /// Signaling-only recovery while newly presented frames remain fresh.
    pub background_media_active: bool,
    /// UID of the audio output device the engine reports rendering to; `None` is the system
    /// default (NCR-14 story 30).
    ///
    /// Engine-reported, not policy-chosen: an output device being unplugged forces a fallback
    /// that nobody asked for, and a shell showing its own last request would then be wrong. This
    /// is what it actually renders to.
    pub audio_output: Option<String>,
    /// Whether the currently-selected microphone device is present and usable (NCR-14 mic
    /// removal handling). `true` at session start; set `false` by `CandidateEvent::
    /// MicrophoneDeviceRemoved` (an unprompted, unplugged-mid-session signal from the engine --
    /// see [`microphone_still_present`]), which also forces `microphone` itself to `false` so
    /// the shell never shows a mic branch as "on" with nothing capturing. Re-armed back to
    /// `true` by `CandidateEvent::MicrophoneDeviceAvailable` on replug -- re-arming does not
    /// itself resume capture, which stays an explicit `SetMicrophone` like any other enable.
    pub microphone_available: bool,
    /// How far the launch has come, signal by signal, for a shell's loader (U7).
    pub progress: LaunchProgress,
    /// The app a Switch game this player asked for is going to, from the request until the swap
    /// is over (completed, refused, rolled back or abandoned). The phase alone cannot say so: it
    /// reads `Playing` again at the next status poll while the old app plays on, and a switcher
    /// reading only the phase took that for a switch that did not happen (#32).
    pub swap_target: Option<Uuid>,
    /// When the session started running on the server (`Session.started_at`, UNIX ms). Carried
    /// from every server record (launch, status poll, rejoin) so end-summary play time counts from
    /// the session's start rather than from this page's attach.
    pub started_at_unix_ms: Option<i64>,
}

/// What a launch has reached on its way to the first frame, from real signals only: the engine's
/// events and the server's own session record. A shell's loader reads it; nothing in policy
/// decides on it. Each flag is set once per session and never cleared, so a loader reading it can
/// never walk backwards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchProgress {
    /// The engine's signaling socket opened (`SignalingOpened`).
    pub signaling_open: bool,
    /// The video peer connection reached `connected` (`PeerConnected { Video }`).
    pub peer_connected: bool,
    /// The engine presented its first decoded frame (`FirstFrame`, accepted).
    pub first_frame: bool,
    /// The input data channel opened (`InputChannelReady`).
    pub input_open: bool,
    /// A host owns the session: the record names a `host_id`, or its state is `starting` or
    /// later. Sticky once seen.
    pub host_assigned: bool,
    /// The server's state is `running`. Sticky once seen.
    pub server_running: bool,
    /// The app is launched but may not be shown yet ([`RecordLaunch::app_booting`]: the typed
    /// `launch_phase: booting`, or an older server's `app booting`). From the latest record.
    pub app_booting: bool,
    /// Steam's shader progress while the app boots (amendment 39), 0-100. Only while booting and
    /// only for the one step the contract defines (`shaders`).
    pub shader_percent: Option<u8>,
    /// The server lets the client show the stream: what a loader waits for before it reveals the
    /// stream, instead of the engine's first frame (which may be the compositor's own frame
    /// before the app draws). It does not mean the game is running (the server also reveals when
    /// the launch needs the user, at a reveal cap, and at its deadline). Set, once and for good,
    /// by the first record with `ready_to_reveal: true`. On an older server (`legacy_lifecycle`)
    /// by the first `running` record that is not booting: `app presented`, or (fail-open, as the
    /// web client) a running session that never said `app booting` at all; after a `swapping`
    /// record only the swap's end; and when the app has kept the stream waiting
    /// [`APP_PRESENT_REVEAL_MAX`] since the session first ran.
    pub app_presented: bool,
    /// A refused launch the player is retrying on its own clock (`capacity_exhausted` and the
    /// other paced refusals): what was refused and when the next attempt goes.
    pub retry: Option<LaunchWait>,
    /// Which of this player's launches (and resumes, `ReattachTo`) the session is (1 for the
    /// first): two launches that end the same way still tell apart.
    pub launch: u64,
    /// Which session start built it (1 for the first; [`Player::starts_finished`] counts them), 0
    /// when not known. A launch the policy makes in its place keeps its number.
    pub start: u64,
    /// How many times the engine has been attached for this session (`Attach`, then each
    /// recovery `Reattach`), 0 before the first. A shell re-arms what the engine may have lost
    /// on a reattach (present pacing, `PacingKey`) even when the phase reads the same.
    pub attaches: u64,
    /// The latest applied record's typed lifecycle (amendment 108): the launch phase, the reveal,
    /// `needs_user`, the last swap and the server's budgets. Not a flag: it follows every applied
    /// record. `None` while the server is older than the amendment (or before the first record).
    pub lifecycle: Option<SessionLifecycle>,
    /// This launch attached to an already-running session (`ReattachTo` / `RejoinTo`) rather than
    /// creating a fresh session on the server.
    pub resumed: bool,
}

/// A launch waiting out a refusal before it is sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchWait {
    pub kind: LaunchOutcomeKind,
    /// The wait, as decided when the refusal came back: the server's `Retry-After` when it sent
    /// one, else the backoff.
    pub delay_ms: u64,
    /// When the next attempt goes, on the clock `Synchronize`'s `now_monotonic_ms` reads.
    pub due_at_ms: u64,
    /// How long until then as of this publish (`due_at_ms` less the player's latest
    /// `now_monotonic_ms`), so a shell on another clock can count down to core's due time.
    pub remaining_ms: u64,
    /// Attempts refused so far in this launch.
    pub attempt: u32,
}

/// Whether a previously-selected microphone device is still present in a fresh device
/// enumeration -- the pure decision behind the unplugged/replugged transition
/// (`CandidateEvent::MicrophoneDeviceRemoved`/`MicrophoneDeviceAvailable`).
///
/// `selected_device_id: None` means "the caller never resolved a specific device" -- in the real
/// engine (`media_gstreamer::mod::MicrophoneBranch`) this is now only a bootstrap state before the
/// branch has opened a device at all, because opening one -- even the system default -- resolves
/// it to a concrete UID at that point (review #163 Critical: this function previously never fired
/// for the common case of an unnamed/default microphone, since the engine passed `None` for the
/// entire session and `None` always read as "present"). So `None` here is honest uncertainty, not
/// "a default exists" -- and honest uncertainty against an **empty** list has nothing to be
/// uncertain in favor of: `review #163` also asks that an empty available-device list itself count
/// as removal, which this makes true unconditionally, including the `None` case.
///
/// Free function, not a method: it has no session state of its own to read, and keeping it that
/// way is what makes it directly testable against a literal fake device list, independent of
/// building a whole [`Player`]/candidate rig.
pub fn microphone_still_present(
    selected_device_id: Option<&str>,
    available_device_ids: &[String],
) -> bool {
    if available_device_ids.is_empty() {
        return false;
    }
    match selected_device_id {
        None => true,
        Some(id) => available_device_ids.iter().any(|available| available == id),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProblemKind {
    InvalidAction,
    Authentication,
    Compatibility,
    NoHost,
    QuotaExceeded,
    /// Another live session already holds the home; the problem carries the conflicting session
    /// id when the server named it (POL-20).
    SessionInUse,
    Control,
    Media,
    /// The host serving this session went away.
    HostLost,
    /// The client's own state did not survive something — practically, a panic unwound mid-mutation
    /// and the recovered player failed its own invariants (P92-11). Distinct from every other kind
    /// because nothing the server or the network did caused it and nothing either can do fixes it.
    ///
    /// Last, matching `FfiProblemKind`: the two are projected one to the other and reading them
    /// side by side is how that projection gets reviewed.
    Internal,
    /// Amendment 50: the server refused a credential route (sign-in, registration, password
    /// change) because it arrived over plain HTTP. Distinct from [`ProblemKind::Authentication`]
    /// so a shell sends the person to HTTPS instead of telling them their password is wrong.
    HttpsRequired,
    /// The server planned a transport this client cannot play (`webtransport`, or one it does not
    /// know). The launch is refused and the session it created is deleted (ACC-41 / P06-015).
    /// Appended after `Internal`, matching `FfiProblemKind`.
    UnsupportedTransport,
    /// Another client took this session over: a `4410` close, or a signaling `error` with
    /// `code: "taken_over"` (amendment 54). Terminal, and never retried: reconnecting would take
    /// the session back and start a takeover loop (ACC-40 / P06-014).
    TakenOver,
    /// The host refused this client's answer as a new peer's because that PeerConnection was
    /// handed over too often (`takeover_rate_limited`, amendment 42: 6 in 60 s). The client backs
    /// off and tries again; the session keeps running meanwhile.
    TakeoverRateLimited,
    /// The host could not use this client's answer on a replacement transport
    /// (`takeover_abandoned`, amendment 42), which is what an answer from a device that cannot
    /// decode the session's codec looks like. Not retried: the same device answers the same way.
    TakeoverAbandoned,
    /// The server ended the session for a reason the user must be told, and it is not an error:
    /// today only `stop_reason: entitlement_revoked`. A shell shows this as an informational
    /// notice, not an error card; [`PlayerState::session_end_reason`] says which end it was. A
    /// game that exits raises no problem at all (ACC-129). Appended, matching `FfiProblemKind`.
    SessionEnded,
}

/// Which rung of the launch ladder failed to complete in time.
///
/// The point of naming the stage is that each one indicts something different and offers the user
/// a different next move: admission is the server's queue or capacity, signaling is the transport
/// or the offer, decode is the device's decoder, presentation is the render path. A single
/// "launch timed out" collapses four unrelated faults into one dead end (NCR-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStage {
    /// Waiting for the server to admit the session and assign a host.
    Admission,
    /// Waiting for both peer connections to negotiate and connect.
    Signaling,
    /// Connected, but no frame has been decoded.
    Decode,
    /// Frames are decoding, but none has reached the screen.
    Presentation,
    /// There is no usable media engine on this build or device at all
    /// ([`CandidateFailure::Unavailable`]).
    ///
    /// It sits with decode and presentation — it is the media half of the ladder failing, not
    /// admission or signaling — but it is deliberately not folded into either: "the decoder
    /// produced nothing" and "there is no decoder" want different words, and only one of them is
    /// worth retrying.
    Engine,
}

impl LaunchStage {
    /// A stable identifier for logs and shells that would rather branch than parse prose.
    pub fn as_str(self) -> &'static str {
        match self {
            LaunchStage::Admission => "admission",
            LaunchStage::Signaling => "signaling",
            LaunchStage::Decode => "decode",
            LaunchStage::Presentation => "presentation",
            LaunchStage::Engine => "engine",
        }
    }
}

/// A launch that did not complete, attributed to the stage that stalled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFailure {
    pub stage: LaunchStage,
    /// What was observed, in the words of the stage that failed — never a bare duration.
    pub detail: String,
    /// The engine's own typed verdict, when the failure came from one (#119).
    ///
    /// [`LaunchStage`] says *which rung* stalled; this says *what went wrong there*, in terms a
    /// shell can branch on. The two are not redundant: a decode-stage failure is a stalled
    /// decoder on one build and an unplayable codec on another, and only the second can name the
    /// codec and say that retrying is pointless. #119 typed the event so policy would not have to
    /// read prose; carrying it this one hop further means a shell — and the diagnostic bundle —
    /// do not have to either.
    ///
    /// `None` for the failures policy itself declares: a watchdog expiry, a missing engine. There
    /// is no engine verdict behind those.
    pub failure_kind: Option<FailureKind>,
}

/// How long each rung of the launch ladder gets before the watchdog blames it.
///
/// Policy owns these, not the engine: the engine's own `first_frame_timeout` decides when to ask
/// the *host* to renegotiate, which is a mechanical retry. These decide when to stop waiting and
/// tell the *user* which part of the system did not come up, which is a product decision.
///
/// Defaults are deliberately generous. A watchdog that fires early on a slow-but-working launch
/// is worse than one that fires late: it turns a wait into a failure the user then retries,
/// costing the server the admission it had already granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchPolicy {
    /// Launch accepted → the server assigns a host.
    ///
    /// Extended two ways, because neither is under the client's control: by any `Retry-After` the
    /// server sent, and by [`BOOT_GRACE`] once the server reports the session as `starting`.
    pub admission: Duration,
    /// Engine attached → both peer connections negotiated and connected.
    ///
    /// Extended by [`BOOT_GRACE`] while the server reports `starting`: the client attaches at
    /// `assigned`, so this is the rung that actually waits out a cold host boot.
    pub signaling: Duration,
    /// Connected → the first frame is decoded.
    pub decode: Duration,
    /// First frame decoded → the first frame is presented. Short: once frames are decoding, the
    /// render path is either working or it is not.
    pub presentation: Duration,
    /// ADR-0007 D9's gate: the launch waits on the server's session state instead of these
    /// clocks. Off by default, and with it off the product behaves as it did before the gate.
    /// This is the one place it is set; [`Player::with_launch_policy`] copies it to the engine
    /// ([`crate::media_candidate::CandidateConfig::server_driven_wait`]), to the control adapter
    /// ([`ControlPlane::set_server_driven_wait`]) and into [`PlayerState::server_driven_wait`].
    pub server_driven_wait: bool,
}

impl Default for LaunchPolicy {
    fn default() -> Self {
        LaunchPolicy {
            // Cold `starting` has been observed between 30 s and 90 s, so 90 s was the *observed
            // ceiling* with no margin at all — a launch at the slow end of normal would have been
            // failed for being normal. 150 s leaves room above it, and
            // `ADMISSION_STARTING_GRACE` adds more once the server confirms the host is coming
            // up. This bounds a *stuck* admission, not a busy one.
            admission: Duration::from_secs(150),
            // Generous next to the engine's 8 s ICE-restart budget, so the engine's own bounded
            // recovery ladder gets to run before policy calls the whole stage lost.
            signaling: Duration::from_secs(30),
            // Longer than `CandidateConfig::first_frame_timeout` (12 s) for the same reason: the
            // engine asks the host to renegotiate first, and that has to be allowed to work.
            decode: Duration::from_secs(20),
            presentation: Duration::from_secs(5),
            server_driven_wait: false,
        }
    }
}

/// The most admission budget a server's `Retry-After` can buy, however large the hint.
///
/// The grace exists so a server's own backoff is not turned into a client-side failure, but it is
/// the *server* choosing how long this client waits — an absurd or hostile `Retry-After` (a
/// misconfigured proxy sending seconds-since-epoch, say) would otherwise disable the admission
/// watchdog entirely and leave the user in a spinner with no way out. Ten minutes is far beyond
/// any real queue and still finite.
const MAX_ADMISSION_GRACE_MS: u64 = 10 * 60 * 1_000;

/// Native background telemetry cadence (issue #50): the Player samples `stream_health` into a
/// queued [`HealthSample`] at most this often while [`PlaybackPhase::Playing`] -- faster would
/// not add signal (the aggregator's own window is 10 s), slower would widen the gap between what
/// happened and what the server's session dashboards can show.
const HEALTH_SAMPLE_INTERVAL_MS: u64 = 1_000;
/// Flush cadence: post whatever is queued at least this often even if the ≤64-sample cap
/// (`MAX_STATS_SAMPLES_PER_REQUEST`) has not filled, so a batch never sits for the length of a
/// whole session waiting to reach it.
const HEALTH_FLUSH_INTERVAL_MS: u64 = 5_000;
/// When [`Player::flush_trace_events`] is asked to post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TraceFlush {
    /// A heartbeat: post when the oldest event is due and no stats batch will carry them.
    Due,
    /// The stats were just posted: the events go on the same tick.
    WithStats,
    /// The session is ending: post whatever is queued.
    Force,
}

/// The most automatic samples kept while the stats endpoint is backing off (two requests' worth);
/// the oldest go first.
const MAX_PENDING_HEALTH_SAMPLES: usize = 2 * MAX_STATS_SAMPLES_PER_REQUEST;
/// Backoff ceiling after a stats POST failure. Telemetry is best-effort (#50): a failing or
/// rate-limited stats endpoint must not be hammered every flush tick, but must also not be
/// abandoned outright, so the retry interval doubles from `HEALTH_FLUSH_INTERVAL_MS` up to this
/// cap rather than growing without bound.
const HEALTH_FLUSH_BACKOFF_MAX_MS: u64 = 60_000;

/// Extra budget granted while the server reports the session as `starting`.
///
/// `starting` means the host is actively booting — progress, not a stall, and the slowest leg of a
/// cold launch at an observed 30-90 s.
///
/// It applies to **admission and signaling**, not admission alone, because of where the client
/// actually waits: `attach_if_possible` attaches as soon as the server reports `assigned`, so by
/// the time the state reads `starting` the client has usually already left the admission rung and
/// is sitting in `Connecting`/`Signaling` waiting for an offer from a host that is still coming
/// up. Granting this to admission only would have excused the rung that was never the one waiting.
///
/// Granted once (a `max`, not an accumulation), so a server wedged in `starting` still expires —
/// it just gets the time a real cold start takes first.
const BOOT_GRACE: Duration = Duration::from_secs(90);

/// How long after the session first runs a booting app may hold the reveal
/// (`QUASAR_APP_PRESENT_REVEAL_MAX_MS` in the web client, #484 §3.3). Past it [`LaunchProgress::app_presented`] is set anyway: a stuck loader
/// must be impossible. Independent of the server's own boot watchdog
/// (`QUASAR_APP_BOOT_TIMEOUT_SECS`, 300 s by default), which fails the session instead.
pub const APP_PRESENT_REVEAL_MAX: Duration = Duration::from_secs(180);

/// One peer waiting out the host's `takeover_rate_limited` window (amendment 42, ACC-40).
#[derive(Debug, Clone, Copy)]
struct TakeoverRetry {
    /// Monotonic ms at which policy asks for the peer's offer again; `None` once it has asked.
    due_at_ms: Option<u64>,
    /// Refusals so far, bounded by [`MAX_REATTACH_ATTEMPTS`].
    attempts: u8,
}

/// Delayed audio `restart_ice` retry after audio ICE exhaustion.
#[derive(Debug, Clone, Copy)]
struct AudioRetry {
    /// Monotonic ms at which policy asks for a fresh audio offer; `None` once asked or stopped.
    due_at_ms: Option<u64>,
    /// Delayed retries scheduled so far, bounded by [`MAX_AUDIO_RETRIES`].
    attempts: u8,
}

/// A refused launch that the client will resubmit on its own.
#[derive(Debug, Clone)]
struct PendingLaunchRetry {
    intent: LaunchIntent,
    /// The refusal being waited out. If the launch watchdog ends the wait, this is what the user
    /// is told: the server never accepted the launch, so "did not assign a host" would be wrong.
    refusal: ControlFailure,
    /// Monotonic ms at which to resubmit.
    due_at_ms: u64,
}

/// The watchdog's per-stage clock. One monotonic milestone per rung, set when the rung is entered
/// and cleared when it completes, so a stage that never starts can never expire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LaunchWatchdog {
    /// When the current stage started, on the policy heartbeat clock.
    stage_started_ms: Option<u64>,
    /// The stage that milestone belongs to.
    stage: Option<LaunchStage>,
    /// Extra time granted by the server's `Retry-After`, applied to admission only — it is a
    /// backoff on *getting in*, so it says nothing about the rungs after that.
    admission_grace_ms: u64,
    /// Extra time granted while the server reports `starting`, applied to admission and signaling.
    /// See [`BOOT_GRACE`].
    boot_grace_ms: u64,
    /// Set once the watchdog has fired, so a stalled launch reports one failure rather than one
    /// per heartbeat.
    fired: bool,
    /// The last launch stage this session was on. Kept after the ladder is left so a recovery
    /// ladder that gives up mid-launch can still name the rung it never got past.
    last_stage: Option<LaunchStage>,
    /// Whether this session ever reached [`PlaybackPhase::Playing`]. Once it has, a later failure
    /// is a mid-session drop and must not be reported as a launch failure.
    ever_played: bool,
}

/// A failure the user should see.
///
/// A problem is **sticky**: it survives until a [`PlayerAction::DismissProblem`] or a fresh
/// attempt (sign-in, launch, reattach-to) supersedes it. Clearing it at the top of every dispatch
/// meant the runtime heartbeat wiped every error one tick after it appeared, so a launch failure
/// was never actually seen (POL-05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerProblem {
    pub kind: ProblemKind,
    pub message: String,
    pub retryable: bool,
    /// The conflicting session on a [`ProblemKind::SessionInUse`], when the server named it.
    pub session_id: Option<Uuid>,
    /// The server's requested backoff in whole seconds, when it sent a `Retry-After`.
    pub retry_after_secs: Option<u64>,
    /// On a [`ProblemKind::Compatibility`] problem, the server's advisory minimum client version
    /// (from `ControlFailure::Incompatible`), so a shell can render both versions instead of
    /// parsing them back out of `message` (NCR-09 story 8).
    pub min_client_version: Option<String>,
    /// On a [`ProblemKind::Compatibility`] problem, the server's advisory latest client version.
    pub latest_client_version: Option<String>,
    /// Set when a launch failed at a nameable stage, so a shell can say *what* did not come up
    /// rather than "it timed out" (NCR-11).
    pub launch_failure: Option<LaunchFailure>,
    /// Which launch refusal this problem reports, when it is one (`NoHost`, `SessionInUse`,
    /// `QuotaExceeded`), so a shell can word "Steam is restarting" without parsing `message`
    /// (ACC-129). It is the final refusal: `PreviousSessionClosing` is a wait, never a problem.
    pub launch_refusal: Option<LaunchOutcomeKind>,
    /// On a session the server failed, what its record said beyond `error_message`: the
    /// machine-readable `failure_code`, the app container's `app_log_tail`, and `state_detail`.
    pub server_failure: Option<Box<ServerFailure>>,
    /// On a `home_in_use` refusal, the server's `reason` (amendment 53), when it named one, so a
    /// shell can say which Steam-family session holds the home without parsing `message`.
    pub home_in_use_reason: Option<HomeInUseReason>,
    /// Why, as a value: what the diagnostics bundle says of this problem in place of `message`,
    /// which can be a transport's, an engine's or the server's own text.
    pub cause: ProblemCause,
}

/// What a `failed` session record carried for the person, besides its message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerFailure {
    /// `failure_code` (`app_exited_early`, `app_never_presented`, ...); `None` when absent.
    pub failure_code: Option<String>,
    /// `app_log_tail`: the last lines the app container wrote. Server text, preformatted.
    pub app_log_tail: Option<String>,
    pub state_detail: Option<String>,
}

impl PlayerProblem {
    fn new(kind: ProblemKind, message: impl Into<String>, retryable: bool) -> Self {
        PlayerProblem {
            kind,
            message: message.into(),
            retryable,
            session_id: None,
            retry_after_secs: None,
            min_client_version: None,
            latest_client_version: None,
            launch_failure: None,
            launch_refusal: None,
            server_failure: None,
            home_in_use_reason: None,
            cause: ProblemCause::Unspecified,
        }
    }

    fn because(mut self, cause: ProblemCause) -> Self {
        self.cause = cause;
        self
    }
}

/// Complete immutable view consumed by Swift, GTK, Android, and later Windows shells.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub revision: u64,
    pub authentication: AuthenticationState,
    pub library: LibraryState,
    pub profiles: ProfilesState,
    /// Each app's own launch menu, by app id ([`PlayerAction::LoadAppProfiles`]): the game
    /// page's cache. Cleared on sign-in and sign-out.
    pub app_profiles: std::collections::BTreeMap<Uuid, AppProfiles>,
    /// The server-ranked featured rail (UI-Home). Populated by
    /// [`PlayerAction::LoadHighlights`], following the same load/ready/failed shape as
    /// [`Self::library`].
    pub highlights: HighlightsState,
    /// Server-owned Home layout (`GET /v1/me/home`, amendment 101). Populated by
    /// [`PlayerAction::LoadHomeLayout`]; `Unavailable` (404) and `Failed` both render the
    /// client's built-in Home layout.
    pub home_layout: HomeLayoutState,
    /// Sessions this account already has running, offered as "continue playing". Populated by
    /// [`PlayerAction::DiscoverSessions`]; policy fetches them itself rather than making the shell
    /// order a protocol step (POL-11).
    pub resumable_sessions: Vec<SessionRecord>,
    /// Whether [`Self::resumable_sessions`] is an answer yet: empty means "none run" only once
    /// it is [`SessionsList::Read`].
    pub sessions_list: SessionsList,
    pub session: Option<ActiveSession>,
    pub problem: Option<PlayerProblem>,
    pub compatibility_warning: Option<String>,
    /// Most recent measured round-trip time over the input channel, for a latency HUD.
    pub round_trip_ms: Option<f64>,
    /// Why the server ended the current session, once it has (P06-016); `None` while it runs and
    /// from the next launch on. Neither reason is an error: a shell returns to the library,
    /// silently for `GameExited`, with the [`ProblemKind::SessionEnded`] notice for
    /// `EntitlementRevoked` (ACC-129).
    pub session_end_reason: Option<SessionEndReason>,
    /// The account pages' and the HUD's synced resources (P06-097), driven by
    /// [`PlayerAction::Account`]. Cleared on sign-in and sign-out.
    pub account: AccountState,
    /// The attached engine holds the host's sound silent ([`PlayerAction::HoldStreamAudio`]).
    /// `false` with no engine attached.
    pub stream_audio_held: bool,
    /// [`LaunchPolicy::server_driven_wait`], for the session presentation model. Set when the
    /// player is built and never changed.
    pub server_driven_wait: bool,
    /// How the current session reaches its host, or the last one did. Starts afresh with each
    /// launch or resume; [`crate::session_view::connection`] words it.
    pub connection: crate::relay::ConnectionDetails,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            revision: 0,
            authentication: AuthenticationState::SignedOut,
            library: LibraryState::Unloaded,
            profiles: ProfilesState::Unloaded,
            app_profiles: std::collections::BTreeMap::new(),
            highlights: HighlightsState::Unloaded,
            home_layout: HomeLayoutState::Unloaded,
            resumable_sessions: Vec::new(),
            sessions_list: SessionsList::Unread,
            session: None,
            problem: None,
            compatibility_warning: None,
            round_trip_ms: None,
            session_end_reason: None,
            account: AccountState::default(),
            stream_audio_held: false,
            server_driven_wait: false,
            connection: Default::default(),
        }
    }
}

impl PlayerState {
    /// How long a shell's runtime waits before the next [`PlayerAction::Synchronize`]:
    /// [`SESSION_HEARTBEAT_INTERVAL`] whenever a session exists, whatever its phase, otherwise
    /// [`IDLE_HEARTBEAT_INTERVAL`]. The cadence the shared Apple runtime used
    /// (`AppState.heartbeatInterval`), decided here so each shell stops choosing its own.
    pub fn heartbeat_interval(&self) -> Duration {
        if self.session.is_some() {
            SESSION_HEARTBEAT_INTERVAL
        } else {
            IDLE_HEARTBEAT_INTERVAL
        }
    }
}

/// The only command vocabulary a player shell or its runtime coordinator needs.
///
/// Input is deliberately **not** here — see [`Player::send_input`].
// `ReportHealth` carries the whole 0.6 telemetry block (cadence and audio-concealment keys), which
// makes it the large variant. Actions are dispatched one at a time, never stored in bulk, so the
// size costs nothing worth a `Box` on every shell's constructor.
// Not `Clone`: `Account` can carry a password change, which the policy holds exactly once.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum PlayerAction {
    SignIn {
        email: String,
        password: String,
    },
    /// Sign in with a token minted in an earlier run and kept in the shell's credential store.
    ///
    /// The alternative — a shell that re-posts saved credentials on every launch — is both slower
    /// and worse: it needs the password to still be stored, and it mints a second token while the
    /// first is still live.
    RestoreSession {
        access_token: String,
        expires_at_unix_ms: Option<i64>,
    },
    /// Revoke the token and drop every piece of account state. Refused while a stream is live, so
    /// signing out can never orphan a server session.
    SignOut,
    /// Post this device's capability report. Native profile lift requires `client_type: "native"`
    /// **and** a matching stored device probe, so a client that never posts one silently resolves
    /// against a missing probe and gets floored (POL-21).
    ReportCapabilities(Box<Capabilities>),
    UseCachedCapabilities(Box<Capabilities>),
    /// The app found, by itself, that this device decodes something else than its last report said.
    /// Sent once: posted in that report's place at once, or after the session if there is one, and
    /// if the server does not store it, again on a heartbeat [`REPORT_RETRY_MS`] later, unless its
    /// answer will not change. A launch, and launch options loaded no sooner than that, post it too.
    /// What was loaded before is loaded again once it is stored. All of it without a word, but for a
    /// refused sign-in or build.
    UpdateCapabilities(Box<Capabilities>),
    LoadLibrary {
        now_unix_ms: i64,
    },
    /// Fetch the server-ranked featured rail (`GET /v1/me/highlights`, UI-Home).
    LoadHighlights {
        now_unix_ms: i64,
    },
    /// Fetch the server-owned Home layout (`GET /v1/me/home`, amendment 101). Best-effort: `404`
    /// becomes [`HomeLayoutState::Unavailable`] and 5xx/transport errors become
    /// [`HomeLayoutState::Failed`], both falling back to the client's built-in Home.
    LoadHomeLayout,
    /// Toggle whether `app_id` is favourited (UI-P1). Applied optimistically to
    /// [`PlayerState::library`] before the request is sent, and rolled back if the server call
    /// fails — a shell must not wait a round trip to see the heart move.
    SetFavourite {
        app_id: Uuid,
        favourite: bool,
    },
    /// Fetch the stream-profile eligibility verdicts for this device.
    LoadProfiles,
    /// Fetch one app's launch menu (`GET /v1/me/profiles?app_id=`) into
    /// [`PlayerState::app_profiles`]: the game page's settings line. A failure is recorded there,
    /// not as the player's problem (a refused token or the version gate still is).
    LoadAppProfiles {
        app_id: Uuid,
        now_unix_ms: i64,
    },
    /// Ask the server which of this account's sessions are still resumable.
    DiscoverSessions,
    /// Resume one of the sessions from [`PlayerState::resumable_sessions`] without launching a
    /// second one.
    ReattachTo(Uuid),
    /// [`Self::ReattachTo`] without its fallbacks, for a shell's own automatic rejoin (an app
    /// back from the background picking up the session it detached from): a failure before the
    /// session plays here lets go of it as [`Self::Detach`] does (no `DELETE`, no fresh launch of
    /// the app) and publishes the problem, so the session stays running on the server for another
    /// try or another device.
    RejoinTo(Uuid),
    Launch {
        app_id: Uuid,
        profile_id: Option<String>,
        /// Whether to negotiate a microphone. The mic m-line rides the **first and only** audio
        /// offer, so a session launched without it can never gain one later (POL-09).
        microphone: bool,
    },
    /// Launch with Ultra-low latency (PyroWave) picked (amendment 58): `pyrowave: true` and no
    /// codec. Whether the session gets it is the server's call (`Session.pyrowave`).
    LaunchPyroWave {
        app_id: Uuid,
        profile_id: Option<String>,
        microphone: bool,
    },
    /// Explicit codec choice, gated against fresh profile/rung eligibility and local decode.
    LaunchWithCodec {
        app_id: Uuid,
        profile_id: String,
        microphone: bool,
        codec: PlayerCodec,
    },
    /// Explicit manual envelope from a fresh server rung; advisory eligibility is a warning.
    LaunchManual {
        app_id: Uuid,
        profile_id: String,
        microphone: bool,
        codec: Option<PlayerCodec>,
    },
    /// Swap the running app without renegotiating: same PeerConnection, same tracks, same
    /// DataChannel.
    SwapApp {
        app_id: Uuid,
    },
    /// Mute/unmute the negotiated microphone. Only meaningful when the session was launched with
    /// `microphone: true`.
    SetMicrophone {
        enabled: bool,
        device_id: Option<String>,
    },
    /// Route the host's audio to a specific output device, or to the system default when
    /// `device_uid` is `None` (NCR-14 story 30).
    ///
    /// Takes a UID from `ffi_media::list_audio_output_devices`. Enumerating devices is a platform
    /// query with no session in it and stays a free function; *choosing* one is a session
    /// decision and comes through here, so policy owns the state and the shell learns the outcome
    /// from `SessionState` rather than from a return value — the device can also change without
    /// anyone asking, when the selected one is unplugged.
    SetAudioOutput {
        device_uid: Option<String>,
    },
    /// Hold the host's sound silent (`true`) or let it play (`false`): the web client's
    /// `holdAudio` / `releaseAudio`. A shell holds it from Play until its launch loader hands over
    /// to the picture, and under its quick-switch screen, so nothing the app plays while covered
    /// (Steam's startup sound) is heard. Policy keeps the choice and applies it to every engine it
    /// attaches; [`PlayerState::stream_audio_held`] says what the engine was told.
    HoldStreamAudio {
        held: bool,
    },
    /// Runtime heartbeat. This means "make progress"; its caller does not know whether that means
    /// polling Quasar, processing media events, restarting ICE, minting a replacement token,
    /// flushing telemetry, or teardown.
    ///
    /// It carries both clocks because policy needs both: the monotonic one for backoff (a wall
    /// clock can jump), and the wall clock to compare against the token's `expires_at`.
    Synchronize {
        now_monotonic_ms: u64,
        now_unix_ms: i64,
    },
    /// Queue one telemetry sample. Samples are batched and posted in the contract's ≤64-per-request
    /// chunks rather than one synchronous request each (POL-24).
    ReportHealth {
        observed_at_unix_ms: i64,
        inputs: HealthInputs,
        telemetry: StreamTelemetry,
    },
    /// A measured input-channel round trip, for the latency HUD.
    ObserveRoundTrip {
        round_trip_ms: f64,
    },
    /// Where the video is shown, as only the shell knows it: hidden or not, and the display's
    /// refresh rate. Telemetry only: the automatic stats sample's `is_hidden` and
    /// `display_refresh_hz`, and a `client.visibility_changed` trace event when `hidden` changes
    /// during a session. Send it on every change, in any state.
    SetPresentationContext(PresentationContext),
    /// The person's "Use relays over TCP" setting (on by default). Off, the native engine leaves
    /// such relays out from the next session on; the shell keeps the choice and sends it to every
    /// player it makes. [`crate::relay`] owns what it means.
    SetTcpRelays(bool),
    /// Bench mode ([`crate::bench`]): the engine reads the bench app's marker out of every
    /// decoded frame into this tap (`None`: off). The player keeps the tap's clock offset current
    /// and posts each closed window as a `bench.window` trace event. The shell reads the tap's
    /// report itself.
    SetBenchTap(Option<crate::bench::BenchTap>),
    /// The render surface lost focus. Every held key, button and pad is released, because a key
    /// the host still believes is down keeps acting on the game after the user has walked away
    /// (POL-13). With no host to send to (no engine attached: the library, a launch, a full-drop
    /// recovery) it does nothing: shells send this on every focus change, in any state.
    FocusLost,
    /// Clear the current problem.
    DismissProblem,
    /// Assemble the diagnostic bundle ([`crate::diagnostics`]) from what has been recorded so far (NCR-15).
    ///
    /// An action rather than a bare getter because building one is a *decision*: it walks every
    /// ring, scrubs and serializes. The bundle itself is not returned through [`PlayerState`] —
    /// a snapshot is cloned and published on every dispatch and every input tick, and a JSON
    /// document in it would be re-delivered forever. It is read once, afterwards, through
    /// [`Player::diagnostics`].
    ///
    /// Exporting is not here at all: writing the string to a file is the shell's, and only on the
    /// user's explicit instruction.
    BuildDiagnostics,
    Cancel,
    Stop,
    /// Stop presenting the current session on this device and leave it running on the server:
    /// media and input are torn down here, nothing is released (no `DELETE`), and the session is
    /// no longer this player's. A shell's cancel of a resume (Continue playing) is this, never
    /// [`PlayerAction::Stop`]: a stray Escape must not end a game that has been running for an
    /// hour. Ending it stays an explicit `Stop`. Nothing to do for a terminal session or none.
    Detach,
    /// The account pages' and the HUD's resources: profile, password, devices, preferences,
    /// play and session history, the Steam warm heartbeat and the live display (P06-097).
    Account(AccountAction),
}

impl PlayerAction {
    /// This action starts a session or picks one up: each is answered once
    /// ([`Player::starts_finished`]). A swap is not: it changes the app of the session that is up.
    /// Every action is named, so that a new one is decided here.
    pub fn starts_session(&self) -> bool {
        match self {
            PlayerAction::ReattachTo(_)
            | PlayerAction::RejoinTo(_)
            | PlayerAction::Launch { .. }
            | PlayerAction::LaunchPyroWave { .. }
            | PlayerAction::LaunchWithCodec { .. }
            | PlayerAction::LaunchManual { .. } => true,
            PlayerAction::SignIn { .. }
            | PlayerAction::RestoreSession { .. }
            | PlayerAction::SignOut
            | PlayerAction::ReportCapabilities(_)
            | PlayerAction::UseCachedCapabilities(_)
            | PlayerAction::UpdateCapabilities(_)
            | PlayerAction::LoadLibrary { .. }
            | PlayerAction::LoadHighlights { .. }
            | PlayerAction::LoadHomeLayout
            | PlayerAction::SetFavourite { .. }
            | PlayerAction::LoadProfiles
            | PlayerAction::LoadAppProfiles { .. }
            | PlayerAction::DiscoverSessions
            | PlayerAction::SwapApp { .. }
            | PlayerAction::SetMicrophone { .. }
            | PlayerAction::SetAudioOutput { .. }
            | PlayerAction::HoldStreamAudio { .. }
            | PlayerAction::Synchronize { .. }
            | PlayerAction::ReportHealth { .. }
            | PlayerAction::ObserveRoundTrip { .. }
            | PlayerAction::SetPresentationContext(_)
            | PlayerAction::SetTcpRelays(_)
            | PlayerAction::SetBenchTap(_)
            | PlayerAction::FocusLost
            | PlayerAction::DismissProblem
            | PlayerAction::BuildDiagnostics
            | PlayerAction::Cancel
            | PlayerAction::Stop
            | PlayerAction::Detach
            | PlayerAction::Account(_) => false,
        }
    }

    /// The app sends this action by itself: a page's or a heartbeat's request, a report, a rejoin.
    /// `false`: the person asked for it. It decides what a request that needs a sign-in, and is
    /// handled when nobody is signed in, leaves behind ([`Player::signed_in_to`]).
    ///
    /// A read is the app's, also when a page's Retry sent it: the next sign-in reads it again. A
    /// change, a launch and a resume are the person's. Every action is named, so that a new one
    /// is decided here.
    fn sent_by_the_app(&self) -> bool {
        match self {
            PlayerAction::ReportCapabilities(_)
            | PlayerAction::UseCachedCapabilities(_)
            | PlayerAction::UpdateCapabilities(_)
            | PlayerAction::LoadLibrary { .. }
            | PlayerAction::LoadHighlights { .. }
            | PlayerAction::LoadHomeLayout
            | PlayerAction::LoadProfiles
            | PlayerAction::LoadAppProfiles { .. }
            | PlayerAction::DiscoverSessions
            | PlayerAction::RejoinTo(_) => true,
            PlayerAction::Account(action) => action.sent_by_the_app(),
            PlayerAction::SetFavourite { .. }
            | PlayerAction::ReattachTo(_)
            | PlayerAction::Launch { .. }
            | PlayerAction::LaunchPyroWave { .. }
            | PlayerAction::LaunchWithCodec { .. }
            | PlayerAction::LaunchManual { .. } => false,
            // Never refused for want of a sign-in.
            PlayerAction::SignIn { .. }
            | PlayerAction::RestoreSession { .. }
            | PlayerAction::SignOut
            | PlayerAction::SwapApp { .. }
            | PlayerAction::SetMicrophone { .. }
            | PlayerAction::SetAudioOutput { .. }
            | PlayerAction::HoldStreamAudio { .. }
            | PlayerAction::Synchronize { .. }
            | PlayerAction::ReportHealth { .. }
            | PlayerAction::ObserveRoundTrip { .. }
            | PlayerAction::SetPresentationContext(_)
            | PlayerAction::SetTcpRelays(_)
            | PlayerAction::SetBenchTap(_)
            | PlayerAction::FocusLost
            | PlayerAction::DismissProblem
            | PlayerAction::BuildDiagnostics
            | PlayerAction::Cancel
            | PlayerAction::Stop
            | PlayerAction::Detach => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInResult {
    pub account: Account,
    pub minimum_client_version: Option<String>,
    pub latest_client_version: Option<String>,
    /// `LoginResponse.expires_at` in UNIX ms.
    pub expires_at_unix_ms: Option<i64>,
}

/// The bearer token a shell keeps in its platform credential store between runs.
///
/// This is the one secret that legitimately crosses the boundary, and only outward: a Keychain (or
/// its equivalent) is a platform facility no shared policy can own, so the shell persists the token
/// and hands it back through [`PlayerAction::RestoreSession`]. Everything *done* with it — attaching
/// it to requests, watching it expire, dropping it on sign-out — stays in policy.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken {
    pub access_token: String,
    /// `LoginResponse.expires_at` in UNIX ms, when the server declared one.
    pub expires_at_unix_ms: Option<i64>,
}

/// Never the token.
impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionToken")
            .field("access_token", &"[redacted]")
            .field("expires_at_unix_ms", &self.expires_at_unix_ms)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct IceServerConfig {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

/// Never the URLs, the username or the credential: whatever prints a session's coordinates
/// would otherwise print a relay's login with them. [`crate::relay::IcePlan::log`] says what
/// each URL is.
impl std::fmt::Debug for IceServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IceServerConfig")
            .field("urls", &self.urls.len())
            .field("username", &self.username.as_ref().map(|_| "[redacted]"))
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SignalingCoordinates {
    pub url: String,
    pub token: String,
    pub ice_servers: Vec<IceServerConfig>,
}

/// Never the token, nor the URL's query, where a token travels.
impl std::fmt::Debug for SignalingCoordinates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignalingCoordinates")
            .field("url", &url_without_query(&self.url))
            .field("token", &"[redacted]")
            .field("ice_servers", &self.ice_servers)
            .finish()
    }
}

/// `url` up to its query or fragment, for a `Debug` output.
fn url_without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// Whether a failure at `stage` can be for want of a path to the host: not one over the codec, nor
/// the engine's own.
fn over_the_connection(stage: LaunchStage, kind: Option<&FailureKind>) -> bool {
    stage != LaunchStage::Engine
        && !matches!(
            kind,
            Some(
                FailureKind::DecodeUnsupported { .. }
                    | FailureKind::DecoderFailed
                    | FailureKind::OfferRefused
            )
        )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    /// Server-resolved rung; distinct from the requested launch chain.
    pub stream_profile_id: Option<String>,
    pub id: Uuid,
    pub app_id: Uuid,
    pub state: ServerSessionState,
    pub state_detail: Option<String>,
    pub stream: StreamDescription,
    /// When this session actually started running, in UNIX ms (NCR-12 "Continue playing" card:
    /// elapsed/started time). `None` for a session that has not reached `Running` yet -- the
    /// server's own `started_at` is `None` until then too.
    pub started_at_unix_ms: Option<i64>,
    /// The host serving this session, as the server names it. There is no display name in the
    /// API today, only the id -- a shell shows a shortened form of it rather than nothing.
    pub host_id: Option<Uuid>,
    /// Why the session ended, when the server said (P06-016). Meaningful only once `state` is
    /// `stopping` or `stopped`; see [`SessionEndReason`].
    pub end_reason: Option<SessionEndReason>,
    /// The server's `error_message` for a session that failed (free-text prose).
    pub error_message: Option<String>,
    /// The transport the server chose for this session: `Some("webrtc")`, `Some("webtransport")`
    /// or another value this build does not know. `None` is an older server that does not say,
    /// which is `webrtc` by definition (amendment 54). Photon plays WebRTC only, so anything
    /// else is refused at launch (ACC-41 / P06-015).
    pub transport: Option<String>,
    /// What the record says about the app's start and, once failed, why.
    pub launch: RecordLaunch,
}

/// The launch-progress and failure fields of a session record a shell's loader shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordLaunch {
    /// The app of the current generation runs and may not be shown yet: `launch_phase: booting`,
    /// or on an older server `app_launch_state: starting` or `running` with `app booting`.
    pub app_booting: bool,
    /// `launch_progress` at step `shaders`, 0-100, only while the app boots.
    pub shader_percent: Option<u8>,
    pub failure_code: Option<String>,
    pub app_log_tail: Option<String>,
    /// The server's typed lifecycle (amendment 108); `None` from an older server, whose record
    /// core reads through its legacy rules (`legacy_lifecycle`).
    pub lifecycle: Option<SessionLifecycle>,
}

/// What a launch asks for. A struct rather than a parameter list so adding a launch knob does not
/// change every adapter signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchIntent {
    pub manual_dimensions: Option<(u32, u32, u32)>,
    pub codec: Option<PlayerCodec>,
    pub app_id: Uuid,
    pub profile_id: Option<String>,
    pub microphone: bool,
    /// The user picked Ultra-low latency (PyroWave): the request says `pyrowave: true` and names
    /// no codec, so the rung walk resolves the standard codec as for Auto (amendment 58).
    pub pyrowave: bool,
}

impl LaunchIntent {
    fn request(&self) -> LaunchRequest {
        let mut request = match self.profile_id.as_deref() {
            Some(profile) => LaunchRequest::native_with_profile(self.app_id, profile),
            None => LaunchRequest::native(self.app_id),
        };
        // The mic m-line rides the first and only audio offer, so it has to be asked for here.
        request.mic = self.microphone.then_some(true);
        request.stream = self
            .codec
            .as_ref()
            .map(|codec| crate::api::LaunchRequestStream {
                codec: Some(match codec {
                    PlayerCodec::H264 => crate::api::Codec::H264,
                    PlayerCodec::H265 => crate::api::Codec::H265,
                    PlayerCodec::Av1 => crate::api::Codec::Av1,
                }),
                ..Default::default()
            });
        if let Some((width, height, fps)) = self.manual_dimensions {
            let stream = request.stream.get_or_insert_with(Default::default);
            stream.width = Some(i64::from(width));
            stream.height = Some(i64::from(height));
            stream.fps = Some(i64::from(fps));
        }
        if self.pyrowave {
            request.pyrowave = Some(true);
        }
        request.transport = launch_transport(
            cfg!(target_family = "wasm"),
            crate::capability::browser_webtransport(),
        );
        request
    }
}

/// The launch request's `transport` (`control-api.md` §The launch profile's `transport`).
///
/// The browser build (`browser`) asks for what it plays: WebTransport while its developer switch
/// claims it (`claimed`, as the web client's `?transport=webtransport`), WebRTC otherwise, so a
/// `webtransport` profile or instance default does not plan a WebTransport session for a page
/// that cannot play one (the contract: wanted "when the profile is `webtransport` and the request
/// is not `"webrtc"`"). Its probe is what stops PyroWave's own route there: no `webtransport` key,
/// so `device_no_webtransport`. A native build sends none: it claims WebTransport only when it
/// plays it, and the server judges that from its own report.
fn launch_transport(browser: bool, claimed: bool) -> Option<crate::api::TransportPreference> {
    match (browser, claimed) {
        (true, true) => Some(crate::api::TransportPreference::Webtransport),
        (true, false) => Some(crate::api::TransportPreference::Webrtc),
        (false, _) => None,
    }
}

/// How long the server treats a posted device probe as current. A launch older than this re-posts.
const CAPABILITY_REPORT_MAX_AGE_MS: u64 = 10 * 60 * 1000;

/// The browser build shares its device row with the web app (the same token, the same
/// `device_key`), which posts its own report whenever it loads; the server plans a launch from
/// whichever was posted last. So the browser build posts its own again before every launch.
const REPORT_BEFORE_EVERY_LAUNCH: bool = cfg!(target_family = "wasm");

/// Whether a launch re-posts the capability report first: always when `every_launch`, else once
/// the last post (`posted_at`, monotonic ms; `None`, never stored) is older than the server's
/// window.
fn capability_report_due(posted_at: Option<u64>, now_ms: u64, every_launch: bool) -> bool {
    every_launch
        || posted_at.is_none_or(|at| now_ms.saturating_sub(at) > CAPABILITY_REPORT_MAX_AGE_MS)
}

/// How soon a capability POST that did not store is tried again before the launch options load.
/// The server allows a burst of five a user, one more every ten seconds.
const REPORT_RETRY_MS: u64 = 15_000;

/// The longest the pre-load capability `POST` may take. It is advisory and runs ahead of the
/// profiles `GET` on the same dispatch, so a server that never answers must not hold the launch
/// options for the transport's whole timeout twice over.
const REPORT_POST_LIMIT: Duration = Duration::from_secs(5);

fn launch_height_for_codec(decode_heights: [u32; 3], codec: Option<PlayerCodec>) -> u32 {
    match codec {
        Some(PlayerCodec::H265) => decode_heights[1],
        Some(PlayerCodec::Av1) => decode_heights[2],
        Some(PlayerCodec::H264) | None => decode_heights[0],
    }
}

#[cfg(test)]
mod launch_request_tests {
    use super::*;
    #[test]
    fn auto_and_codec_only_requests_keep_the_server_resolution_envelope() {
        let mut intent = LaunchIntent {
            manual_dimensions: None,
            app_id: Uuid::nil(),
            profile_id: None,
            microphone: false,
            codec: None,
            pyrowave: false,
        };
        let auto = serde_json::to_value(intent.request()).unwrap();
        assert_eq!(auto["client_type"], "native");
        assert!(auto.get("stream").is_none());
        assert!(auto.get("profile_id").is_none());
        intent.profile_id = Some("server-profile".into());
        intent.codec = Some(PlayerCodec::H265);
        let explicit = serde_json::to_value(intent.request()).unwrap();
        assert_eq!(explicit["profile_id"], "server-profile");
        assert_eq!(explicit["stream"], serde_json::json!({"codec": "h265"}));
        intent.manual_dimensions = Some((1920, 1080, 60));
        assert_eq!(
            serde_json::to_value(intent.request()).unwrap()["stream"],
            serde_json::json!({"codec":"h265", "width":1920, "height":1080, "fps":60})
        );
        intent.codec = None;
        assert_eq!(
            serde_json::to_value(intent.request()).unwrap()["stream"],
            serde_json::json!({"width":1920, "height":1080, "fps":60})
        );
    }

    /// Amendment 58: a PyroWave pick sends `pyrowave: true` and no codec; `transport` is a
    /// developer switch and is never sent.
    #[test]
    fn a_pyrowave_pick_asks_for_pyrowave_with_no_codec_and_no_transport() {
        let intent = LaunchIntent {
            manual_dimensions: None,
            app_id: Uuid::nil(),
            profile_id: Some("lan".into()),
            microphone: false,
            codec: None,
            pyrowave: true,
        };
        let body = serde_json::to_value(intent.request()).unwrap();
        assert_eq!(body["pyrowave"], true);
        assert_eq!(body["profile_id"], "lan");
        assert!(body.get("stream").is_none());
        assert!(body.get("transport").is_none());
        let plain = LaunchIntent {
            pyrowave: false,
            ..intent
        };
        assert!(serde_json::to_value(plain.request())
            .unwrap()
            .get("pyrowave")
            .is_none());
    }

    #[test]
    fn launch_height_uses_each_selected_codec_and_auto_uses_h264() {
        assert_eq!(
            launch_height_for_codec([1080, 2160, 1440], Some(PlayerCodec::H265)),
            2160
        );
        assert_eq!(
            launch_height_for_codec([2160, 1080, 1440], Some(PlayerCodec::H264)),
            2160
        );
        assert_eq!(launch_height_for_codec([1080, 2160, 1440], None), 1080);
        assert_eq!(
            launch_height_for_codec([2160, 1080, 2160], Some(PlayerCodec::Av1)),
            2160
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchResult {
    pub session: SessionRecord,
    pub signaling: SignalingCoordinates,
    /// `transport_options.webtransport`, present when the server planned a WebTransport session.
    pub webtransport: Option<WebTransportCoordinates>,
}

/// Where a WebTransport session's media connects (`control-api.md` §`POST /v1/sessions` —
/// `transport`, `transport_options.webtransport`), for the engine (OF2-P). `signaling` stays the
/// fallback. The URL is opaque; the token is single-use with a 60 s TTL.
#[derive(Clone, PartialEq, Eq)]
pub struct WebTransportCoordinates {
    pub url: String,
    pub token: String,
    /// `(algorithm, base64 value)` per `cert_hashes` entry; empty on an edge endpoint.
    pub cert_hashes: Vec<(String, String)>,
}

/// As [`SignalingCoordinates`]: never the token, nor the URL's query.
impl std::fmt::Debug for WebTransportCoordinates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebTransportCoordinates")
            .field("url", &url_without_query(&self.url))
            .field("token", &"[redacted]")
            .field("cert_hashes", &self.cert_hashes)
            .finish()
    }
}

/// Whether this build plays a session the server planned onto WebTransport: the same
/// predicate as the capability claim ([`crate::capability::webtransport_ready`]), so a client
/// that does not claim WebTransport is never planned onto it, and one that does plays it.
pub fn webtransport_playable() -> bool {
    crate::capability::webtransport_ready()
}

/// Cooperative cancellation for an in-flight control-plane call.
///
/// The control seam is synchronous and [`Player::dispatch`] takes `&mut self`, so a `Cancel`
/// action can never be dispatched *while* a launch is running: "cancel a launch from any
/// non-terminal state" was satisfied only vacuously. This token is the missing edge. A shell holds
/// a clone (from [`Player::cancellation`]) and calls [`CancellationToken::cancel`] from its UI
/// thread while the launch blocks; an adapter that can abort a request polls
/// [`CancellationToken::is_cancelled`], and policy checks it when the call returns and abandons
/// the result deterministically — tearing down anything the server created rather than leaving an
/// orphan session behind.
///
/// It also carries the one-way **shutdown** state ([`CancellationToken::begin_shutdown`]): a
/// shell that is closing the player trips it from its UI thread, and from then on the player
/// runs nothing but its teardown (see [`Player::teardown`]). A plain cancel is cleared by the
/// next launch; a shutdown is never cleared, so a launch that was queued behind it cannot reset
/// it and run.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicU8>);

/// [`CancellationToken`] states. One atomic, so a launch's reset can never race a shutdown back
/// to "clear".
const TOKEN_CLEAR: u8 = 0;
const TOKEN_CANCELLED: u8 = 1;
const TOKEN_SHUTTING_DOWN: u8 = 2;

impl CancellationToken {
    pub fn new() -> Self {
        CancellationToken::default()
    }

    /// Request cancellation. Safe to call from any thread, including while a control call blocks.
    pub fn cancel(&self) {
        let _ = self.0.compare_exchange(
            TOKEN_CLEAR,
            TOKEN_CANCELLED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) != TOKEN_CLEAR
    }

    /// Cancel anything in flight and close the player for good: every later action except
    /// `Stop`/`Cancel` is ignored, and no launch can clear it. Safe to call from any thread, while
    /// a control call blocks, and more than once.
    pub fn begin_shutdown(&self) {
        self.0.store(TOKEN_SHUTTING_DOWN, Ordering::SeqCst);
    }

    /// Whether [`Self::begin_shutdown`] has been called.
    pub fn is_shutting_down(&self) -> bool {
        self.0.load(Ordering::SeqCst) == TOKEN_SHUTTING_DOWN
    }

    /// Clear a plain cancel. A shutdown stays.
    fn reset(&self) {
        let _ = self.0.compare_exchange(
            TOKEN_CANCELLED,
            TOKEN_CLEAR,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

/// How long [`Player::teardown`] keeps trying to release a session before it gives up and says
/// so. A shell that will not exit is its own bug, so the teardown is bounded.
pub const TEARDOWN_DEADLINE: Duration = Duration::from_secs(10);
/// The pause between [`Player::teardown`]'s attempts.
pub const TEARDOWN_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// How a [`Player::teardown`] ended.
#[derive(Debug, Clone)]
pub struct Teardown {
    /// The state after the last attempt.
    pub state: PlayerState,
    /// `true` when no session is left for the server to hold: none existed, or it ended and its
    /// release was confirmed or given up on by the release budget. `false` when the deadline
    /// passed first; the session may still be running on the host.
    pub settled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlFailure {
    Authentication,
    /// `403 forbidden` on a credential route over plain HTTP (amendment 50). Carries the server's
    /// own message, which tells the person how to reach it over HTTPS.
    HttpsRequired {
        message: String,
    },
    /// Version skew: either the login handshake or a `426 client_too_old` says this build is below
    /// the operator's floor. Carries the server's advisory versions so the shell can say what to
    /// upgrade to rather than "server error 426" (POL-08).
    Incompatible {
        message: String,
        min_client_version: Option<String>,
        latest_client_version: Option<String>,
    },
    /// `409 home_in_use` — another live session already holds the home. `session_id` names it when
    /// the server could, which is the handle a "go to your running session" affordance needs
    /// (POL-20). It is `None` when the conflict is known but the session is not; a shell must
    /// branch on presence rather than link to nowhere.
    SessionInUse {
        session_id: Option<Uuid>,
        message: String,
        /// `error.reason` (amendment 53): which Steam-family session holds the home. `None` when
        /// absent or not recognised — including when the holder is already `stopping`.
        reason: Option<HomeInUseReason>,
    },
    /// A `503` launch refusal: `no_host_available`, `capacity_exhausted` or `host_not_ready`,
    /// refined by `error.reason`. See [`crate::launch_outcome`] for the rule each one gets.
    NoHost {
        /// The server's `Retry-After` hint in whole seconds, when it sent one (POL-19).
        retry_after_secs: Option<u64>,
        /// Which refusal this was.
        refusal: LaunchRefusal,
        /// The server's own `error.message`, shown in preference to the client's wording.
        message: Option<String>,
    },
    /// The server has no such session (`404`). Releasing a session it has already forgotten is
    /// the outcome the release wanted, so this is success on the teardown path.
    SessionGone,
    /// `409 session_not_reconnectable`: the session has ended or is ending, so the server will
    /// mint no new signaling token for it (`control-api.md` §signaling-token, "IS fatal"). A
    /// re-attach stops here instead of retrying.
    SessionNotReconnectable,
    QuotaExceeded,
    /// This device has no key to address a capability report with (the vault could not be read,
    /// and ACC-127 forbids inventing one). Not a user-facing failure: the policy skips the
    /// advisory report quietly and re-posts once a key exists (ACC-140).
    NoDeviceKey,
    Other {
        /// For the person at the screen. It can be a transport's or the server's own text.
        message: String,
        retryable: bool,
        retry_after_secs: Option<u64>,
        /// Why, with nothing of `message` in it ([`ControlFailure::cause`]).
        cause: RequestCause,
    },
}

impl ControlFailure {
    /// A generic retryable/non-retryable failure with no server backoff hint, and no cause that a
    /// request had.
    pub fn other(message: impl Into<String>, retryable: bool) -> ControlFailure {
        ControlFailure::Other {
            message: message.into(),
            retryable,
            retry_after_secs: None,
            cause: RequestCause::Unspecified,
        }
    }

    /// Why the request failed, as a value: what a record that leaves the device may say of it.
    pub fn cause(&self) -> RequestCause {
        match self {
            // The one refusal of this kind that is this client's own, before any request.
            ControlFailure::HttpsRequired { message }
                if message == crate::control::PLAINTEXT_CREDENTIALS_REFUSED =>
            {
                RequestCause::PlainHttp
            }
            ControlFailure::HttpsRequired { .. } => RequestCause::Status(403),
            ControlFailure::Incompatible { .. } => RequestCause::Status(426),
            ControlFailure::SessionInUse { .. }
            | ControlFailure::SessionNotReconnectable
            | ControlFailure::QuotaExceeded => RequestCause::Status(409),
            ControlFailure::NoHost { .. } => RequestCause::Status(503),
            ControlFailure::SessionGone => RequestCause::Status(404),
            // Refused by the server, or nobody was signed in to ask: the kind says both.
            ControlFailure::Authentication | ControlFailure::NoDeviceKey => {
                RequestCause::Unspecified
            }
            ControlFailure::Other { cause, .. } => *cause,
        }
    }

    /// The server's requested backoff in whole seconds, when it supplied one.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            ControlFailure::NoHost {
                retry_after_secs, ..
            }
            | ControlFailure::Other {
                retry_after_secs, ..
            } => *retry_after_secs,
            _ => None,
        }
    }
}

impl fmt::Display for ControlFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication => f.write_str("authentication failed"),
            Self::HttpsRequired { message }
            | Self::Incompatible { message, .. }
            | Self::SessionInUse { message, .. }
            | Self::Other { message, .. } => f.write_str(message),
            Self::NoHost {
                message: Some(message),
                ..
            } => f.write_str(message),
            Self::NoHost { .. } => f.write_str("no compatible Quasar host is available"),
            Self::QuotaExceeded => f.write_str("session quota exceeded"),
            Self::NoDeviceKey => f.write_str("no device key is available on this device"),
            Self::SessionGone => f.write_str("the server has no such session"),
            Self::SessionNotReconnectable => {
                f.write_str("the session has ended and can no longer be reconnected")
            }
        }
    }
}

/// Domain-oriented control port. The production adapter below wraps generated OpenAPI models;
/// deterministic tests provide an in-memory implementation.
pub trait ControlPlane: Send {
    fn sign_in(&mut self, email: &str, password: &str) -> Result<SignInResult, ControlFailure>;
    /// Adopt a token minted in an earlier run and confirm it against the server, returning the
    /// same account facts a fresh sign-in would.
    ///
    /// A token that the server no longer accepts ([`ControlFailure::Authentication`]) must leave
    /// the adapter without it, so the next call is not made with a credential already known to
    /// be dead, and [`ControlPlane::session_token`] then returns `None`. Any other failure (no
    /// answer, a server error) says nothing about the token: the adapter keeps it, so a shell
    /// that persists `session_token` keeps it too. The player's state is `Failed` (not signed in)
    /// either way.
    fn restore_session(
        &mut self,
        access_token: &str,
        expires_at_unix_ms: Option<i64>,
    ) -> Result<SignInResult, ControlFailure>;
    /// The token currently in use, for the shell to persist. `None` when signed out.
    fn session_token(&self) -> Option<SessionToken>;
    /// Revoke the held token on the server, then forget it. Afterwards the adapter holds no
    /// token and [`ControlPlane::session_token`] returns `None`, whether or not the revoke was
    /// delivered; the error only reports that the server may still accept it.
    fn sign_out(&mut self) -> Result<(), SignOutFailure>;
    /// `POST /v1/me/devices` — the native capability probe native profile lift resolves against.
    fn report_capabilities(&mut self, capabilities: &Capabilities) -> Result<(), ControlFailure>;
    fn load_library(&mut self) -> Result<Vec<LibraryItem>, ControlFailure>;
    /// `PUT`/`DELETE /v1/me/favourites/{app_id}` — set or clear the caller's favourite mark.
    fn set_favourite(&mut self, app_id: Uuid, favourite: bool) -> Result<(), ControlFailure>;
    /// `GET /v1/me/highlights` — the server-ranked featured rail.
    fn load_highlights(&mut self) -> Result<Vec<HighlightItem>, ControlFailure>;
    fn load_profiles(&mut self) -> Result<Vec<ProfileOption>, ControlFailure>;
    /// `GET /v1/me/profiles?app_id=` — the profiles `app_id` offers, eligibility included. The
    /// filter is a convenience, not the gate (`POST /v1/sessions` enforces the allow-list), so an
    /// adapter that cannot narrow serves the whole list.
    fn load_app_profiles(&mut self, app_id: Uuid) -> Result<Vec<ProfileOption>, ControlFailure> {
        let _ = app_id;
        self.load_profiles()
    }
    /// [`Self::load_app_profiles`] with the answer's `confidence`. An adapter that cannot say
    /// leaves it `None`.
    fn load_app_menu(&mut self, app_id: Uuid) -> Result<ProfileMenu, ControlFailure> {
        self.load_app_profiles(app_id).map(|profiles| ProfileMenu {
            profiles,
            network_measured: None,
        })
    }
    /// `GET /v1/sessions` — the account's own sessions, newest first.
    fn list_sessions(&mut self) -> Result<Vec<SessionRecord>, ControlFailure>;
    /// `POST /v1/sessions`. `cancel` is polled by adapters that can abort a request in flight; a
    /// blocking adapter may ignore it, and policy still honours it once the call returns.
    fn launch(
        &mut self,
        intent: &LaunchIntent,
        cancel: &CancellationToken,
    ) -> Result<LaunchResult, ControlFailure>;
    fn session(&mut self, session_id: Uuid) -> Result<SessionRecord, ControlFailure>;
    /// `POST /v1/sessions/{id}/swap` — change the running app with no renegotiation.
    fn swap_app(&mut self, session_id: Uuid, app_id: Uuid) -> Result<(), ControlFailure>;
    fn mint_signaling(&mut self, session_id: Uuid) -> Result<SignalingCoordinates, ControlFailure>;
    /// Post a **batch** of telemetry samples. Chunking to the contract's per-request cap is the
    /// adapter's job; batching at all is policy's (POL-24).
    fn report_health(
        &mut self,
        session_id: Uuid,
        samples: &[HealthSample],
    ) -> Result<(), ControlFailure>;
    /// `POST /v1/sessions/{id}/trace/clock` -- the client-to-host clock-offset estimate from the
    /// input channel's ping/pong (ACC-45). Default: accepted and dropped, for adapters that do
    /// not carry a trace endpoint.
    fn report_clock_offset(
        &mut self,
        _session_id: Uuid,
        _client_offset_ms: f64,
        _uncertainty_ms: f64,
    ) -> Result<(), ControlFailure> {
        Ok(())
    }
    /// `POST /v1/sessions/{id}/trace/events` -- a batch of client trace events
    /// ([`crate::trace_events`]). Chunking to the contract's bounds is the adapter's job. Default:
    /// accepted and dropped, for adapters that do not carry a trace endpoint.
    fn report_trace_events(
        &mut self,
        _session_id: Uuid,
        _events: &[crate::trace_events::TraceEvent],
    ) -> Result<(), ControlFailure> {
        Ok(())
    }
    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure>;
    /// Bound each request this adapter makes from now on to `limit`, or lift the bound with
    /// `None`. A release made on a deadline ([`Player::release_within`]) sets it around its
    /// `DELETE`, so one request cannot outlast the time left. Defaulted to "no bound", for an
    /// adapter whose requests have no timeout to shorten.
    fn set_request_limit(&mut self, _limit: Option<Duration>) {}
    /// [`LaunchPolicy::server_driven_wait`], told once when the player is built. Defaulted to
    /// "nothing to change", for an adapter that reads no gate.
    fn set_server_driven_wait(&mut self, _on: bool) {}
    /// Whether the server is known to honour a launch's idempotency key (amendment 120): read
    /// from `GET /v1/me` under the token held now. Until it has been read the answer is no.
    fn launch_idempotency(&self) -> bool {
        false
    }
    /// [`Self::stop`], also handing back the session the `DELETE`'s `202` body carries, when it
    /// carried one (`control-api.md`: "`202` with the current session body"). Policy releases
    /// through this one, so a host-ended session can take its end reason from that body
    /// (ACC-144). Defaulted to "no body" so an adapter with nothing to decode need not care.
    fn stop_returning_record(
        &mut self,
        session_id: Uuid,
    ) -> Result<Option<SessionRecord>, ControlFailure> {
        self.stop(session_id).map(|()| None)
    }
    /// Replace the decision on whether sign-in, registration and password change may be sent
    /// (amendment 50, ACC-128), recomputed from the shell's stored server address.
    ///
    /// Required rather than defaulted: a default no-op would let an adapter keep a stale
    /// decision after the shell changed it, which is the failure this method exists to close.
    /// An adapter that sends no credential routes over a URL it does not own may ignore it.
    fn set_credential_transport(&mut self, transport: crate::control::CredentialTransport);

    // --- account, preferences and display (P06-097) -----------------------------------------
    //
    // Defaulted so an adapter that serves no account pages (a test double, a harness) need not
    // spell them out; each default refuses with a non-retryable failure that names the route.

    /// `GET /v1/me`.
    fn load_account_profile(&mut self) -> Result<UserProfile, ControlFailure> {
        Err(unsupported_route("GET /v1/me"))
    }
    /// `POST /v1/me/password`. On success every token is revoked and the adapter is signed out.
    fn change_password(
        &mut self,
        _current_password: &str,
        _new_password: &str,
    ) -> Result<(), PasswordChangeError> {
        Err(PasswordChangeError::Failed(unsupported_route(
            "POST /v1/me/password",
        )))
    }
    /// `GET /v1/me/devices`.
    fn list_devices(&mut self) -> Result<Vec<DeviceRecord>, ControlFailure> {
        Err(unsupported_route("GET /v1/me/devices"))
    }
    /// `PATCH /v1/me/devices/{id}` with a new name.
    fn rename_device(
        &mut self,
        _device_id: Uuid,
        _name: &str,
    ) -> Result<DeviceRecord, ControlFailure> {
        Err(unsupported_route("PATCH /v1/me/devices/{id}"))
    }
    /// `PATCH /v1/me/devices/{id}` with `trusted`.
    fn set_device_trusted(
        &mut self,
        _device_id: Uuid,
        _trusted: bool,
    ) -> Result<DeviceRecord, ControlFailure> {
        Err(unsupported_route("PATCH /v1/me/devices/{id}"))
    }
    /// `DELETE /v1/me/devices/{id}`.
    fn revoke_device(&mut self, _device_id: Uuid) -> Result<(), ControlFailure> {
        Err(unsupported_route("DELETE /v1/me/devices/{id}"))
    }
    /// `GET /v1/me/ui-preferences`.
    fn load_ui_preferences(&mut self) -> Result<UiPreferences, ControlFailure> {
        Err(unsupported_route("GET /v1/me/ui-preferences"))
    }
    /// `PATCH /v1/me/ui-preferences`; `patch` holds only the fields to send.
    fn update_ui_preferences(
        &mut self,
        _patch: &UiPreferences,
    ) -> Result<UiPreferences, ControlFailure> {
        Err(unsupported_route("PATCH /v1/me/ui-preferences"))
    }
    /// `GET /v1/me/region-input`.
    fn load_region_input(&mut self) -> Result<RegionInput, ControlFailure> {
        Err(unsupported_route("GET /v1/me/region-input"))
    }
    /// `PATCH /v1/me/region-input`.
    fn update_region_input(
        &mut self,
        _patch: &RegionInputPatch,
    ) -> Result<RegionInput, ControlFailure> {
        Err(unsupported_route("PATCH /v1/me/region-input"))
    }
    /// `GET /v1/settings/descriptor` (amendment 109), as raw JSON for the player to read
    /// leniently. `Ok(None)` is the older server's `404`: it describes nothing.
    fn load_settings_descriptor(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        Err(unsupported_route("GET /v1/settings/descriptor"))
    }
    /// `GET /v1/me/home` (amendment 101), as raw JSON for the player to read leniently.
    /// `Ok(None)` is the older server's `404`: render the client's built-in Home.
    fn load_home_layout(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        Err(unsupported_route("GET /v1/me/home"))
    }
    /// `GET /v1/me/profile-preferences`.
    fn load_profile_preferences(&mut self) -> Result<ProfilePreferences, ControlFailure> {
        Err(unsupported_route("GET /v1/me/profile-preferences"))
    }
    /// `PATCH /v1/me/profile-preferences`.
    fn update_profile_preferences(
        &mut self,
        _patch: &ProfilePreferencesPatch,
    ) -> Result<ProfilePreferences, ControlFailure> {
        Err(unsupported_route("PATCH /v1/me/profile-preferences"))
    }
    /// `GET /v1/me/play-history`.
    fn load_play_history(&mut self) -> Result<Vec<PlayHistoryEntry>, ControlFailure> {
        Err(unsupported_route("GET /v1/me/play-history"))
    }
    /// `GET /v1/me/storage`.
    fn load_storage(&mut self) -> Result<Vec<StorageItem>, ControlFailure> {
        Err(unsupported_route("GET /v1/me/storage"))
    }
    /// One page of `GET /v1/sessions`, every state included; `cursor` is the previous page's.
    fn session_history(&mut self, _cursor: Option<&str>) -> Result<SessionHistory, ControlFailure> {
        Err(unsupported_route("GET /v1/sessions"))
    }
    /// `PUT /v1/me/steam-warm`.
    fn keep_steam_warm(&mut self) -> Result<(), ControlFailure> {
        Err(unsupported_route("PUT /v1/me/steam-warm"))
    }
    /// `PATCH /v1/sessions/{id}/display`; returns the session as the server now describes it.
    fn update_session_display(
        &mut self,
        _session_id: Uuid,
        _update: &DisplayUpdate,
    ) -> Result<SessionRecord, ControlFailure> {
        Err(unsupported_route("PATCH /v1/sessions/{id}/display"))
    }
    /// `GET /v1/sessions/{id}/verdict`, the owner's Verdict.
    fn load_session_verdict(
        &mut self,
        _session_id: Uuid,
    ) -> Result<SessionVerdict, ControlFailure> {
        Err(unsupported_route("GET /v1/sessions/{id}/verdict"))
    }
}

/// What a [`ControlPlane`] default answers for a route the adapter does not serve.
fn unsupported_route(route: &str) -> ControlFailure {
    ControlFailure::other(
        format!("this control adapter does not serve {route}"),
        false,
    )
}

/// Stream telemetry beyond what the health classifier itself reads. Every field is optional: an
/// engine reports what it can measure and omits the rest, and the server stores what arrives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamTelemetry {
    pub fps: Option<f64>,
    pub rtt_ms: Option<f64>,
    pub jitter_buffer_ms: Option<f64>,
    pub packets_lost: Option<i64>,
    pub frames_dropped: Option<i64>,
    pub bitrate_kbps: Option<i64>,
    pub present_interval_median_ms: Option<f64>,
    pub codec_mime_type: Option<String>,
    /// Present cadence beyond the median (`control-api.md` "Present cadence"): absent below five
    /// intervals, never zero.
    pub present_fps_median: Option<f64>,
    pub present_interval_max_ms: Option<f64>,
    pub present_beat_fraction: Option<f64>,
    pub present_long_frames: Option<i64>,
    pub present_n: Option<i64>,
    /// Cumulative audio dropouts (`audio_concealed_samples`, `audio_concealment_events`).
    pub audio_concealed_samples: Option<i64>,
    pub audio_concealment_events: Option<i64>,
    /// Freezes since the session began, for the `freeze_count` key. `None` falls back to the
    /// count in the sample's [`HealthInputs`] (what a shell-reported sample carries).
    pub freeze_count_total: Option<i64>,
    /// Set by the automatic reporter: the sample's `HealthInputs` sd/p95 feed the classifier
    /// only, and the wire's `present_interval_sd_ms` / `present_interval_p95_ms` come from the
    /// two fields below (absent below five intervals). A shell-reported sample leaves this
    /// `false` and its inputs are posted, unless `present_n` says fewer than five intervals.
    pub classifier_only_present: bool,
    pub present_interval_sd_ms: Option<f64>,
    pub present_interval_p95_ms: Option<f64>,
    /// The receive buffer's target the sample was measured under (`playout_target_ms`): a
    /// setting, not a measurement.
    pub playout_target_ms: Option<f64>,
    /// The display's refresh rate, as the shell reported it (`display_refresh_hz`).
    pub display_refresh_hz: Option<f64>,
}

/// What only the shell knows about where the video is shown, for telemetry: whether it is hidden
/// (the window covered, minimized, on another Space, the display asleep) and the display's
/// refresh rate. [`PlayerAction::SetPresentationContext`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PresentationContext {
    pub hidden: bool,
    pub display_refresh_hz: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HealthSample {
    pub observed_at_unix_ms: i64,
    pub inputs: HealthInputs,
    pub telemetry: StreamTelemetry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSession {
    pub session_id: Uuid,
    pub signaling: SignalingCoordinates,
    pub stream: StreamDescription,
    /// Whether `signaling` is replacement coordinates minted for an already-launched session
    /// (`POST /v1/sessions/{id}/signaling-token`, CONNECT-SPEC step 8) rather than the
    /// coordinates a fresh launch's `POST /v1/sessions` response carried (step 7).
    ///
    /// This is provenance of the *coordinates*, not of the engine process: a cold-process resume
    /// (`ReattachTo` on a process that never attached this session before) still mints
    /// replacement coordinates and must still send the socket-open `restart_ice` hint step 8
    /// requires, even though the engine has never attached and therefore issues
    /// [`CandidateCommand::Attach`] rather than [`CandidateCommand::Reattach`]. Deriving this from
    /// "has this process attached before" instead of from where the coordinates came from is
    /// exactly the bug this field exists to prevent: it silently drops the open-time hint on a
    /// cold-process resume, which the host never answers because it is not the replacement
    /// signaling the server told it to expect a nudge for.
    pub reattach: bool,
    /// The session's WebTransport coordinates when it was planned onto WebTransport and this
    /// build plays it (OF2-P). The engine connects there first and falls back to `signaling` on
    /// its own (`control-api.md` §Transport fallback). `None`: WebRTC, as always.
    pub webtransport: Option<WebTransportCoordinates>,
    /// The video codecs this device offered to decode when the session was attached: what its
    /// capability report claimed, or the protocol's H.264 floor when this run has reported
    /// nothing. The engine negotiates, parses and decodes nothing outside it, on either
    /// transport and for every offer of the session.
    pub advertised_codecs: crate::advertised_codecs::AdvertisedCodecs,
    /// The person turned "Use relays over TCP" off ([`PlayerAction::SetTcpRelays`]): this session
    /// uses relays over UDP only, whatever the server names.
    pub udp_relays_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFailure(pub String);

impl From<CandidateFailure> for MediaFailure {
    fn from(failure: CandidateFailure) -> Self {
        MediaFailure(failure.to_string())
    }
}

/// The input hot path, deliberately **outside** the policy lock.
///
/// [`Player::dispatch`] holds `&mut Player` across control-plane calls, and those calls block on
/// real HTTP. Routing input through the same lock meant every mouse sample queued behind an
/// in-flight launch — a multi-second stall on the one path that must never stall (P92-1). The
/// engine handle, the held-input set, and the "are we playing" flag therefore live behind their
/// own locks, shared with the `Player` rather than owned by it. An input send waits at most for
/// one `execute` call, never for a network round trip.
///
/// Lock order is always held, then capture, then media; nothing takes them the other way
/// round. `flow` is a leaf: taken last, under either of the first two, and never held while
/// another is taken.
pub struct InputSink {
    media: Arc<Mutex<Box<dyn MediaCandidate>>>,
    held: Arc<Mutex<HeldInput>>,
    playing: Arc<AtomicBool>,
    /// Shared with [`CaptureSink`]. See [`InputSink::send`] for the gate this drives. Derived
    /// from `capture`, and written only under its lock, so the hot path reads one atomic rather
    /// than taking a mutex per sample.
    capture_active: Arc<AtomicBool>,
    /// The capture lifecycle (P06-040). See [`InputSink::capture`].
    capture: Arc<Mutex<CapturePolicy>>,
    /// A release burst that a capture event could not finish. The policy turns it into a
    /// problem on its next dispatch: the capture path runs outside the policy lock and cannot
    /// set one itself.
    release_failure: Arc<Mutex<Option<MediaFailure>>>,
    /// Core's input gate as a shell's router reads it ([`InputSink::flow`]). Written with
    /// `playing`, under the capture lock; its release count under `held`.
    flow: Arc<Mutex<InputFlow>>,
}

impl InputSink {
    /// Send one input event.
    ///
    /// Input arriving outside playback is dropped silently: a mouse move before the stream is up
    /// is normal, not an error.
    ///
    /// Keyboard and mouse events are **additionally** dropped whenever capture is not active
    /// (`capture_active`, set by the shell through [`CaptureSink::set_active`] — mirrors
    /// `InputCapture.isCaptured` on the macOS shell). This is the authoritative gate: the shell
    /// stops installing its own event monitors on release too, but a stray shell code path that
    /// still calls `send_input` cannot bypass it, because the drop happens here regardless of
    /// what the caller believed. Gamepad events are exempt — pad forwarding follows its own
    /// frontmost/visible policy, independent of pointer-lock capture (`GamepadCapture`'s doc
    /// comment on the macOS shell). So is the release of a press the host still holds
    /// ([`HeldInput::releases_a_held_press`]): a release burst that failed leaves the key down on
    /// the host after capture has gone, and its physical key-up is then the one event that can
    /// lift it. A release is sent if and only if the host holds the press.
    ///
    /// The gate check, the held-set update and the transmit all happen under the `held` lock.
    /// [`InputSink::capture`] closes the gate and sends its release burst under the same lock, so
    /// a key-down that raced a release either goes out before the burst (and is released by it)
    /// or sees the closed gate and is dropped. It can never land on the host after its key-up.
    ///
    /// The record changes only once the event is on the wire, the same rule as the release burst
    /// ([`InputSink::release_locked`]): a release that failed to go out leaves its press held, so
    /// the next burst or key-up still lifts it; a press that failed is not recorded as held; a pad
    /// state that failed does not become the state the host has.
    pub fn send(&self, event: &InputEvent) -> Result<(), MediaFailure> {
        let mut held = lock(&self.held);
        if !self.playing.load(Ordering::SeqCst) {
            return Ok(());
        }
        let is_gamepad = matches!(event, InputEvent::Gamepad { .. });
        if !is_gamepad
            && !self.capture_active.load(Ordering::SeqCst)
            && !held.releases_a_held_press(event)
        {
            return Ok(());
        }
        self.transmit(event)?;
        held.observe(event);
        Ok(())
    }

    fn transmit(&self, event: &InputEvent) -> Result<(), MediaFailure> {
        let payload = serde_json::to_vec(event).map_err(|error| MediaFailure(error.to_string()))?;
        lock(&self.media)
            .execute(CandidateCommand::SendInput(payload))
            .map_err(MediaFailure::from)
    }

    /// Apply one capture event and act on the outcome (P06-040).
    ///
    /// The forwarding gate follows the new state at once. When the outcome says so, and a
    /// stream is live, everything the host still believes is held is released before this
    /// returns: a key-up for every held key and button and a zeroed `gp` for each pad.
    ///
    /// Ordering against [`InputSink::send`] on another thread: when the event releases, the `held`
    /// lock is taken first and kept across the gate flip and the burst, and `send` checks the gate
    /// and transmits under the same lock. A racing key-down therefore lands entirely before the
    /// burst or not at all. An event that releases nothing never takes `held` (see below).
    /// `playing` is read under the capture lock, which is where [`Player`] ends playback too, so
    /// an engage cannot reopen the gate after playback has ended.
    ///
    /// Outside playback nothing is sent: every exit from playback already released what was
    /// held, and a second burst into a torn-down engine would only produce a spurious problem.
    ///
    /// Not through the policy lock, for the same reason as [`InputSink::send`]: a shell calls
    /// this from its UI thread on a click or a keystroke, and it must not wait on a network
    /// round trip.
    pub fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        // Fast path: an event that sends no release burst (an engage, an Escape the game keeps,
        // a release chord while already released) flips the gate under the capture lock alone.
        // It must not wait on `held`: a sender can hold that across a media call, which during a
        // teardown can take seconds, and this runs on the UI thread for a click or a keystroke.
        // Opening the gate needs no ordering against senders; only a release burst does.
        {
            let mut policy = lock(&self.capture);
            let playing = self.playing.load(Ordering::SeqCst);
            let mut next = policy.clone();
            let outcome = next.handle(event, playing);
            if !(outcome.release_held && playing) {
                *policy = next;
                self.capture_active.store(
                    outcome.state.forwards_keyboard_and_mouse(),
                    Ordering::SeqCst,
                );
                return outcome;
            }
        }
        // Release path. Lock order: held, then capture, then media. Nothing takes them the other
        // way round. The event is applied afresh here: the state may have moved since the peek.
        let mut held = lock(&self.held);
        let (outcome, playing) = {
            let mut policy = lock(&self.capture);
            let playing = self.playing.load(Ordering::SeqCst);
            let outcome = policy.handle(event, playing);
            self.capture_active.store(
                outcome.state.forwards_keyboard_and_mouse(),
                Ordering::SeqCst,
            );
            (outcome, playing)
        };
        if outcome.release_held && playing {
            if let Err(failure) = self.release_locked(&mut held) {
                *lock(&self.release_failure) = Some(failure);
            }
        }
        outcome
    }

    /// The current capture state.
    pub fn capture_state(&self) -> CaptureState {
        lock(&self.capture).state()
    }

    /// Core's input gate: whether input is forwarded at all (playback, or a signaling-only
    /// recovery while the picture keeps moving), for which session, and how many release bursts
    /// have run. The one definition of "playback started" a shell's router uses.
    pub fn flow(&self) -> InputFlow {
        *lock(&self.flow)
    }

    /// Read the one record of what the host holds. Takes the `held` lock, like [`Self::send`].
    ///
    /// `read` runs **under** that lock, which is not reentrant: it must not call [`Self::send`],
    /// [`Self::capture`], or anything else that takes `held`, or the thread deadlocks on itself.
    /// Copy out what is needed and act after it returns.
    pub fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        read(&lock(&self.held))
    }

    /// Send an up event for everything the host still believes is held.
    fn release_held(&self) -> Result<(), MediaFailure> {
        let mut held = lock(&self.held);
        self.release_locked(&mut held)
    }

    /// The release burst, sent under the caller's `held` lock.
    ///
    /// Each entry is forgotten only once its release is actually on the wire, so a burst that
    /// fails part-way leaves the rest held and retryable rather than silently abandoning them.
    ///
    /// A failure is reported only when something **engaged** is still held afterwards: a key, a
    /// button, or a pad whose last state was off rest. Zeroing an idle pad is a courtesy; when it
    /// cannot be sent (an engine already detached on an exit path, say) nothing is stuck on the
    /// host, and raising "held keys could not be released" for it would be untrue and would hold
    /// the problem slot against the reason the session actually ended.
    fn release_locked(&self, held: &mut HeldInput) -> Result<(), MediaFailure> {
        if held.is_empty() {
            return Ok(());
        }
        // Counted before the sends: from here the host's copy of every pad is, or is about to
        // be, the zero state, and a router must wait for each pad to come back to rest.
        lock(&self.flow).releases += 1;
        for event in held.release_burst() {
            if let Err(failure) = self.transmit(&event) {
                return if held.held_count() > 0 {
                    Err(failure)
                } else {
                    Ok(())
                };
            }
            held.forget(&event);
        }
        Ok(())
    }
}

/// Whether the host session a held record describes (`held`) can still be told anything by this
/// process, given the current session.
///
/// - The current session itself, in any phase: live or recovering, it is the host input goes to;
///   ended here, the server may still run it and a reattach to the same id keeps the record
///   ([`HeldInput::begin_session`]), so its key-ups still reach it.
/// - A launch still in flight with no id yet: it may learn `held`'s id, which keeps the record, or
///   another, which drops it.
/// - Nothing else: no session (signed out), a launch that ended without an id, or a different
///   session.
fn held_host_attachable(current: Option<&ActiveSession>, held: Option<Uuid>) -> bool {
    current.is_some_and(|session| match session.id {
        Some(id) => held == Some(id),
        None => !session.phase.is_terminal(),
    })
}

fn held_release_message(failure: &MediaFailure) -> String {
    format!(
        "some held keys could not be released on the host: {}",
        failure.0
    )
}

/// The shell's [`crate::input_capture::InputRouter`] sends through the same gates as every other
/// input path.
impl crate::input_capture::InputTarget for InputSink {
    fn send(&self, event: &InputEvent) -> Result<(), String> {
        InputSink::send(self, event).map_err(|failure| failure.0)
    }

    fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        InputSink::capture(self, event)
    }

    fn capture_state(&self) -> CaptureState {
        InputSink::capture_state(self)
    }

    fn flow(&self) -> InputFlow {
        InputSink::flow(self)
    }

    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        InputSink::with_held(self, read)
    }
}

/// The capture-state path, deliberately **outside** the policy lock (see [`Player::capture_sink`]).
///
/// Owns the capture lifecycle (P06-040): a shell reports [`CaptureEvent`]s through
/// [`CaptureSink::handle`] and renders the [`CaptureOutcome`]. [`InputSink::send`] drops
/// keyboard/mouse events whenever the state is [`CaptureState::Released`] — the authoritative
/// gate against a stray shell path forwarding input the operator can no longer see or intend.
/// Gamepad forwarding does not read the gate: it follows its own frontmost/visible policy, but
/// each pad is zeroed whenever capture is released.
pub struct CaptureSink {
    input: InputSink,
}

impl CaptureSink {
    /// Apply one capture event. See [`InputSink::capture`].
    pub fn handle(&self, event: CaptureEvent) -> CaptureOutcome {
        self.input.capture(event)
    }

    /// The current capture state.
    pub fn state(&self) -> CaptureState {
        self.input.capture_state()
    }

    /// The pre-P06-040 entry point: report a bare captured/released bit. Sets the state directly
    /// and never releases anything held — that was `PlayerAction::FocusLost`'s job on this path.
    /// Shells that report [`CaptureEvent`]s instead do not call this.
    pub fn set_active(&self, active: bool) {
        // No `held`: this path sends no release burst, so there is nothing to order a racing
        // `send` against, and it must not wait behind a sender stuck on a media call.
        let mut policy = lock(&self.input.capture);
        policy.set_active(active);
        self.input.capture_active.store(
            policy.state().forwards_keyboard_and_mouse(),
            Ordering::SeqCst,
        );
    }
}

/// The present-pacing path, deliberately **outside** the policy lock (see [`Player::present_sink`]).
///
/// It carries no state of its own: pacing is a property of the engine, and a tick means "the panel
/// is about to scan out", which is true regardless of what policy is doing.
pub struct PresentSink {
    media: Arc<Mutex<Box<dyn MediaCandidate>>>,
}

impl PresentSink {
    /// Turn display-synchronized presentation on or off. A shell enables it once its display link
    /// is proven to be firing, and disables it before tearing the link down.
    pub fn set_pacing(&self, enabled: bool) -> Result<(), MediaFailure> {
        lock(&self.media)
            .execute(CandidateCommand::SetPresentPacing(enabled))
            .map_err(MediaFailure::from)
    }

    /// Deliver one display refresh.
    pub fn tick(&self) -> Result<(), MediaFailure> {
        lock(&self.media)
            .execute(CandidateCommand::PresentTick)
            .map_err(MediaFailure::from)
    }

    /// Tell the engine its presentation surface changed shape or identity (NCR-13): a fullscreen
    /// toggle, a `viewDidChangeBackingProperties` (display change), or any other layer rebind.
    /// Outside the policy lock for the same reason `set_pacing`/`tick` are — a shell rebinding its
    /// layer must never be made to wait on a control-plane call in flight.
    pub fn reconfigure_surface(
        &self,
        width_px: u32,
        height_px: u32,
        generation: u64,
    ) -> Result<(), MediaFailure> {
        lock(&self.media)
            .execute(CandidateCommand::ReconfigureSurface {
                width_px,
                height_px,
                generation,
            })
            .map_err(MediaFailure::from)
    }
}

/// Take a lock without ever panicking on a poisoned one.
///
/// A poison here means some other call panicked mid-update. The state behind these locks is
/// re-derived on the next dispatch (the phase flag) or is a set whose worst case is a redundant
/// release event, so recovering the inner value is strictly better than turning one panic into a
/// dead player.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The deep player module. Native shells own one instance, call [`Player::dispatch`] for semantic
/// actions and [`Player::send_input`] on the input hot path.
pub struct Player {
    state: PlayerState,
    control: Box<dyn ControlPlane>,
    /// Shared with [`InputSink`] so the input path never waits on the policy lock (P92-1).
    media: Arc<Mutex<Box<dyn MediaCandidate>>>,
    runtime: CandidateRuntime,
    cancel: CancellationToken,

    /// `configure` has been accepted by the candidate.
    media_configured: bool,
    /// An `Attach` has been issued and not yet stopped — i.e. the engine holds resources.
    media_started: bool,
    /// The shell asked for the host's sound to be held ([`PlayerAction::HoldStreamAudio`]):
    /// applied to every engine attached while it lasts.
    hold_stream_audio: bool,
    /// What the attached engine last accepted (`None`: nothing accepted since it attached, or a
    /// refusal). Anything but the wanted value is applied again on the next heartbeat, so a
    /// refused release can never leave the sound silent.
    stream_audio_applied: Option<bool>,
    /// The engine is attached to a live session (cleared by any drop).
    media_attached: bool,
    /// The engine has reported a presentable stream.
    media_ready: bool,
    /// The attachment is ready (`media_ready`) but video stopped on it and has shown no frame
    /// since, so nothing short of a frame returns the session to `Playing`: not ICE reconnecting
    /// (`Recovered { peer: Video }`, #151), not `Reattached`, not a `Running` poll. Set by a
    /// video `Interrupted` or `RecoveryAttempt` on a playing session and by the `Playing` stall
    /// clock. Cleared once a video frame arrives (a decoded/presented frame metric or
    /// `FirstFrame`) or the attachment resets/re-attaches (an in-place re-attach keeps
    /// `video_owes_frame` set so video is not treated as kept, #159).
    awaiting_video_after_recovery: bool,
    /// Video stopped on a session that has played and has not yet shown a frame since (#159).
    ///
    /// Survives an in-place signaling re-attach and ICE recovery events (`Recovered`,
    /// `PeerConnected`) so `reattach_mode` still requests a video offer and `Reattached` alone
    /// cannot claim `video_kept` until a frame lands. Set wherever the picture is not back when
    /// video stops: playing, in an in-place episode's backoff, and after a re-attach was sent
    /// (#172). Cleared only on `FirstFrame`, on fresh per-frame video metrics once ICE recovery
    /// is no longer in flight, or on a full-drop / rebuild / reset / teardown path.
    video_owes_frame: bool,
    /// The clocks that bound a played session without video (#172, #159): `Playing` with the
    /// video peer unheard, and a wait for a frame outside `Playing`. See [`stall_watch`].
    stall_watch: StallWatch,
    /// What the engine reported since [`Self::advance_stall_watch`] last ran: a
    /// `VideoPeerHeard` sample, and a video frame (a frame metric or an accepted `FirstFrame`).
    stall_heard_seen: bool,
    stall_frame_seen: bool,
    /// The measurement clock when video last stopped (a video `Interrupted` or
    /// `RecoveryAttempt`, a `Playing` stall, a full drop): a frame observed at or before it is
    /// from before the stop and proves nothing about the video since (#159 item 4). In the
    /// drain that delivers the stop every frame is that old, so none of them pays the debt.
    video_frame_fence_ns: u64,
    /// The engine was attached on peer connections that have shown nothing yet (the first
    /// attach, or a rebuild): until its `FirstFrame`, frame and `VideoPeerHeard` samples may
    /// still be the replaced run's and are no evidence about this one.
    attach_unproven: bool,
    /// The replacement socket of the in-place attempt in flight is confirmed open
    /// (`SignalingOpened` or `Reattached`). With it, playing again closes the episode; without
    /// it the episode stays open and only its budget is put down (`play_on_frames`).
    replacement_socket_open: bool,
    /// Whether fresh frames have kept arriving, for a video recovery the engine never reports
    /// complete ([`stall_watch::FrameFlow`]).
    frame_flow: FrameFlow,
    /// Which budget bounds the re-attach being retried, and when it ends: the one place that
    /// answers it ([`RecoveryBudget::applies`]). It holds the clocks of a stall recovery (a
    /// rung's own re-attach, the failures after a rung) and of the open in-place episode, and
    /// whether a rung's re-attach is pending or parked.
    recovery: RecoveryBudget,
    /// The monotonic time the last heartbeat (`synchronize`) started at, to tell time policy
    /// did not observe.
    last_heartbeat_ms: Option<u64>,
    /// How long the dispatches since that heartbeat started took, that heartbeat included, less
    /// what a request slept through: policy's own time ([`Self::observe_gap`]).
    own_time_ms: u64,
    /// When the dispatch under way started, on the runtime's clock.
    dispatch_started_ns: Option<u64>,
    /// How much of the dispatch under way was a request beyond its own timeout.
    slept_in_request_ms: u64,
    /// The attach in force was commanded on new peer connections (a first attach or a
    /// rebuild): a report that it was served on the old ones cannot be about it.
    attach_must_be_new: bool,
    /// The engine was attached afresh (`Attach`, not `Reattach`) on a session that has played:
    /// the first attach to the host a failover moved it to. Until it shows a frame it is a
    /// launch on that host, not a stream that stopped, and the frame deadline does not run
    /// over it: the engine's own first-frame handling and the re-attach budget bound it.
    fresh_attach_unframed: bool,
    /// The attach in force has not played yet, so the engine's `AttachServed` for it is still
    /// expected. Once it has, a late or repeated report says nothing about it.
    attach_report_due: bool,
    /// The older server's reveal gate and its clock (`legacy_lifecycle`); idle for a server with
    /// typed lifecycle fields.
    legacy_reveal: LegacyReveal,
    /// The session id and `revision` of the last typed record applied: a record with a lower
    /// revision for the same session is stale and dropped (amendment 108).
    held_revision: Option<(Uuid, u64)>,
    decoded_codec_mime_type: Option<String>,
    decoded_h264_profile: Option<String>,
    current_stream_profile_id: Option<String>,
    profile_certifications: BTreeMap<String, ProfileCertification>,
    certifications_dirty: bool,
    /// The skipped-report notice for a missing device key has been logged (ACC-140).
    capability_skip_logged: bool,
    /// The last capability report this device holds, and the monotonic reading when it was
    /// posted (`None` when it came from the shell's cache, so its age is unknown). A launch
    /// re-posts it once it is older than [`CAPABILITY_REPORT_MAX_AGE_MS`] (P06-018).
    last_report: Option<(Capabilities, Option<u64>)>,
    /// A report this run holds that the server has not stored from this run: its POST failed or
    /// had no address, or it came from the shell's cache (posted by an earlier run, perhaps an
    /// older build without the WebTransport claims). The server answers the launch options from
    /// the stored report, so loading them posts this first ([`Self::ensure_report_stored`]).
    unstored_report: Option<Capabilities>,
    /// The monotonic reading of the last capability POST that did not store, so a failing
    /// server is not asked again on every page.
    report_failed_at_ms: Option<u64>,
    /// The server has stored a report this run posted.
    report_stored: bool,
    /// `unstored_report` came by [`PlayerAction::UpdateCapabilities`].
    update_owed: bool,
    /// The heartbeat posts it: the server has not given an answer yet that will not change.
    update_repeats: bool,
    /// Such a report was stored, and what was loaded before it was not loaded again yet.
    refetch_owed: bool,
    /// A report that came during a session. What it decodes counts from the end of the session
    /// ([`Self::set_decoders`]).
    held_decoders: Option<Capabilities>,
    /// The current recovery is an in-place signaling re-attach: the socket dropped while the peer
    /// connections were still carrying media, so the replacement socket keeps them and asks the
    /// host for nothing ([`ReattachMode::InPlace`]). Cleared by anything that says the media path
    /// itself needs help, which makes the next replacement socket request offers instead.
    signaling_only_recovery: bool,
    /// The engine's in-place ICE ladder ran out (`RecoveryExhausted`) and no re-attach has
    /// played since: its peer connections cannot be repaired, so the next replacement socket
    /// comes with new ones ([`ReattachMode::Rebuild`], `signaling.md` "PeerConnection loss",
    /// #49). Cleared when a re-attach plays (`Reattached`, `Recovered`) and per session.
    peer_connections_lost: bool,
    /// The engine has reported ICE trouble (`Interrupted`, `RecoveryAttempt`) and not yet that the
    /// media path recovered. Tracked apart from the phase because the session poll walks a
    /// `Reconnecting` session back to `Playing` while the engine is still restarting ICE. A
    /// socket lost now loses the restart requests with it, so its replacement must ask for offers
    /// (`signaling.md`: a client with a media recovery in flight SHOULD send `restart_ice` on the
    /// new socket). Per peer connection, so the replacement asks only for the peers still
    /// recovering. Indexed by [`peer_slot`].
    media_recovery_in_flight: [bool; 2],
    /// The in-place re-attach episodes since signaling was last stable, and how long the socket
    /// in force has been up ([`signaling_episodes`]).
    signaling: SignalingEpisodes,
    /// An in-place episode has started and its replacement socket has not come up yet. A socket
    /// loss while this is set is a retry inside the episode, not a new one.
    signaling_episode_open: bool,
    last_presentation_ns: Option<u64>,
    presentation_fresh_until_ms: u64,

    pending_signaling: Option<SignalingCoordinates>,
    /// Whether `pending_signaling` is replacement coordinates (CONNECT-SPEC step 8) rather than
    /// a fresh launch's (step 7). Set alongside `pending_signaling` by [`Self::note_signaling`]
    /// and read into [`MediaSession::reattach`] when an `Attach` is issued — kept as a plain
    /// `bool`, not folded into the `Option`, because it must survive `pending_signaling.take()`
    /// on the `MediaConfigured::Retryable` requeue path unchanged.
    pending_signaling_reattach: bool,
    /// The launch's WebTransport coordinates, for the first attach only (OF2-P).
    pending_webtransport: Option<WebTransportCoordinates>,
    stop_sent: bool,
    server_cleanup_pending: bool,
    cleanup_attempts: u8,

    /// Monotonic milestone before which no further reattach is attempted.
    next_attempt_at_ms: Option<u64>,
    /// The most recent signaling close code observed, kept for the life of the session (not
    /// cleared by [`Self::clear_recovery_budget`]).
    ///
    /// Recovery is silent while it is working -- a session that reconnects on the first attempt
    /// never surfaces a code to anyone. But when the bounded ladder in
    /// [`Self::schedule_next_attempt`] finally gives up, "media recovery exhausted its bounded
    /// retry budget" says nothing about *why* the transport kept dropping. Carrying the last
    /// code lets that failure name it (`... last close code 1006`), which is the one diagnostic
    /// signal an operator has for telling a flaky proxy from a host that quietly stopped closing
    /// cleanly.
    last_close_code: Option<CloseCode>,
    /// Armed by a host `bye` that arrives before the end reason is known (ACC-144).
    end_reason_wait: Option<EndReasonWait>,
    /// The most recent monotonic clock reading a caller supplied.
    now_monotonic_ms: u64,

    /// Shared with [`InputSink`]; see [`Player::input_sink`].
    held: Arc<Mutex<HeldInput>>,
    /// Mirrors `phase == Playing` so the input path can gate on it without the policy lock.
    playing: Arc<AtomicBool>,
    /// Shared with [`InputSink`]; see [`Player::capture_sink`]. `true` only while the shell's
    /// pointer-lock-equivalent capture is actually engaged — set/cleared by the shell through
    /// [`CaptureSink::set_active`], never by policy dispatch. Starts `false`: a shell that has not
    /// yet reported capture must not have its keyboard/mouse forwarded (accreleus/photon capture-
    /// release bug — Escape released capture but `InputCapture.handle` kept sending every event
    /// regardless, so the stream kept eating local mouse/keyboard input after release).
    capture_active: Arc<AtomicBool>,
    /// Shared with [`InputSink`] and [`CaptureSink`]: the capture lifecycle (P06-040).
    capture: Arc<Mutex<CapturePolicy>>,
    /// Shared with [`InputSink`]: a capture-path release burst that failed, waiting to be
    /// reported (see [`Player::report_capture_release_failure`]).
    capture_release_failure: Arc<Mutex<Option<MediaFailure>>>,
    /// Shared with [`InputSink`]: the input gate as a router reads it ([`InputSink::flow`]).
    input_flow: Arc<Mutex<InputFlow>>,
    pending_health: Vec<HealthSample>,
    /// Wall clock as of the last [`PlayerAction::Synchronize`] -- health samples need it for
    /// `ts_unix_ms`; `now_monotonic_ms` alone cannot produce a wall-clock timestamp.
    now_unix_ms: i64,
    /// Monotonic time of the last automatically-accumulated health sample (the 1 Hz throttle).
    last_health_sample_at_ms: Option<u64>,
    /// Monotonic time the *current* pending batch started accumulating -- `None` when
    /// `pending_health` is empty, set on the first sample pushed into an empty batch, cleared
    /// on every flush attempt (success or failure). Drives the 5 s flush cadence.
    pending_health_started_at_ms: Option<u64>,
    /// The last flush attempt. A batch that starts within [`HEALTH_FLUSH_INTERVAL_MS`] of it is
    /// counted from it, so a playing session posts every 5 s (the web client's interval) rather
    /// than 5 s after the first sample that followed the last post (about every 6 s).
    last_health_flush_at_ms: Option<u64>,
    /// When the clock offset last went to `trace/clock`, and what it was (ACC-45).
    clock_post_gate: crate::clock_offset::ClockPostGate,
    /// Current backoff after a stats POST failure; `0` when healthy. Doubles on failure up to
    /// [`HEALTH_FLUSH_BACKOFF_MAX_MS`], resets to `0` on the next success.
    health_flush_backoff_ms: u64,
    /// Monotonic deadline before which a non-forced flush is skipped, set after a failure.
    health_flush_retry_at_ms: Option<u64>,
    /// The session's trace events not yet posted ([`crate::trace_events`]), and the detector
    /// that turns engine events and health windows into them.
    trace_queue: crate::trace_events::TraceQueue,
    trace_detector: crate::trace_events::TraceDetector,
    /// When the oldest queued trace event was queued: the same 5 s cadence as the stats.
    trace_started_at_ms: Option<u64>,
    /// Where the video is shown, as the shell last said ([`PlayerAction::SetPresentationContext`]).
    presentation: PresentationContext,
    /// "Use relays over TCP" is off ([`PlayerAction::SetTcpRelays`]).
    udp_relays_only: bool,
    /// Bench mode's meter, when it is on ([`PlayerAction::SetBenchTap`]).
    bench: Option<crate::bench::BenchTap>,
    /// The app a `SwapApp` is moving to; cleared when the engine confirms continuity.
    swapping_to: Option<Uuid>,
    /// The engine has been told the server finished the swap (`SourceSwapped`), once per swap
    /// (again after a re-attach: the engine's watch did not survive it).
    swap_announced: bool,
    /// The app playing when the swap was asked for.
    swap_from: Option<Uuid>,
    /// A record has shown the server acting on the swap (`last_swap.outcome: in_progress`, or an
    /// older server's `state_detail: swapping`).
    swap_seen_swapping: bool,
    /// The latest swap's id when this swap was asked for (`None` before any): the first
    /// `last_swap` with another id is this swap.
    swap_fence: Option<Uuid>,
    /// The problem a transient control failure raised while a session runs, while it is still
    /// the one shown: a failed status poll (#38) or a failed signaling mint during a re-attach
    /// (#67), say a `503` while the control plane restarts. The first status poll that answers
    /// while the stream plays clears it: the control plane is back and the session plays on, so
    /// the problem is stale. While a re-attach is still pending it stays up.
    transient_problem: Option<PlayerProblem>,
    /// The recoverable `HostLost` problem [`Self::begin_host_lost`] raised while recovery tries
    /// to re-attach (#136). Withdrawn when recovery brings the session back to `Playing`, and
    /// forgotten if any other problem replaces it or a fresh session starts.
    host_lost_problem: Option<PlayerProblem>,
    /// The app sent the action being performed ([`PlayerAction::sent_by_the_app`]).
    sent_by_the_app: bool,
    /// The mic setting the current session was launched with.
    launch_microphone: bool,
    /// Set by `reattach_to` to the intent a fresh launch of the same app would use, cleared the
    /// instant it is no longer valid to fall back to. Its presence is what tells
    /// `schedule_next_attempt` a ladder exhaustion is a *stale resume* rather than an ordinary
    /// launch failure: only `reattach_to` ever sets it, and `reset_media_runtime` (which every
    /// fresh `launch`/`reattach_to` runs through first) always clears it, so a launch that was
    /// never a resume can never read a stale one left over from the last session.
    reattach_relaunch: Option<LaunchIntent>,
    /// Set by `reattach_to` for a [`PlayerAction::RejoinTo`], cleared with `reattach_relaunch`
    /// (`reset_media_runtime`): a launch failure before the first frame detaches, leaving the
    /// server session running, instead of releasing it (`fail_launch_with_kind`).
    rejoin_only: bool,
    /// Reduces the engine's metric stream to what a HUD renders (#101). Fed on every drain; read
    /// once per dispatch.
    stream_health: StreamHealthAggregator,
    /// Per-stage launch deadlines (NCR-11). Policy-owned, overridable by the embedder.
    launch_policy: LaunchPolicy,
    /// `DELETE` attempts spent releasing the server slot.
    stop_attempts: u8,
    /// While [`Player::release_within`] runs: when its budget ends. Each release request is then
    /// bounded by what is left of it ([`ControlPlane::set_request_limit`]), so one `DELETE`
    /// cannot hold the worker past the budget on the transport's own 30 s timeout.
    release_budget_ends: Option<Instant>,
    /// The version gate (a 426) refused the release `DELETE`. Every retry would get the same
    /// answer, so cleanup is no longer pending and no further `DELETE` goes out (checked by the
    /// invariants; no separate guard in `attempt_server_release` is reachable). Kept apart from `stop_attempts` so the attempt count
    /// stays true for any note that quotes it.
    release_gate_refused: bool,
    /// `end_active_stream` appended the "release is still being retried" suffix to a media
    /// problem. If the gate then refuses a retry, that suffix is false and the problem has nothing
    /// else to say, so the update-required problem replaces it.
    release_retry_note: bool,
    /// Monotonic milestone before the next `DELETE` retry.
    next_stop_attempt_at_ms: Option<u64>,
    /// Which launch stage is being timed, and since when.
    watchdog: LaunchWatchdog,
    /// A refused launch waiting out its retry delay (P06-016). Cleared by anything that ends the
    /// launch: the watchdog, a cancel, a terminal refusal.
    launch_retry: Option<PendingLaunchRetry>,
    /// Automatic retries made for the current launch; feeds the backoff.
    launch_attempt: u32,
    /// Launches this player has started, for [`LaunchProgress::launch`].
    launches_started: u64,
    /// How many dispatched actions that start or pick up a session have finished
    /// ([`Player::starts_finished`]).
    starts_finished: u64,
    /// The start a session built now belongs to ([`LaunchProgress::start`]).
    start: u64,
    /// When the previous session was first seen still closing, for the [`CLOSING_WAIT`] bound.
    closing_since_ms: Option<u64>,
    /// The typed outcome of the most recent refused launch.
    last_launch_outcome: Option<LaunchOutcome>,
    /// Seed for the plus or minus 20% jitter on client-chosen retry backoff. `None` (the default)
    /// keeps delays exact, which is what deterministic callers and tests want.
    retry_jitter_seed: Option<u64>,
    /// The base URL this player's control transport sends every request to, when the builder
    /// knew it ([`crate::server_player::build_player`]). What a shell's storage compares a
    /// stored secret's origin with before handing the secret to this player.
    server_base_url: Option<String>,
    /// The control client was given a device key ([`crate::server_player::build_player`]). A
    /// token minted without one is bound to no device, so Account > Devices cannot revoke it:
    /// storage keeps such a sign-in for this run only.
    has_device_key: bool,
    /// Per peer (`[video, audio]`), a `takeover_rate_limited` window being waited out (ACC-40).
    takeover_retry: [Option<TakeoverRetry>; 2],
    /// The audio peer connection exhausted its ICE recovery while healthy video kept playing.
    /// Cleared when audio connects/recovers again; ensures the next reattach asks for an audio
    /// offer too.
    audio_lost: bool,
    /// Bounded delayed audio `restart_ice` retry scheduled after audio exhaustion.
    audio_retry: Option<AudioRetry>,
    /// The last video answer this client sent declined the video section (port 0 or
    /// `a=inactive`). Amendment 42: what tells a codec this device cannot decode apart from an
    /// answer the host could not apply.
    video_answer_declined: bool,
    /// The problem shown says the session goes on without something (audio, or a peer waiting
    /// out a rate limit). It does not stand in the way of a server reason for the session ending,
    /// the way a problem that ended the stream does.
    problem_is_informational: bool,
    /// Peer connections the engine has reported connected this attach. Both must be up before
    /// the launch is waiting on a frame rather than on negotiation.
    peers_connected: BTreeSet<PeerConnection>,
    /// This attach's video offer was answered and its peer connection is not up yet: ICE is trying.
    /// An attach that ends in between ended for want of a connection, which is what the relay note
    /// is about ([`crate::relay::ConnectionDetails::failed`]); one that ended before the answer, or
    /// once connected, did not. Frames say it is connected as `PeerConnected` does: peers a
    /// re-attach kept never say that again.
    video_ice_pending: bool,
    /// The engine has reported a decode sample (`DecodeMs` or `FrameAgeMs`) since this attach
    /// began. Cleared wherever `peers_connected` is, so a reattach never counts the previous
    /// attach's frames. `stream_health` keeps a ten-second window across a reattach, so it
    /// cannot answer this on its own (#126).
    decoded_this_attach: bool,
    /// Video codecs this device told the server it can decode, retained from the capability
    /// report so an offer naming something else can be refused loudly (NCR-11).
    ///
    /// `None` until capabilities are reported: an unknown decode surface is not grounds to reject
    /// an offer, so the check simply does not run.
    decodable: Option<crate::capability::CodecMap>,
    decode_heights: [u32; 3],
    /// Bounded history behind the diagnostic bundle (NCR-15). Recorded always, built on request:
    /// a recorder that only starts collecting when someone asks has already missed the minute
    /// they are asking about.
    diagnostics: DiagnosticsRecorder,
    /// The most recently built bundle, kept out of [`PlayerState`] so it is not re-cloned into
    /// every snapshot.
    latest_diagnostics: Option<DiagnosticBundle>,
    /// The state as of the last time `revision` moved, for [`Self::settle_revision`].
    ///
    /// **This is a second resident copy of `PlayerState`**, so the library is held twice. That is
    /// the cost of the revision gate and it is worth naming: a library is tens of items of a few
    /// short strings each, so the duplicate is kilobytes, against a projection the FFI layer used
    /// to rebuild on every heartbeat for the life of the session.
    settled: PlayerState,
    /// An observer fed the raw [`CandidateOutput`] of every drain, unfiltered by the
    /// `session_is_live` gate [`Player::apply_media_event`] applies.
    ///
    /// Exists for callers that need to see the engine's own event/metric stream as it happens —
    /// today, `quasar-harness trace` (CONNECT-SPEC Step 0), whose transition log is derived from
    /// this rather than a second copy of the drain loop. Not part of [`PlayerState`]: a snapshot
    /// is published once per dispatch, and an event stream does not fit a "current value"
    /// projection. Behind the existing diagnostics/event surface, not a parallel one — the same
    /// `CandidateOutput` [`Player::drain_media_events`] already computes.
    event_observer: Option<EventObserver>,
    /// Whether this `Player` was built with [`Self::expect_shell_surface`] — permanent for the
    /// life of the `Player`, unlike [`Self::awaiting_shell_surface`] below, which is the per-
    /// attempt working copy `reset_media_runtime` re-arms from this for every fresh launch.
    shell_surface_expected: bool,
    /// Whether `attach_if_possible` should currently defer `Attach`/`Reattach` while
    /// `runtime.surface` is still `NativeSurfaceKind::Headless`, waiting up to
    /// [`SURFACE_ATTACH_GRACE_MS`] for [`Self::attach_surface`] to bind the shell's real surface
    /// first. Starts equal to [`Self::shell_surface_expected`]; cleared for the rest of *this*
    /// attach attempt the first time either a real surface arrives or the grace period expires —
    /// `reset_media_runtime` re-arms it from `shell_surface_expected` at the top of every fresh
    /// `launch`, so a shell that was merely slow once still gets a full grace period on a retry.
    awaiting_shell_surface: bool,
    /// When the current attach attempt first found itself waiting on a real surface, on the
    /// policy heartbeat clock. `None` until the first such wait; cleared whenever the wait ends
    /// (surface arrives, grace expires, or `reset_media_runtime` starts a fresh attempt).
    surface_wait_started_ms: Option<u64>,
    /// Set when `attach_if_possible` gave up waiting and attached headless (the grace-expiry
    /// branch). **One-shot**: the very next `attach_surface` call reads and clears it
    /// unconditionally — whether or not the rebind it attempts actually succeeds — so only the
    /// first `attach_surface` after a headless attach is treated as "the surface that was owed";
    /// every one after that is the ordinary case (a fullscreen toggle, a display change) and must
    /// not re-trigger a rebind. `reset_media_runtime` also clears it, for a fresh attempt.
    ///
    /// Deliberately **not** the same flag as `awaiting_shell_surface`: that one stops
    /// `attach_if_possible` from re-entering the wait once it has given up, but `attach_surface`
    /// needs its own, separately-scoped answer to "did *this* attach already go out headless" —
    /// `awaiting_shell_surface` is cleared by the same grace-expiry branch that sets *this* field,
    /// so reading it from `attach_surface` would always see `false` and never rebind at all.
    headless_attach_awaiting_rebind: bool,
}

/// A callback fed the raw [`CandidateOutput`] of every drain. See the `event_observer` field doc.
type EventObserver = Box<dyn FnMut(&CandidateOutput) + Send>;

impl Player {
    /// Build a player over a control adapter and a media candidate.
    ///
    /// `runtime` carries the shell's presentation surface and measurement clock; the candidate is
    /// configured with it lazily, immediately before the first attach, so constructing a `Player`
    /// never touches the GPU.
    pub fn new(
        control: Box<dyn ControlPlane>,
        media: Box<dyn MediaCandidate>,
        runtime: CandidateRuntime,
    ) -> Self {
        Self {
            state: PlayerState::default(),
            control,
            media: Arc::new(Mutex::new(media)),
            runtime,
            cancel: CancellationToken::new(),
            media_configured: false,
            media_started: false,
            hold_stream_audio: false,
            stream_audio_applied: None,
            media_attached: false,
            media_ready: false,
            awaiting_video_after_recovery: false,
            video_owes_frame: false,
            stall_watch: StallWatch::default(),
            stall_heard_seen: false,
            stall_frame_seen: false,
            video_frame_fence_ns: 0,
            attach_unproven: false,
            replacement_socket_open: false,
            frame_flow: FrameFlow::default(),
            recovery: RecoveryBudget::default(),
            last_heartbeat_ms: None,
            own_time_ms: 0,
            dispatch_started_ns: None,
            slept_in_request_ms: 0,
            attach_must_be_new: false,
            fresh_attach_unframed: false,
            attach_report_due: false,
            legacy_reveal: LegacyReveal::default(),
            held_revision: None,
            decoded_codec_mime_type: None,
            decoded_h264_profile: None,
            current_stream_profile_id: None,
            profile_certifications: BTreeMap::new(),
            certifications_dirty: false,
            capability_skip_logged: false,
            last_report: None,
            unstored_report: None,
            report_failed_at_ms: None,
            report_stored: false,
            update_owed: false,
            refetch_owed: false,
            update_repeats: false,
            held_decoders: None,
            signaling_only_recovery: false,
            peer_connections_lost: false,
            media_recovery_in_flight: [false; 2],
            signaling: SignalingEpisodes::default(),
            signaling_episode_open: false,
            last_presentation_ns: None,
            presentation_fresh_until_ms: 0,
            pending_signaling: None,
            pending_signaling_reattach: false,
            pending_webtransport: None,
            stop_sent: false,
            server_cleanup_pending: false,
            cleanup_attempts: 0,
            next_attempt_at_ms: None,
            last_close_code: None,
            end_reason_wait: None,
            now_monotonic_ms: 0,
            held: Arc::new(Mutex::new(HeldInput::default())),
            playing: Arc::new(AtomicBool::new(false)),
            capture_active: Arc::new(AtomicBool::new(false)),
            capture: Arc::new(Mutex::new(CapturePolicy::new())),
            capture_release_failure: Arc::new(Mutex::new(None)),
            input_flow: Arc::new(Mutex::new(InputFlow::default())),
            pending_health: Vec::new(),
            now_unix_ms: 0,
            last_health_sample_at_ms: None,
            pending_health_started_at_ms: None,
            last_health_flush_at_ms: None,
            clock_post_gate: crate::clock_offset::ClockPostGate::new(),
            health_flush_backoff_ms: 0,
            health_flush_retry_at_ms: None,
            trace_queue: crate::trace_events::TraceQueue::default(),
            trace_detector: crate::trace_events::TraceDetector::default(),
            trace_started_at_ms: None,
            presentation: PresentationContext::default(),
            udp_relays_only: false,
            bench: None,
            swapping_to: None,
            swap_announced: false,
            swap_from: None,
            swap_seen_swapping: false,
            swap_fence: None,
            transient_problem: None,
            host_lost_problem: None,
            sent_by_the_app: false,
            launch_microphone: false,
            reattach_relaunch: None,
            rejoin_only: false,
            stream_health: StreamHealthAggregator::new(),
            diagnostics: DiagnosticsRecorder::new(),
            latest_diagnostics: None,
            settled: PlayerState::default(),
            launch_policy: LaunchPolicy::default(),
            stop_attempts: 0,
            release_budget_ends: None,
            release_gate_refused: false,
            release_retry_note: false,
            next_stop_attempt_at_ms: None,
            watchdog: LaunchWatchdog::default(),
            launch_retry: None,
            launch_attempt: 0,
            launches_started: 0,
            starts_finished: 0,
            start: 0,
            closing_since_ms: None,
            last_launch_outcome: None,
            retry_jitter_seed: None,
            server_base_url: None,
            has_device_key: false,
            takeover_retry: [None; 2],
            audio_lost: false,
            audio_retry: None,
            video_answer_declined: false,
            problem_is_informational: false,
            peers_connected: BTreeSet::new(),
            video_ice_pending: false,
            decoded_this_attach: false,
            decodable: None,
            decode_heights: [0; 3],
            event_observer: None,
            shell_surface_expected: false,
            awaiting_shell_surface: false,
            surface_wait_started_ms: None,
            headless_attach_awaiting_rebind: false,
        }
    }

    /// Register a callback fed the raw [`CandidateOutput`] of every drain — see the field doc on
    /// [`Player::event_observer`]. Replaces any previously registered observer. There is no
    /// unregister: a caller that wants to stop observing drops the `Player` or overwrites the
    /// closure with a no-op.
    pub fn set_event_observer(&mut self, observer: impl FnMut(&CandidateOutput) + Send + 'static) {
        self.event_observer = Some(Box::new(observer));
    }

    /// Override the per-stage launch deadlines. Intended for tests and for embedders with a
    /// different tolerance; the default is the product's behaviour.
    pub fn with_launch_policy(mut self, launch_policy: LaunchPolicy) -> Self {
        self.launch_policy = launch_policy;
        let gate = launch_policy.server_driven_wait;
        self.runtime.config.server_driven_wait = gate;
        self.control.set_server_driven_wait(gate);
        self.state.server_driven_wait = gate;
        self
    }

    /// Spread client-chosen retry backoff by up to plus or minus 20%, seeded by `seed`. A shell
    /// passes a per-process random value so clients refused together do not return together.
    pub fn with_retry_jitter(mut self, seed: u64) -> Self {
        self.retry_jitter_seed = Some(seed);
        self
    }

    /// Record the base URL the control transport sends every request to. Set by
    /// [`crate::server_player::build_player`] from the transport itself, never from a shell's
    /// copy, so it names where a secret given to this player would actually go.
    pub fn with_server_base_url(mut self, base_url: String) -> Self {
        self.server_base_url = Some(base_url);
        self
    }

    /// Record whether the control client was given a device key. Set by
    /// [`crate::server_player::build_player`] from the same value it configures the client with.
    pub fn with_device_key_present(mut self, present: bool) -> Self {
        self.has_device_key = present;
        self
    }

    /// Whether this player's sign-ins send a device key; `false` unless the builder said so.
    pub fn has_device_key(&self) -> bool {
        self.has_device_key
    }

    /// The base URL this player's requests go to, when it was built by
    /// [`crate::server_player::build_player`]; `None` otherwise.
    pub fn server_base_url(&self) -> Option<&str> {
        self.server_base_url.as_deref()
    }

    /// Opt into the surface-attach wait (see [`SURFACE_ATTACH_GRACE_MS`]).
    ///
    /// For a real shell only: it calls this, because the `runtime.surface` at construction is a
    /// placeholder the shell has not had a chance to replace yet (the picture mounts only after
    /// `dispatch(Launch)` publishes the session this same call is issuing).
    /// `quasar-harness` and every other caller that builds a `Player` directly must not call
    /// this — they hand `Player::new` an already-decided, deliberately headless
    /// `NativeSurface::headless(width, height)` at construction (real dimensions, not the `(1,
    /// 1)` shell placeholder), and mean it as final; waiting on a surface that is never coming
    /// would just burn [`SURFACE_ATTACH_GRACE_MS`] on every one of their launches for nothing.
    pub fn expect_shell_surface(mut self) -> Self {
        self.shell_surface_expected = true;
        self.awaiting_shell_surface = true;
        self
    }

    pub fn state(&self) -> &PlayerState {
        &self.state
    }

    /// A handle a shell can keep on another thread to cancel a launch that is still in flight.
    /// See [`CancellationToken`].
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Point the media candidate at a new presentation surface.
    ///
    /// A shell mounts its view before it can launch anything, so the surface arrives after the
    /// `Player` is built. Changing it re-runs `configure` on the candidate before the next attach
    /// (`media_configured = false`) — the *pre-attach* case, and the common one: with
    /// [`Self::expect_shell_surface`] armed, `attach_if_possible` waits for exactly this call
    /// before ever issuing `Attach`.
    ///
    /// The rarer case is a real surface arriving **after** an `Attach` already went out headless
    /// (the shell took longer than [`SURFACE_ATTACH_GRACE_MS`], or this `Player` was never armed
    /// with [`Self::expect_shell_surface`] at all — a caller with no grace period configured has
    /// no wait to have missed). `media_configured` alone cannot fix that: it only gates the *next*
    /// `attach_if_possible`, and `attach_if_possible` never runs a second `Attach` for a session
    /// it considers already attached (`media_attached`). So a live, already-attached candidate is
    /// told directly to rebind its presentation sink onto the newly-real surface, in place,
    /// without tearing anything else in the pipeline down (`CandidateCommand::RebindSurface`) —
    /// the same shape as the `SetAudioOutput` device swap, which already replaces one live
    /// GStreamer element without a teardown.
    pub fn attach_surface(&mut self, surface: crate::media_candidate::NativeSurface) {
        // A closing player never takes a surface: the shell may already have handed this one to
        // the player that replaces it.
        if self.cancel.is_shutting_down() {
            return;
        }
        // Read and clear before anything else touches it: this is the one-shot record of "the
        // most recent attach already went out headless", and every path below — success,
        // failure, or "there was nothing to rebind" — consumes it exactly once.
        let needs_rebind = self.headless_attach_awaiting_rebind && self.media_attached;
        self.headless_attach_awaiting_rebind = false;
        self.runtime.surface = surface;
        self.media_configured = false;
        if surface.kind != crate::media_candidate::NativeSurfaceKind::Headless {
            self.awaiting_shell_surface = false;
            self.surface_wait_started_ms = None;
        }
        // `needs_rebind` is already false for the ordinary pre-attach case (nothing attached yet,
        // so `attach_if_possible`'s existing `media_configured = false` above is all that is
        // needed — the next attach simply uses this surface from the start) and for a caller that
        // never opted into the wait at all (its own headless surface was deliberate, and a later
        // `attach_surface` from it — a genuine, self-chosen resolution change, say — must not be
        // reinterpreted as "the real surface finally showed up").
        if needs_rebind {
            let outcome = lock(&self.media).execute(CandidateCommand::RebindSurface(surface));
            if let Err(error) = outcome {
                // Non-fatal: the session keeps running on whatever it already had (typically
                // still headless) rather than being torn down over a presentation-only failure.
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"presentation surface rebind failed, staying on the previous surface: ",
                        &EngineCause::from(&error),
                    ]),
                );
            }
        }
    }

    /// Close this player: begin shutdown ([`CancellationToken::begin_shutdown`]), then end any
    /// session and release it on the server, retrying until it is released or
    /// [`TEARDOWN_DEADLINE`] passes. `on_state` sees the state after each attempt.
    ///
    /// The deadline is checked between attempts, not during one: a single `Stop` dispatch can
    /// block for the transport's request timeout (30 s on the HTTP transport), so the call can
    /// outlast `TEARDOWN_DEADLINE` by about that long.
    ///
    /// The rule every shell needs when it closes or replaces a player, kept here so no shell
    /// carries its own copy. One `Stop` is not enough: when the session `DELETE` fails, the
    /// session stays `Stopping` with its release owed, and only a later attempt re-sends it. That
    /// release is on a backoff measured on the shell's clock (`Synchronize`), which a closing
    /// shell no longer advances, so this advances it by the real time spent here; otherwise every
    /// retry would find its backoff not yet expired and send nothing.
    ///
    /// Blocking (it sleeps [`TEARDOWN_RETRY_INTERVAL`] between attempts): run it on the thread
    /// that owns the player, never a UI thread. After it returns the player ignores every action
    /// but `Stop` and `Cancel`.
    pub fn teardown(&mut self, on_state: impl FnMut(&PlayerState)) -> Teardown {
        self.teardown_within(TEARDOWN_DEADLINE, TEARDOWN_RETRY_INTERVAL, on_state)
    }

    /// [`Self::teardown`] with an explicit deadline and retry interval.
    pub fn teardown_within(
        &mut self,
        deadline: Duration,
        retry_interval: Duration,
        on_state: impl FnMut(&PlayerState),
    ) -> Teardown {
        self.cancel.begin_shutdown();
        self.release_until_settled(deadline, retry_interval, on_state)
    }

    /// The loop behind [`Self::teardown_within`] and [`Self::release_within`]: `Stop`, then `Stop`
    /// again every `retry_interval` while the release is still owed, until nothing is left for the
    /// host to hold or `deadline` passes. Closes nothing: whether the player stays usable is the
    /// caller's.
    fn release_until_settled(
        &mut self,
        deadline: Duration,
        retry_interval: Duration,
        mut on_state: impl FnMut(&PlayerState),
    ) -> Teardown {
        let started = Instant::now();
        let clock_origin_ms = self.now_monotonic_ms;
        loop {
            if self.teardown_settled() {
                return Teardown {
                    state: self.state.clone(),
                    settled: true,
                };
            }
            let spent_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.now_monotonic_ms = self
                .now_monotonic_ms
                .max(clock_origin_ms.saturating_add(spent_ms));
            let state = self.dispatch(PlayerAction::Stop);
            on_state(&state);
            if self.teardown_settled() {
                return Teardown {
                    state,
                    settled: true,
                };
            }
            if started.elapsed() >= deadline {
                crate::log_line!(
                    "player: the session could not be released within {}s and may still be \
                     running on the host; check the server's session list",
                    deadline.as_secs_f32()
                );
                return Teardown {
                    state,
                    settled: false,
                };
            }
            std::thread::sleep(retry_interval);
        }
    }

    /// Nothing is left for the server to hold or for a retry to do: [`Self::host_hold`] is not
    /// [`shell_rules::HostHold::Held`].
    fn teardown_settled(&self) -> bool {
        self.host_hold() != shell_rules::HostHold::Held
    }

    /// Replace the server's transport trust policy (#102).
    ///
    /// The shell can change a server's pin or its LAN acknowledgement at any time — adding a pin
    /// after reviewing a certificate, or **revoking** one. Freezing the policy at construction
    /// made a revocation cosmetic on the signaling socket: the transport stopped trusting the
    /// certificate while the engine went on accepting it for the life of the runtime.
    ///
    /// Takes effect on the next `configure`, which `ensure_media_configured` runs before the next
    /// attach. A session that is **already live keeps the policy it connected under** — its socket
    /// is open and this does not tear it down — so a revocation applies from the next attach or
    /// reattach. That is the same contract as `attach_surface`, and the reason a revocation should
    /// be paired with ending the session if the intent is to cut it off immediately.
    pub fn update_trust(&mut self, trust: crate::media_candidate::TrustPolicy) {
        if self.runtime.config.trust == trust {
            return;
        }
        self.runtime.config.trust = trust;
        self.media_configured = false;
    }

    /// Replace the control plane's credential decision (amendment 50, ACC-128): whether
    /// sign-in, registration and password change may be sent over the server's base URL.
    /// Takes effect on the next request.
    pub fn update_credential_transport(&mut self, transport: crate::control::CredentialTransport) {
        self.control.set_credential_transport(transport);
    }

    /// Apply one semantic action and return the new immutable snapshot. Failures are state, not a
    /// second callback channel, so every shell observes identical ordering.
    pub fn dispatch(&mut self, action: PlayerAction) -> PlayerState {
        // Timed here and not in the actions, so that every way out of one is timed.
        self.dispatch_started_ns = Some(self.runtime.clock.now_ns());
        self.slept_in_request_ms = 0;
        let state = self.perform(action);
        self.own_time_ms = self.own_time_ms.saturating_add(self.spent_in_dispatch_ms());
        self.dispatch_started_ns = None;
        state
    }

    /// How long the dispatch under way has taken, less what a request slept through.
    fn spent_in_dispatch_ms(&self) -> u64 {
        self.dispatch_started_ns
            .map_or(0, |started| self.ms_since(started))
            .saturating_sub(self.slept_in_request_ms)
    }

    fn ms_since(&self, started_ns: u64) -> u64 {
        self.runtime.clock.now_ns().saturating_sub(started_ns) / 1_000_000
    }

    /// Make a request a heartbeat can block on, noting what it took beyond its own timeout.
    fn timed<T>(&mut self, request: impl FnOnce(&mut dyn ControlPlane) -> T) -> T {
        let started = self.runtime.clock.now_ns();
        let answer = request(self.control.as_mut());
        let slept = self.ms_since(started).saturating_sub(REQUEST_CHARGE_MAX_MS);
        self.slept_in_request_ms = self.slept_in_request_ms.saturating_add(slept);
        // More than a timeout's own lateness: a request that ran into it comes back some
        // milliseconds after it, and taken for a sleep every one of them restarted the clocks,
        // so a server that accepts and never answers hid a stall for as long as it hung.
        if slept > stall_watch::STALL_CLOCK_MAX_GAP_MS {
            // The request is still charged its own timeout, which is longer than a stall clock's
            // whole bound: the peer nobody could hear while the machine slept is not silent.
            self.stall_watch.unobserved();
        }
        answer
    }

    /// The time now, inside a dispatch: [`Self::now_monotonic_ms`] is when the last heartbeat
    /// *started*, and its requests can block for most of a minute after that. For what must not
    /// be dated before it happened: an attach made after a mint that took 30 s has not held for
    /// those 30 s, and evidence drained after a slow poll is as new as the drain.
    fn policy_now_ms(&self) -> u64 {
        self.now_monotonic_ms
            .saturating_add(self.own_time_ms)
            .saturating_add(self.spent_in_dispatch_ms())
    }

    fn perform(&mut self, action: PlayerAction) -> PlayerState {
        // Once shutdown has begun only the teardown runs: an action queued behind it (a launch
        // the person clicked a moment earlier, a capability report, the heartbeat) is dropped.
        let starts = action.starts_session();
        if self.cancel.is_shutting_down()
            && !matches!(action, PlayerAction::Stop | PlayerAction::Cancel)
        {
            self.starts_finished += u64::from(starts);
            // Dropped unrun, but a password it carries is still wiped.
            if let PlayerAction::SignIn { mut password, .. } = action {
                wipe_password(&mut password);
            }
            return self.state.clone();
        }
        if starts {
            self.start = self.starts_finished + 1;
        }
        self.sent_by_the_app = action.sent_by_the_app();
        // Read before the action: work for a report must not hold up the end of a session.
        let no_session = !self.session_is_live();
        if let Some(held) = self.held_decoders.take_if(|_| no_session) {
            self.set_decoders(&held);
        }
        match action {
            PlayerAction::SignIn {
                email,
                mut password,
            } => {
                self.sign_in(&email, &password);
                wipe_password(&mut password);
            }
            PlayerAction::RestoreSession {
                access_token,
                expires_at_unix_ms,
            } => self.restore_session(&access_token, expires_at_unix_ms),
            PlayerAction::SignOut => self.sign_out(),
            PlayerAction::ReportCapabilities(capabilities) => {
                self.report_capabilities(&capabilities)
            }
            PlayerAction::LoadLibrary { now_unix_ms } => self.load_library(now_unix_ms),
            PlayerAction::LoadHighlights { now_unix_ms } => self.load_highlights(now_unix_ms),
            PlayerAction::LoadHomeLayout => self.load_home_layout(),
            PlayerAction::SetFavourite { app_id, favourite } => {
                self.set_favourite(app_id, favourite)
            }
            PlayerAction::UseCachedCapabilities(capabilities) => {
                if self.signed_in_to("register cached capabilities") {
                    self.set_decoders(&capabilities);
                    self.last_report = Some((capabilities.as_ref().clone(), None));
                    // An earlier run stored it, perhaps without this build's claims, and the
                    // launch options are answered from what is stored. Posted once, before
                    // they are next loaded. `POST /v1/me/devices` replaces the stored
                    // capabilities (`SET capabilities = EXCLUDED.capabilities`), so the cached
                    // network figures go too: leaving them out would wipe the measured figures
                    // the server holds. The server re-stamps `measured_at` on store.
                    if self.unstored_report.is_none() && !self.report_stored {
                        self.unstored_report = Some(capabilities.as_ref().clone());
                    }
                    if self.certifications_dirty {
                        self.report_capabilities(&capabilities);
                    }
                }
            }
            PlayerAction::UpdateCapabilities(capabilities) => {
                self.update_capabilities(&capabilities);
                self.refetch_after_update();
            }
            PlayerAction::LoadProfiles => self.load_profiles(),
            PlayerAction::LoadAppProfiles {
                app_id,
                now_unix_ms,
            } => self.load_app_profiles(app_id, now_unix_ms),
            PlayerAction::DiscoverSessions => self.discover_sessions(),
            PlayerAction::ReattachTo(session_id) => self.reattach_to(session_id, true),
            PlayerAction::RejoinTo(session_id) => self.reattach_to(session_id, false),
            PlayerAction::Launch {
                app_id,
                profile_id,
                microphone,
            } => self.launch(LaunchIntent {
                manual_dimensions: None,
                codec: None,
                app_id,
                profile_id,
                microphone,
                pyrowave: false,
            }),
            PlayerAction::LaunchPyroWave {
                app_id,
                profile_id,
                microphone,
            } => self.launch(LaunchIntent {
                manual_dimensions: None,
                codec: None,
                app_id,
                profile_id,
                microphone,
                pyrowave: true,
            }),
            PlayerAction::LaunchWithCodec {
                app_id,
                profile_id,
                microphone,
                codec,
            } => self.launch(LaunchIntent {
                manual_dimensions: None,
                app_id,
                profile_id: Some(profile_id),
                microphone,
                codec: Some(codec),
                pyrowave: false,
            }),
            PlayerAction::LaunchManual {
                app_id,
                profile_id,
                microphone,
                codec,
            } => self.launch_manual(app_id, profile_id, microphone, codec),
            PlayerAction::SwapApp { app_id } => self.swap_app(app_id),
            PlayerAction::SetMicrophone { enabled, device_id } => {
                self.set_microphone(enabled, device_id)
            }
            PlayerAction::SetAudioOutput { device_uid } => self.set_audio_output(device_uid),
            PlayerAction::HoldStreamAudio { held } => {
                self.hold_stream_audio = held;
                self.apply_stream_audio_hold();
            }
            PlayerAction::Synchronize {
                now_monotonic_ms,
                now_unix_ms,
            } => {
                self.synchronize(now_monotonic_ms, now_unix_ms);
                if no_session {
                    if self.update_repeats {
                        self.post_owed_update();
                    }
                    self.refetch_after_update();
                }
            }
            PlayerAction::ReportHealth {
                observed_at_unix_ms,
                inputs,
                telemetry,
            } => self.report_health(observed_at_unix_ms, inputs, telemetry),
            PlayerAction::SetPresentationContext(context) => self.set_presentation_context(context),
            PlayerAction::SetTcpRelays(on) => self.udp_relays_only = !on,
            PlayerAction::SetBenchTap(tap) => self.set_bench_tap(tap),
            PlayerAction::ObserveRoundTrip { round_trip_ms } => {
                // Rejected at the boundary, not deep in the aggregator. A NaN is never equal to
                // itself, so one stored here would make `state != settled` true on every
                // subsequent dispatch for the life of the session — `revision` would move and the
                // FFI layer would rebuild the whole projection on every heartbeat, which is
                // exactly the cost the revision gate exists to avoid. An infinity is no better as
                // a latency figure. A shell measuring a bad round trip has nothing to report, and
                // silently dropping it is closer to the truth than showing it.
                if !round_trip_ms.is_finite() {
                    return self.finish_dispatch();
                }
                self.state.round_trip_ms = Some(round_trip_ms);
                self.stream_health
                    .record_round_trip(round_trip_ms, self.now_monotonic_ms);
                self.publish_stream_health();
            }
            PlayerAction::FocusLost => self.release_held_input(),
            PlayerAction::DismissProblem => {
                self.state.problem = None;
                self.host_lost_problem = None;
            }
            PlayerAction::BuildDiagnostics => self.build_diagnostics(),
            PlayerAction::Cancel | PlayerAction::Stop => self.stop(),
            PlayerAction::Detach => self.detach(),
            PlayerAction::Account(action) => self.dispatch_account(action),
        }
        self.starts_finished += u64::from(starts);
        self.finish_dispatch()
    }

    /// How many dispatched actions that start or pick up a session
    /// ([`PlayerAction::starts_session`]) have finished: once each, however it ended (a session,
    /// a refusal, a cancel, nothing at all). A launch the policy makes by itself is none.
    ///
    /// Actions finish in the order they are dispatched, so a shell that counts what it sends
    /// knows that its n-th has been answered once this reaches n, and that nothing published
    /// before says anything about it. Not part of [`PlayerState`]: it changes nothing a shell
    /// draws. Publish it with the state the same dispatch returned.
    pub fn starts_finished(&self) -> u64 {
        self.starts_finished
    }

    /// Reconcile, record and publish. The tail of every dispatch, including the ones that return
    /// early because they had nothing to do.
    fn finish_dispatch(&mut self) -> PlayerState {
        self.report_capture_release_failure();
        // An engine let go holds nothing; the next attach says the hold again.
        if !self.media_attached {
            self.stream_audio_applied = None;
            self.state.stream_audio_held = false;
        }
        // A rolling FPS summary can remain healthy long after the last frame. Use the
        // presentation sample's own clock, plus a heartbeat deadline, and never renew the
        // deadline from a duplicate sample. One second tolerates sparse delivery without
        // concealing a real stall for the ten-second health-summary window.
        let active = self.signaling_only_recovery
            && self.media_started
            && self.now_monotonic_ms < self.presentation_fresh_until_ms
            && self.last_presentation_ns.is_some_and(|at| {
                self.runtime
                    .clock
                    .now_ns()
                    .checked_sub(at)
                    .is_some_and(|age| age < 1_000_000_000)
            })
            && self.state.problem.is_none();
        let was_background = self
            .state
            .session
            .as_ref()
            .is_some_and(|s| s.background_media_active);
        if let Some(session) = self.state.session.as_mut() {
            session.background_media_active = active
                && matches!(
                    session.phase,
                    PlaybackPhase::Reattaching
                        | PlaybackPhase::Connecting
                        | PlaybackPhase::Signaling
                        | PlaybackPhase::WaitingForFirstFrame
                );
        }
        let stand = self.recovery_stand();
        if let Some(session) = self.state.session.as_mut() {
            session.recovery = stand;
        }
        if was_background && !self.background_media_active() && !self.is_playing() {
            // Close the flag (and capture) first, as `apply_playback_event` does, so a sample
            // racing this release is dropped instead of landing behind it and staying held.
            self.refresh_playing();
            self.release_held_input();
        }

        // The session can also appear or vanish without a phase event (a launch that never
        // reached the server, a sign-out), so the flag is reconciled once per dispatch too.
        self.refresh_playing();
        // Once the dispatch is over the problem has stopped being assembled: teardown published
        // it, `fail_launch` attributed it, a release note may have annotated it. Recorded here, so
        // the bundle carries the finished problem rather than the first draft of it.
        self.diagnostics
            .record_problem_if_changed(self.now_monotonic_ms, self.state.problem.as_ref());
        self.settle_revision();
        self.state.clone()
    }

    /// Advance `revision` only when this dispatch actually changed something (P92-4).
    ///
    /// `revision` is the shell's cache key: a new one means "re-read everything", and the FFI
    /// layer re-projects the whole state — library included — when it sees one. Bumping it on
    /// every dispatch made that unconditional, so a `Synchronize` heartbeat that found nothing to
    /// do still cost a full projection, several times a second, forever. Input was already
    /// exempted from this (POL-04); the heartbeat was not, and it runs just as often.
    ///
    /// The comparison is against the state as it was when the revision last moved. It allocates
    /// nothing — `PartialEq` walks the two values — where a projection allocates a record per
    /// library item. Paying a walk to avoid a copy is the right side of that trade, and it is
    /// paid only on dispatch, never on the input or present paths.
    ///
    /// ## Why a full compare rather than a cheap digest
    ///
    /// A digest — a library revision counter plus the handful of scalar fields — would turn the
    /// O(n) walk into O(1), and it was considered and rejected. It requires every write site in
    /// this file to remember to bump the counter, and the failure mode of forgetting is a
    /// *missed* update: a shell rendering stale data with no revision change to tell it
    /// otherwise, which is both worse than an extra walk and much harder to notice. The full
    /// compare cannot be forgotten, because there is nothing to remember.
    ///
    /// The walk is also cheaper than it looks. It short-circuits on the first differing field, and
    /// the common cases settle immediately: a heartbeat that changed nothing compares equal after
    /// walking a handful of small fields, and one that changed something usually differs early.
    /// The library — the only unbounded part — is a `Vec` whose length is checked before any
    /// element is touched.
    fn settle_revision(&mut self) {
        if self.state == self.settled {
            return;
        }
        self.state.revision = self.state.revision.wrapping_add(1);
        self.settled = self.state.clone();
    }

    /// The input path, as a handle that does **not** go through the policy lock.
    ///
    /// A shell holds this and calls [`InputSink::send`] at device rate. It is the reason a mouse
    /// sample does not queue behind an in-flight launch: `dispatch` holds `&mut Player` across
    /// blocking control-plane calls, and sharing that lock with input meant a multi-second stall
    /// on the one path that must never stall (P92-1).
    pub fn input_sink(&self) -> InputSink {
        InputSink {
            media: Arc::clone(&self.media),
            held: Arc::clone(&self.held),
            playing: Arc::clone(&self.playing),
            capture_active: Arc::clone(&self.capture_active),
            capture: Arc::clone(&self.capture),
            release_failure: Arc::clone(&self.capture_release_failure),
            flow: Arc::clone(&self.input_flow),
        }
    }

    /// The capture-state path, on the same lock-free footing as [`Player::input_sink`].
    ///
    /// The shell calls [`CaptureSink::set_active`] whenever its own capture state changes (Esc,
    /// focus loss, window deactivation, session end/takeover, re-capture) so [`InputSink::send`]
    /// can gate keyboard/mouse forwarding on it without waiting on the policy lock — the same
    /// reason `input_sink`/`present_sink` are lock-free (P92-1).
    pub fn capture_sink(&self) -> CaptureSink {
        CaptureSink {
            input: self.input_sink(),
        }
    }

    /// The present-pacing path, on the same lock-free footing as [`Player::input_sink`].
    ///
    /// A display link fires at panel rate on a real-time thread; routing its tick through the
    /// policy lock would park vsync behind an in-flight control-plane call, which is the one place
    /// a stall turns straight into dropped frames.
    pub fn present_sink(&self) -> PresentSink {
        PresentSink {
            media: Arc::clone(&self.media),
        }
    }

    /// The input hot path.
    ///
    /// Deliberately **not** a [`PlayerAction`]: it returns no snapshot, clones nothing, and never
    /// bumps `revision`, because a 1000 Hz mouse would otherwise clone the whole library — and
    /// publish a problem — a thousand times a second (POL-04). Input arriving outside playback is
    /// dropped silently: a mouse move before the stream is up is normal, not an error.
    ///
    /// A caller that already holds an [`InputSink`] should use that instead; this is the same
    /// path, reached through the policy lock.
    pub fn send_input(&mut self, event: &InputEvent) -> Result<(), MediaFailure> {
        self.input_sink().send(event)
    }

    fn is_playing(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|session| session.phase == PlaybackPhase::Playing)
    }

    /// Keep input enabled during playback or freshly evidenced background signaling recovery.
    fn background_media_active(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|s| !s.phase.is_terminal() && s.background_media_active)
    }

    /// Write the `playing` flag under the capture lock, where `InputSink::capture` reads it.
    fn store_playing(&self, playing: bool) {
        let _capture = lock(&self.capture);
        self.playing.store(playing, Ordering::SeqCst);
        self.publish_input_flow(playing);
    }

    /// Mirror the gate, and the session it belongs to, into [`InputSink::flow`]. Called with the
    /// capture lock held, beside every write of `playing`.
    fn publish_input_flow(&self, open: bool) {
        let session = self.state.session.as_ref().and_then(|session| session.id);
        let mut flow = lock(&self.input_flow);
        flow.open = open;
        flow.session = session;
    }

    /// Session `session` is now the one input goes to. The held record describes exactly one host
    /// session: when it described another, what it still holds is dropped (no host is left to
    /// release it on) and counted as a release, so a router re-arms wait-for-rest on every pad. A
    /// reattach to the same session keeps the record.
    ///
    /// Takes `held`, then `flow` (a leaf), and nothing else: the caller holds no sink lock.
    fn begin_input_session(&self, session: Uuid) {
        let mut held = lock(&self.held);
        if held.begin_session(session) {
            lock(&self.input_flow).releases += 1;
        }
    }

    /// The current session is `id` from now on. The only writer of a learned session id, so the
    /// held record always describes the session it is attached to ([`Self::begin_input_session`]):
    /// no site has to be proven harmless on its own.
    fn set_session_id(&mut self, id: Uuid) {
        if self
            .state
            .session
            .as_ref()
            .is_some_and(|session| session.id != Some(id))
        {
            self.begin_input_session(id);
        }
        if let Some(session) = self.state.session.as_mut() {
            session.id = Some(id);
        }
    }

    /// Whether an engine is attached for the session: only then can the host's sound be heard
    /// ([`PlayerState::stream_audio_held`]). Not part of [`PlayerState`]: a shell draws nothing by it.
    pub fn engine_attached(&self) -> bool {
        self.media_attached
    }

    /// Whether a release burst has a host to go to: an engine attached for the session, or a
    /// signaling-only recovery whose peer connections still carry input. Anywhere else (the
    /// library, a launch that has not attached, a full drop, an ended session) there is nothing to
    /// send to, and a burst would only fail into a problem about keys no host can be told about.
    fn input_host_reachable(&self) -> bool {
        self.media_attached || (self.signaling_only_recovery && self.media_started)
    }

    /// Drop the held record, silently, once the host session it describes can never be told
    /// anything again ([`held_host_attachable`]). Called where that can change without a new
    /// session id: the phase reaching a terminal state, and sign-out.
    ///
    /// Takes `held`, then `flow`, like [`Self::begin_input_session`].
    fn settle_held_input(&self) {
        let mut held = lock(&self.held);
        if !held_host_attachable(self.state.session.as_ref(), held.session()) && held.forget_host()
        {
            lock(&self.input_flow).releases += 1;
        }
    }

    fn refresh_playing(&self) {
        let playing = self.is_playing() || self.background_media_active();
        // Stored under the capture lock, where `InputSink::capture` reads it, so an engage racing
        // the end of playback either lands first (and is closed here) or sees `playing == false`.
        let mut capture = lock(&self.capture);
        self.playing.store(playing, Ordering::SeqCst);
        self.publish_input_flow(playing);
        if !playing {
            // Capture cannot outlive the stream it gates. The exit path already released what
            // was held; this only closes the gate, so a shell that missed the phase change still
            // cannot forward into the next session.
            capture.end_playback();
            self.capture_active.store(false, Ordering::SeqCst);
        }
    }

    // --- account -----------------------------------------------------------------

    fn sign_in(&mut self, email: &str, password: &str) {
        if self.has_live_session() {
            return self.invalid("cannot change account while a stream is active");
        }
        self.state.problem = None;
        self.state.authentication = AuthenticationState::SigningIn;
        let outcome = self.control.sign_in(email, password);
        self.apply_sign_in(outcome);
    }

    /// Sign in with a stored token rather than credentials. Same post-conditions as
    /// [`Player::sign_in`]: either a `SignedIn` account with derived state cleared, or `Failed`
    /// plus a sticky problem — a shell can therefore treat a restore exactly like a sign-in.
    fn restore_session(&mut self, access_token: &str, expires_at_unix_ms: Option<i64>) {
        if self.has_live_session() {
            return self.invalid("cannot change account while a stream is active");
        }
        self.state.problem = None;
        self.state.authentication = AuthenticationState::SigningIn;
        let outcome = self
            .control
            .restore_session(access_token, expires_at_unix_ms);
        self.apply_sign_in(outcome);
    }

    /// The token the shell should persist, or `None` when there is nothing to store. A shell reads
    /// this after a sign-in succeeds and writes it to its credential store.
    pub fn session_token(&self) -> Option<SessionToken> {
        self.control.session_token()
    }

    fn apply_sign_in(&mut self, outcome: Result<SignInResult, ControlFailure>) {
        self.profile_certifications.clear();
        self.certifications_dirty = false;
        match outcome {
            Ok(result) => {
                if let Some(minimum) = result.minimum_client_version.as_deref() {
                    if version_is_older(crate::CLIENT_VERSION, minimum) == Some(true) {
                        self.state.authentication = AuthenticationState::Failed;
                        return self.record_control_failure(ControlFailure::Incompatible {
                            message: format!(
                                "Quasar requires Photon {minimum} or newer; this build is {}",
                                crate::CLIENT_BUILD_VERSION
                            ),
                            min_client_version: Some(minimum.to_string()),
                            latest_client_version: result.latest_client_version.clone(),
                        });
                    }
                }
                self.state.compatibility_warning =
                    result.latest_client_version.as_deref().and_then(|latest| {
                        // Only advise an *upgrade*. A local build newer than the server's advisory
                        // is not out of date, and telling the user otherwise is noise (POL-29).
                        (version_is_older(crate::CLIENT_VERSION, latest) == Some(true)).then(|| {
                            format!(
                                "Photon {latest} is available; this build is {}",
                                crate::CLIENT_BUILD_VERSION
                            )
                        })
                    });
                self.state.authentication = AuthenticationState::SignedIn {
                    account: result.account,
                    expires_at_unix_ms: result.expires_at_unix_ms,
                    expiry: TokenExpiry::Fresh,
                };
                self.state.library = LibraryState::Unloaded;
                self.state.profiles = ProfilesState::Unloaded;
                self.state.app_profiles.clear();
                self.state.highlights = HighlightsState::Unloaded;
                self.state.home_layout = HomeLayoutState::Unloaded;
                self.state.resumable_sessions.clear();
                self.state.sessions_list = SessionsList::Unread;
                self.state.account = AccountState::default();
            }
            Err(error) => {
                self.state.authentication = AuthenticationState::Failed;
                self.record_control_failure(error);
            }
        }
    }

    fn sign_out(&mut self) {
        // A stream that is running is not ended by a sign-out. A session that is already ending
        // is another matter: the person stopped it and its release is still being retried, or
        // the host ended it and the release waits for the reason. Nothing plays, and Sign out
        // was pressed: the sign-out is carried out, as it is where no session is open.
        let ending = self
            .state
            .session
            .as_ref()
            .is_some_and(|session| session.phase == PlaybackPhase::Stopping);
        if self.has_live_session() && !ending {
            return self.invalid("stop the active stream before signing out");
        }
        // Accepted. Before the release, so that a version gate that refuses it is still said.
        self.end_problem_with_the_sign_in();
        if ending {
            // Finished here as far as it can be: no more waiting for the host's reason, which is
            // nothing to a person who has signed out (as after their own stop); the engine down
            // and the session's last statistics sent, where a heartbeat had not got to it yet (a
            // record that says `stopping` is one heartbeat ahead of `finish_stop`); and the
            // release owed until it has been sent, whether or not an attempt has failed already.
            // It is spent below, once, with the token that is about to be revoked.
            self.end_reason_wait = None;
            self.end_media_and_flush();
            if !self.stop_sent {
                self.server_cleanup_pending = true;
            }
        }
        // A session that has gone terminal can still owe the server a `DELETE`: the release is
        // retried on the heartbeat, and until it is acknowledged the session holds an encode
        // reservation and the user's quota. Signing out revokes the very token that `DELETE`
        // needs, so a pending release must be spent **now** or not at all — carrying the flag past
        // sign-out left a retry that could never succeed and a session nothing would ever reclaim.
        //
        // The backoff gate is cleared first because this is the last attempt there will ever be;
        // waiting out a 250 ms schedule for an attempt that is about to become impossible is not a
        // trade worth making. Everything else about the release — the budget, the accounting —
        // stays on the shared path. Found by the #103 torture gate.
        if self.server_cleanup_pending {
            if let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) {
                self.next_stop_attempt_at_ms = None;
                // A gated refusal is not a leak report: the 426 is the thing to tell the user.
                let outcome = self.attempt_server_release(session_id);
                if !matches!(
                    outcome,
                    ServerRelease::Released | ServerRelease::GaveUpGated { .. }
                ) {
                    self.log_release_left_at_sign_out();
                }
            }
        }
        let revoked = self.control.sign_out();
        self.clear_signed_in_state();
        // Again, for what the teardown above raised: it is about the session that went away.
        self.end_problem_with_the_sign_in();
        if let Err(failure) = revoked {
            // The local token is dropped either way — a revoke that failed still means the user
            // asked to leave — but the failure is surfaced so a shared machine is not trusted.
            self.note_unconfirmed_sign_out(failure);
        }
    }

    /// Drop every piece of account state, after the token is already gone: revoked by
    /// [`Player::sign_out`], or by a password change that revoked every token (P06-097).
    fn clear_signed_in_state(&mut self) {
        self.profile_certifications.clear();
        self.certifications_dirty = false;
        // The next account's device row holds nothing this run posted.
        self.report_stored = false;
        self.unstored_report = None;
        self.report_failed_at_ms = None;
        self.update_owed = false;
        self.update_repeats = false;
        self.refetch_owed = false;
        self.state.authentication = AuthenticationState::SignedOut;
        self.state.library = LibraryState::Unloaded;
        self.state.profiles = ProfilesState::Unloaded;
        self.state.app_profiles.clear();
        self.state.highlights = HighlightsState::Unloaded;
        self.state.home_layout = HomeLayoutState::Unloaded;
        self.state.resumable_sessions.clear();
        self.state.sessions_list = SessionsList::Unread;
        self.state.session = None;
        self.state.round_trip_ms = None;
        self.pending_health.clear();
        self.state.account = AccountState::default();
        // The engine and the release bookkeeping belong to the session that just went away.
        // Leaving them set is what produced a cleanup pending against a session id the player no
        // longer had.
        self.reset_media_runtime();
        // With no account, no session can be resumed: whatever a failed release left held belongs
        // to a host nothing can reach, so it is dropped rather than released into a later state.
        self.settle_held_input();
    }

    /// Record what this device confirmed it decodes (codecs and per-codec height), and re-resolve any loaded risky profile
    /// against it: a list fetched before the report (or a cached report that triggers no
    /// re-fetch) must not keep a verdict made without one (ACC-141).
    ///
    /// During a session they are held back until it is over: its offers are checked against the report
    /// it was launched with, and so is a new attach on another host. Only the first report of a run
    /// counts at once. A launch takes what is held ([`Self::launch`]): it posts that report if the server
    /// does not have it.
    fn set_decoders(&mut self, capabilities: &Capabilities) {
        if self.decodable.is_some() && self.session_is_live() {
            self.held_decoders = Some(capabilities.clone());
            return;
        }
        self.count_decoders(capabilities);
    }

    fn count_decoders(&mut self, capabilities: &Capabilities) {
        self.decodable = Some(capabilities.codecs());
        self.decode_heights = capabilities.decode_heights();
        if let ProfilesState::Ready(profiles) = &mut self.state.profiles {
            resolve_profile_eligibility(profiles, self.decodable, self.decode_heights);
        }
        for entry in self.state.app_profiles.values_mut() {
            if let Some(profiles) = &mut entry.profiles {
                resolve_profile_eligibility(profiles, self.decodable, self.decode_heights);
            }
        }
    }

    fn report_capabilities(&mut self, capabilities: &Capabilities) {
        if !self.signed_in_to("report device capabilities") {
            return;
        }
        // Kept so a later offer can be checked against what this device actually said it decodes.
        // This is not a negotiation preference — nothing here ranks or requests a codec — it is
        // the floor below which the session cannot work at all.
        self.set_decoders(capabilities);
        match self.post_capabilities(capabilities) {
            Ok(()) => {
                self.certifications_dirty = false;
                self.refetch_after_report(false);
            }
            Err(error) => {
                // Keep what was reported (age unknown): loading the launch options posts it
                // again first, and so does the pre-launch refresh, instead of waiting for the
                // shell to dispatch it again.
                self.last_report = Some((capabilities.clone(), None));
                self.unstored_report = Some(capabilities.clone());
                if matches!(error, ControlFailure::NoDeviceKey) {
                    self.note_capability_report_unaddressable();
                    return;
                }
                self.record_control_failure(error);
            }
        }
    }

    /// [`PlayerAction::UpdateCapabilities`]: kept as a report that was not stored, and posted.
    fn update_capabilities(&mut self, capabilities: &Capabilities) {
        if !self.signed_in_to("report device capabilities") {
            return;
        }
        self.set_decoders(capabilities);
        // The newest from here on, stored or not: a launch posts this one again when it is due.
        self.last_report = Some((capabilities.clone(), None));
        self.unstored_report = Some(capabilities.clone());
        // An older report's failure does not hold this one back.
        self.report_failed_at_ms = None;
        self.update_owed = true;
        self.update_repeats = true;
        self.post_owed_update();
    }

    /// Post an updated report that the server has not stored, unless a session is there, which the
    /// request would hold up.
    fn post_owed_update(&mut self) {
        if self.update_owed && !self.session_is_live() {
            self.ensure_report_stored();
        }
    }

    /// Load again what was answered before an updated report was stored, whatever request stored it.
    /// On a heartbeat after the session, if there is one: nothing is held up for it. Nobody asked for
    /// this, so an account's list that does not load leaves the one that is there.
    fn refetch_after_update(&mut self) {
        if !self.refetch_owed || self.session_is_live() {
            return;
        }
        self.refetch_after_report(true);
    }

    /// The server derives each profile's eligibility, `recommended` and PyroWave offer from the
    /// stored device probe, so whatever the shell fetched before this report was stored was
    /// answered from an older probe (an earlier run's, perhaps a build without the WebTransport
    /// claims) or none. Fetch it again against this one: the account's list, if loaded, and the
    /// most recently asked-for app menu (the page on screen). Other app menus are dropped, so
    /// their pages fetch them afresh when shown. `quiet`: an account's list that does not load
    /// leaves the one that is there, which was answered from the older probe.
    fn refetch_after_report(&mut self, quiet: bool) {
        self.refetch_owed = false;
        if matches!(
            self.state.profiles,
            ProfilesState::Ready(_) | ProfilesState::Failed
        ) {
            if quiet {
                self.reload_profiles_quietly();
            } else {
                self.load_profiles();
            }
        }
        let latest = self
            .state
            .app_profiles
            .iter()
            .max_by_key(|(_, entry)| entry.requested_at_unix_ms)
            .map(|(app_id, entry)| (*app_id, entry.requested_at_unix_ms));
        if let Some((app_id, requested_at)) = latest {
            self.state.app_profiles.retain(|id, _| *id == app_id);
            self.load_app_profiles(app_id, self.now_unix_ms.max(requested_at));
        }
    }

    /// Before the launch options are loaded: post the report this run holds and the server has
    /// not stored, so they are answered from it rather than from whatever an earlier run left
    /// (`device_no_webtransport` from a build without the claims). A POST that does not store
    /// is tried again no sooner than [`REPORT_RETRY_MS`] later; the options load either way.
    fn ensure_report_stored(&mut self) {
        let Some(capabilities) = self.unstored_report.clone() else {
            return;
        };
        if self
            .report_failed_at_ms
            .is_some_and(|at| self.now_monotonic_ms.saturating_sub(at) < REPORT_RETRY_MS)
        {
            return;
        }
        self.control.set_request_limit(Some(REPORT_POST_LIMIT));
        let posted = self.post_capabilities(&capabilities);
        self.control.set_request_limit(None);
        match posted {
            Ok(()) => self.certifications_dirty = false,
            // Nothing to post it with until the vault opens.
            Err(ControlFailure::NoDeviceKey) => {
                self.update_repeats = false;
                self.note_capability_report_unaddressable();
            }
            // About the whole sign-in or this build, as for the options.
            Err(error @ (ControlFailure::Authentication | ControlFailure::Incompatible { .. })) => {
                self.update_repeats = false;
                self.record_control_failure(error);
            }
            // Advisory: the options still load, from the old probe, and the page says nothing
            // the server did not. The cause alone, for the words can name the server.
            Err(error) => {
                self.update_repeats &= may_be_accepted_later(&error);
                let cause = error.cause();
                crate::log_line!("player: the capability report was not stored: {cause:?}");
            }
        }
    }

    /// Log, once per player, that the advisory capability report has no address (no device key).
    fn note_capability_report_unaddressable(&mut self) {
        if !self.capability_skip_logged {
            self.capability_skip_logged = true;
            crate::log_line!(
                "player: no device key is available; skipping the advisory capability report"
            );
        }
    }

    /// `POST` the report and remember it (with the monotonic time, once the shell has ticked) so
    /// a later launch can tell when it has aged out.
    fn post_capabilities(&mut self, capabilities: &Capabilities) -> Result<(), ControlFailure> {
        let report = capabilities
            .clone()
            .with_certifications(self.profile_certifications.clone());
        if let Err(error) = self.control.report_capabilities(&report) {
            self.report_failed_at_ms = Some(self.now_monotonic_ms);
            return Err(error);
        }
        // Before the first `Synchronize` the clock reads 0, which is "no reading", not an age.
        let posted_at = (self.now_monotonic_ms > 0).then_some(self.now_monotonic_ms);
        self.last_report = Some((capabilities.clone(), posted_at));
        self.unstored_report = None;
        self.report_failed_at_ms = None;
        self.report_stored = true;
        self.refetch_owed |= std::mem::take(&mut self.update_owed);
        Ok(())
    }

    fn load_library(&mut self, now_unix_ms: i64) {
        if !self.signed_in_to("load the library") {
            return;
        }
        self.state.library = LibraryState::Loading;
        match self.control.load_library() {
            Ok(items) => {
                self.state.library = LibraryState::Ready {
                    items,
                    loaded_at_unix_ms: now_unix_ms,
                }
            }
            Err(error) => {
                self.state.library = LibraryState::Failed;
                self.record_control_failure(error);
            }
        }
    }

    fn load_profiles(&mut self) {
        if !self.signed_in_to("load the profiles") {
            return;
        }
        self.ensure_report_stored();
        self.state.profiles = ProfilesState::Loading;
        match self.control.load_profiles() {
            Ok(mut profiles) => {
                resolve_profile_eligibility(&mut profiles, self.decodable, self.decode_heights);
                self.state.profiles = ProfilesState::Ready(profiles);
            }
            Err(error) => {
                self.state.profiles = ProfilesState::Failed;
                self.record_control_failure(error);
            }
        }
    }

    /// [`Self::load_profiles`], but what does not load changes nothing.
    fn reload_profiles_quietly(&mut self) {
        match self.control.load_profiles() {
            Ok(mut profiles) => {
                resolve_profile_eligibility(&mut profiles, self.decodable, self.decode_heights);
                self.state.profiles = ProfilesState::Ready(profiles);
            }
            Err(error @ (ControlFailure::Authentication | ControlFailure::Incompatible { .. })) => {
                self.record_control_failure(error)
            }
            Err(error) => {
                // The cause alone, for the words can name the server.
                let cause = error.cause();
                crate::log_line!("player: the profiles were not loaded again: {cause:?}")
            }
        }
    }

    fn load_app_profiles(&mut self, app_id: Uuid, now_unix_ms: i64) {
        if !self.signed_in_to("load an app's profiles") {
            return;
        }
        self.ensure_report_stored();
        let entry = self
            .state
            .app_profiles
            .entry(app_id)
            .or_insert_with(|| AppProfiles {
                status: AccountStatus::Loading,
                profiles: None,
                requested_at_unix_ms: now_unix_ms,
                network_measured: None,
            });
        entry.status = AccountStatus::Loading;
        entry.requested_at_unix_ms = now_unix_ms;
        let result = self.control.load_app_menu(app_id);
        let decodable = self.decodable;
        let decode_heights = self.decode_heights;
        let failure = match result {
            Ok(ProfileMenu {
                mut profiles,
                network_measured,
            }) => {
                resolve_profile_eligibility(&mut profiles, decodable, decode_heights);
                if let Some(entry) = self.state.app_profiles.get_mut(&app_id) {
                    entry.status = AccountStatus::Ready;
                    entry.profiles = Some(profiles);
                    entry.network_measured = network_measured;
                }
                None
            }
            Err(error) => {
                if let Some(entry) = self.state.app_profiles.get_mut(&app_id) {
                    entry.status = AccountStatus::Failed;
                }
                Some(error)
            }
        };
        // The page says so beside its settings line (with Retry); only what concerns the whole
        // sign-in or this build is the player's problem, as for the highlights.
        if let Some(error) = failure {
            if matches!(
                error,
                ControlFailure::Authentication | ControlFailure::Incompatible { .. }
            ) {
                self.record_control_failure(error);
            }
        }
    }

    fn load_highlights(&mut self, now_unix_ms: i64) {
        if !self.signed_in_to("load the highlights") {
            return;
        }
        self.state.highlights = HighlightsState::Loading;
        match self.control.load_highlights() {
            Ok(items) => {
                self.state.highlights = HighlightsState::Ready {
                    items,
                    loaded_at_unix_ms: now_unix_ms,
                }
            }
            Err(error) => {
                self.state.highlights = HighlightsState::Failed;
                // The rail is decoration: a failed fetch is no rail, silently (the web client's
                // `setHighlights([])`), not the player's problem banner. A failure that says
                // something about the whole sign-in or this build (the token refused, the version
                // gate) is still reported, as from any other call.
                if matches!(
                    error,
                    ControlFailure::Authentication | ControlFailure::Incompatible { .. }
                ) {
                    self.record_control_failure(error);
                }
            }
        }
    }

    fn load_home_layout(&mut self) {
        if !self.signed_in_to("load the home layout") {
            return;
        }
        self.state.home_layout = HomeLayoutState::Loading;
        match self.control.load_home_layout() {
            Ok(None) => self.state.home_layout = HomeLayoutState::Unavailable,
            Ok(Some(document)) => match parse_home_layout(&document) {
                Ok(sections) => self.state.home_layout = HomeLayoutState::Ready(sections),
                Err(error) => {
                    crate::log_line!("player: {error}; the built-in home layout stays");
                    self.state.home_layout = HomeLayoutState::Failed;
                }
            },
            Err(error) => {
                self.state.home_layout = HomeLayoutState::Failed;
                // Best-effort read, like highlights (amendment 101, client rule 4): a 5xx or
                // transport error renders the built-in Home rather than putting an error in the
                // problem slot; only sign-in or version-gate failures escalate.
                let _ = self.report_background_failure(error);
            }
        }
    }

    /// Toggle `app_id`'s favourite mark. Applied to [`PlayerState::library`] before the request is
    /// sent (a shell must see the heart move immediately, not a round trip later) and rolled back
    /// to the prior value if the server call fails — an optimistic update the server did not
    /// confirm must not be left standing, or the shell's state silently disagrees with the
    /// server's from then on.
    fn set_favourite(&mut self, app_id: Uuid, favourite: bool) {
        if !self.signed_in_to("change your favourites") {
            return;
        }
        let LibraryState::Ready { items, .. } = &mut self.state.library else {
            return self.invalid("load the library before favouriting an app");
        };
        let Some(item) = items.iter_mut().find(|item| item.id == app_id) else {
            return self.invalid("no such app in the loaded library");
        };
        let previous = item.favourite;
        if previous == favourite {
            // Already in the desired state; nothing to send and nothing to roll back.
            return;
        }
        item.favourite = favourite;
        if let Err(error) = self.control.set_favourite(app_id, favourite) {
            if let LibraryState::Ready { items, .. } = &mut self.state.library {
                if let Some(item) = items.iter_mut().find(|item| item.id == app_id) {
                    item.favourite = previous;
                }
            }
            self.record_control_failure(error);
        }
    }

    // --- discovery and reattach --------------------------------------------------

    fn discover_sessions(&mut self) {
        if !self.signed_in_to("look for running sessions") {
            return;
        }
        match self.control.list_sessions() {
            Ok(sessions) => {
                // Only sessions that can actually be resumed are offered: presenting a terminal
                // record invites a click that can only fail.
                self.state.resumable_sessions = sessions
                    .into_iter()
                    .filter(|session| session.state.is_resumable())
                    .collect();
                self.state.sessions_list = SessionsList::Read;
            }
            Err(error) => {
                self.state.resumable_sessions.clear();
                self.state.sessions_list = SessionsList::Failed;
                self.record_control_failure(error);
            }
        }
    }

    /// `relaunch`: a ladder that exhausts before the first frame falls back to a fresh launch of
    /// the same app ([`PlayerAction::ReattachTo`]); without it, any launch failure before the
    /// first frame detaches and leaves the session running ([`PlayerAction::RejoinTo`]).
    fn reattach_to(&mut self, session_id: Uuid, relaunch: bool) {
        if !self.signed_in_to("resume a session") {
            return;
        }
        if !self
            .state
            .resumable_sessions
            .iter()
            .any(|session| session.id == session_id)
        {
            // A stale click on a session the server no longer offers must not open the wrong one.
            return self.invalid("that session is no longer available to resume");
        }
        if self.has_live_session() {
            return self.invalid("one Photon process may present only one active stream");
        }
        if !self.ensure_clean_slate() {
            return;
        }
        // The cached record can be stale: it was populated by an earlier `DiscoverSessions`, or
        // (a cold-process resume) carried over from a run that ended before this one started. A
        // session that died server-side in the meantime — the host lost it, the game exited, a
        // previous attach's recovery ladder exhausted and deleted it — must not be reattached to
        // blind; that is exactly the shape of "resume a session no longer there" that leaves ICE
        // spinning forever with nothing on the other end (CONNECT-SPEC step 5/8: validate before
        // reattaching). The state is re-read here, right before it is used, and the freshly read
        // record — not the cached one — is what the session below is built from.
        let record = match self.control.session(session_id) {
            Ok(record) if record.state.is_resumable() => record,
            Ok(record) => {
                self.state
                    .resumable_sessions
                    .retain(|session| session.id != session_id);
                return self.set_problem(PlayerProblem::new(
                    ProblemKind::Control,
                    format!(
                        "that session is no longer resumable (server reports it {})",
                        record.state.label()
                    ),
                    false,
                ));
            }
            Err(error) => {
                self.state
                    .resumable_sessions
                    .retain(|session| session.id != session_id);
                return self.record_control_failure(error);
            }
        };
        // A session another client started (a web client on a `webtransport` profile) can show up
        // here. It is not Photon's to delete, so it is only declined: nothing is attached, no
        // signaling is minted and no DELETE is sent. It stays listed; picking it again says the
        // same thing.
        if !transport_is_webrtc(record.transport.as_deref()) {
            let transport = record.transport.clone().unwrap_or_default();
            return self.set_problem(unsupported_transport_problem(&transport));
        }
        self.state.problem = None;
        // The previous session's end reason is not this one's (ACC-129): a shell reads its
        // arrival as "the server ended the session you are watching".
        self.state.session_end_reason = None;
        self.reset_media_runtime();
        // Armed here, after `reset_media_runtime` has cleared any stale one: if this reattach's
        // own recovery ladder exhausts before the session ever plays in this process, that is a
        // resume that turned out to be unreachable, not a launch this client is responsible for
        // having broken — `schedule_next_attempt` reads this to fall back to a fresh launch of
        // the same app instead of failing (CONNECT-SPEC step 8 has no lower rung once reattach
        // itself cannot land).
        self.reattach_relaunch = relaunch.then_some(LaunchIntent {
            manual_dimensions: None,
            codec: None,
            app_id: record.app_id,
            // The server does not name the profile a running session was launched with
            // (`SessionRecord` carries no `profile_id`), so the fallback launch takes the
            // server's default — the same choice an ordinary launch makes when the caller omits
            // one.
            profile_id: None,
            microphone: record.stream.microphone_granted,
            pyrowave: false,
        });
        self.rejoin_only = !relaunch;
        self.launch_microphone = record.stream.microphone_granted;
        // A resume is a launch of this player's as far as a shell's loader is concerned: it is
        // numbered like one, so a shell tells it apart from the session it replaces even when
        // both are the same server session (a takeover taken back).
        self.launches_started += 1;
        self.legacy_reveal = LegacyReveal::default();
        self.held_revision = None;
        self.state.connection = Default::default();
        self.state.session = Some(ActiveSession {
            id: None,
            app_id: record.app_id,
            phase: PlaybackPhase::Launching,
            server_state: None,
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            // Negotiated is not unmuted: the send branch attaches muted with its device closed,
            // and only a `SetMicrophone` opens it (U12; the web client starts every session off).
            microphone: false,
            stream_health: StreamHealth::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: LaunchProgress {
                launch: self.launches_started,
                start: self.start,
                resumed: true,
                ..LaunchProgress::default()
            },
            decoded_codec: None,
            transport_fallback: None,
            swap_target: None,
            started_at_unix_ms: record.started_at_unix_ms,
        });
        self.set_session_id(record.id);
        match self.timed(|control| control.mint_signaling(session_id)) {
            Ok(signaling) => {
                // `mint_signaling` is `POST /v1/sessions/{id}/signaling-token`: replacement
                // coordinates for an already-launched session (CONNECT-SPEC step 8), whether this
                // process attached the session before (same-process recovery) or never has (a
                // cold-process resume via `ReattachTo`). Either way the host has no offer buffered
                // for a new socket and expects the open-time `restart_ice` hint.
                self.note_signaling(signaling, true);
                self.apply_server_record(record);
                self.attach_if_possible();
            }
            Err(error) => {
                // A server that declines is not a client that broke, and the two deserve
                // different affordances: "try another host / wait / upgrade" against "something
                // went wrong". `Rejected` is terminal either way (NCR-11).
                let event = if is_admission_rejection(&error) {
                    PlaybackEvent::Rejected
                } else {
                    PlaybackEvent::Failed
                };
                self.apply_playback_event(event);
                self.record_control_failure(error);
            }
        }
    }

    // --- launch ------------------------------------------------------------------

    /// Only measured/reported decode support may be offered as an explicit launch choice.
    pub fn supported_launch_codecs(&self) -> Vec<PlayerCodec> {
        let Some(caps) = self.decodable else {
            return Vec::new();
        };
        [
            (PlayerCodec::H264, caps.h264),
            (PlayerCodec::H265, caps.hevc),
            (PlayerCodec::Av1, caps.av1),
        ]
        .into_iter()
        .filter_map(|(codec, supported)| supported.then_some(codec))
        .collect()
    }

    pub fn supported_launch_height(&self, codec: Option<PlayerCodec>) -> u32 {
        launch_height_for_codec(self.decode_heights, codec)
    }

    /// Re-post the capability report when it is older than the server's 10-minute window, so
    /// PyroWave Auto and the codec rungs resolve against a fresh probe.
    ///
    /// Best effort: the protocol says a client SHOULD re-post, and a stale or absent report only
    /// floors the codec rungs and leaves Auto without a measurement. The launch still works, so a
    /// refused or rate-limited re-post is logged and the launch goes ahead on the old report.
    fn refresh_stale_capability_report(&mut self) {
        let Some((capabilities, posted_at)) = self.last_report.clone() else {
            return;
        };
        if !capability_report_due(posted_at, self.now_monotonic_ms, REPORT_BEFORE_EVERY_LAUNCH) {
            return;
        }
        // The server stamps `measured_at` when it stores the probe, so network figures measured
        // at login would look fresh to Auto's window. Send none rather than stale ones.
        let report = capabilities.without_network_measurements();
        if let Err(error) = self.post_capabilities(&report) {
            if matches!(error, ControlFailure::NoDeviceKey) {
                self.note_capability_report_unaddressable();
                return;
            }
            // The cause alone, for the words can name the server.
            let cause = error.cause();
            crate::log_line!(
                "player: capability report refresh before launch failed, launching on the old one: {cause:?}"
            );
            // Not lost: posted again before the launch options are next loaded. The browser build
            // still launches safely meanwhile: it asks for WebRTC (`launch_transport`).
            if self.unstored_report.is_none() {
                self.unstored_report = Some(report);
            }
        }
    }

    fn launch_manual(
        &mut self,
        app_id: Uuid,
        profile_id: String,
        microphone: bool,
        codec: Option<PlayerCodec>,
    ) {
        if !self.signed_in_to("start a game") {
            return;
        }
        // Refresh membership and dimensions; never trust sizes supplied by a shell or invent a rung.
        // The server remains authoritative for app allow-list, entitlement, encoder and admission.
        self.load_profiles();
        // The server's own cap on the profile stands: a server-`ineligible` profile is refused at
        // launch (`409 profile_ineligible`), and the projection never turns one eligible.
        let found = match &self.state.profiles {
            ProfilesState::Ready(profiles) => {
                profiles.iter().find(|p| p.id == profile_id).map(|p| {
                    let rung = p
                        .rungs
                        .iter()
                        .filter(|r| codec.is_none() || r.codec == codec)
                        .min_by_key(|r| r.position)
                        .cloned();
                    (p.eligible || p.risky, rung)
                })
            }
            _ => None,
        };
        let Some((profile_allowed, Some(rung))) = found else {
            return self.invalid("the selected profile or codec is no longer available");
        };
        // A risky rung is advice (a warning here); an ineligible one, or a profile the server
        // caps, is not launched.
        if !profile_allowed || !(rung.eligible || rung.risky) {
            return self.invalid("the selected profile or rung is no longer eligible");
        }
        let Some(caps) = self.decodable else {
            return self.invalid("this device has not confirmed decoder support");
        };
        let supported = match codec {
            Some(PlayerCodec::H264) => caps.h264,
            Some(PlayerCodec::H265) => caps.hevc,
            Some(PlayerCodec::Av1) => caps.av1,
            None => caps.h264, // Auto retains the protocol's H.264 fallback.
        };
        if !supported
            || rung.height
                > match codec {
                    Some(PlayerCodec::H265) => self.decode_heights[1],
                    Some(PlayerCodec::Av1) => self.decode_heights[2],
                    _ => self.decode_heights[0],
                }
            || rung.width == 0
            || rung.height == 0
            || rung.fps == 0
        {
            return self
                .invalid("the selected stream exceeds this device's confirmed decoder support");
        }
        self.launch(LaunchIntent {
            app_id,
            profile_id: Some(profile_id),
            microphone,
            codec,
            manual_dimensions: Some((rung.width, rung.height, rung.fps)),
            pyrowave: false,
        });
    }

    fn launch(&mut self, intent: LaunchIntent) {
        // Also reached from inside policy (a stale reattach relaunches), not only by dispatch.
        if self.cancel.is_shutting_down() {
            return;
        }
        if !self.signed_in_to("start a game") {
            return;
        }
        // Before anything below touches the engine: a launch that comes late never stops the
        // stream that is up. A session already being ended is finished off further down.
        if self.session_phase_is_live() {
            return self.invalid("one Photon process may present only one active stream");
        }
        // There is no refresh endpoint, so a token that expires mid-stream cannot be renewed and
        // the session dies with it. Refusing an expired token is obvious; refusing to *start* on
        // an expiring one is the point — a launch is the longest-lived thing this client does, and
        // beginning one that is about to lose its credentials wastes an encode reservation and
        // strands the user mid-game (P92-6).
        match self.token_expiry() {
            TokenExpiry::Expired => {
                return self.set_problem(PlayerProblem::new(
                    ProblemKind::Authentication,
                    "your session has expired; sign in again before launching",
                    false,
                ));
            }
            TokenExpiry::Expiring => {
                return self.set_problem(PlayerProblem::new(
                    ProblemKind::Authentication,
                    "your session is about to expire; sign in again before launching",
                    false,
                ));
            }
            TokenExpiry::Fresh => {}
        }
        // A launch in place of a session that was lost comes within one action (#487), so the held
        // report has not counted yet; the server is about to choose by it.
        if let Some(held) = self.held_decoders.take() {
            self.count_decoders(&held);
        }
        self.refresh_stale_capability_report();
        if let Some(codec) = intent
            .codec
            .as_ref()
            .filter(|_| intent.manual_dimensions.is_none())
        {
            if !codec_decodable(self.decodable, Some(codec)) {
                return self
                    .invalid("this device has not confirmed support for the selected codec");
            }
            // stream.codec skips the server's rung clamps. Re-read their eligibility verdict
            // immediately before using it; never let a stale shell choice force a failed rung.
            //
            // The verdict that matters is the chosen rung's, not the profile's: Quasar rates a
            // profile by its top rung, so an AV1-first ladder is `risky` on a device without AV1
            // while its HEVC and H.264 rungs are clean (ACC-141). A server-`ineligible` profile
            // is still refused whatever its rungs say (the projection never turns one eligible,
            // dropped rungs or not), and so is a rung taller than this codec's confirmed decode
            // height, which the manual envelope and the shells' launch options already enforce.
            self.load_profiles();
            let allowed = match &self.state.profiles {
                ProfilesState::Ready(profiles) => profiles.iter().any(|profile| {
                    Some(&profile.id) == intent.profile_id.as_ref()
                        && (profile.eligible || profile.risky)
                        && profile
                            .rungs
                            .iter()
                            .filter(|rung| rung.codec.as_ref() == Some(codec))
                            .min_by_key(|rung| rung.position)
                            .is_some_and(|rung| {
                                rung_is_clean(rung)
                                    && rung_fits_decoder(rung, self.decodable, self.decode_heights)
                            })
                }),
                _ => false,
            };
            if !allowed {
                return self.invalid("the selected codec and profile are no longer eligible");
            }
        }
        if !self.ensure_clean_slate() {
            return;
        }
        if self.has_live_session() {
            return self.invalid("one Photon process may present only one active stream");
        }
        self.state.problem = None;
        self.launch_retry = None;
        self.launch_attempt = 0;
        self.closing_since_ms = None;
        self.last_launch_outcome = None;
        self.state.session_end_reason = None;
        self.takeover_retry = [None; 2];
        self.audio_lost = false;
        self.audio_retry = None;
        self.video_answer_declined = false;
        // Names the state the next user-reported failure will otherwise have to be guessed from:
        // which surface `reset_media_runtime` is about to discard, and whether there was a
        // previous attempt's runtime (`media_configured`/`media_started`) to reset at all. A
        // relaunch that silently attaches onto a stale surface (the bug this line was added to
        // diagnose) shows up here as "surface kind before reset: MetalLayer" on a launch that is
        // not the process's first.
        crate::log_line!(
            "player: launch — surface kind before reset: {:?}, resetting previous session \
             runtime: {}",
            self.runtime.surface.kind,
            self.media_configured || self.media_started || self.media_attached
        );
        self.reset_media_runtime();
        self.cancel.reset();
        self.launch_microphone = intent.microphone;
        self.launches_started += 1;
        self.legacy_reveal = LegacyReveal::default();
        self.held_revision = None;
        self.state.connection = Default::default();
        self.state.session = Some(ActiveSession {
            id: None,
            app_id: intent.app_id,
            phase: PlaybackPhase::Launching,
            server_state: None,
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            // Negotiated is not unmuted: the send branch attaches muted with its device closed,
            // and only a `SetMicrophone` opens it (U12; the web client starts every session off).
            microphone: false,
            stream_health: StreamHealth::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: LaunchProgress {
                launch: self.launches_started,
                start: self.start,
                ..LaunchProgress::default()
            },
            decoded_codec: None,
            transport_fallback: None,
            swap_target: None,
            started_at_unix_ms: None,
        });
        self.submit_launch(&intent);
    }

    /// Send the launch request and apply whatever comes back. Split from [`Self::launch`] so an
    /// automatic retry resubmits the *same* request without re-running the pre-flight checks or
    /// resetting the media runtime it already reset.
    fn submit_launch(&mut self, intent: &LaunchIntent) {
        // The wait is over once the request goes; a refusal arms the next one.
        if let Some(session) = self.state.session.as_mut() {
            session.progress.retry = None;
        }
        let outcome = self.control.launch(intent, &self.cancel.clone());
        if self.cancel.is_cancelled() {
            // The user cancelled while the request was in flight. Whatever came back is abandoned
            // deterministically — including tearing down a session the server did create, so a
            // cancelled launch never leaks a running session.
            return self.abandon_launch(outcome);
        }
        match outcome {
            Ok(launched)
                if !transport_is_webrtc(launched.session.transport.as_deref())
                    && (!webtransport_playable() || launched.webtransport.is_none()) =>
            {
                // The server planned a session this WebRTC-only client cannot play. It already
                // holds an encode reservation and the user's quota, so release it through the
                // ordinary stop path before reporting the refusal.
                let transport = launched.session.transport.clone().unwrap_or_default();
                self.set_session_id(launched.session.id);
                self.server_cleanup_pending = true;
                self.pending_signaling = None;
                // Set before the release, which annotates the standing problem rather than
                // replacing it. If the DELETE is refused with a 426, this problem still wins: the
                // launch itself was accepted, so the refusal is not what ended it, and the same
                // version gate answers the very next call, where it surfaces as the
                // update-required problem anyway.
                self.set_problem(unsupported_transport_problem(&transport));
                self.apply_playback_event(PlaybackEvent::StopRequested);
                self.finish_stop();
            }
            Ok(launched) => {
                // A WebTransport session connects there first; `signaling` stays its fallback.
                self.pending_webtransport = launched.webtransport;
                // `POST /v1/sessions` fresh coordinates (CONNECT-SPEC step 7): silent on open.
                self.note_signaling(launched.signaling, false);
                self.apply_server_record(launched.session);
                self.attach_if_possible();
            }
            Err(error) => {
                let Some(error) = self.schedule_launch_retry(intent, error) else {
                    return;
                };
                // A server that declines is not a client that broke, and the two deserve
                // different affordances: "try another host / wait / upgrade" against "something
                // went wrong". `Rejected` is terminal either way (NCR-11).
                let event = if is_admission_rejection(&error) {
                    PlaybackEvent::Rejected
                } else {
                    PlaybackEvent::Failed
                };
                self.apply_playback_event(event);
                self.record_control_failure(error);
            }
        }
    }

    /// Decide whether a refused launch is retried on the client's own clock, and arm the retry if
    /// so. Returns `true` when it is waiting out a delay, `false` when the refusal is final (the
    /// caller then reports it).
    ///
    /// The retry is bounded by the launch watchdog, not by a count: the session stays in
    /// `Launching`, the admission clock keeps running, and when it expires `fail_launch` clears
    /// the pending retry. The one extra bound is [`CLOSING_WAIT`] for a closing previous session,
    /// which has no server-side deadline at all.
    ///
    /// Returns `None` when a retry is armed, or the failure to report (possibly reworded) when the
    /// refusal is final.
    fn schedule_launch_retry(
        &mut self,
        intent: &LaunchIntent,
        mut error: ControlFailure,
    ) -> Option<ControlFailure> {
        let closing = self.holder_is_closing(&error);
        let jitter = self
            .retry_jitter_seed
            .map(|seed| seed ^ self.now_monotonic_ms);
        let Some(mut outcome) = launch_outcome(&error, self.launch_attempt, closing, jitter) else {
            return Some(error);
        };
        let mut retry = outcome.retry;
        if let LaunchRetry::After(delay) = retry {
            if outcome.kind == crate::launch_outcome::LaunchOutcomeKind::PreviousSessionClosing {
                let since = *self.closing_since_ms.get_or_insert(self.now_monotonic_ms);
                let waited = self.now_monotonic_ms.saturating_sub(since);
                if u128::from(waited) + delay.as_millis() > CLOSING_WAIT.as_millis() {
                    // Out of patience: report the plain conflict. The session it names is the
                    // one that was closing, probably gone by now, so the problem must not offer
                    // "go to your running session" for it.
                    outcome =
                        launch_outcome(&error, self.launch_attempt, false, None).unwrap_or(outcome);
                    retry = LaunchRetry::Never;
                    drop_closed_holder(&mut error);
                }
            }
        }
        self.last_launch_outcome = Some(outcome.clone());
        let LaunchRetry::After(delay) = retry else {
            return Some(error);
        };
        if let Some(secs) = error.retry_after_secs() {
            // A server that asks for patience gets it: the admission watchdog must not fire
            // inside the backoff the server itself requested.
            self.grant_retry_after_grace(secs.min(RETRY_AFTER_MAX.as_secs()));
        }
        let due_at_ms = self
            .now_monotonic_ms
            .saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
        self.launch_retry = Some(PendingLaunchRetry {
            intent: intent.clone(),
            refusal: error,
            due_at_ms,
        });
        self.launch_attempt = self.launch_attempt.saturating_add(1);
        let wait = LaunchWait {
            kind: outcome.kind,
            delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            due_at_ms,
            remaining_ms: due_at_ms.saturating_sub(self.now_monotonic_ms),
            attempt: self.launch_attempt,
        };
        if let Some(session) = self.state.session.as_mut() {
            session.state_detail = Some(outcome.message);
            session.progress.retry = Some(wait);
        }
        None
    }

    /// Whether a `home_in_use` holder is on its way out. The 409 does not say, so read the session
    /// it names; an unreadable one counts as not closing, which is the conservative answer (no
    /// automatic retry).
    fn holder_is_closing(&mut self, error: &ControlFailure) -> bool {
        let ControlFailure::SessionInUse {
            session_id: Some(holder),
            reason: None,
            ..
        } = error
        else {
            return false;
        };
        matches!(
            self.control.session(*holder),
            Ok(record) if matches!(
                record.state,
                ServerSessionState::Stopping | ServerSessionState::Stopped
            )
        )
    }

    /// Resubmit a launch whose retry delay has elapsed. Returns `true` when it did (or when the
    /// launch has since ended), so the caller skips the rest of the tick.
    fn resubmit_due_launch(&mut self) -> bool {
        let Some(due_at_ms) = self.launch_retry.as_ref().map(|pending| pending.due_at_ms) else {
            return false;
        };
        // Cancel is checked before the due time: a cancel must land now, not up to a minute later.
        if self.cancel.is_cancelled() {
            self.launch_retry = None;
            self.abandon_launch(Err(ControlFailure::other("launch cancelled", false)));
            return true;
        }
        if self.now_monotonic_ms < due_at_ms {
            return false;
        }
        let Some(pending) = self.launch_retry.take() else {
            return false;
        };
        if self.cancel.is_cancelled() {
            // Cancelled from another thread while the retry was waiting: nothing is in flight, so
            // there is nothing to tear down, but the cancel must still land.
            self.abandon_launch(Err(ControlFailure::other("launch cancelled", false)));
            return true;
        }
        self.submit_launch(&pending.intent);
        true
    }

    /// Why the server ended the current session, when it said (P06-016). `GameExited` and
    /// `EntitlementRevoked` are both clean ends: the player is back at the library, with a
    /// [`ProblemKind::SessionEnded`] notice for a revoked entitlement and nothing for a game that
    /// exited. The same value is [`PlayerState::session_end_reason`], which the FFI carries.
    pub fn last_session_end(&self) -> Option<SessionEndReason> {
        self.state.session_end_reason
    }

    /// The typed outcome of the most recent refused launch, if any (P06-016). Rust-side only: the
    /// shells see a final refusal through the problem's kind, `launch_refusal`, `retryable`,
    /// `retry_after_secs` and message.
    pub fn last_launch_outcome(&self) -> Option<&LaunchOutcome> {
        self.last_launch_outcome.as_ref()
    }

    fn abandon_launch(&mut self, outcome: Result<LaunchResult, ControlFailure>) {
        if let Ok(launched) = outcome {
            // The server committed a session before the cancel landed. Tear it down rather than
            // leaving it to the reaper: it holds an encode reservation and the user's quota.
            self.set_session_id(launched.session.id);
            self.server_cleanup_pending = true;
        }
        self.pending_signaling = None;
        self.apply_playback_event(PlaybackEvent::StopRequested);
        self.finish_stop();
        self.cancel.reset();
    }

    /// Refuse to start anything while a previous stream is still being torn down — unless the
    /// teardown has failed so often that retrying it is pointless, in which case the engine
    /// instance is abandoned so the user is not locked out forever (POL-23).
    fn ensure_clean_slate(&mut self) -> bool {
        if !self.media_started && !self.server_cleanup_pending {
            return true;
        }
        self.retry_terminal_cleanup();
        if !self.media_started && !self.server_cleanup_pending {
            return true;
        }
        if self.cleanup_attempts >= MAX_CLEANUP_ATTEMPTS {
            self.force_drop_media();
            return true;
        }
        self.invalid("previous stream cleanup is still in progress");
        false
    }

    /// Give up on an engine that will not shut down: forget it holds anything, and say so. The
    /// alternative — refusing every future launch forever — is strictly worse for the user, and
    /// the engine's own resources are released when the `Player` is dropped.
    fn force_drop_media(&mut self) {
        self.recovery.detached();
        self.signaling.socket_replaced(self.policy_now_ms());
        self.media_started = false;
        self.media_attached = false;
        self.media_ready = false;
        self.awaiting_video_after_recovery = false;
        self.video_owes_frame = false;
        self.reset_stall_watch();
        self.pending_signaling = None;
        self.server_cleanup_pending = false;
        self.cleanup_attempts = 0;
        self.set_problem(PlayerProblem::new(
            ProblemKind::Media,
            "the previous stream would not shut down cleanly and was abandoned",
            true,
        ));
    }

    // --- swap and microphone ------------------------------------------------------

    fn swap_app(&mut self, app_id: Uuid) {
        let Some(session_id) = self.live_session_id() else {
            return self.invalid("swap requires a running session");
        };
        if !self.is_playing() {
            return self.invalid("swap requires the stream to be playing");
        }
        if self.swapping_to.is_some() {
            return self.invalid("a swap is already in progress");
        }
        match self.control.swap_app(session_id, app_id) {
            Ok(()) => {
                self.swap_from = self.state.session.as_ref().map(|session| session.app_id);
                self.swapping_to = Some(app_id);
                if let Some(session) = self.state.session.as_mut() {
                    session.swap_target = Some(app_id);
                }
                self.swap_announced = false;
                self.swap_seen_swapping = false;
                self.swap_fence = self
                    .state
                    .session
                    .as_ref()
                    .and_then(|session| session.progress.lifecycle.as_ref())
                    .and_then(|lifecycle| lifecycle.last_swap)
                    .map(|swap| swap.swap_id);
                self.apply_playback_event(PlaybackEvent::SwapStarted);
            }
            Err(error) => self.record_control_failure(error),
        }
    }

    fn set_microphone(&mut self, enabled: bool, device_id: Option<String>) {
        if !self.is_playing() {
            return self.invalid("the microphone can only be changed while playing");
        }
        if !self.launch_microphone {
            // The mic m-line rides the first and only audio offer. A session launched without one
            // cannot gain it, and pretending otherwise would silently do nothing.
            return self
                .invalid("this session was launched without a microphone; relaunch to enable one");
        }
        let outcome =
            lock(&self.media).execute(CandidateCommand::SetMicrophone { enabled, device_id });
        if let Err(error) = outcome {
            self.engine_problem(&error, true);
        }
    }

    /// Tell the attached engine whether the host's sound is held, and publish what it was told.
    /// Nothing attached: nothing to tell; the next attach applies it.
    fn apply_stream_audio_hold(&mut self) {
        if !self.media_attached {
            self.stream_audio_applied = None;
            self.state.stream_audio_held = false;
            return;
        }
        let held = self.hold_stream_audio;
        match lock(&self.media).execute(CandidateCommand::HoldStreamAudio(held)) {
            Ok(()) => {
                self.stream_audio_applied = Some(held);
                self.state.stream_audio_held = held;
            }
            // Not worth a stream: logged, and said again on the next heartbeat until the engine
            // takes it. What the engine holds is unknown until then; a hold that was in force
            // is assumed to be.
            Err(error) => {
                crate::log_line!("player: hold stream audio ({held}) refused: {error}");
                self.stream_audio_applied = None;
            }
        }
    }

    /// The heartbeat's half of the hold: an attached engine that has not accepted the wanted
    /// value is told again.
    fn follow_stream_audio_hold(&mut self) {
        if self.media_attached && self.stream_audio_applied != Some(self.hold_stream_audio) {
            self.apply_stream_audio_hold();
        }
    }

    fn set_audio_output(&mut self, device_uid: Option<String>) {
        // Unlike the microphone there is no launch-time gate: an output device is a local
        // rendering choice, not something the session negotiated.
        let outcome = lock(&self.media).execute(CandidateCommand::SetAudioOutput { device_uid });
        if let Err(error) = outcome {
            self.engine_problem(&error, true);
        }
    }

    // --- heartbeat ----------------------------------------------------------------

    /// What the recovery budgets and the stall clocks are charged, and what they are not.
    ///
    /// - **Charged: policy's own time.** A heartbeat blocks on its requests (the session poll,
    ///   the mint, the telemetry posts), 10 s for a connect and 30 s for a request against a
    ///   server that does not answer. Policy was there for all of it, and on such a server it is nearly all the time
    ///   there is: forgiven, no budget ever ended (#213 gate 6).
    /// - **Not charged: the time between** the end of one dispatch and the start of the next, if
    ///   there is more of it than [`stall_watch::STALL_CLOCK_MAX_GAP_MS`]. The machine slept, or
    ///   the process was suspended. Charged, one refused mint after a ten-minute sleep failed
    ///   the session with its `DELETE`.
    /// - **A sleep inside a request** looks like a slow request. Each is charged at most what it
    ///   can take by its own timeout ([`REQUEST_CHARGE_MAX_MS`]); the rest is not charged, and
    ///   the stall clocks start over ([`Self::timed`]).
    fn observe_gap(&mut self, now_monotonic_ms: u64) {
        let own = std::mem::take(&mut self.own_time_ms);
        let Some(last) = self.last_heartbeat_ms.replace(now_monotonic_ms) else {
            return;
        };
        let gap = now_monotonic_ms.saturating_sub(last).saturating_sub(own);
        if gap > stall_watch::STALL_CLOCK_MAX_GAP_MS {
            self.recovery.unobserved(gap);
            self.signaling.unobserved(gap);
            self.stall_watch.unobserved();
        }
    }

    fn synchronize(&mut self, now_monotonic_ms: u64, now_unix_ms: i64) {
        self.observe_gap(now_monotonic_ms);
        self.now_monotonic_ms = now_monotonic_ms;
        self.follow_stream_audio_hold();
        if let Some(wait) = self
            .state
            .session
            .as_mut()
            .and_then(|session| session.progress.retry.as_mut())
        {
            wait.remaining_ms = wait.due_at_ms.saturating_sub(now_monotonic_ms);
        }
        self.now_unix_ms = now_unix_ms;
        self.refresh_token_expiry(now_unix_ms);

        let Some((phase, pending_session_id)) = self
            .state
            .session
            .as_ref()
            .map(|session| (session.phase, session.id))
        else {
            self.drain_media_events();
            return;
        };
        if phase.is_terminal() {
            self.drain_media_events();
            self.retry_terminal_cleanup();
            return;
        }
        if phase == PlaybackPhase::Stopping {
            return self.finish_stop();
        }
        // Before the id check: a launch the server never acknowledged is exactly the case the
        // admission deadline exists for, and it has no session id to poll with.
        self.advance_launch_watchdog();
        self.advance_app_present_cap();
        if self
            .state
            .session
            .as_ref()
            .is_none_or(|session| session.phase.is_terminal())
        {
            return;
        }
        if self.resubmit_due_launch() {
            return;
        }
        let Some(session_id) = pending_session_id else {
            return;
        };

        match self.timed(|control| control.session(session_id)) {
            Ok(record) => {
                // Only once the stream plays again: while a re-attach is still pending, an
                // answered poll does not mean the next mint will work (#67).
                if self.is_playing()
                    && self
                        .transient_problem
                        .take()
                        .is_some_and(|raised| self.state.problem.as_ref() == Some(&raised))
                {
                    self.state.problem = None;
                }
                self.apply_server_record(record);
            }
            Err(error) => {
                let transient = matches!(
                    error,
                    ControlFailure::Other {
                        retryable: true,
                        ..
                    }
                );
                self.record_control_failure(error);
                if transient {
                    self.transient_problem = self.state.problem.clone();
                }
            }
        }
        if self.session_is_terminal() {
            self.shutdown_media();
            return;
        }
        // A 426 on the poll stops the session (`record_control_failure`); one left in `Stopping`
        // behind a retrying DELETE must not go on to attach or recover.
        if !self.session_phase_is_live() {
            return;
        }
        // Attach before draining: an engine that only just became attachable in this tick should
        // have its first events processed in the same tick, not one heartbeat later.
        self.attach_if_possible();
        self.drain_media_events();
        // Again after the drain: this tick's events may have advanced the ladder, and the next
        // stage's clock should start now rather than a heartbeat late.
        self.advance_launch_watchdog();
        // After the drain, so what the engine reported this tick counts before the clocks are
        // read; before `advance_recovery`, which performs the re-attach an escalation schedules.
        self.advance_stall_watch();
        self.advance_recovery();
        self.advance_takeover_retries();
        self.advance_audio_retries();
        self.flush_health(false);
        self.flush_trace_events(TraceFlush::Due);
    }

    fn refresh_token_expiry(&mut self, now_unix_ms: i64) {
        if let AuthenticationState::SignedIn {
            expires_at_unix_ms,
            expiry,
            ..
        } = &mut self.state.authentication
        {
            *expiry = expiry_at(*expires_at_unix_ms, now_unix_ms);
        }
    }

    // --- media events -------------------------------------------------------------

    fn drain_media_events(&mut self) {
        if !self.media_started {
            return;
        }
        let (output, frame_sample_span_ns) = {
            let mut media = lock(&self.media);
            let output = media.drain();
            (output, media.frame_sample_span_ns())
        };

        if let Some(observer) = self.event_observer.as_mut() {
            observer(&output);
        }

        // Percentiles are computed here, over a bounded window, and only the reduction crosses
        // the FFI boundary. Dropping these samples is what left the HUD unable to say anything
        // about how the stream was behaving (#101).
        self.stream_health.ingest(&output.metrics);
        if self.session_is_live()
            && output.metrics.iter().any(|sample| {
                matches!(
                    sample.name,
                    crate::media_candidate::MetricName::DecodeMs
                        | crate::media_candidate::MetricName::FrameAgeMs
                ) && sample.value.is_finite()
            })
        {
            self.decoded_this_attach = true;
        }
        for sample in &output.metrics {
            if sample.name == crate::media_candidate::MetricName::PresentIntervalMs
                && sample.value.is_finite()
                && sample.value > 0.0
                && self
                    .last_presentation_ns
                    .is_none_or(|at| sample.observed_at_ns > at)
            {
                if let Some(age) = self
                    .runtime
                    .clock
                    .now_ns()
                    .checked_sub(sample.observed_at_ns)
                {
                    if age < 1_000_000_000 {
                        self.last_presentation_ns = Some(sample.observed_at_ns);
                        self.presentation_fresh_until_ms = self
                            .now_monotonic_ms
                            .saturating_add((1_000_000_000 - age) / 1_000_000);
                    }
                }
            }
            self.diagnostics.record_metric(sample.name, sample.value);
        }

        for event in output.events {
            self.apply_media_event(event);
        }
        // What counts as evidence about the video now, read after this drain's events so a stop
        // or a `FirstFrame` in it is already applied:
        // - a frame observed after video last stopped (`video_frame_fence_ns`), by more than
        //   the span of frames the engine's samples describe
        //   (`MediaCandidate::frame_sample_span_ns`): a sample stamped inside that span of the
        //   stop may be of a frame from before it;
        // - nothing at all from peer connections that have not shown their `FirstFrame`
        //   (`attach_unproven`): until then a sample may be the replaced run's.
        let fence_ns = match self.video_frame_fence_ns {
            0 => 0,
            stopped_at => stopped_at.saturating_add(frame_sample_span_ns),
        };
        let mut fresh_frames_ns: Vec<u64> = if self.attach_unproven {
            Vec::new()
        } else {
            output
                .metrics
                .iter()
                .filter(|sample| is_video_frame_metric(sample) && sample.observed_at_ns > fence_ns)
                .map(|sample| sample.observed_at_ns)
                .collect()
        };
        fresh_frames_ns.sort_unstable();
        let video_frame_observed = !fresh_frames_ns.is_empty();
        // What the stall clocks read (`advance_stall_watch`): the engine's own count of what the
        // video peer receives, and frames.
        self.stall_frame_seen |= video_frame_observed;
        self.stall_heard_seen |= !self.attach_unproven
            && output.metrics.iter().any(|sample| {
                sample.name == crate::media_candidate::MetricName::VideoPeerHeard
                    && sample.value.is_finite()
                    && sample.value > 0.0
            });
        if video_frame_observed && self.session_is_live() && self.media_started {
            self.settle_on_frames(&fresh_frames_ns);
        }
        self.publish_stream_health();
    }

    /// Fresh video frames arrived (`drain_media_events`): what they prove.
    ///
    /// The rule (#151, #159, #172): frames flowing on the attachment that played return the
    /// session to `Playing`, whichever completion event is missing. `Recovered`, `Reattached`
    /// and `PeerConnected` each say the path may work again; only frames say it does, so they
    /// are what the session waits for and all it waits for.
    ///
    /// - **Attached, waiting for video, no video recovery in flight**: it plays.
    /// - **A video recovery the engine still reports in flight**: one frame proves little (a
    ///   buffered frame can still drain), so it plays once they have kept arriving for
    ///   [`stall_watch::FLOWING_FRAMES_PROOF_MS`]. An engine that never reports the recovery
    ///   complete would otherwise leave the session out of `Playing` over a moving picture.
    /// - **A signaling-only re-attach** is not waiting for video: it kept its picture and
    ///   reads `Playing` again when its socket does (`Reattached`). **In the backoff** there is
    ///   no attachment to play on. In both, frames settle `video_owes_frame`: the picture is
    ///   moving, so `Reattached` may count the video as kept.
    fn settle_on_frames(&mut self, observed_at_ns: &[u64]) {
        let video = peer_slot(PeerConnection::Video);
        // Timed by when the frames were observed, not by when policy drained them: a heartbeat
        // held up for seconds still delivers an unbroken run of frames.
        let flowing = self.frame_flow.frames(observed_at_ns);
        let in_flight = self.media_recovery_in_flight[video];
        if !self.media_attached {
            if self.signaling_episode_open && !in_flight {
                self.video_owes_frame = false;
            }
            // A parked re-attach and a picture that came back: the peers the re-attach was to
            // replace are showing frames, two seconds of them, so they are not lost and the
            // stream is worth one more try. The session is not marked playing on them: policy
            // gave the attachment up, and cannot know from frames alone that its signaling
            // socket is still there; a re-attach on the kept peers finds out, and plays.
            if self.recovery.parked() && flowing {
                self.peer_connections_lost = false;
                self.unpark_stall_reattach("the picture came back while the re-attach was parked");
            }
            return;
        }
        let awaiting = self.media_ready && self.awaiting_video_after_recovery;
        if (awaiting || self.waiting_for_video()) && (!in_flight || flowing) {
            self.play_on_frames();
        } else if self.signaling_episode_open && !in_flight {
            self.video_owes_frame = false;
        }
    }

    /// A session that has played is attached and out of `Playing` for want of video: an ICE
    /// recovery, or a re-attach that asked for the video. Not a signaling-only re-attach, which
    /// waits for its socket.
    fn waiting_for_video(&self) -> bool {
        self.watchdog.ever_played
            && self.media_attached
            && !self.signaling_only_recovery
            && self.state.session.as_ref().is_some_and(|session| {
                matches!(
                    session.phase,
                    PlaybackPhase::Reconnecting
                        | PlaybackPhase::Connecting
                        | PlaybackPhase::Signaling
                        | PlaybackPhase::WaitingForFirstFrame
                )
            })
    }

    /// The video is back, proven by frames: the session plays.
    fn play_on_frames(&mut self) {
        self.video_ice_pending = false;
        self.media_recovery_in_flight[peer_slot(PeerConnection::Video)] = false;
        self.media_ready = true;
        self.awaiting_video_after_recovery = false;
        self.video_owes_frame = false;
        self.peer_connections_lost = false;
        if !self.signaling_episode_open || self.replacement_socket_open {
            // The outage is over: the socket is confirmed (or was never in question).
            self.signaling_came_back();
            self.clear_recovery_budget();
        } else {
            // The picture is back and the replacement socket has not said it is open. The
            // episode stays open, so a socket that fails now is a retry inside it and not one
            // more episode against the cap; but its budget is put down, because the outage it
            // timed is over for the player. Left running, a socket lost minutes into this
            // playback found the budget long spent and failed a healthy session (#172 review).
            // `begin_signaling_reattach` starts it again at the next loss.
            self.recovery.in_place_over();
        }
        self.apply_playback_event(PlaybackEvent::Ready);
    }

    /// Video stopped, as far as policy was told: frames observed up to now, and any flow of
    /// them, are from before.
    fn video_stopped(&mut self) {
        self.video_frame_fence_ns = self.runtime.clock.now_ns();
        self.frame_flow.reset();
    }

    /// Copy the current window's summary onto the session a shell renders.
    fn publish_stream_health(&mut self) {
        // 1000/fps is the classifier's per-frame decode budget; without a negotiated stream there
        // is no budget and it falls back to an absolute ceiling.
        let frame_budget_ms = self
            .state
            .session
            .as_ref()
            .and_then(|session| session.stream.as_ref())
            .map(|stream| stream.fps)
            .filter(|fps| *fps > 0)
            .map(|fps| 1000.0 / f64::from(fps));
        let summary = self.stream_health.summarize(frame_budget_ms);
        if self.live_session_id().is_some() {
            for trace in self.trace_detector.on_summary(self.now_unix_ms, &summary) {
                self.queue_trace_event(trace);
            }
        }
        self.diagnostics
            .record_health(self.now_monotonic_ms, summary.clone());
        self.maybe_accumulate_health_sample(&summary, frame_budget_ms);
        if let Some(session) = self.state.session.as_mut() {
            session.stream_health = summary;
        }
    }

    /// Queue one telemetry sample from the current `stream_health` window, at most once per
    /// [`HEALTH_SAMPLE_INTERVAL_MS`] and only while [`PlaybackPhase::Playing`] (issue #50: this
    /// is the automatic native reporter -- the shell-driven [`PlayerAction::ReportHealth`] path
    /// above stays available for a shell that knows inputs the policy cannot, such as whether the
    /// render surface is backgrounded).
    fn maybe_accumulate_health_sample(
        &mut self,
        summary: &StreamHealth,
        frame_budget_ms: Option<f64>,
    ) {
        let Some(session) = self.state.session.as_ref() else {
            return;
        };
        if session.phase != PlaybackPhase::Playing {
            return;
        }
        if let Some(last) = self.last_health_sample_at_ms {
            if self.now_monotonic_ms.saturating_sub(last) < HEALTH_SAMPLE_INTERVAL_MS {
                return;
            }
        }
        self.last_health_sample_at_ms = Some(self.now_monotonic_ms);
        self.maybe_post_clock_offset(summary);
        self.collect_bench_windows(summary);
        // Never echo the server's selection as if it were a decoder observation.
        if self.decoded_codec_mime_type.is_some() {
            if let (Some(rung), Some(measured_at)) = (
                self.current_stream_profile_id.clone(),
                chrono::DateTime::from_timestamp_millis(self.now_unix_ms),
            ) {
                // Bounded to keep the device report below the contract's 8 KB body cap.
                if self.profile_certifications.len() < 8
                    || self.profile_certifications.contains_key(&rung)
                {
                    self.profile_certifications.insert(
                        rung,
                        ProfileCertification {
                            h264_profile_decoded: self.decoded_h264_profile.clone(),
                            decode_pass: true,
                            present_fps: summary.present_fps.filter(|fps| fps.is_finite()),
                            measured_at: measured_at.to_rfc3339(),
                        },
                    );
                    self.certifications_dirty = true;
                }
            }
        }
        let codec_mime_type = self.decoded_codec_mime_type.as_deref();
        let (inputs, telemetry) =
            health_snapshot_in(summary, frame_budget_ms, codec_mime_type, self.presentation);
        self.report_health(self.now_unix_ms, inputs, telemetry);
    }

    /// Post the ping/pong clock offset to `trace/clock` when the gate says it is due: the first
    /// estimate, every 60 s after, or sooner when it has moved by more than 5 ms (ACC-45).
    ///
    /// Best-effort like the rest of telemetry. Only an accepted post moves the gate's clock; a
    /// failure is logged and retried after a short floor (longer if the server said how long to
    /// wait), so a struggling endpoint is not asked every second. The version gate is surfaced
    /// the way a stats 426 is (P06-017).
    fn maybe_post_clock_offset(&mut self, summary: &StreamHealth) {
        let (Some(offset_ms), Some(uncertainty_ms)) =
            (summary.clock_offset_ms, summary.clock_offset_uncertainty_ms)
        else {
            return;
        };
        let estimate = crate::clock_offset::ClockEstimate {
            offset_ms,
            uncertainty_ms,
        };
        if !self.clock_post_gate.due(self.now_monotonic_ms, &estimate) {
            return;
        }
        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            return;
        };
        match self
            .timed(|control| control.report_clock_offset(session_id, offset_ms, uncertainty_ms))
        {
            Ok(()) => self
                .clock_post_gate
                .posted(self.now_monotonic_ms, &estimate),
            Err(error @ ControlFailure::Incompatible { .. }) => {
                self.clock_post_gate.failed(self.now_monotonic_ms, None);
                self.record_control_failure(error);
            }
            Err(error) => {
                // Retried after a short floor, or after the server's `Retry-After` (a 429).
                let retry_after_ms = match &error {
                    ControlFailure::Other {
                        retry_after_secs, ..
                    }
                    | ControlFailure::NoHost {
                        retry_after_secs, ..
                    } => retry_after_secs.map(|secs| secs.saturating_mul(1_000)),
                    _ => None,
                };
                self.clock_post_gate
                    .failed(self.now_monotonic_ms, retry_after_ms);
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[&"trace/clock POST failed: ", &error.cause()]),
                );
            }
        }
    }

    /// Whether there is a session that can still make progress.
    fn session_is_live(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|session| !session.phase.is_terminal())
    }

    fn apply_media_event(&mut self, event: CandidateEvent) {
        if self.live_session_id().is_some() {
            if let Some(trace) = self.trace_detector.on_media_event(self.now_unix_ms, &event) {
                self.queue_trace_event(trace);
            }
        }
        // A terminal phase absorbs everything after it. That was already true of the transition
        // table and *not* of the engine flags, which is a difference with teeth: an engine that
        // reports `Recovered` in the same drain as the failure that ended the session set
        // `media_attached` back to true after teardown had just cleared it, leaving a player that
        // believed it held an engine it had already stopped. Teardown does not run twice, so the
        // flag stayed wrong for the life of the player and every later launch was refused with
        // "previous stream cleanup is still in progress".
        //
        // Only the events claiming *progress* are absorbed. Teardown and observational ones still
        // run: `Stopped` is how the engine confirms it let go, and a diagnostic or a log line from
        // a dying session is exactly what the bundle wants.
        //
        // Found by the #103 torture gate, at sequence 10 of a thousand.
        //
        // `!self.media_started` is checked alongside `!self.session_is_live()`, not folded into
        // it: `Stopping` is not terminal (the session is still waiting on the server's `DELETE`
        // acknowledgement) but `finish_stop` has already run `shutdown_media` by the time a
        // session gets there, so `media_started` is `false` for the rest of that wind-down same
        // as it is once the phase actually goes terminal. Without this, a batch of events that
        // happened to queue up before a same-drain `CloseObserved`/`Stop` — exactly the kind of
        // stale backlog `reset_media_runtime`'s pre-attach flush exists to prevent from crossing
        // into the *next* session, but which can still arrive within a single still-live one —
        // drained a `Recovered` or `PeerConnected` after that point and set `media_attached` back
        // to `true` with nothing started to back it, tripping the engine-resource-ladder
        // invariant (accreleus/photon#197, torture seed `0x739aef1ebdc1c817`).
        if (!self.session_is_live() || !self.media_started)
            && matches!(
                event,
                CandidateEvent::FirstFrame
                    | CandidateEvent::Recovered { .. }
                    | CandidateEvent::Reattached
                    | CandidateEvent::PeerConnected { .. }
                    | CandidateEvent::TrackReady { .. }
                    | CandidateEvent::SdpObserved { .. }
                    | CandidateEvent::SwapContinuous
                    | CandidateEvent::AttachServed { .. }
            )
        {
            return;
        }
        // Progress from a socket that is already being replaced. While the engine is detached
        // with a re-attach scheduled or parked, nothing the old socket reports late is that
        // re-attach's, nor anything said of a run that ended with its own exhaustion (which
        // leaves the engine detached too):
        // - an `SdpObserved` moved `Reattaching` to `Signaling`, where `advance_recovery` no
        //   longer performs the scheduled attempt, and the session sat there with its retry
        //   never sent (#172 review);
        // - a `Reattached` marked the engine attached and cleared the attempt, to the same end.
        // The replacement's own progress is reported after it attaches. (`Recovered` has its
        // own arm for this case below: it still ends that peer's recovery.)
        if !self.media_attached
            && (self.next_attempt_at_ms.is_some() || self.recovery.parked())
            && matches!(
                event,
                CandidateEvent::SdpObserved { .. }
                    | CandidateEvent::TrackReady { .. }
                    | CandidateEvent::Reattached
            )
        {
            return;
        }
        // The first failure of an attach ends it, and everything the engine reports as it unwinds
        // follows from that one: a refused offer or an undecodable codec is followed by the
        // pipeline's own end. The first keeps the problem, its stage and its Retry.
        if let CandidateEvent::Failed { kind, .. } = &event {
            if !self.session_is_live() || !self.media_started {
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"after the attach had already failed or ended: ",
                        &StreamCause::from(kind),
                    ]),
                );
                return;
            }
        }
        match event {
            // OF2-P: the engine left WebTransport for WebRTC on its own; policy reports it
            // (`control-api.md` §Transport fallback) and the attach carries on.
            CandidateEvent::TransportFallback {
                reason,
                cause,
                needs_signaling,
            } => {
                crate::log_line!("photon-player: transport fallback to WebRTC: {reason} ({cause})");
                let event =
                    crate::trace_events::TraceEvent::transport_fallback(self.now_unix_ms, &reason);
                self.queue_trace_event(event);
                if self.session_is_live() {
                    if let Some(session) = self.state.session.as_mut() {
                        session.transport_fallback = Some(reason);
                    }
                    // A session that has played lost its transport, and with it its picture:
                    // the WebRTC peer connections that replace it have shown nothing. Left
                    // `Playing`, it stayed so with no frame for as long as none came, on a
                    // transport whose engine reports no `VideoPeerHeard` to time (#213 review).
                    // It owes a frame like any video that stopped, and nothing is evidence
                    // until the new peers' `FirstFrame`: WebRTC after WebTransport is always new
                    // peer connections, whatever is reported about how it was served.
                    if self.watchdog.ever_played && self.media_attached {
                        self.signaling_only_recovery = false;
                        self.video_stopped();
                        self.attach_unproven = true;
                        self.stall_watch.peer_replaced();
                        self.apply_playback_event(PlaybackEvent::Interrupted);
                        self.require_video_frame_after_recovery();
                    }
                    if needs_signaling && self.media_started {
                        if self.media_attached {
                            self.mint_signaling_for_fallback();
                        } else {
                            // A re-attach is already owed, and its `Reattach` is what brings
                            // the engine its signaling: minting here as well sent a second
                            // `Reattach` that policy, detached, then knew nothing about, and
                            // the engine played while the session read `Reattaching`. If the
                            // owed re-attach was parked, the engine asking is a reason to try
                            // again.
                            self.unpark_stall_reattach(
                                "the engine left WebTransport and asks for signaling",
                            );
                        }
                    }
                }
            }
            CandidateEvent::RelaysConfigured { relays } => self.state.connection.relays = relays,
            CandidateEvent::IcePathObserved { peer, path } => {
                if peer == PeerConnection::Video {
                    self.state.connection.path = Some(path);
                }
            }
            CandidateEvent::DecodedCodec {
                mime_type,
                h264_profile,
            } => {
                if self.media_started && self.session_is_live() {
                    if let Some(session) = self.state.session.as_mut() {
                        session.decoded_codec = Some(mime_type.clone());
                    }
                    self.decoded_codec_mime_type = Some(mime_type);
                    self.decoded_h264_profile = h264_profile;
                }
            }
            // Presentation is live. `FirstFrame` is the honest "the user can see it" signal;
            // `PeerConnected`/`TrackReady` are progress, not readiness.
            CandidateEvent::FirstFrame => {
                // A frame belonging to an attachment that is already gone is stale. After a full
                // drop the transport is down and the *next* attach has to produce its own first
                // frame; crediting this one would leave `media_ready` set with nothing attached,
                // and a later `Recovered` takes its `if media_ready` branch straight to `Playing`
                // over a surface with nothing behind it. Found by the #103 torture gate.
                if !self.media_attached {
                    return;
                }
                self.stall_frame_seen = true;
                self.video_ice_pending = false;
                // These peer connections have shown a frame: their samples are evidence now.
                // (Playing on it is what ends the wait for the attach's report and the hold on
                // a failover's first attach: `apply_playback_event`.)
                self.attach_unproven = false;
                self.media_ready = true;
                self.awaiting_video_after_recovery = false;
                self.video_owes_frame = false;
                self.peer_connections_lost = false;
                self.note_progress(|progress| progress.first_frame = true);
                // The definitive "this session played" signal, recorded here rather than inferred
                // from a heartbeat happening to land while the phase is Playing. Everything after
                // it is recovery, not launch.
                self.watchdog.ever_played = true;
                self.clear_recovery_budget();
                self.media_recovery_in_flight[peer_slot(PeerConnection::Video)] = false;
                self.takeover_retry_succeeded(PeerConnection::Video);
                self.signaling_came_back();
                self.apply_playback_event(PlaybackEvent::Ready);
            }
            // ICE recovered on one peer while a re-attach is still waiting for its backoff: the
            // socket is still gone, so this is not the transport coming back. Taking it as one
            // set `media_attached` and cleared the scheduled attempt, which left the session in
            // `Reattaching` with no socket and nothing scheduled to open one. Only the peer's
            // recovery is over.
            CandidateEvent::Recovered { peer }
                if !self.media_attached
                    && self.state.session.as_ref().is_some_and(|session| {
                        matches!(
                            session.phase,
                            PlaybackPhase::Reattaching | PlaybackPhase::HostLost
                        )
                    }) =>
            {
                self.media_recovery_in_flight[peer_slot(peer)] = false;
                if peer == PeerConnection::Audio {
                    self.audio_restored();
                }
            }
            CandidateEvent::Recovered { peer } => {
                self.media_recovery_in_flight[peer_slot(peer)] = false;
                self.takeover_retry_succeeded(peer);
                if peer == PeerConnection::Video {
                    self.video_ice_pending = false;
                    self.peer_connections_lost = false;
                    self.media_attached = true;
                    self.clear_recovery_budget();
                    if self.media_ready
                        && !self.awaiting_video_after_recovery
                        && !self.video_owes_frame
                    {
                        self.apply_playback_event(PlaybackEvent::Ready);
                    }
                } else {
                    self.audio_restored();
                }
            }
            CandidateEvent::Reattached => {
                // An in-place re-attach whose video never needed an offer reports `Reattached`
                // when the socket opens; no new first frame follows, because the frames never
                // stopped. The picture is presentable as it was before the socket dropped.
                let video_kept = self.signaling_episode_open
                    && !self.media_recovery_in_flight[peer_slot(PeerConnection::Video)]
                    && !self.video_owes_frame;
                self.signaling_came_back();
                self.replacement_socket_open = true;
                // The re-attach plays, on rebuilt peer connections or kept ones.
                self.peer_connections_lost = false;
                // `Reattached` says the socket is up. It does not say a video recovery the
                // engine has in flight is over: that is `Recovered`, `PeerConnected`, a
                // `FirstFrame` or frames that keep flowing. Clearing the bit here let policy's
                // frame deadline run, and re-attach, over a restart the engine was still making
                // (#172 review). The same goes for an audio peer that was asked for an offer.
                self.media_attached = true;
                // The engine's swap watch did not survive the re-attach: tell it again.
                self.swap_announced = false;
                self.clear_recovery_budget();
                if video_kept {
                    self.media_ready = true;
                }
                // Not kept (video stopped, or was asked for again, since it last showed a
                // frame): nothing more here. The session is waiting for video, and frames are
                // what play it (`settle_on_frames`): a `FirstFrame`, or the next fresh ones.
                if self.media_ready && !self.awaiting_video_after_recovery && !self.video_owes_frame
                {
                    self.apply_playback_event(PlaybackEvent::Ready);
                }
            }
            // The engine's word on the attach it was sent: new peer connections, or the ones it
            // had. New ones have shown nothing, so nothing is evidence until their `FirstFrame`,
            // and what the old peer proved about being heard is forgotten. Kept ones go on
            // being evidence. Late from an attach that has since been dropped: not this one's.
            //
            // Only for an attach that has not played yet. Once it has, a late or repeated report
            // is about nothing policy still waits on, and taking it reset what a proven peer
            // had shown: a `Playing` session lost its heard capability, and with it the clock
            // that bounds it (#213 review).
            CandidateEvent::AttachServed {
                new_peer_connections,
            } => {
                if self.media_attached && self.attach_report_due {
                    // A rebuild (or a first attach) was commanded on new peer connections: a
                    // report that says "kept" is not about it, and taking it let the replaced
                    // run's samples play the new one.
                    let new_peer_connections = new_peer_connections || self.attach_must_be_new;
                    self.attach_unproven = new_peer_connections;
                    if new_peer_connections {
                        self.stall_watch.peer_replaced();
                    }
                }
            }
            // A transient ICE blip on an engine that does not run its own restart ladder: the
            // PeerConnection is alive, so recover in place. Only the video peer drives the
            // session's playback phase; audio restarts quietly without interrupting healthy video.
            CandidateEvent::Interrupted { peer } => {
                self.media_recovery_in_flight[peer_slot(peer)] = true;
                if peer == PeerConnection::Video {
                    self.signaling_only_recovery = false;
                    self.video_stopped();
                    self.apply_playback_event(PlaybackEvent::Interrupted);
                    self.require_video_frame_after_recovery();
                }
                // With nothing attached there is no peer connection to restart: the path is
                // being replaced (the re-attach asks for the offers this stop needs), or its
                // re-attach is parked. Answered, each late `Interrupted` sent a `RestartIce` to
                // an engine that was detached or had ended its run (48 in an hour on a parked
                // session, #213 gate 3).
                if self.media_attached {
                    self.request_ice_restart(peer);
                }
            }
            // An engine that *does* own the mechanical ladder reports each attempt instead. The
            // cheap path is already running, so policy only reflects it in the phase — issuing a
            // second `RestartIce` here would race the one in flight. Only the video peer changes
            // the playback phase; audio attempts are recorded without interrupting video.
            CandidateEvent::RecoveryAttempt { peer, attempt } => {
                self.media_recovery_in_flight[peer_slot(peer)] = true;
                self.diagnostics.record_recovery(RecoveryRecord {
                    at_monotonic_ms: self.now_monotonic_ms,
                    peer,
                    attempt,
                    exhausted: false,
                });
                if peer == PeerConnection::Video {
                    self.signaling_only_recovery = false;
                    self.video_stopped();
                    self.apply_playback_event(PlaybackEvent::Interrupted);
                    self.require_video_frame_after_recovery();
                }
            }
            // The engine spent its whole in-place budget. Only the video peer triggers a full drop
            // and peer-connection rebuild (#49); an exhausted audio peer is recorded and surfaced
            // as a non-fatal problem so healthy video keeps playing.
            CandidateEvent::RecoveryExhausted { peer, attempts } => {
                self.diagnostics.record_recovery(RecoveryRecord {
                    at_monotonic_ms: self.now_monotonic_ms,
                    peer,
                    attempt: attempts,
                    exhausted: true,
                });
                if peer == PeerConnection::Video && self.recovery.in_stall_recovery() {
                    self.stall_engine_exhausted();
                } else if peer == PeerConnection::Video {
                    self.peer_connections_lost = true;
                    self.begin_full_drop();
                } else {
                    self.media_recovery_in_flight[peer_slot(peer)] = false;
                    self.audio_lost = true;
                    let attempts = self.audio_retry.map_or(0, |retry| retry.attempts);
                    if self
                        .audio_retry
                        .is_none_or(|retry| retry.due_at_ms.is_none())
                        && attempts < MAX_AUDIO_RETRIES
                    {
                        let delay = AUDIO_RETRY_BACKOFF_MS.saturating_mul(1u64 << attempts.min(2));
                        self.audio_retry = Some(AudioRetry {
                            due_at_ms: Some(self.now_monotonic_ms.saturating_add(delay)),
                            attempts: attempts.saturating_add(1),
                        });
                    }
                    if self.problem_slot_free() {
                        self.set_informational_problem(PlayerProblem::new(
                            ProblemKind::Media,
                            AUDIO_LOST_MESSAGE,
                            true,
                        ));
                    }
                }
            }
            CandidateEvent::Disconnected => self.begin_full_drop(),
            // A close that trails the end of the session (the socket dropping after `taken_over`
            // already ended it) has nothing left to recover and must not schedule a reattach.
            CandidateEvent::CloseObserved { code } => {
                if self.session_is_terminal() {
                    self.last_close_code = Some(CloseCode::from_u16(code));
                } else {
                    self.apply_close_code(CloseCode::from_u16(code))
                }
            }
            // The host's own words are for no screen, and the log takes none of them.
            CandidateEvent::SignalingError {
                peer,
                code,
                message: _,
            } => self.apply_signaling_error(peer, code),
            // The engine reports its own output-device state, including the unprompted fallback
            // to default when a selected device is unplugged. Policy records it and surfaces a
            // failure the same way it does a microphone one: visible, retryable, never terminal.
            CandidateEvent::AudioOutputChanged { device, error } => {
                if let Some(session) = self.state.session.as_mut() {
                    session.audio_output = device;
                }
                if let Some(error) = error {
                    self.set_problem(
                        PlayerProblem::new(
                            ProblemKind::Media,
                            format!("the audio output device could not be changed: {error}"),
                            true,
                        )
                        .because(ProblemCause::SoundOutput),
                    );
                }
            }
            CandidateEvent::MicrophoneChanged { enabled, error } => {
                if let Some(session) = self.state.session.as_mut() {
                    session.microphone = enabled;
                }
                // A microphone that will not open must never cost the user the session; it is a
                // visible, retryable problem and nothing more.
                if let Some(error) = error {
                    self.set_problem(
                        PlayerProblem::new(
                            ProblemKind::Media,
                            format!("the microphone could not be changed: {error}"),
                            true,
                        )
                        .because(ProblemCause::Microphone),
                    );
                }
            }
            // NCR-14 mic removal: unprompted, the device vanished mid-session. Stop the mic
            // branch cleanly -- there is nothing left to capture from -- and mark it unavailable
            // so the shell can show that distinctly from "the user muted it". The session itself
            // is untouched; losing a microphone is never a reason to end a stream.
            CandidateEvent::MicrophoneDeviceRemoved => {
                if let Some(session) = self.state.session.as_mut() {
                    session.microphone = false;
                    session.microphone_available = false;
                }
            }
            // Replugging the same device (or any input device appearing where none was) re-arms
            // the picker. Deliberately does not itself set `microphone` back to true -- resuming
            // capture unprompted after the user's own hardware came and went is not this event's
            // call to make; the shell/user re-enables it explicitly, the same as any other mic
            // toggle.
            CandidateEvent::MicrophoneDeviceAvailable => {
                if let Some(session) = self.state.session.as_mut() {
                    session.microphone_available = true;
                }
            }
            CandidateEvent::SwapContinuous => {
                if let Some(app_id) = self.swapping_to {
                    if let Some(session) = self.state.session.as_mut() {
                        session.app_id = app_id;
                    }
                }
                self.end_swap();
            }
            CandidateEvent::Stopped => {
                self.signaling_only_recovery = false;
                self.media_recovery_in_flight = [false; 2];
                self.recovery.detached();
                self.signaling.socket_replaced(self.policy_now_ms());
                self.media_attached = false;
                self.media_ready = false;
                self.awaiting_video_after_recovery = false;
                self.video_owes_frame = false;
            }
            CandidateEvent::Failed { message, kind } => match kind {
                // A codec this machine cannot decode is not a media blip: the host chose it, and
                // every retry negotiates the same thing and fails the same way. Attributed to the
                // decode stage so the shell can say which part gave up and name the codec, and
                // marked unretryable so it does not offer a button that cannot work.
                FailureKind::DecodeUnsupported { ref codec } => self.fail_launch_with_kind(
                    LaunchStage::Decode,
                    format!("{codec} cannot be decoded on this device: {message}"),
                    // The host chose the codec; every retry negotiates the same one.
                    false,
                    // The engine's own verdict, carried so a shell and the bundle can name the
                    // codec without parsing it back out of the sentence above.
                    Some(kind.clone()),
                    ProblemCause::Stream(StreamCause::DecodeUnsupported),
                ),
                // `Pipeline` covers both a launch whose engine never got a session built at all
                // (GStreamer/element init, or pipeline construction, failed or panicked —
                // accreleus/photon#205) and an ordinary mid-session pipeline drop after one has
                // played; `fail_media_stage` is the one call that already tells those apart
                // (`LaunchStage::Engine` attribution while still launching, `fail_active_stream`
                // once the session has actually played). Calling `fail_active_stream` here
                // directly, as before, ended the session correctly but never attached the
                // `LaunchFailure` a still-launching shell needs to show which stage gave up.
                // `Transport` failures are always mid-session by construction (the signaling
                // socket, ICE) — nothing before a launch has a transport to fail — so they go
                // straight to the plain teardown, unchanged.
                FailureKind::Pipeline => {
                    self.fail_media_stage(message, ProblemCause::Stream(StreamCause::Pipeline))
                }
                FailureKind::Transport => self.fail_active_stream_because(
                    message,
                    ProblemCause::Stream(StreamCause::Transport),
                ),
                // The device has a decoder for the stream, and it failed. During a launch that is
                // the decode stage's failure; once the stream has played it ends the session. Either
                // way it can be tried again, and it is not for want of a path to the host.
                FailureKind::DecoderFailed => {
                    let cause = ProblemCause::Stream(StreamCause::DecoderFailed);
                    if self.launch_stage().is_some() && !self.watchdog.ever_played {
                        self.fail_launch_with_kind(
                            LaunchStage::Decode,
                            message,
                            true,
                            Some(kind.clone()),
                            cause,
                        )
                    } else {
                        self.end_active_stream(
                            PlayerProblem::new(ProblemKind::Media, message, true).because(cause),
                        );
                        self.state.connection.failed = false;
                    }
                }
                // The engine refused an offer that named no codec this device offered to decode.
                // During a launch that is the signaling stage's failure, as the check on the
                // offer's signature reports it (`check_offered_codecs`); once the stream has
                // played it ends the session like any other loss of the media path.
                FailureKind::OfferRefused => {
                    let cause = ProblemCause::Stream(StreamCause::OfferRefused);
                    if self.launch_stage().is_some() && !self.watchdog.ever_played {
                        self.fail_launch_with_kind(
                            LaunchStage::Signaling,
                            message,
                            true,
                            Some(kind.clone()),
                            cause,
                        )
                    } else {
                        self.fail_active_stream_because(message, cause)
                    }
                }
            },
            // The launch ladder's middle rungs. These used to be discarded, which is why a launch
            // that stalled between "attached" and "playing" had no phase of its own and no way to
            // say which half it stalled in (NCR-11).
            CandidateEvent::SdpObserved {
                peer,
                role,
                signature,
            } => {
                // Our own video answer, kept for what a `takeover_abandoned` means (amendment 42).
                if role == SdpRole::ClientAnswer && peer == PeerConnection::Video {
                    self.video_answer_declined = signature
                        .media
                        .iter()
                        .any(|media| media.kind == "video" && media.declines_media());
                    // A picture that is there is on a connection that works.
                    self.video_ice_pending = !self.video_answer_declined
                        && !self.peers_connected.contains(&PeerConnection::Video)
                        && !self.is_playing();
                }
                self.apply_playback_event(PlaybackEvent::SignalingStarted);
                self.check_offered_codecs(&signature);
            }
            CandidateEvent::PeerConnected { peer } => {
                // ICE is connected again on this peer, however it got there: its recovery is over.
                self.media_recovery_in_flight[peer_slot(peer)] = false;
                self.takeover_retry_succeeded(peer);
                self.peers_connected.insert(peer);
                if peer == PeerConnection::Video {
                    self.video_ice_pending = false;
                    if self.media_attached {
                        self.peer_connections_lost = false;
                    }
                    self.note_progress(|progress| progress.peer_connected = true);
                } else {
                    self.audio_restored();
                }
                self.reconcile_first_frame_wait();
            }
            CandidateEvent::TrackReady { .. } => self.reconcile_first_frame_wait(),
            // Progress for the loader only (`LaunchProgress`): the lifecycle does not move on them.
            CandidateEvent::SignalingOpened if self.media_started => {
                self.note_progress(|progress| progress.signaling_open = true);
                // The replacement socket of an in-place attempt is open. A session that already
                // plays again on frames closes its episode here; one that does not yet closes
                // it when it does (`play_on_frames`).
                if self.media_attached {
                    // Whoever asked for it, and whether or not video is back: a rung closes the
                    // episode, and the socket it opened was then timed by nothing.
                    self.signaling.socket_up(self.policy_now_ms());
                }
                if self.media_attached && self.signaling_episode_open {
                    self.replacement_socket_open = true;
                    if self.is_playing() {
                        self.signaling_came_back();
                        self.clear_recovery_budget();
                    }
                }
            }
            CandidateEvent::InputChannelReady { .. } if self.media_started => {
                self.note_progress(|progress| progress.input_open = true);
            }
            // Observational: negotiation progress, decoder identity, diagnostics. They inform the
            // harness's evidence, not the lifecycle.
            // The engine could not prove an announced swap continuous (MED-24): the server did
            // switch, so the app moves and the swap ends; the diagnostic is the evidence.
            CandidateEvent::Diagnostic { ref message }
                if self.swap_announced && message.starts_with("app swap") =>
            {
                if let Some(app_id) = self.swapping_to {
                    if let Some(session) = self.state.session.as_mut() {
                        session.app_id = app_id;
                    }
                }
                self.end_swap();
            }
            CandidateEvent::SignalingOpened
            | CandidateEvent::TrickleIce { .. }
            | CandidateEvent::InputChannelReady { .. }
            | CandidateEvent::DecoderObserved { .. }
            | CandidateEvent::Diagnostic { .. } => {}
            // Commentary, not policy. It reaches the diagnostic bundle and changes nothing else.
            CandidateEvent::Log { level, line } => self.diagnostics.record_log(level, line),
        }
    }

    /// Record a launch signal on the live session ([`LaunchProgress`]). A session that has ended
    /// keeps what it reached.
    fn note_progress(&mut self, set: impl FnOnce(&mut LaunchProgress)) {
        if let Some(session) = self
            .state
            .session
            .as_mut()
            .filter(|session| !session.phase.is_terminal())
        {
            set(&mut session.progress);
        }
    }

    /// Gate returning to [`PlaybackPhase::Playing`] after an in-place video ICE recovery on real
    /// video frame evidence (#151). Only applies to an already-ready attachment that entered
    /// [`PlaybackPhase::Reconnecting`]; pre-first-frame launches already wait for `FirstFrame`.
    fn require_video_frame_after_recovery(&mut self) {
        if !self.session_is_live() || !self.media_started {
            return;
        }
        if self.media_ready
            && self
                .state
                .session
                .as_ref()
                .is_some_and(|session| session.phase == PlaybackPhase::Reconnecting)
        {
            self.awaiting_video_after_recovery = true;
            self.video_owes_frame = true;
        } else if self.watchdog.ever_played
            && ((self.signaling_episode_open && !self.media_attached)
                || (self.media_attached && !self.media_ready))
        {
            // Video stopped on a session that has played and whose picture is not back yet: in
            // the backoff of an in-place episode, or after a re-attach was sent and before it
            // showed a frame. Whatever closes that re-attach must not count the video as kept
            // (#172 item 2: `Interrupted`, `Recovered`, `Reattached` with no frame played).
            //
            // #170 kept the second window out, because a debt set there could not be paid while
            // frames flowed. It can now: frames settle it while the episode is open
            // (`drain_media_events`), and `Reattached` leaves the attachment awaiting a frame
            // rather than not ready.
            self.video_owes_frame = true;
        }
    }

    // --- stall watch (#172, #159) ---------------------------------------------------

    /// The engine was torn down or a new session starts: the stall clocks know nothing about
    /// the next attachment, including whether its engine reports `VideoPeerHeard`.
    fn reset_stall_watch(&mut self) {
        self.stall_watch.reset();
        self.stall_heard_seen = false;
        self.stall_frame_seen = false;
        self.video_frame_fence_ns = 0;
        self.attach_unproven = false;
        self.replacement_socket_open = false;
        self.frame_flow.reset();
        self.fresh_attach_unframed = false;
        self.attach_report_due = false;
        self.attach_must_be_new = false;
        self.end_stall_recovery();
    }

    /// The stall recovery under way is over: the session plays, or its engine is gone.
    fn end_stall_recovery(&mut self) {
        self.recovery.stall_recovery_over();
    }

    /// One rung of the stall ladder: a re-attach that asks for both offers, on new peer
    /// connections when `new_peer_connections`.
    ///
    /// Each rung is a recovery of its own, not one more failed attempt of the last: it starts
    /// the attempt budget and the failure budget afresh, and its mints spend neither
    /// ([`Budget::Rung`]). Otherwise a control plane that refused a few mints after the first
    /// rung left the second one attempt from the budget that fails the session, and a clock
    /// that must end no session ended one.
    fn begin_stall_rung(&mut self, new_peer_connections: bool) {
        self.clear_recovery_budget();
        self.recovery.rung_fired(self.now_monotonic_ms);
        if new_peer_connections {
            self.peer_connections_lost = true;
        }
        self.begin_full_drop();
    }

    /// The engine's own video recovery ran out (`RecoveryExhausted`) during a stall recovery.
    ///
    /// Its run has ended with that: nothing is attached any more, and only a new re-attach
    /// starts another (the GStreamer engine stops its run; an exhausted browser ladder asks
    /// for nothing more). So the session is taken off the engine and re-attached on new peer
    /// connections, as a step of the stall ladder and not as a transport failure charged to
    /// the budget that ends a session. The engine re-arms its first-frame timers after every
    /// re-attach, so on a host that shows no frame it exhausts again and again: each time it
    /// is re-attached, until [`recovery_budget::BUDGET_MS`] after the stall recovery's first
    /// rung. Then the re-attach is parked: the session is left detached, live and out of
    /// `Playing`.
    ///
    /// Waiting on instead, attached, for a frame from a run that no longer existed was what a
    /// rung cost a session whose host came back two minutes later: it never played again.
    fn stall_engine_exhausted(&mut self) {
        if !self.media_attached {
            // Already detached. While a rung's own re-attach is on its way, this is the path
            // that re-attach replaces. In the back-off of a transport failure, the re-attach
            // owed has lost its peer connections with the run: it goes out on new ones.
            if !self.recovery.rung_pending() {
                self.peer_connections_lost = true;
            }
            return;
        }
        self.stall_watch.engine_exhausted();
        self.diagnostics.record_log(
            LogLevel::Warning,
            "the engine's video recovery ran out with no frame since the stream stalled: new \
             peer connections",
        );
        self.clear_recovery_budget();
        // The back-off of the re-attach grows with the exhaustions of this outage: an engine
        // that exhausts half a second after every attach was otherwise rebuilt, with a mint,
        // every half second for the whole bound (#213 gate 3). An attach that held a stable
        // minute before it exhausted starts the count afresh (the hold rule).
        let exhaustions = self.recovery.engine_exhausted(self.now_monotonic_ms);
        if let Some(session) = self.state.session.as_mut() {
            session.reconnect_attempt = exhaustions.saturating_sub(1);
        }
        self.peer_connections_lost = true;
        self.begin_full_drop();
    }

    /// What core is doing about a stream that is not playing ([`RecoveryStand`]).
    fn recovery_stand(&self) -> RecoveryStand {
        let Some(session) = self.state.session.as_ref() else {
            return RecoveryStand::Idle;
        };
        if !self.session_phase_is_live()
            || session.phase == PlaybackPhase::Playing
            || !self.watchdog.ever_played
        {
            return RecoveryStand::Idle;
        }
        if self.recovery.parked() {
            return RecoveryStand::Parked;
        }
        if !self.media_attached {
            let reattaching = matches!(
                session.phase,
                PlaybackPhase::Reattaching | PlaybackPhase::HostLost
            );
            return if reattaching {
                RecoveryStand::Retrying
            } else {
                RecoveryStand::Idle
            };
        }
        // Attached. Until the attach has held a stable minute a failure is retried inside the
        // outage it was made in: core is still at it. After that, a stall recovery has no step
        // of its own left and waits on the host.
        if self.recovery.outage_open(self.policy_now_ms()) {
            RecoveryStand::Retrying
        } else if self.recovery.in_stall_recovery() {
            RecoveryStand::Waiting
        } else {
            RecoveryStand::Idle
        }
    }

    /// A rung's re-attach reached its bound: stop asking ([`Budget::Rung`]). Nothing is
    /// scheduled at this point (`schedule_next_attempt` returns here before it schedules), and
    /// nothing will be: the session stays as it is, live and out of `Playing` (the model reads
    /// it stalled), until the player rejoins or ends it, the server says something about it,
    /// or it is started again ([`Self::unpark_stall_reattach`]). No clock of policy's
    /// ends it and no `DELETE` is sent.
    fn park_stall_reattach(&mut self) {
        if !self.recovery.parked() {
            self.diagnostics.record_log(
                LogLevel::Warning,
                LogText::of(&[
                    &"the stream could not be re-attached for ",
                    &(SIGNALING_REATTACH_BUDGET_MS / 1_000),
                    &" s after it stalled: no further attempts",
                ]),
            );
        }
        self.recovery.park(self.policy_now_ms());
    }

    /// Start a parked re-attach again: something says it may work now (`why`). Once with a bound
    /// of its own, and after that one attempt a minute for as long as something says so
    /// ([`recovery_budget::RecoveryBudget::unpark`]).
    fn unpark_stall_reattach(&mut self, why: &'static str) {
        if !self.recovery.unpark(self.policy_now_ms()) {
            return;
        }
        self.diagnostics.record_log(
            LogLevel::Info,
            LogText::of(&[&why, &": re-attaching again"]),
        );
        self.clear_recovery_budget();
        self.schedule_next_attempt();
    }

    /// What the stall clocks time right now ([`stall_watch`] has the two rules).
    ///
    /// Only a session that has played, with the engine attached: before the first frame the
    /// launch watchdog bounds the wait, and with nothing attached the re-attach ladder does.
    fn stall_watch_mode(&self) -> Watched {
        let Some(session) = self.state.session.as_ref() else {
            return Watched::Off;
        };
        if !self.watchdog.ever_played || !self.media_attached {
            return Watched::Off;
        }
        // A picture nobody is shown (the window covered, minimized, on another Space, the
        // display asleep) is not watched for stalls, as in the browser candidate's own watch:
        // the system may stop presenting it and throttle what would report it. Nor is a swap,
        // which may pause the stream on purpose.
        if self.presentation.hidden || self.swapping_to.is_some() {
            return Watched::Off;
        }
        // The first attach to the host a failover moved the session to: a launch there, which
        // may take as long as one. Bounded by the engine's first-frame handling, not by a
        // deadline sized for a stream that was already running.
        if self.fresh_attach_unframed {
            return Watched::Off;
        }
        let video = peer_slot(PeerConnection::Video);
        match session.phase {
            PlaybackPhase::Playing => Watched::Playing,
            // Waiting for a frame, and nothing else accounts for the wait:
            // - a video recovery the engine reports in flight is the engine's, and ends in
            //   `Recovered` or `RecoveryExhausted`;
            // - a `takeover_rate_limited` window (amendment 42) lets no answer of ours land
            //   until it passes;
            // - a signaling-only re-attach kept its video and waits for a socket, not a frame.
            PlaybackPhase::Reconnecting
            | PlaybackPhase::Connecting
            | PlaybackPhase::Signaling
            | PlaybackPhase::WaitingForFirstFrame
                if !self.media_recovery_in_flight[video]
                    && self.takeover_retry[video].is_none()
                    && !self.signaling_only_recovery =>
            {
                Watched::AwaitingFrame
            }
            _ => Watched::Off,
        }
    }

    /// Advance the stall clocks with what the engine reported this heartbeat, and act on what
    /// they say. Called once per [`PlayerAction::Synchronize`] of a live session, after the
    /// drain.
    fn advance_stall_watch(&mut self) {
        let frame = std::mem::take(&mut self.stall_frame_seen);
        // The engine's `VideoPeerHeard` alone: a frame is evidence too, but it is not the
        // engine saying it reports the peer, which is what arms the `Playing` clock.
        let heard = std::mem::take(&mut self.stall_heard_seen);
        let watched = self.stall_watch_mode();
        let seen = Seen {
            heard,
            frame,
            played_on_frame: frame && self.is_playing(),
            // No contract carries the host's word on this yet (`stall_watch`, "the limit of
            // heard"): when one does, it is read here.
            host_producing_video: None,
        };
        let Some(verdict) = self.stall_watch.tick(self.policy_now_ms(), watched, seen) else {
            return;
        };
        match verdict {
            // `Playing` with the video peer unheard: the picture is not arriving, whatever the
            // peer's state says. The session reads `Reconnecting` and owes a frame, exactly as
            // after a video `Interrupted` (#151), and the frame deadline takes it from there.
            // Nothing is asked of the engine: a `RestartIce` from policy resets the engine's
            // own ladder (`IceRecoveryLadder::on_policy_restart`), and frames that come back
            // by themselves pay the debt at once.
            StallVerdict::PlayingStalled => {
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"playing, but nothing heard on the video peer for ",
                        &(stall_watch::PLAYING_STALL_AFTER_MS / 1_000),
                        &" s: reconnecting",
                    ]),
                );
                self.signaling_only_recovery = false;
                self.video_stopped();
                self.apply_playback_event(PlaybackEvent::Interrupted);
                self.require_video_frame_after_recovery();
            }
            StallVerdict::FrameOverdue(escalation) => {
                let seconds = stall_watch::RECOVERY_FRAME_DEADLINE_MS / 1_000;
                match escalation {
                    Escalation::FullDrop => {
                        self.diagnostics.record_log(
                            LogLevel::Warning,
                            LogText::of(&[
                                &"no video frame for ",
                                &seconds,
                                &" s: re-attaching for offers",
                            ]),
                        );
                        self.begin_stall_rung(false);
                    }
                    // A re-attach on the kept peer connections brought no frame either: they
                    // are taken as lost, as after the engine's own `RecoveryExhausted`.
                    Escalation::Rebuild => {
                        self.diagnostics.record_log(
                            LogLevel::Warning,
                            LogText::of(&[
                                &"no video frame for ",
                                &seconds,
                                &" s after re-attaching: new peer connections",
                            ]),
                        );
                        self.begin_stall_rung(true);
                    }
                }
            }
        }
    }

    /// Classify a signaling close code in **policy**, not per engine.
    ///
    /// The 4410 "must not re-mint" rule is a protocol invariant: an engine that misclassified it
    /// would re-mint a token and fight the client that just took the session over (POL-26). And a
    /// `1006` abnormal close is a dropped socket, not a graceful end (POL-16).
    /// End a stream on an unusable media engine.
    ///
    /// During a launch this is [`LaunchStage::Engine`] — the most nameable failure in the ladder,
    /// since there is no decoder to blame and no deadline worth waiting out. Mid-session it is an
    /// ordinary stream failure: the user has already seen frames, so "the engine is unavailable"
    /// would be untrue as well as unhelpful.
    fn fail_media_stage(&mut self, message: String, cause: ProblemCause) {
        if self.launch_stage().is_some() && !self.watchdog.ever_played {
            // No number of retries puts a media engine in the binary.
            return self.fail_launch_with_kind(LaunchStage::Engine, message, false, None, cause);
        }
        self.fail_active_stream_because(message, cause);
        // The pipeline gave out; that is not for want of a path to the host.
        self.state.connection.failed = false;
    }

    /// Which stage the launch is currently waiting on, if any.
    ///
    /// Derived from the phase rather than tracked separately, so the watchdog can never be timing
    /// a stage the session has already left.
    fn launch_stage(&self) -> Option<LaunchStage> {
        let phase = self.state.session.as_ref()?.phase;
        match phase {
            PlaybackPhase::Launching
            | PlaybackPhase::Queued
            | PlaybackPhase::Assigned
            | PlaybackPhase::Starting => Some(LaunchStage::Admission),
            PlaybackPhase::Connecting | PlaybackPhase::Signaling => Some(LaunchStage::Signaling),
            // Decode versus presentation is not a phase distinction — both happen inside
            // `WaitingForFirstFrame` — so the split is made from what the engine has measured.
            PlaybackPhase::WaitingForFirstFrame => Some(if self.frames_are_decoding() {
                LaunchStage::Presentation
            } else {
                LaunchStage::Decode
            }),
            // An ICE interruption before the first frame (#110) moves the launch here, and a
            // `Recovered` with no frame leaves it here: nothing in policy moves it on. It is still
            // the launch, waiting on the stage it was on, so that stage stays the one timed and
            // its clock keeps running through the flip instead of restarting. After the first
            // frame this is recovery, not a launch, and has no launch deadline.
            //
            // The stage still advances as `WaitingForFirstFrame` would (#126): once both peers
            // of this attach are connected and this attach has decoded frames, the launch moves
            // on to presentation with that stage's own budget, rather than failing at a decode
            // stage it has got past. Both conditions are this attach's own: a peer still
            // negotiating keeps the launch in signaling, and samples from an earlier attach do
            // not count. It never moves back.
            PlaybackPhase::Reconnecting if !self.watchdog.ever_played => Some(
                if self.peers_connected.len() >= 2 && self.frames_are_decoding() {
                    LaunchStage::Presentation
                } else {
                    self.watchdog.last_stage.unwrap_or(LaunchStage::Signaling)
                },
            ),
            _ => None,
        }
    }

    /// Whether the engine has decoded anything yet.
    ///
    /// This is the whole basis for telling a decode failure from a presentation failure: a
    /// `DecodeMs` or `FrameAgeMs` sample means frames are arriving and being decoded, so a
    /// missing first frame is the render path's fault, not the decoder's.
    ///
    /// Only this attach's samples count (#126): `stream_health`'s window spans a reattach, and a
    /// sample the previous attach decoded says nothing about whether this one is.
    fn frames_are_decoding(&self) -> bool {
        if !self.decoded_this_attach {
            return false;
        }
        let health = self.stream_health.summarize(None);
        health.decode_ms.is_some() || health.frame_age_p95_ms.is_some()
    }

    /// Advance the per-stage launch deadlines. Called once per [`PlayerAction::Synchronize`].
    ///
    /// Clock-driven rather than timer-driven: policy holds no threads, and the heartbeat the shell
    /// already sends is the only clock it needs.
    fn advance_launch_watchdog(&mut self) {
        // Once a session has played, it is not launching any more — it is recovering. A
        // reattach that stalls after two hours of play is a `Reconnecting` failure, and telling
        // that user "the session could not start" would be both wrong and confusing.
        if self.watchdog.ever_played {
            self.watchdog.stage = None;
            self.watchdog.stage_started_ms = None;
            return;
        }
        let Some(stage) = self.launch_stage() else {
            // Not launching any more. If it got as far as playing, say so: from here on a failure
            // is a mid-session drop, not a launch that never came up.
            if self
                .state
                .session
                .as_ref()
                .is_some_and(|session| session.phase == PlaybackPhase::Playing)
            {
                self.watchdog.ever_played = true;
            }
            self.watchdog.stage = None;
            self.watchdog.stage_started_ms = None;
            return;
        };
        self.watchdog.last_stage = Some(stage);
        if self.watchdog.fired {
            return;
        }
        // Entering a new stage restarts the clock. A launch that takes 80 s to be admitted and
        // then 3 s to negotiate has not used 83 s of the signaling budget.
        if self.watchdog.stage != Some(stage) {
            self.watchdog.stage = Some(stage);
            self.watchdog.stage_started_ms = Some(self.now_monotonic_ms);
            return;
        }
        // A peer waiting out the host's `takeover_rate_limited` window (amendment 42) is not a
        // stalled launch: no answer of ours can land until the window passes. The stage clock is
        // held while the wait lasts, so the stage gets its whole budget once the retry goes out.
        if self
            .takeover_retry
            .iter()
            .flatten()
            .any(|retry| retry.due_at_ms.is_some())
        {
            self.watchdog.stage_started_ms = Some(self.now_monotonic_ms);
            return;
        }
        let Some(started) = self.watchdog.stage_started_ms else {
            self.watchdog.stage_started_ms = Some(self.now_monotonic_ms);
            return;
        };
        let budget = match stage {
            LaunchStage::Admission => self
                .launch_policy
                .admission
                .as_millis()
                .saturating_add(u128::from(self.watchdog.admission_grace_ms))
                .saturating_add(u128::from(self.watchdog.boot_grace_ms)),
            LaunchStage::Signaling => self
                .launch_policy
                .signaling
                .as_millis()
                .saturating_add(u128::from(self.watchdog.boot_grace_ms)),
            LaunchStage::Decode => self.launch_policy.decode.as_millis(),
            LaunchStage::Presentation => self.launch_policy.presentation.as_millis(),
            // Never timed: it is reported the moment the engine says so, not waited out.
            LaunchStage::Engine => u128::MAX,
        };
        let elapsed = u128::from(self.now_monotonic_ms.saturating_sub(started));
        if elapsed < budget {
            return;
        }
        let seconds = budget / 1000;
        let detail = match stage {
            LaunchStage::Admission => format!(
                "the server did not assign a host within {seconds}s of accepting the launch"
            ),
            LaunchStage::Signaling => format!(
                "both peer connections did not finish negotiating within {seconds}s of attaching"
            ),
            LaunchStage::Decode => format!(
                "no frame was decoded within {seconds}s of connecting; the stream is arriving \
                 but the decoder produced nothing"
            ),
            LaunchStage::Presentation => format!(
                "frames are decoding but none reached the screen within {seconds}s; the decode \
                 path is healthy and the render path is not"
            ),
            LaunchStage::Engine => unreachable!("the engine stage has no deadline"),
        };
        // The wait being cut off is an auto-retry loop: the server never accepted this launch, so
        // this is the server declining (`Rejected`, NCR-11) with its last refusal, not a stalled
        // session. Keep the NoHost kind and the server's own message.
        if stage == LaunchStage::Admission {
            if let Some(pending) = self.launch_retry.take() {
                self.watchdog.fired = true;
                self.apply_playback_event(PlaybackEvent::Rejected);
                let mut refusal = pending.refusal;
                if self
                    .last_launch_outcome
                    .as_ref()
                    .is_some_and(|o| o.kind == LaunchOutcomeKind::PreviousSessionClosing)
                {
                    drop_closed_holder(&mut refusal);
                }
                self.record_control_failure(refusal);
                return;
            }
        }
        // A 401 seen during the launch (#109) is why it never came up, and the only cure is to
        // sign in again. It stays the reason shown, not retryable, rather than the stall it
        // caused being reported as something another attempt could fix.
        let sign_in = self
            .state
            .problem
            .clone()
            .filter(|problem| problem.kind == ProblemKind::Authentication);
        // A launch held up by a takeover refusal (amendment 42) ends here without releasing the
        // session, which "keeps running": the host refused this device's peer, not the session.
        if self.takeover_retry.iter().any(Option::is_some) {
            self.watchdog.fired = true;
            let mut problem = sign_in.unwrap_or_else(|| {
                PlayerProblem::new(
                    ProblemKind::TakeoverRateLimited,
                    format!(
                        "{detail} after the host refused to hand the stream over to this device"
                    ),
                    true,
                )
            });
            problem.launch_failure = Some(LaunchFailure {
                stage,
                detail,
                failure_kind: None,
            });
            return self.end_stream_locally(problem);
        }
        let Some(mut sign_in) = sign_in else {
            // A watchdog timeout: a different host, a settled queue or a transient stall could
            // all make the next attempt work.
            return self.fail_launch(stage, detail, true);
        };
        self.fail_launch(stage, detail, false);
        // The teardown published its own launch failure over the 401. Put the 401 back, carrying
        // the stage attribution, unless the release raised update-required: that one is the
        // actionable cause (see `fail_launch_with_kind`).
        if let Some(failed) = self
            .state
            .problem
            .as_ref()
            .filter(|problem| problem.kind != ProblemKind::Compatibility)
        {
            sign_in.launch_failure = failed.launch_failure.clone();
            if self.release_retry_note {
                sign_in.message.push_str(RELEASE_RETRY_NOTE);
            }
            self.set_problem(sign_in);
        }
    }

    /// End the launch with a stage-attributed failure, releasing the server slot.
    ///
    /// Routed through the same teardown as a user cancel, because the obligation is identical: a
    /// session the server admitted is holding an encode reservation and the user's quota whether
    /// it ever produced a frame or not.
    /// `retryable` is the caller's, because only the caller knows whether another attempt could
    /// land differently. It used to be derived here as `stage != Engine`, which was right for the
    /// watchdog's timeouts and wrong for anything terminal that happens to occur at a retryable
    /// stage — an undecodable codec fails at `Decode`, and offering a retry button for it is a
    /// lie. Deriving it here also meant such callers had to publish a problem and then reach back
    /// in to correct it.
    fn fail_launch(&mut self, stage: LaunchStage, detail: impl Into<String>, retryable: bool) {
        self.fail_launch_with_kind(stage, detail, retryable, None, ProblemCause::Unspecified);
    }

    /// [`Self::fail_launch`], carrying the engine's typed verdict for the failures that have one.
    ///
    /// Separate from `fail_launch` rather than a fifth argument everywhere: only the engine's own
    /// `Failed` event has a verdict, and every other caller would be passing `None`.
    fn fail_launch_with_kind(
        &mut self,
        stage: LaunchStage,
        detail: impl Into<String>,
        retryable: bool,
        failure_kind: Option<FailureKind>,
        cause: ProblemCause,
    ) {
        if self.watchdog.fired {
            return;
        }
        self.watchdog.fired = true;
        self.launch_retry = None;
        let detail = detail.into();
        if self.rejoin_only && !self.watchdog.ever_played {
            return self.fail_rejoin(stage, detail, retryable, failure_kind, cause);
        }
        // Reuse the audited teardown rather than `stop()`: it releases the slot exactly once
        // (respecting `stop_sent`), keeps a teardown error instead of letting the media message
        // hide it (POL-22), and lands the session on `Failed`. Routing through `stop()` walked it
        // to `Stopped` first, and a terminal phase absorbs everything after it — so the failure
        // the user needed to see never arrived.
        self.fail_active_stream_because(format!("the session could not start: {detail}"), cause);
        if !over_the_connection(stage, failure_kind.as_ref()) {
            self.state.connection.failed = false;
        }
        // Attach the attribution to the problem that teardown just published.
        // Not on an update-required problem (raised by a gated release DELETE): that state has no
        // launch stage to blame and must never offer Retry, since the same build is refused again.
        if let Some(problem) = self
            .state
            .problem
            .as_mut()
            .filter(|problem| problem.kind != ProblemKind::Compatibility)
        {
            problem.launch_failure = Some(LaunchFailure {
                stage,
                detail,
                failure_kind,
            });
            problem.retryable = retryable;
        }
    }

    /// Move to [`PlaybackPhase::WaitingForFirstFrame`] once both peer connections are up.
    ///
    /// Both, not either: the audio PC connecting first is routine, and treating it as "negotiated"
    /// would start the decode clock while the video PC is still handshaking — attributing a
    /// signaling stall to the decoder.
    fn reconcile_first_frame_wait(&mut self) {
        if self.peers_connected.len() < 2 {
            return;
        }
        self.apply_playback_event(PlaybackEvent::AwaitingFirstFrame);
    }

    /// Refuse an offer whose video codec this device never claimed it could decode.
    ///
    /// The client has **no codec preference**: it does not rank, request, or reorder, and it
    /// accepts whatever rung the server resolved. But an offer naming a codec outside the
    /// capability report cannot produce a frame, and waiting for one until the decode watchdog
    /// fires would blame the decoder for a negotiation the server got wrong. Failing at the
    /// signaling stage says what actually happened.
    fn check_offered_codecs(&mut self, signature: &crate::wire::SdpSignature) {
        if self.watchdog.ever_played {
            // A renegotiation mid-session. The stream already worked, so an offer arriving here
            // cannot be a *launch* failure; refusing it as one would end a live session on a
            // codec list the user has been watching for an hour.
            return;
        }
        let Some(decodable) = self.decodable else {
            // Capabilities were never reported, so there is nothing to check against. Accepting
            // is the right default: the server picked from what it knew.
            return;
        };
        let offered: Vec<String> = signature
            .media
            .iter()
            .filter(|media| media.kind == "video")
            .flat_map(|media| media.codecs.values())
            .map(|codec| codec.name.to_ascii_uppercase())
            .collect();
        let advertised = crate::advertised_codecs::AdvertisedCodecs::from_report(Some(decodable));
        if offered.is_empty() || offered.iter().any(|name| advertised.allows(name)) {
            return;
        }
        // The engine refuses the same offer in the same words, just after.
        let mut named: Vec<String> = Vec::new();
        for name in offered {
            let codec = name != "RTX" && !crate::advertised_codecs::is_protection(&name);
            if codec && !named.contains(&name) {
                named.push(name);
            }
        }
        let refused = crate::advertised_codecs::OfferRefused {
            media: "video",
            offered: named,
        };
        self.fail_launch_with_kind(
            LaunchStage::Signaling,
            refused.to_string(),
            true,
            Some(FailureKind::OfferRefused),
            ProblemCause::Stream(StreamCause::OfferRefused),
        );
    }

    fn apply_close_code(&mut self, code: CloseCode) {
        self.last_close_code = Some(code);
        // Whatever is made of it below, in place or a full drop: the socket went by itself.
        self.signaling.socket_lost(self.policy_now_ms());
        match code {
            // Terminal, and explicitly not recoverable: another client owns this session now.
            CloseCode::TakenOver => {
                self.release_held_input();
                self.shutdown_media();
                self.apply_playback_event(PlaybackEvent::TakenOver);
                self.set_problem(PlayerProblem::new(
                    ProblemKind::TakenOver,
                    "another client took over this session",
                    false,
                ));
            }
            // The session is not found, or is terminal or stopping. `signaling.md` lets 4404 fall
            // through to ordinary recovery, but the mint that recovery would make is refused for
            // every one of those (`404 not_found` for a session that does not exist,
            // `409 session_not_reconnectable` for one that has ended or is ending), so the session
            // ends here rather than after one more round trip that cannot succeed.
            //
            // Not during a stall recovery (below): there the close is a failed attach.
            CloseCode::SessionNotFound | CloseCode::Normal
                if self.recovery.in_stall_recovery() && self.session_phase_is_live() =>
            {
                // Any close of a re-attach's socket before it shows a frame is a failed
                // attach, whatever its code (the signed contract): a rung's re-attach that the
                // host answers with `1000` or `4404` is retried on the ladder, and it is the
                // mint that says a session is gone. Taken at its word, a `1000` here stopped a
                // session and sent its `DELETE`, and a `4404` failed one the server still ran.
                self.begin_full_drop();
            }
            CloseCode::SessionNotFound => self.end_on_session_not_found(),
            // The credential was refused. That ends an in-place re-attach (another attach of the
            // same peer connections cannot help) and falls through to ordinary recovery: a fresh
            // token, and a replacement socket that asks the host for offers. For an expired token
            // that can legitimately succeed.
            CloseCode::TokenInvalid => self.begin_full_drop(),
            // A graceful end from the host's side (`bye`). The session still has to be released:
            // signaling ending is not the server forgetting the session, and skipping the DELETE
            // left it holding an encode reservation and the user's quota until the reaper noticed
            // (P92-5). The call is idempotent, so doing it when the server has already stopped the
            // session costs nothing.
            //
            // The `bye` says the session ended, never why: the reason (a game that exited, a
            // revoked entitlement) is on the session record, which the host's `bye` reaches the
            // client ahead of. A `bye` the user did not ask for therefore tears media down now
            // but holds the DELETE until the record has left `running` (or a bounded wait runs
            // out), so the release cannot freeze the record before the reason lands (ACC-144);
            // see `END_REASON_WAIT_MS`.
            CloseCode::Normal => {
                let host_ended = self
                    .state
                    .session
                    .as_ref()
                    .is_some_and(|session| session.phase != PlaybackPhase::Stopping);
                self.release_held_input();
                self.apply_playback_event(PlaybackEvent::StopRequested);
                if host_ended && self.state.session_end_reason.is_none() {
                    self.end_reason_wait = Some(EndReasonWait {
                        deadline_ms: self.now_monotonic_ms.saturating_add(END_REASON_WAIT_MS),
                        next_read_at_ms: self.now_monotonic_ms,
                        reads: 0,
                        settled: false,
                    });
                }
                self.finish_stop();
            }
            // Every other close loses the socket, not the media path: `4409` (not yet assigned,
            // retry shortly), `4500` (the relay to the node agent is down), and `1006` and
            // friends (a dropped socket, emphatically not a `bye`). Media and input run between
            // this client and the host, not through the control plane, so while the peer
            // connections still carry media the client re-attaches signaling in place and keeps
            // them (`signaling.md`, "Signaling loss with the media path intact"). Only `4401`,
            // `4404` and `4410` end that.
            code if self.media_path_alive() => self.begin_signaling_reattach(code),
            // No media to protect, so the expensive ladder, whose replacement socket asks the
            // host for offers. `4500`: the host, not the transport, is the problem.
            CloseCode::RelayUnavailable => self.begin_host_lost(),
            // Retryable: the session simply has not landed on a host yet.
            CloseCode::SessionNotAssigned => {
                self.apply_playback_event(PlaybackEvent::Interrupted);
                self.begin_full_drop();
            }
            CloseCode::Abnormal(_) | CloseCode::ProtocolError => self.begin_full_drop(),
        }
    }

    /// `4404`: the session is gone or ending. `signaling.md` has the client read the session "to
    /// tell the user why", so this reads it once. A session the server has ended or failed ends
    /// here the way the heartbeat poll would end it, with the server's reason (a revoked
    /// entitlement, a failure's `error_message`, or a game that exited, which is no problem at
    /// all). A read the server answers `426` to is the update-required state (P06-017), which
    /// ends the session on its own. Any other failed read, or one that still says the session
    /// runs, says nothing new and ends the stream as before.
    fn end_on_session_not_found(&mut self) {
        let session_id = self.state.session.as_ref().and_then(|session| session.id);
        let record = match session_id.map(|id| self.timed(|control| control.session(id))) {
            Some(Ok(record)) => Some(record),
            Some(Err(error @ ControlFailure::Incompatible { .. })) => {
                self.record_control_failure(error);
                if !self.session_phase_is_live() {
                    return;
                }
                None
            }
            Some(Err(_)) | None => None,
        };
        let record = record.filter(|record| {
            matches!(
                record.state,
                ServerSessionState::Stopping
                    | ServerSessionState::Stopped
                    | ServerSessionState::Failed
            )
        });
        let Some(record) = record else {
            return self.fail_active_stream("the session is no longer available".to_string());
        };
        self.release_held_input();
        self.apply_server_record(record);
        // The socket is gone and the server has ended the session, so there is nothing for the
        // engine to carry, even while the server is still `stopping` it.
        self.shutdown_media();
    }

    /// A signaling `error` frame, with its `code` and `pc` (amendments 42 and 54).
    ///
    /// The engine's signaling driver has already decided what happens to the socket: it closed
    /// it for `taken_over` (with `1000`), for no code and for a code this build does not know
    /// (with `1011`, which reaches [`Self::apply_close_code`] as a dropped socket, "as before"),
    /// and left it open for the two takeover refusals. This decides what each one means for the
    /// session.
    fn apply_signaling_error(&mut self, peer: PeerConnection, code: Option<SignalingErrorCode>) {
        let named: &dyn Part = match &code {
            Some(code) => code,
            None => &"none",
        };
        self.diagnostics.record_log(
            LogLevel::Warning,
            LogText::of(&[&"signaling error on ", &peer, &" (code ", named, &")"]),
        );
        if self.state.session.is_none() || self.session_is_terminal() {
            return;
        }
        match code {
            // "The client treats it as `4410`: it does not mint a token or reconnect." This is
            // what makes it terminal: the client's own close is a plain `1000`, and a socket that
            // drops before the control plane's `4410` arrives must not start a recovery either.
            Some(SignalingErrorCode::TakenOver) => self.apply_close_code(CloseCode::TakenOver),
            Some(SignalingErrorCode::TakeoverRateLimited) => {
                self.back_off_rate_limited_takeover(peer)
            }
            Some(SignalingErrorCode::TakeoverAbandoned) => self.abandoned_takeover(peer),
            None | Some(SignalingErrorCode::Other(_)) => {}
        }
    }

    /// `takeover_rate_limited`: the host ignored this client's answer on `peer` as a new peer's
    /// because that PeerConnection passed amendment 27's bound (6 in 60 s). Amendment 42: "the
    /// session keeps running, the WebSocket stays open, and the client gets no media on that
    /// `pc`". So only that peer waits: the phase, the socket and the other peer are untouched.
    ///
    /// The engine is told to send no `restart_ice` for the peer of its own accord while the
    /// window passes ([`CandidateCommand::HoldIceRestarts`]); each one would be another answer
    /// counted against the bound. After [`TAKEOVER_RATE_LIMIT_BACKOFF_MS`] policy asks for the
    /// peer's offer once on the open socket ([`Self::advance_takeover_retries`]); the peer
    /// connection kept is still a new peer to the host, so its answer is counted afresh. Retries
    /// are bounded by [`MAX_REATTACH_ATTEMPTS`] per peer.
    fn back_off_rate_limited_takeover(&mut self, peer: PeerConnection) {
        let slot = peer_slot(peer);
        let attempts = self.takeover_retry[slot]
            .map_or(0, |retry| retry.attempts)
            .saturating_add(1);
        if attempts > MAX_REATTACH_ATTEMPTS {
            self.takeover_retry[slot] = None;
            let message = format!(
                "the host kept refusing to hand this session's {} stream over to this device \
                 ({MAX_REATTACH_ATTEMPTS} tries a minute apart)",
                peer_name(peer)
            );
            return match peer {
                PeerConnection::Video => self.end_stream_locally(PlayerProblem::new(
                    ProblemKind::TakeoverRateLimited,
                    message,
                    false,
                )),
                PeerConnection::Audio => self.set_informational_problem(PlayerProblem::new(
                    ProblemKind::TakeoverRateLimited,
                    format!("{message}, so the session continues without sound"),
                    false,
                )),
            };
        }
        self.takeover_retry[slot] = Some(TakeoverRetry {
            due_at_ms: Some(
                self.now_monotonic_ms
                    .saturating_add(TAKEOVER_RATE_LIMIT_BACKOFF_MS),
            ),
            attempts,
        });
        if let Err(error) = lock(&self.media).execute(CandidateCommand::HoldIceRestarts {
            peer,
            duration_ms: TAKEOVER_RATE_LIMIT_BACKOFF_MS,
        }) {
            self.diagnostics.record_log(
                LogLevel::Warning,
                LogText::of(&[
                    &"could not hold ",
                    &peer,
                    &" ICE restarts: ",
                    &EngineCause::from(&error),
                ]),
            );
        }
        // No `retry_after_secs`: that field is the backoff hint every reattach reads off the
        // problem, and a socket that drops during the wait must re-attach at its usual pace, not
        // wait out a window that only constrains this peer's answers.
        self.set_informational_problem(PlayerProblem::new(
            ProblemKind::TakeoverRateLimited,
            format!(
                "the host is not handing this session's {} stream over again so soon; \
                 retrying in {} s",
                peer_name(peer),
                TAKEOVER_RATE_LIMIT_BACKOFF_MS / 1_000
            ),
            true,
        ));
    }

    /// Ask for the offer of every peer whose `takeover_rate_limited` window has passed, once, on
    /// the socket that is already open. A peer whose engine is not attached right now (signaling
    /// is being replaced) waits for the attachment.
    fn advance_takeover_retries(&mut self) {
        if !self.media_attached || !self.session_phase_is_live() {
            return;
        }
        for peer in [PeerConnection::Video, PeerConnection::Audio] {
            let slot = peer_slot(peer);
            let due = self.takeover_retry[slot]
                .and_then(|retry| retry.due_at_ms)
                .is_some_and(|at| self.now_monotonic_ms >= at);
            if !due {
                continue;
            }
            if let Some(retry) = self.takeover_retry[slot].as_mut() {
                retry.due_at_ms = None;
            }
            // The request is a media recovery like any other: if the socket has already dropped,
            // the engine discards it, and the re-attach asks for this peer's offer instead
            // (`reattach_mode`), rather than nothing asking again.
            self.media_recovery_in_flight[slot] = true;
            self.request_ice_restart(peer);
        }
    }

    /// `peer` connected again after a `takeover_rate_limited` retry was sent: the host took it.
    /// The rate-limit problem is withdrawn once no peer is still waiting.
    fn takeover_retry_succeeded(&mut self, peer: PeerConnection) {
        let slot = peer_slot(peer);
        // Only once the retry has gone out: a connect while the window is still being waited out
        // says nothing about whether the host will take the peer.
        if self.takeover_retry[slot].is_none_or(|retry| retry.due_at_ms.is_some()) {
            return;
        }
        self.takeover_retry[slot] = None;
        if self.takeover_retry.iter().all(Option::is_none)
            && self
                .state
                .problem
                .as_ref()
                .is_some_and(|problem| problem.kind == ProblemKind::TakeoverRateLimited)
        {
            self.state.problem = None;
        }
    }

    /// Retry a lost audio peer connection after its backoff window has elapsed, respecting one
    /// unanswered restart per connection per socket.
    fn advance_audio_retries(&mut self) {
        if !self.media_attached || !self.session_phase_is_live() || !self.audio_lost {
            return;
        }
        let due = self
            .audio_retry
            .and_then(|retry| retry.due_at_ms)
            .is_some_and(|at| self.now_monotonic_ms >= at);
        if !due || self.media_recovery_in_flight[peer_slot(PeerConnection::Audio)] {
            return;
        }
        if let Some(retry) = self.audio_retry.as_mut() {
            retry.due_at_ms = None;
        }
        self.media_recovery_in_flight[peer_slot(PeerConnection::Audio)] = true;
        self.request_ice_restart(PeerConnection::Audio);
    }

    /// Audio came back (`Recovered` or `PeerConnected`): clear audio-loss state and withdraw the
    /// informational "continuing without sound" warning if it is what the problem slot holds.
    fn audio_restored(&mut self) {
        self.audio_lost = false;
        self.audio_retry = None;
        if self.problem_is_informational
            && self.state.problem.as_ref().is_some_and(|problem| {
                problem.kind == ProblemKind::Media
                    && problem.message.contains("continuing without sound")
            })
        {
            self.state.problem = None;
            self.problem_is_informational = false;
        }
    }

    /// `takeover_abandoned`: the host could not use this client's answer on a replacement
    /// transport, or on video the answer rejected the video m-line. "The session keeps running"
    /// (amendment 42), so nothing here releases it: the user can pick it up from a device that
    /// can play it. The same device would answer the same way again, so this is not retried.
    ///
    /// Amendment 42: "the client can tell that case from its own answer". A video answer that
    /// declined the video section (port 0 or `a=inactive`) is a codec this device cannot decode;
    /// any other is an answer the host could not apply.
    ///
    /// On video there is no picture to keep, so the stream ends here. On audio the picture is
    /// unaffected: the session plays on without sound, and the user is told why.
    fn abandoned_takeover(&mut self, peer: PeerConnection) {
        match peer {
            PeerConnection::Video => {
                let message = if self.video_answer_declined {
                    "this device cannot decode the session's video codec: its answer declined \
                     the video stream, so the host could not hand the session over to it"
                } else {
                    "the host could not hand the video stream over to this device: it could not \
                     apply this device's answer"
                };
                self.end_stream_locally(PlayerProblem::new(
                    ProblemKind::TakeoverAbandoned,
                    message,
                    false,
                ))
            }
            PeerConnection::Audio => self.set_informational_problem(PlayerProblem::new(
                ProblemKind::TakeoverAbandoned,
                "the host could not hand the audio stream over to this device: it could not \
                 apply this device's answer, so the session continues without sound",
                false,
            )),
        }
    }

    /// End the stream on this device without releasing the server session, which keeps running
    /// for another device to pick up. The counterpart of [`Self::end_active_stream`], which
    /// releases it.
    fn end_stream_locally(&mut self, problem: PlayerProblem) {
        self.release_held_input();
        self.shutdown_media();
        self.takeover_retry = [None; 2];
        self.audio_lost = false;
        self.audio_retry = None;
        self.set_problem(problem);
        self.apply_playback_event(PlaybackEvent::Failed);
    }

    /// Whether the peer connections were still up when signaling went away, so the session can
    /// keep them (`signaling.md`, "Signaling loss with the media path intact").
    ///
    /// The policy cannot see the media path directly. It knows the engine is up and has played,
    /// and that the session is `Playing`, recovering ICE on a live session (`Reconnecting`), or
    /// already re-attaching in place. A peer whose ICE recovery is in flight does not make the
    /// path dead: the in-place re-attach asks for that peer's offer again (see
    /// [`Self::reattach_mode`]). A path the engine gave up on goes through a full drop instead,
    /// which closes the episode.
    fn media_path_alive(&self) -> bool {
        self.media_started
            && self.watchdog.ever_played
            && (self.signaling_episode_open
                || self.state.session.as_ref().is_some_and(|session| {
                    matches!(
                        session.phase,
                        PlaybackPhase::Playing | PlaybackPhase::Reconnecting
                    )
                }))
    }

    /// What the next `Reattach`'s replacement socket asks the host for.
    ///
    /// In an in-place episode, nothing, unless a peer's media recovery was in flight when the
    /// socket dropped: its requests went with the socket, so the contract's "SHOULD send one
    /// `restart_ice` on the new socket" applies to that peer, and only to it. Outside one, the
    /// media path is gone and both peers need offers; after the engine's ICE ladder ran out, on
    /// new peer connections ([`ReattachMode::Rebuild`], #49).
    fn reattach_mode(&self) -> ReattachMode {
        if !self.signaling_episode_open {
            if self.peer_connections_lost {
                return ReattachMode::Rebuild;
            }
            return ReattachMode::REQUEST_ALL;
        }
        let [video, audio] = self.media_recovery_in_flight;
        let video = video || self.video_owes_frame;
        let audio = audio || self.audio_lost;
        if video || audio {
            ReattachMode::RequestOffers { video, audio }
        } else {
            ReattachMode::InPlace
        }
    }

    /// Signaling dropped with the media path alive: re-attach in place (P06-013).
    ///
    /// The replacement socket keeps both peer connections ([`Self::reattach_mode`] says what it
    /// asks for). Each outage is one episode; a socket that fails again before its replacement
    /// came up is a retry inside the same episode. Retries are bounded by time,
    /// [`SIGNALING_REATTACH_BUDGET_MS`], not by the attempt count: a control-plane restart keeps
    /// the mint answering `503 agent_not_connected` until the agent reconnects, and the session's
    /// media is flowing all the while. Episodes are bounded in number, and forgiven once
    /// signaling has been stable ([`signaling_episodes`]).
    fn begin_signaling_reattach(&mut self, code: CloseCode) {
        if !self.signaling_episode_open {
            if !self.signaling.episode_began() {
                return self.fail_active_stream(format!(
                    "signaling kept dropping: {} in-place re-attaches without a minute of stable \
                     signaling between them; last close code {}",
                    signaling_episodes::MAX_EPISODES,
                    code.as_u16()
                ));
            }
            self.recovery.in_place_started(self.now_monotonic_ms);
        } else if !self.recovery.in_place_running() {
            // The episode's budget was put down when the session played again before its
            // replacement socket was confirmed (`play_on_frames`): this loss is a new outage
            // inside the same episode, and gets the budget whole.
            self.recovery.in_place_started(self.now_monotonic_ms);
        }
        self.enter_reattach(true);
    }

    /// A WebTransport fallback past the launch token's TTL (`control-api.md` §Transport
    /// fallback): mint fresh signaling and hand it to the engine, which kept the session for it.
    /// A mint that fails is a full drop: the recovery ladder mints again with its backoff and
    /// budget, as for a dead signaling token.
    fn mint_signaling_for_fallback(&mut self) {
        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            return;
        };
        match self.timed(|control| control.mint_signaling(session_id)) {
            Ok(signaling) => {
                self.diagnostics
                    .record_server(&signaling.url, &self.runtime.config.trust);
                // A WebRTC attach the host has never seen: both peers need offers.
                let outcome = lock(&self.media).execute(CandidateCommand::Reattach {
                    signaling,
                    mode: ReattachMode::REQUEST_ALL,
                });
                if let Err(error) = outcome {
                    self.engine_problem(&error, true);
                    self.begin_full_drop();
                }
            }
            Err(error @ ControlFailure::Incompatible { .. }) => self.record_control_failure(error),
            Err(error) => {
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"signaling mint for the WebRTC fallback failed: ",
                        &error.cause(),
                    ]),
                );
                self.begin_full_drop();
            }
        }
    }

    /// Signaling is back: the replacement socket is up (`Reattached`) or a frame arrived on it.
    /// Its episode, if one is open, is over. The socket is timed from here unless it was
    /// confirmed open before (`SignalingOpened`).
    fn signaling_came_back(&mut self) {
        if self.signaling_episode_open {
            self.signaling_episode_open = false;
            self.recovery.in_place_over();
        }
        self.signaling.socket_up(self.policy_now_ms());
    }

    fn request_ice_restart(&mut self, peer: PeerConnection) {
        let outcome = lock(&self.media).execute(CandidateCommand::RestartIce(peer));
        if let Err(error) = outcome {
            if peer == PeerConnection::Video {
                // If the cheap path cannot even be asked for, fall through to the expensive one.
                self.engine_problem(&error, true);
                self.begin_full_drop();
            } else {
                self.media_recovery_in_flight[peer_slot(peer)] = false;
                if self.problem_slot_free() {
                    self.set_informational_problem(
                        PlayerProblem::new(
                            ProblemKind::Media,
                            format!(
                                "the audio connection could not restart ({error}); continuing without sound"
                            ),
                            true,
                        )
                        .because(ProblemCause::Engine(EngineCause::from(&error))),
                    );
                }
            }
        }
    }

    // --- recovery -----------------------------------------------------------------

    /// The host serving this session went away (`host_lost`, or `4500 relay unavailable`).
    ///
    /// Not a dead end: the server may fail the session over to another host, and the heartbeat
    /// keeps polling it. But the old signaling token is spent, so getting a picture back needs the
    /// same mint-and-reattach ladder a full drop uses — without it `HostLost` was a phase with no
    /// exit and the `advance_recovery` arm that named it was dead code (P92-3). The ladder is
    /// bounded, so a host that never comes back fails the stream instead of retrying forever.
    fn begin_host_lost(&mut self) {
        if self.already_recovering(PlaybackPhase::HostLost) {
            return;
        }
        self.release_held_input();
        // What a stall recovery counted is not an attempt at this failover: the mints a rung's
        // re-attach was refused, and the retries of a failure after one, which are bounded by
        // time and leave the count high. Counted, they failed the session on this heartbeat
        // with no failover attempt made (#213 review). From here the ordinary bound applies: a
        // host that stays lost ends it.
        if self.recovery.in_stall_recovery() {
            self.clear_recovery_budget();
        }
        self.shutdown_media();
        // The host is gone; both peer connections went with it.
        self.peers_connected.clear();
        self.decoded_this_attach = false;
        self.apply_playback_event(PlaybackEvent::HostLost);
        let problem = PlayerProblem::new(
            ProblemKind::HostLost,
            "the host serving this session went away",
            true,
        );
        self.set_problem(problem.clone());
        self.host_lost_problem = Some(problem);
        self.schedule_next_attempt();
    }

    /// `true` when the session is already in `phase` with an attempt pending.
    ///
    /// The inputs that start recovery repeat: `host_lost` is a `state_detail` the poll re-reports
    /// every tick, and an engine may emit `Disconnected` more than once. Counting each repeat as a
    /// fresh attempt would burn the whole retry budget in as many ticks, before a single backoff
    /// had elapsed.
    fn already_recovering(&self, phase: PlaybackPhase) -> bool {
        self.next_attempt_at_ms.is_some()
            && self
                .state
                .session
                .as_ref()
                .is_some_and(|session| session.phase == phase)
    }

    /// Enter the expensive recovery path: the transport is gone and the signaling token is spent.
    /// The actual retry is scheduled, not performed here, so it obeys backoff.
    fn begin_full_drop(&mut self) {
        self.enter_reattach(false);
    }

    /// The shared entry to the mint-and-reattach ladder. `in_place` keeps (or starts) an in-place
    /// episode; `false` ends one, and its replacement socket asks for offers for both peers. The
    /// episode flags are set before the attempt is scheduled, because the schedule reads them to
    /// pick the budget.
    fn enter_reattach(&mut self, in_place: bool) {
        // A video ICE recovery that is still in flight or has not yet produced a frame is
        // unresolved: keep `video_owes_frame` across the in-place re-attach so `reattach_mode`
        // asks for a video offer and `Reattached` alone cannot claim `video_kept`, even if ICE
        // later reports `Recovered` or `PeerConnected` during backoff (#159).
        if in_place
            && (self.awaiting_video_after_recovery
                || self.media_recovery_in_flight[peer_slot(PeerConnection::Video)])
        {
            self.video_owes_frame = true;
        }
        // Only signaling is being recovered when video is neither recovering ICE nor owing a
        // post-recovery frame; that is what keeps input live behind a picture that is still moving
        // (`background_media_active`).
        self.signaling_only_recovery = in_place
            && !self.media_recovery_in_flight[peer_slot(PeerConnection::Video)]
            && !self.video_owes_frame;
        if !in_place {
            self.signaling.socket_replaced(self.policy_now_ms());
            // An in-place episode that ends here is over; it is not a stable one. The offers this
            // recovery asks for cover any ICE restart that was in flight.
            //
            // Its attempts were counted against a time budget, not the attempt budget: a minute
            // of `503 agent_not_connected` leaves the count near a dozen. Carried into the
            // escalation, that count failed the session on its very first full-drop attempt, so
            // the escalation starts the attempt budget afresh.
            if self.signaling_episode_open {
                self.clear_recovery_budget();
            }
            self.signaling_episode_open = false;
            self.recovery.in_place_over();
            self.media_recovery_in_flight = [false; 2];
            self.video_owes_frame = false;
            // The media path is being replaced: what it showed up to now is no evidence about
            // the replacement.
            self.video_stopped();
        } else {
            self.signaling_episode_open = true;
        }
        // A transport failure during a stall recovery, in place or not (a rung's own entry here
        // changes nothing). An attach that held for a stable minute since the failures before
        // it makes this a new outage, with its budget and its attempt count whole: left
        // counted, the back-off of the old failures delayed every later re-attach. Failures
        // that follow one another faster share the one budget. The rule was applied to full
        // drops only, and an in-place episode entered minutes into a held attach left the old
        // clock running for the failure after it (#213 gates, H1).
        if self.recovery.failed(self.now_monotonic_ms, in_place) {
            self.clear_recovery_budget();
        }
        self.replacement_socket_open = false;
        if self.state.session.is_none() || self.already_recovering(PlaybackPhase::Reattaching) {
            return;
        }
        self.release_held_input();
        self.apply_playback_event(PlaybackEvent::FullDrop);
        self.media_attached = false;
        self.media_ready = false;
        self.awaiting_video_after_recovery = false;
        // The transport is gone, so neither peer connection is up any more. Leaving the set
        // populated let the *next* attach reach `WaitingForFirstFrame` on a single `TrackReady`,
        // because the two stale entries already satisfied the "both connected" test — putting the
        // session in a first-frame wait with nothing negotiated.
        self.peers_connected.clear();
        self.decoded_this_attach = false;
        self.schedule_next_attempt();
    }

    /// Count the attempt, then decide when to make it.
    ///
    /// The attempt is counted **before** anything that can fail, because counting it afterwards
    /// meant a teardown that kept failing never incremented the counter and the bounded retry
    /// budget never applied — the loop was unbounded in exactly the case it existed for (POL-06).
    fn schedule_next_attempt(&mut self) {
        // Only a session that is re-attaching has an attempt to make (`advance_recovery`
        // performs one nowhere else): a failure reported for a session that has ended or is
        // stopping schedules nothing.
        if !self.state.session.as_ref().is_some_and(|session| {
            matches!(
                session.phase,
                PlaybackPhase::Reattaching | PlaybackPhase::HostLost
            )
        }) {
            return;
        }
        let budget = self.recovery.applies(self.signaling_episode_open);
        // The time now, not when the heartbeat started: the refusal this follows may have been
        // most of a minute in coming, and a budget that ran out meanwhile is over.
        let now = self.policy_now_ms();
        // A rung's re-attach is bounded by time and ends no session: at its bound the attempts
        // stop and the session is left as it is. Read before the count: nothing is attempted
        // from here, and a parked session that late events kept bringing here counted an
        // attempt for each of them (212 in an hour, #213 gate 3).
        if let Budget::Rung { ends_at_ms } = budget {
            if !self.recovery.take_rung_attempt(now, ends_at_ms) {
                return self.park_stall_reattach();
            }
        }
        let Some(session) = self.state.session.as_mut() else {
            return;
        };
        session.reconnect_attempt = session.reconnect_attempt.saturating_add(1);
        let attempt = session.reconnect_attempt;
        let close_suffix = self
            .last_close_code
            .map(|code| format!("; last close code {}", code.as_u16()))
            .unwrap_or_default();
        // Which budget bounds this attempt is answered in one place (`RecoveryBudget::applies`).
        match budget {
            // Parked at its bound above; inside it, it is neither counted nor timed here.
            Budget::Rung { .. } => {}
            // An in-place episode is bounded by time, not attempts (see
            // `begin_signaling_reattach`).
            Budget::InPlace { ends_at_ms } => {
                if now >= ends_at_ms {
                    return self.fail_active_stream(format!(
                        "signaling could not be re-attached within {} s{close_suffix}",
                        SIGNALING_REATTACH_BUDGET_MS / 1_000
                    ));
                }
            }
            // A stall recovery interrupted by transport failures: bounded by time, like an
            // in-place episode, so a control plane that restarts during it is waited out.
            Budget::AfterRung { ends_at_ms } => {
                if now >= ends_at_ms {
                    return self.fail_active_stream(format!(
                        "the stream could not be re-attached within {} s{close_suffix}",
                        SIGNALING_REATTACH_BUDGET_MS / 1_000
                    ));
                }
            }
            Budget::Attempts if attempt > MAX_REATTACH_ATTEMPTS => {
                // `close_suffix`: the generic "recovery exhausted its budget" says nothing about
                // why the transport kept dropping, and the close code is the one signal for that.
                // A launch that never produced a frame and a mid-session drop that could not be
                // recovered both end here. When it is the former, the failure is attributed to the
                // stage the ladder never got past, so a user who never saw a frame is told which part
                // never came up rather than "recovery exhausted" (NCR-11).
                // `launch_stage()` is `None` once recovery has moved the phase off the ladder, so
                // fall back to the rung the launch was last on — that is precisely the thing the user
                // never got past.
                // A session that ever played is recovering, not launching: its exhaustion is an
                // ordinary stream failure and must not be dressed up as a launch that never started.
                let launch_stage = self
                    .launch_stage()
                    .or(self.watchdog.last_stage)
                    .filter(|_| !self.watchdog.ever_played);
                if let Some(stage) = launch_stage {
                    // This exact shape — never played, ladder exhausted — is also what a stale
                    // `ReattachTo` looks like: the session the server offered as resumable is real,
                    // but its host is gone (crashed, or the process that was streaming it never came
                    // back), so no amount of reattaching lands an ICE connection. Telling the user
                    // their *launch* broke is wrong; what actually happened is that the *resume* was
                    // stale. `reattach_relaunch` is set only by `reattach_to`, so a launch that has
                    // never been a resume at all still fails the ordinary way.
                    if let Some(intent) = self.reattach_relaunch.take() {
                        return self.relaunch_after_stale_reattach(intent);
                    }
                    return self.fail_launch(
                        stage,
                        format!(
                            "media recovery exhausted its budget of {MAX_REATTACH_ATTEMPTS} \
                         reattach attempts before the session ever started{close_suffix}"
                        ),
                        // The budget is per session; a fresh one gets a fresh budget.
                        true,
                    );
                }
                return self.fail_active_stream(format!(
                    "media recovery exhausted its bounded retry budget{close_suffix}"
                ));
            }
            Budget::Attempts => {}
        }
        let hint = self
            .state
            .problem
            .as_ref()
            .and_then(|problem| problem.retry_after_secs)
            .map(|secs| secs.saturating_mul(1_000));
        let backoff = backoff_delay_ms(attempt).max(hint.unwrap_or(0));
        let next_attempt_at_ms = self.now_monotonic_ms.saturating_add(backoff);
        self.next_attempt_at_ms = Some(next_attempt_at_ms);
        if let Some(session) = self.state.session.as_mut() {
            session.next_attempt_at_ms = Some(next_attempt_at_ms);
        }
    }

    fn clear_recovery_budget(&mut self) {
        self.next_attempt_at_ms = None;
        if let Some(session) = self.state.session.as_mut() {
            session.reconnect_attempt = 0;
            session.next_attempt_at_ms = None;
        }
    }

    /// Perform a scheduled reattach once its backoff has elapsed.
    fn advance_recovery(&mut self) {
        let needs_reattach = self.state.session.as_ref().is_some_and(|session| {
            matches!(
                session.phase,
                PlaybackPhase::Reattaching | PlaybackPhase::HostLost
            )
        });
        if !needs_reattach || self.media_attached {
            return;
        }
        match self.next_attempt_at_ms {
            Some(at) if self.now_monotonic_ms < at => return,
            None => return,
            Some(_) => {}
        }
        self.next_attempt_at_ms = None;
        if let Some(session) = self.state.session.as_mut() {
            session.next_attempt_at_ms = None;
        }

        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            return;
        };
        // The engine instance is kept: `Reattach` re-points it at fresh coordinates, which is
        // exactly what the seam exists for. Tearing it down and building a new one would throw
        // away the decoder and the presentation surface for a recoverable drop.
        match self.timed(|control| control.mint_signaling(session_id)) {
            Ok(signaling) => {
                // Replacement coordinates for a session this same process already attached
                // (CONNECT-SPEC step 8). Whether the new socket asks for offers is decided when
                // the `Reattach` is issued; see `attach_if_possible`.
                self.note_signaling(signaling, true);
                self.attach_if_possible();
            }
            Err(error) => {
                // What a wait can change is retried, inside the budget of the recovery under
                // way, and nothing else is: a network error, an answer that is empty or cannot
                // be read, any `5xx` and a `429` (`ControlFailure::from_signaling_mint` marks
                // exactly those retryable). A control plane in the middle of a restart produces
                // them; the in-place budget is long enough to wait one out.
                //
                // Every other answer is the server's verdict, and retrying it only holds a
                // frozen picture in front of the player:
                // - a `409` (the session has ended or is ending, whatever its code) and a `404`
                //   (the server has no such session) end the session;
                // - any other `4xx` (`401`, `403`, `400`...) fails the stream at once.
                let gone = matches!(
                    error,
                    ControlFailure::SessionGone | ControlFailure::SessionNotReconnectable
                );
                let detail = error.to_string();
                let cause = ProblemCause::Request(error.cause());
                let transient = matches!(
                    error,
                    ControlFailure::Other {
                        retryable: true,
                        ..
                    }
                );
                self.record_control_failure(error);
                if transient {
                    self.transient_problem = self.state.problem.clone();
                }
                // A 426 ends the session (see `record_control_failure`), possibly leaving it in
                // `Stopping` behind a failed DELETE; only a still-live session has a reattach to
                // schedule, and scheduling one could exhaust the budget and overwrite the
                // update-required problem.
                if !self.session_phase_is_live() {
                    return;
                }
                if transient {
                    return self.schedule_next_attempt();
                }
                // Outside an in-place episode a session the server says is gone ends the way a
                // `4404` ends it: read once, and ended with the server's reason if it has one.
                if gone && !self.signaling_episode_open {
                    return self.end_on_session_not_found();
                }
                let message = format!("the session can no longer be re-attached: {detail}");
                // A launch's own re-attach (no frame was ever shown): it ends as the launch it
                // is, at the stage it never got past, like the budget's exhaustion there. A
                // `401` stays the reason shown (`fail_launch` keeps a standing sign-in
                // problem).
                if !self.watchdog.ever_played {
                    if let Some(stage) = self.launch_stage().or(self.watchdog.last_stage) {
                        return self.fail_launch_with_kind(stage, message, true, None, cause);
                    }
                }
                // The token was refused (`401`): the player has to sign in again, and is told
                // so. Shown as a media failure there was no prompt to; and the `DELETE` a
                // failed stream sends would go out with the token just refused, so none is
                // sent: the session is left to the server's own grace, and can be rejoined
                // after signing in.
                let sign_in = self
                    .state
                    .problem
                    .clone()
                    .filter(|problem| problem.kind == ProblemKind::Authentication);
                match sign_in {
                    Some(problem) => self.end_stream_signed_out(problem),
                    None => self.fail_active_stream_because(message, cause),
                }
            }
        }
    }

    // --- attachment ---------------------------------------------------------------

    fn attach_if_possible(&mut self) {
        if self.media_attached {
            return;
        }
        let Some(session) = self.state.session.as_ref() else {
            return;
        };
        let can_attach = session.server_state.as_ref().is_some_and(|state| {
            matches!(
                state,
                ServerSessionState::Assigned
                    | ServerSessionState::Starting
                    | ServerSessionState::Running
            )
        });
        let (Some(id), Some(stream)) = (session.id, session.stream.clone()) else {
            return;
        };
        if !can_attach {
            return;
        }
        let Some(signaling) = self.pending_signaling.take() else {
            return;
        };
        // `pending_signaling_reattach` is a plain field, not folded into the `Option`, precisely
        // so it survives the `take()` above unchanged — read it now, before any early return.
        let reattach = self.pending_signaling_reattach;
        if self.awaiting_shell_surface
            && self.runtime.surface.kind == crate::media_candidate::NativeSurfaceKind::Headless
        {
            let started = *self
                .surface_wait_started_ms
                .get_or_insert(self.now_monotonic_ms);
            if self.now_monotonic_ms.saturating_sub(started) < SURFACE_ATTACH_GRACE_MS {
                // Still within the grace window: put the token back and try again next heartbeat,
                // exactly like `MediaConfigured::Retryable` below — this is the same "not ready
                // yet, not a failure" shape.
                self.note_signaling(signaling, reattach);
                return;
            }
            // Grace expired. Stop waiting for good (see the field doc) and proceed headless —
            // the alternative, waiting forever, would strand a session behind a surface the shell
            // may never provide (e.g. a shell that never calls `attach_metal_layer` at all).
            self.diagnostics.record_log(
                LogLevel::Warning,
                LogText::of(&[
                    &"no presentation surface attached after ",
                    &SURFACE_ATTACH_GRACE_MS,
                    &" ms; attaching headless (decode and audio will run; nothing will be \
                      presented) until the shell calls attach_surface",
                ]),
            );
            self.awaiting_shell_surface = false;
            self.surface_wait_started_ms = None;
            // The other half of "attaching headless anyway": if the real surface does show up
            // later, `attach_surface` needs to know this attach already went out without one, so
            // it can rebind rather than treat the arrival as the ordinary pre-attach case.
            self.headless_attach_awaiting_rebind = true;
        }
        match self.ensure_media_configured() {
            MediaConfigured::Ready => {}
            MediaConfigured::Retryable => {
                // Put the token back, provenance intact; the next heartbeat tries again with it.
                self.note_signaling(signaling, reattach);
                return;
            }
            MediaConfigured::Terminal => {
                // `fail_active_stream` has already ended the session and cleared the token.
                // Dropping `signaling` on the floor is the point: restoring it would let this
                // path re-enter on the next heartbeat — `can_attach` reads the last polled server
                // state, not the phase, so a session the server still reports as running would
                // re-run the whole terminal teardown once per tick.
                return;
            }
        }
        self.apply_playback_event(PlaybackEvent::Connecting);
        // `peers_connected` describes the *current* attach, so every attach starts it empty.
        // This is the invariant; `begin_full_drop` clearing it is the same fact observed earlier.
        // Without it, a reattach inherited the previous attach's two entries and the next
        // `TrackReady` walked straight into `WaitingForFirstFrame` with nothing renegotiated.
        self.peers_connected.clear();
        self.video_ice_pending = false;
        self.decoded_this_attach = false;
        // A first attach builds everything; a reattach re-points the *same* engine instance at
        // fresh coordinates, keeping the decoder and the presentation surface across a drop.
        //
        // Which `CandidateCommand` variant this becomes is about the *engine process*: has it
        // ever attached this session before. Whether the engine should send the socket-open
        // `restart_ice` hint is a separate question about the *coordinates'* own provenance
        // (`reattach`, threaded through unconditionally on both arms) — a cold-process resume
        // takes the `Attach` arm (the engine never attached) but still carries replacement
        // coordinates and must still nudge the host on open. See `MediaSession::reattach`.
        //
        // A `Reattach` keeps the engine's peer connections, so what its new socket asks for is
        // decided here, from why the old one went away (P06-013, issue #275): nothing at all when
        // signaling dropped with the media path intact, offers when the media path needs them.
        // Read now rather than when the token was minted: an ICE report or a recovery that
        // arrived in between changes which peers need an offer.
        let reattach_audio_requested =
            self.media_started && self.reattach_mode().requests(PeerConnection::Audio);
        // New peer connections (the first attach, or a rebuild) have shown nothing yet. A
        // re-attach that asks for both offers may be served on new ones too: the engine says
        // which (`AttachServed`), and until it has, policy assumes it is.
        let may_be_new_peer_connections = !self.media_started
            || matches!(
                self.reattach_mode(),
                ReattachMode::Rebuild | ReattachMode::REQUEST_ALL
            );
        let was_started = self.media_started;
        let rebuild_commanded = self.media_started && self.reattach_mode() == ReattachMode::Rebuild;
        let command = if self.media_started {
            CandidateCommand::Reattach {
                signaling,
                mode: self.reattach_mode(),
            }
        } else {
            CandidateCommand::Attach(MediaSession {
                session_id: id,
                signaling,
                stream,
                reattach,
                // Only a fresh launch's first attach connects over WebTransport; a re-attach
                // (signaling re-minted) is WebRTC, the contract's floor.
                webtransport: self.pending_webtransport.take().filter(|_| !reattach),
                advertised_codecs: crate::advertised_codecs::AdvertisedCodecs::from_report(
                    self.decodable,
                ),
                udp_relays_only: self.udp_relays_only,
            })
        };
        let outcome = lock(&self.media).execute(command);
        match outcome {
            Ok(()) => {
                self.media_started = true;
                self.media_attached = true;
                self.awaiting_video_after_recovery = false;
                // The attempt is made: from here a failure is the transport's again, and it
                // starts from this attach, not from the mints the deadline's re-attach was
                // refused on the way to it. Left counted, they put the next real failure one
                // attempt from the budget that ends the session (#213 review, H1).
                if self.recovery.attached(self.policy_now_ms()) {
                    if let Some(session) = self.state.session.as_mut() {
                        session.reconnect_attempt = 1;
                    }
                }
                self.attach_must_be_new = !was_started || rebuild_commanded;
                // An engine attached afresh on a session that has played is the failover's
                // first attach (`fresh_attach_unframed`).
                if !was_started && self.watchdog.ever_played {
                    self.fresh_attach_unframed = true;
                }
                self.attach_report_due = true;
                self.replacement_socket_open = false;
                self.frame_flow.reset();
                // Until their `FirstFrame`, samples may still be the replaced run's; and what
                // the old peer proved about being heard says nothing of a new one. A peer the
                // engine then says it kept is reported heard again within a tick of its own.
                self.attach_unproven = may_be_new_peer_connections;
                if may_be_new_peer_connections {
                    self.stall_watch.peer_replaced();
                }
                if self.audio_lost && reattach_audio_requested {
                    self.media_recovery_in_flight[peer_slot(PeerConnection::Audio)] = true;
                    if let Some(retry) = self.audio_retry.as_mut() {
                        retry.due_at_ms = None;
                    }
                }
                if let Some(session) = self.state.session.as_mut() {
                    session.progress.attaches += 1;
                }
                // Said again on every attach, a release included: a re-attached engine may still
                // hold what it was last told.
                self.stream_audio_applied = None;
                self.apply_stream_audio_hold();
            }
            Err(error) => {
                // A half-built attach can still hold resources, so ask the engine to release
                // them, and record that nothing is attached: remembering a failed attach as
                // "started" would make the next attempt send `Reattach` to an engine that never
                // attached in the first place.
                let _ = lock(&self.media).execute(CandidateCommand::Stop);
                self.recovery.detached();
                self.signaling.socket_replaced(self.policy_now_ms());
                self.media_started = false;
                self.media_attached = false;
                // And nothing is presentable. Leaving this set after a *reattach* failed — the
                // session had played, so it was true a moment ago — meant a later `Recovered`
                // took its `if media_ready` branch and walked the session straight back to
                // `Playing` on an engine that had never re-attached: the phase said playing over
                // a frozen surface. Found by the #103 torture gate.
                self.media_ready = false;
                self.awaiting_video_after_recovery = false;
                self.video_owes_frame = false;
                if !error.is_recoverable() {
                    // The build has no engine. Recovery would re-run the identical failure five
                    // times and then report a budget exhaustion that says nothing about the real
                    // cause, so end the stream now — through the teardown that deletes the session
                    // the server did create, rather than leaving it running for a client that can
                    // never present it.
                    self.record_engine_log();
                    return self.fail_media_stage(
                        error.to_string(),
                        ProblemCause::Engine(EngineCause::from(&error)),
                    );
                }
                self.engine_problem(&error, true);
                self.begin_full_drop();
            }
        }
    }

    /// Take the coordinates a launch, reattach or re-mint produced.
    ///
    /// One funnel so the diagnostic bundle learns which server the session is on without four
    /// call sites having to remember. Only the scheme and host are kept — the token rides this
    /// same struct, and on some deployments the URL's own query, so the recorder is handed the
    /// URL and extracts the two components it is allowed to have rather than storing it.
    /// `reattach` is the coordinates' own provenance (CONNECT-SPEC step 7 vs step 8): `true` when
    /// `signaling` came from `POST /v1/sessions/{id}/signaling-token` (replacement coordinates
    /// for an already-launched session), `false` when it came from the fresh-launch
    /// `POST /v1/sessions` response. It has nothing to do with whether this process has attached
    /// media before — see [`MediaSession::reattach`].
    fn note_signaling(&mut self, signaling: SignalingCoordinates, reattach: bool) {
        self.diagnostics
            .record_server(&signaling.url, &self.runtime.config.trust);
        self.pending_signaling = Some(signaling);
        self.pending_signaling_reattach = reattach;
    }

    fn ensure_media_configured(&mut self) -> MediaConfigured {
        if self.media_configured {
            return MediaConfigured::Ready;
        }
        let outcome = lock(&self.media).configure(self.runtime.clone());
        match outcome {
            Ok(()) => {
                self.media_configured = true;
                if let Some(tap) = self.bench.clone() {
                    self.tell_engine_bench(Some(tap));
                }
                let identity = lock(&self.media).identity();
                self.diagnostics.record_engine(identity);
                MediaConfigured::Ready
            }
            Err(error) => {
                if !error.is_recoverable() {
                    // Same reasoning as the attach path: an engine that can never be configured
                    // must not leave the session sitting in `Starting` while every heartbeat
                    // retries it. During a launch it is also the most nameable failure there is —
                    // there is no engine — so it is reported as one rather than as prose.
                    self.record_engine_log();
                    self.fail_media_stage(
                        error.to_string(),
                        ProblemCause::Engine(EngineCause::from(&error)),
                    );
                    return MediaConfigured::Terminal;
                }
                self.engine_problem(&error, false);
                MediaConfigured::Retryable
            }
        }
    }

    /// What the engine logged on its way to a refusal that ends the stream, such as the part of
    /// it that is missing. Nothing else would read it: an engine that never started is not
    /// drained, and the next launch throws away what is left in it.
    fn record_engine_log(&mut self) {
        let output = lock(&self.media).drain();
        for event in output.events {
            if let CandidateEvent::Log { level, line } = event {
                self.diagnostics.record_log(level, line);
            }
        }
    }

    // --- server records -----------------------------------------------------------

    /// The end reason a record carries, reading the top-level field first and falling back to the
    /// typed lifecycle projection.
    fn record_end_reason(record: &SessionRecord) -> Option<SessionEndReason> {
        record
            .end_reason
            .or_else(|| record.launch.lifecycle.as_ref()?.end_reason)
    }

    /// A `failed` server record that is a session end, not a failure: the session had already
    /// played, and the server failed it only because the app exited by itself (#35, excluding
    /// `app_exited_early` where no video ever played) or because the host's idle/disconnect
    /// deadline ended it after peer loss (#144). First writer wins, matching `adopt_end_reason`:
    /// an end reason already adopted from an earlier `stopping` record wins over a later one.
    fn ended_not_failed(&self, record: &SessionRecord) -> Option<SessionEndReason> {
        if record.state != ServerSessionState::Failed || !self.watchdog.ever_played {
            return None;
        }
        let reason = self
            .state
            .session_end_reason
            .or_else(|| Self::record_end_reason(record))?;
        match reason {
            SessionEndReason::AppExited
                if record.launch.failure_code.as_deref() != Some("app_exited_early") =>
            {
                Some(SessionEndReason::AppExited)
            }
            SessionEndReason::IdleTimeout | SessionEndReason::ClientDisconnected => Some(reason),
            _ => None,
        }
    }

    /// Take the end reason from a record that says the server is ending the session.
    fn adopt_end_reason(&mut self, record: &SessionRecord) {
        if let Some(reason) = self.ended_not_failed(record) {
            // A failed record that is a clean session end says why too (the poll and the
            // end-reason wait after a host `bye` both read it here).
            self.state.session_end_reason.get_or_insert(reason);
            return;
        }
        if !matches!(
            record.state,
            ServerSessionState::Stopping | ServerSessionState::Stopped
        ) {
            return;
        }
        // Only a server-driven end carries a reason; a live record never overwrites one.
        // First writer wins, as on the server: a later record never replaces a held reason.
        let before = self.state.session_end_reason;
        self.state.session_end_reason = before.or_else(|| Self::record_end_reason(record));
        // Losing access is not an error, but the user must be told why the stream ended
        // (control-api.md: a client "reads the session to tell the user why"). Surfaced as a
        // non-retryable `SessionEnded` problem, which a shell shows as a notice (ACC-129).
        if before != self.state.session_end_reason
            && self.state.session_end_reason == Some(SessionEndReason::EntitlementRevoked)
            && self.problem_slot_free()
        {
            self.set_problem(PlayerProblem::new(
                ProblemKind::SessionEnded,
                "Your access to this app was removed, so the session was stopped.",
                false,
            ));
        }
    }

    /// One step of the wait a host `bye` armed (ACC-144): read the record if a read is due, take
    /// its end reason, and say whether the session may be released now.
    ///
    /// Settled once the reason is known, once the record has left `running` (the agent's own
    /// end report has landed, and with it whatever `app_launch_state` the server will ever have),
    /// or once the wait's reads or time are spent. Only the reason is taken from the record: the
    /// `bye` already decided this session ends `Stopped`, and a `Failed` record read here does not
    /// reopen that. A record that never says why leaves the session to end exactly as a `bye`
    /// always ended it.
    fn await_end_reason(&mut self) -> EndReason {
        let Some(mut wait) = self.end_reason_wait else {
            return EndReason::Settled;
        };
        if wait.settled {
            return EndReason::Settled;
        }
        let session_id = self.state.session.as_ref().and_then(|session| session.id);
        let Some(session_id) = session_id else {
            self.end_reason_wait = None;
            return EndReason::Settled;
        };
        if self.state.session_end_reason.is_some()
            || wait.reads >= END_REASON_MAX_READS
            || self.now_monotonic_ms >= wait.deadline_ms
        {
            return self.settle_end_reason_wait(wait);
        }
        if self.now_monotonic_ms < wait.next_read_at_ms {
            return EndReason::Pending;
        }
        wait.reads = wait.reads.saturating_add(1);
        wait.next_read_at_ms = self
            .now_monotonic_ms
            .saturating_add(END_REASON_READ_INTERVAL_MS);
        let remaining_ms = wait.deadline_ms.saturating_sub(self.now_monotonic_ms);
        let settled = match self.control.session(session_id) {
            Ok(record) => {
                crate::log_line!(
                    "player: end-reason wait read {}: state={:?} end_reason={:?} state_detail={:?} ({remaining_ms} ms left)",
                    wait.reads, record.state, record.end_reason, record.state_detail
                );
                // A stale record (lower `revision`) says nothing new; the next read tries again.
                !self.stale_record(&record) && {
                    self.adopt_end_reason(&record);
                    self.state.session_end_reason.is_some()
                        || !matches!(record.state, ServerSessionState::Running)
                }
            }
            // The session is gone, or this build is refused: no later read can say more.
            Err(error @ (ControlFailure::SessionGone | ControlFailure::Incompatible { .. })) => {
                crate::log_line!("player: end-reason wait read {}: {error}", wait.reads);
                true
            }
            // Anything else may be a blip; the next read, if the wait allows one, tries again.
            Err(error) => {
                crate::log_line!(
                    "player: end-reason wait read {} failed: {error}",
                    wait.reads
                );
                false
            }
        };
        if settled || wait.reads >= END_REASON_MAX_READS {
            return self.settle_end_reason_wait(wait);
        }
        self.end_reason_wait = Some(wait);
        EndReason::Pending
    }

    /// The reads are over; the release may go out. The wait stays armed so that release's `202`
    /// body can still supply the reason (see [`Self::attempt_server_release`]).
    fn settle_end_reason_wait(&mut self, mut wait: EndReasonWait) -> EndReason {
        crate::log_line!(
            "player: end-reason wait settled after {} read(s): reason={:?}",
            wait.reads,
            self.state.session_end_reason
        );
        wait.settled = true;
        self.end_reason_wait = Some(wait);
        EndReason::Settled
    }

    /// Follow a pending swap on the server's record. Done (the target running and the server
    /// says the swap committed): tell the engine, once, so it can prove the stream carried on
    /// across it (`SourceSwapped`, MED-24); without this an engine never learns the source
    /// changed. Rolled back, rejected, or ended any other way: the swap is over and the session
    /// plays on as it was. A record that is not `running` (the host lost, the session ended)
    /// abandons it. Read from `last_swap`, or on an older server from `state_detail`
    /// (`legacy_lifecycle::swap_signal`).
    fn follow_swap(&mut self, record: &SessionRecord) {
        let Some(target) = self.swapping_to else {
            return;
        };
        if record.state != ServerSessionState::Running {
            self.end_swap();
            return;
        }
        let signal = match &record.launch.lifecycle {
            Some(lifecycle) => lifecycle.swap_signal(self.swap_fence, target),
            None => legacy_lifecycle::swap_signal(
                record,
                self.swap_seen_swapping,
                self.swap_from,
                target,
            ),
        };
        match signal {
            SwapSignal::NotYet => return,
            SwapSignal::InProgress => {
                self.swap_seen_swapping = true;
                return;
            }
            SwapSignal::Refused(refusal) => {
                crate::log_line!(
                    "player: swap to {target} did not happen ({refusal:?}); playing on"
                );
                self.end_swap();
                return;
            }
            SwapSignal::Completed => {}
        }
        if record.app_id != target || self.swap_announced || !self.media_attached {
            return;
        }
        let outcome = lock(&self.media).execute(CandidateCommand::SourceSwapped {
            app_id: target,
            stream: record.stream.clone(),
        });
        match outcome {
            Ok(()) => self.swap_announced = true,
            Err(error) => self.engine_problem(&error, true),
        }
    }

    /// Leave a swap that will not complete: the session keeps its app and plays on.
    fn end_swap(&mut self) {
        self.swapping_to = None;
        if let Some(session) = self.state.session.as_mut() {
            session.swap_target = None;
        }
        self.swap_from = None;
        self.swap_announced = false;
        self.swap_seen_swapping = false;
        self.apply_playback_event(PlaybackEvent::SwapCompleted);
    }

    /// An older server's fail-open rule 2 (#484 §3.3, `legacy_lifecycle`): an app that has held
    /// the reveal [`APP_PRESENT_REVEAL_MAX`] since the session first ran no longer holds it. A
    /// server with typed lifecycle fields runs this clock itself (its reveal deadline).
    fn advance_app_present_cap(&mut self) {
        if !self.legacy_reveal.cap_reached(self.now_monotonic_ms) {
            return;
        }
        if let Some(session) = self.state.session.as_mut() {
            if !session.progress.app_presented {
                crate::log_line!(
                    "player: app-present reveal cap ({} s) reached; revealing the stream anyway",
                    APP_PRESENT_REVEAL_MAX.as_secs()
                );
                session.progress.app_presented = true;
            }
        }
    }

    /// Whether `record` is older than the one already applied for its session (a lower
    /// `revision`, amendment 108). Holds the revision of every record it lets through. A record
    /// from an older server has no revision and is never stale.
    fn stale_record(&mut self, record: &SessionRecord) -> bool {
        let Some(revision) = record.launch.lifecycle.as_ref().map(|l| l.revision) else {
            return false;
        };
        let held = self
            .held_revision
            .filter(|(id, _)| *id == record.id)
            .map(|(_, revision)| revision);
        if !lifecycle::accepts(held, revision) {
            crate::log_line!(
                "player: dropped session record revision {revision} (holding {held:?})"
            );
            return true;
        }
        self.held_revision = Some((record.id, revision));
        false
    }

    fn apply_server_record(&mut self, record: SessionRecord) {
        if self.stale_record(&record) {
            return;
        }
        self.current_stream_profile_id = record.stream_profile_id.clone();
        // The host is booting. That is the slowest leg of a cold launch and it is progress, so the
        // admission budget grows once rather than the watchdog firing on a working launch: by the
        // server's own start watchdog when it says it (`budgets.start_timeout_s`; past it the
        // server fails the session itself), else by [`BOOT_GRACE`].
        // `assigned` counts too (#101): a host that declined to adopt a warm runtime keeps the
        // session `assigned` while that runtime exits, before it reports `starting`, and the
        // client has already attached and is waiting on the signaling rung.
        if matches!(
            record.state,
            ServerSessionState::Assigned | ServerSessionState::Starting
        ) {
            let grace_ms = record
                .launch
                .lifecycle
                .as_ref()
                .map_or(BOOT_GRACE.as_millis() as u64, |lifecycle| {
                    lifecycle.budgets.start_timeout_s.saturating_mul(1_000)
                });
            self.watchdog.boot_grace_ms = self.watchdog.boot_grace_ms.max(grace_ms);
        }
        // A lost host: the typed `end_reason: host_lost` on the session the reaper failed, or an
        // older server's `host_lost` detail, which it also writes on a session still `running`.
        // A typed server writes `host_lost` only on the session it fails (amendment 108 erratum),
        // so a typed live record never starts host-lost recovery from the record; the media
        // path's own recovery covers a host that drops while the row still reads `running`.
        let (failed_host_lost, live_host_lost) = match &record.launch.lifecycle {
            Some(lifecycle) => (
                lifecycle.end_reason == Some(SessionEndReason::HostLost),
                false,
            ),
            None => {
                let host_lost = legacy_lifecycle::host_lost(&record);
                (host_lost, host_lost)
            }
        };
        let terminal = record.state.is_terminal();
        self.adopt_end_reason(&record);
        // A session the server failed (`app_exited_early`, a host fault, ...) is a launch or
        // stream failure the user must see, carrying the server's own words. The offline reaper's
        // failure is a lost host (`end_reason: host_lost`; an older server says so only in
        // `state_detail`).
        // Some `failed` records on a session that already played are ends, not failures: a game
        // that closed by itself (`end_reason: app_exited`, excluding `app_exited_early`, #35,
        // ACC-129), and a session the host ended on its idle/disconnect deadline (`idle_timeout`
        // or `client_disconnected`, #144). Those end `Stopped` with no problem; a server's
        // `error_message` goes to the app's own log, never into a problem card or summary, and the
        // diagnostics get its length.
        let ended_not_failed = self.ended_not_failed(&record);
        if let Some(reason) = ended_not_failed {
            if let Some(message) = record
                .error_message
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                crate::log_line!(
                    "player: server ended played session as failed (end_reason={reason:?}): {message}"
                );
                self.diagnostics.record_log(
                    LogLevel::Info,
                    LogText::of(&[
                        &"player: server ended played session as failed (end_reason=",
                        &reason,
                        &"): ",
                        &ServerFailureCode::read(record.launch.failure_code.as_deref()),
                        &", a message of ",
                        &message.chars().count(),
                        &" characters",
                    ]),
                );
            }
        }
        if record.state == ServerSessionState::Failed
            && self.problem_slot_free()
            && ended_not_failed.is_none()
        {
            let message = record
                .error_message
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "the server could not run this session".to_string());
            let kind = if failed_host_lost {
                ProblemKind::HostLost
            } else {
                ProblemKind::Control
            };
            let mut problem =
                PlayerProblem::new(kind, message, true).because(ProblemCause::Server(
                    ServerFailureCode::read(record.launch.failure_code.as_deref()),
                ));
            problem.server_failure = Some(Box::new(ServerFailure {
                failure_code: record.launch.failure_code.clone(),
                app_log_tail: record.launch.app_log_tail.clone(),
                state_detail: record.state_detail.clone(),
            }));
            self.set_problem(problem);
        }
        let event = match &record.state {
            // An unrecognized server state is treated as "still settling", exactly like `pending`:
            // an additive server release must not strand or fail the session.
            ServerSessionState::Pending | ServerSessionState::Unknown(_) => PlaybackEvent::Queued,
            ServerSessionState::Assigned => PlaybackEvent::Assigned,
            ServerSessionState::Starting => PlaybackEvent::Starting,
            ServerSessionState::Running => {
                if self.media_ready
                    && !self.awaiting_video_after_recovery
                    && !self.video_owes_frame
                    && !self.media_recovery_in_flight[peer_slot(PeerConnection::Video)]
                {
                    PlaybackEvent::Ready
                } else if self.media_attached {
                    PlaybackEvent::Connecting
                } else {
                    PlaybackEvent::Starting
                }
            }
            ServerSessionState::Stopping => PlaybackEvent::StopRequested,
            ServerSessionState::Stopped => PlaybackEvent::Stopped,
            ServerSessionState::Failed if ended_not_failed.is_some() => PlaybackEvent::Stopped,
            ServerSessionState::Failed => PlaybackEvent::Failed,
        };
        // A launch learns its session id here. `set_session_id` takes the `held` lock only when
        // the id changes, so the routine status poll never does.
        self.set_session_id(record.id);
        self.follow_swap(&record);
        if let Some(session) = self.state.session.as_mut() {
            if self.swapping_to.is_none() {
                session.app_id = record.app_id;
            }
            let progress = &mut session.progress;
            progress.host_assigned |= record.host_id.is_some()
                || matches!(
                    record.state,
                    ServerSessionState::Starting | ServerSessionState::Running
                );
            progress.server_running |= record.state == ServerSessionState::Running;
            progress.app_booting = record.launch.app_booting;
            progress.shader_percent = record.launch.shader_percent;
            // The reveal gate, sticky: the server's `ready_to_reveal`, or an older server's gate
            // on the client's clock (`legacy_lifecycle::LegacyReveal`). A typed server's reveal
            // deadline (180 s, every agent) is its backstop; the client keeps none of its own.
            if !progress.app_presented {
                let presented = match &record.launch.lifecycle {
                    Some(lifecycle) => lifecycle.ready_to_reveal,
                    None => self.legacy_reveal.observe(&record, self.now_monotonic_ms),
                };
                progress.app_presented |= presented;
            }
            progress.lifecycle = record.launch.lifecycle.clone();
            session.stream = Some(record.stream);
            session.state_detail = record.state_detail;
            session.server_state = Some(record.state);
            if let Some(started_at) = record.started_at_unix_ms {
                session.started_at_unix_ms = Some(started_at);
            }
        }
        // A record that has ended (`stopped`/`failed`) is final whatever its `state_detail` still
        // says: reading `host_lost` on it as a live host loss would schedule reattach mints for a
        // session that no longer exists.
        if live_host_lost && !terminal {
            self.begin_host_lost();
        } else {
            self.apply_playback_event(event);
        }
        if terminal {
            self.shutdown_media();
        }
    }

    /// Build the bundle and keep it for [`Self::diagnostics`].
    fn build_diagnostics(&mut self) {
        self.latest_diagnostics = Some(self.diagnostics.bundle(&self.state, self.now_monotonic_ms));
    }

    /// Every internal consistency rule this player is supposed to hold, checked.
    ///
    /// Returns one line per violation, empty when the player is sound. It exists because the
    /// interesting bugs in a lifecycle machine are not "the wrong phase" — those a test asserts
    /// directly — but the pairs that silently drift apart: the engine still attached to a session
    /// that ended, a key still held after playback stopped, a release budget that ran past its
    /// own bound. Each of those is invisible in a snapshot and obvious in a rule.
    ///
    /// Used two ways. The torture gate calls it after **every** step of every randomised sequence,
    /// which is what makes a thousand sequences worth more than a thousand assertions. The
    /// poisoned-lock path calls it once (P92-11): a panic mid-mutation is exactly when a pair like
    /// this comes apart, and continuing on a half-updated player is how one panic becomes a
    /// corrupted session.
    pub fn check_invariants(&self) -> Vec<String> {
        let mut violations = Vec::new();
        let phase = self.state.session.as_ref().map(|session| session.phase);

        // The lock-free input gate must agree with playback and background-media evidence. They are read by
        // different threads without a common lock, so a disagreement means input is being
        // admitted to a session that is not playing, or dropped from one that is.
        let playing_flag = self.playing.load(Ordering::SeqCst);
        let should_play = phase == Some(PlaybackPhase::Playing) || self.background_media_active();
        if playing_flag != should_play {
            violations.push(format!(
                "the playing flag is {playing_flag} but the phase is {phase:?}"
            ));
        }

        // The held record describes presses that one host session holds, and only one this
        // process can still tell something: the current session (live, recovering, or ended here
        // but resumable by a reattach to it), or a launch still in flight that may yet learn its
        // id. Sign-out, a launch that ended without an id, and a different session all leave
        // nothing that could ever release it, so the record must be empty there. A record outside
        // playback is otherwise legitimate: it is what a failed exit burst leaves for a reattach.
        {
            let held = lock(&self.held);
            if !held.is_empty()
                && !held_host_attachable(self.state.session.as_ref(), held.session())
            {
                let current = self.state.session.as_ref().map(|session| session.id);
                violations.push(format!(
                    "{} input(s) held for session {:?}, which nothing can reach (current session \
                     {current:?}, phase {phase:?})",
                    held.held_count(),
                    held.session()
                ));
            }
        }

        // Engine resource ladder: ready implies attached implies started. Each step acquires
        // something the one below it needs, so an inversion means a resource is held without the
        // thing that owns it.
        if self.media_ready && !self.media_attached {
            violations.push("the engine reports a presentable stream while not attached".into());
        }
        if self.awaiting_video_after_recovery && !self.media_ready {
            violations.push("awaiting post-recovery video frame without a ready attachment".into());
        }
        if self.awaiting_video_after_recovery && !self.video_owes_frame {
            violations.push("awaiting post-recovery video frame without video_owes_frame".into());
        }
        if self.video_owes_frame && !self.media_started {
            violations.push("video owes a frame without a started engine".into());
        }
        if self.video_owes_frame && phase == Some(PlaybackPhase::Playing) {
            violations.push("playing while video still owes a post-recovery frame".into());
        }
        if self.media_attached && !self.media_started {
            violations.push("the engine is attached without having been started".into());
        }

        // A terminal phase has already torn the engine down. Still being attached means teardown
        // did not run, and the session is holding an encode reservation nobody will release.
        if phase.is_some_and(PlaybackPhase::is_terminal) && self.media_attached {
            violations.push(format!(
                "the engine is still attached at the terminal phase {phase:?}"
            ));
        }

        // The release budget is bounded on purpose: an unbounded retry against a control plane
        // that is refusing is a session that never gets released and a client that never stops
        // trying.
        if self.stop_attempts > MAX_STOP_ATTEMPTS {
            violations.push(format!(
                "{} release attempts spent, past the budget of {MAX_STOP_ATTEMPTS}",
                self.stop_attempts
            ));
        }

        // A gate-refused release is finished: nothing may still be owed, or a retry would send
        // the DELETE the gate has already refused.
        if self.release_gate_refused && self.server_cleanup_pending {
            violations
                .push("a server cleanup is pending after the gate refused the release".into());
        }

        // The recovery budgets (#213). One budget applies at a time, and what its state says
        // must agree with the engine flags it was derived from.
        violations.extend(self.recovery.violations());
        violations.extend(self.signaling.violations());
        if self.signaling.socket_timed() && !self.media_attached {
            violations.push("a signaling socket timed with the engine detached".into());
        }
        if self.recovery.rung_pending() && self.media_attached {
            violations.push("a rung's re-attach is pending while the engine is attached".into());
        }
        if self.recovery.parked() && self.next_attempt_at_ms.is_some() {
            violations.push("a parked re-attach has an attempt scheduled".into());
        }
        if self.recovery.in_stall_recovery() && phase == Some(PlaybackPhase::Playing) {
            violations.push("playing with a stall recovery still under way".into());
        }
        if self.recovery.in_stall_recovery() && !self.session_is_live() {
            violations.push("a stall recovery under way with no live session".into());
        }
        if self.recovery.in_place_running() && !self.signaling_episode_open {
            violations.push("an in-place budget running with no episode open".into());
        }
        if self.recovery.attach_in_force() && !self.media_attached {
            violations.push("the budgets time an attach with the engine detached".into());
        }
        // The re-attach ladder cannot be left standing with nobody to move it: a live session
        // that is detached and waiting for a re-attach has one scheduled, has signaling in hand
        // for it, or is parked. And an attempt is only ever scheduled for such a session
        // (`advance_recovery` performs it nowhere else).
        let reattaching = matches!(
            phase,
            Some(PlaybackPhase::Reattaching | PlaybackPhase::HostLost)
        );
        if self.session_is_live()
            && reattaching
            && !self.media_attached
            && self.next_attempt_at_ms.is_none()
            && self.pending_signaling.is_none()
            && !self.recovery.parked()
        {
            violations.push(
                "detached and re-attaching with no attempt scheduled, no signaling pending and \
                 not parked"
                    .into(),
            );
        }
        if self.next_attempt_at_ms.is_some() && (self.media_attached || !reattaching) {
            violations.push(format!(
                "a re-attach attempt is scheduled for a session that is attached or not \
                 re-attaching (phase {phase:?}, attached {})",
                self.media_attached
            ));
        }

        // A pending cleanup with no session has nothing to release and will retry forever against
        // an id it does not have.
        if self.server_cleanup_pending && self.state.session.is_none() {
            violations.push("a server cleanup is pending with no session to release".into());
        }

        violations
    }

    /// Re-validate after recovering a poisoned lock, and say so if the player did not survive
    /// (P92-11).
    ///
    /// A poisoned mutex means a panic unwound while this player was being mutated. Taking the
    /// inner value and carrying on is the only alternative to deadlock, but doing it *silently*
    /// assumes the panic happened between two consistent states, which is precisely what a panic
    /// mid-mutation is not. So the invariants are checked, and a violation becomes a sticky
    /// problem the user can see and report rather than a session that behaves strangely for
    /// reasons nothing recorded.
    ///
    /// Sound recovery is left alone deliberately: most panics are in code that touched nothing,
    /// and raising a problem for every one of those would train the user to ignore it.
    pub fn recover_from_poison(&mut self) {
        let violations = self.check_invariants();
        if violations.is_empty() {
            return;
        }
        let detail = violations.join("; ");
        self.set_problem(PlayerProblem::new(
            ProblemKind::Internal,
            format!(
                "Photon recovered from an internal fault, but the session is no longer \
                 consistent ({detail}). End this session and start a new one.",
            ),
            false,
        ));
        // Not retryable, and the phase is left alone: this says the state cannot be trusted, and
        // inventing a transition from a state we just declared untrustworthy would be worse than
        // saying so and stopping.
        self.settle_revision();
    }

    /// The bundle built by the most recent [`PlayerAction::BuildDiagnostics`].
    ///
    /// `None` before the first one: a bundle nobody asked for is not built, because assembling one
    /// walks every ring and serializes the result.
    pub fn diagnostics(&self) -> Option<&DiagnosticBundle> {
        self.latest_diagnostics.as_ref()
    }

    /// The one place a phase changes.
    fn apply_playback_event(&mut self, event: PlaybackEvent) {
        let Some(session) = self.state.session.as_mut() else {
            return;
        };
        let before = session.phase;
        session.phase = next_playback_phase(before, event);
        let after = session.phase;
        let now_playing = after == PlaybackPhase::Playing;
        // Every rung of the ladder, including the ones that go nowhere: a self-transition is
        // exactly the evidence that an event arrived and the policy declined to act on it.
        self.diagnostics.record_transition(PhaseTransition {
            at_monotonic_ms: self.now_monotonic_ms,
            from: before,
            to: after,
            event,
        });
        // Publish the flag before the release burst, so an input sample racing the transition is
        // dropped by the sink rather than re-arriving behind the releases we are about to send.
        // Under the capture lock, like every write of `playing` (see `InputSink::capture`).
        self.store_playing(now_playing);
        // Leaving playback with keys still down leaves the game being played by a ghost.
        if before == PlaybackPhase::Playing && !now_playing {
            self.release_held_input();
        }
        // Recovery brought the session back to live playback: withdraw the recoverable HostLost
        // problem `begin_host_lost` raised for the outage, leaving any other problem intact (#136).
        if now_playing {
            self.clear_host_lost_problem();
            // And a stall recovery, with its budgets, is over; the attach in force is proven.
            self.end_stall_recovery();
            self.attach_report_due = false;
            self.fresh_attach_unframed = false;
        }
        // A session that is stopping or has ended has no re-attach to make: the attempt that
        // was scheduled for it is nobody's (`advance_recovery` performs one only while
        // re-attaching), and the shell was still shown "retrying in N s" for it.
        if after.is_terminal() || after == PlaybackPhase::Stopping {
            self.next_attempt_at_ms = None;
            if let Some(session) = self.state.session.as_mut() {
                session.next_attempt_at_ms = None;
            }
        }
        // The session's final burst, if any, has been attempted. A launch that ended before it
        // learned an id leaves nothing attachable, so what an earlier session left held goes.
        if after.is_terminal() && !before.is_terminal() {
            self.settle_held_input();
        }
    }

    // --- teardown -----------------------------------------------------------------

    fn stop(&mut self) {
        // Cancel and Stop are the same intent — end this session now — but Cancel must also reach
        // a launch that is still in flight, which only the token can do.
        self.cancel.cancel();
        self.launch_retry = None;
        let Some(session) = self.state.session.as_ref() else {
            // Nothing is in flight on this thread to cancel, and nothing to end: the cancel above
            // was for a launch that has already returned (and cleared it) or never existed, so a
            // `Stop` that gets here clears it. A shutdown stays. (`release_within` returns before
            // dispatching `Stop` when nothing is held, and leaves its cancel set until the next
            // launch clears it.)
            self.cancel.reset();
            return;
        };
        if session.phase.is_terminal() {
            self.retry_terminal_cleanup();
            return;
        }
        // The user's own stop ends any wait a host `bye` started for the end reason: they know
        // why the session ended, and the stop must land now (ACC-144).
        self.end_reason_wait = None;
        self.release_held_input();
        self.apply_playback_event(PlaybackEvent::StopRequested);
        self.finish_stop();
    }

    /// [`PlayerAction::Detach`]: tear down media and input here, leave the server session alone.
    fn detach(&mut self) {
        self.launch_retry = None;
        let live = self
            .state
            .session
            .as_ref()
            .is_some_and(|session| !session.phase.is_terminal());
        if !live {
            return;
        }
        self.end_reason_wait = None;
        self.release_held_input();
        self.shutdown_media();
        // The release bookkeeping, the recovery ladder and a stale-resume fallback all belong to
        // the session being left: none of it may send a `DELETE` or relaunch later.
        self.reset_media_runtime();
        self.state.session = None;
        self.settle_held_input();
        self.cancel.reset();
    }

    /// A [`PlayerAction::RejoinTo`] that failed before the session played here: let go of it as
    /// [`Self::detach`] does (media and input torn down, no `DELETE`, nothing relaunched), then
    /// publish the failure with its stage, so a shell says the session could not be rejoined
    /// while it stays on the server for another try.
    fn fail_rejoin(
        &mut self,
        stage: LaunchStage,
        detail: String,
        retryable: bool,
        failure_kind: Option<FailureKind>,
        cause: ProblemCause,
    ) {
        let unconnected =
            self.video_ice_pending && over_the_connection(stage, failure_kind.as_ref());
        self.detach();
        self.state.connection.failed = unconnected;
        let mut problem = PlayerProblem::new(
            ProblemKind::Media,
            format!("the session could not be rejoined: {detail}"),
            retryable,
        )
        .because(cause);
        problem.launch_failure = Some(LaunchFailure {
            stage,
            detail,
            failure_kind,
        });
        self.set_problem(problem);
    }

    /// A resumed session's recovery ladder exhausted before it ever produced a frame in this
    /// process: the session the server offered as resumable is not actually reachable. Releases
    /// its slot through the ordinary, audited stop path — the same one-DELETE-per-session
    /// guarantee every other exit gets — then launches the same app fresh, exactly what the
    /// user's next click would have done anyway.
    ///
    /// Only ever called with `reattach_relaunch` already taken by the caller: `self.launch` runs
    /// through `reset_media_runtime`, which would otherwise see the field still set and treat the
    /// *new* launch as a resume that has not even attempted anything yet.
    fn relaunch_after_stale_reattach(&mut self, intent: LaunchIntent) {
        // It answers the same press, whatever was refused since.
        if let Some(session) = self.state.session.as_ref() {
            self.start = session.progress.start;
        }
        self.stop();
        self.launch(intent);
    }

    /// One attempt at releasing the server's session slot, with backoff and a bound.
    ///
    /// A `DELETE` that fails is not a detail: the server keeps the encode reservation and the
    /// user's quota until its reaper notices. But retrying forever is its own failure — it pins
    /// the session in `Stopping` and the user in an "Ending session…" spinner that never resolves.
    /// So the release is retried on a backoff, and when the budget is spent the session finishes
    /// locally with a problem that names what may have been left behind.
    fn attempt_server_release(&mut self, session_id: Uuid) -> ServerRelease {
        if self.stop_sent {
            return ServerRelease::Released;
        }
        if self.stop_attempts >= MAX_STOP_ATTEMPTS {
            // Already given up; the problem was set then and must not be re-raised per heartbeat.
            return ServerRelease::GaveUp;
        }
        if let Some(at) = self.next_stop_attempt_at_ms {
            if self.now_monotonic_ms < at {
                return ServerRelease::Retrying;
            }
        }

        self.stop_attempts = self.stop_attempts.saturating_add(1);
        let bound = self.release_budget_ends.map(|ends| {
            ends.saturating_duration_since(Instant::now())
                .max(MIN_BOUNDED_RELEASE)
        });
        self.control.set_request_limit(bound);
        let attempt = self.control.stop_returning_record(session_id);
        if bound.is_some() {
            self.control.set_request_limit(None);
        }
        match attempt {
            Ok(record) => {
                // A host-ended session (ACC-144) also takes its end reason from the `202` body,
                // the session as the server holds it at the release. A user's own stop does not:
                // they know why the session ended.
                if let Some(record) = record.filter(|_| self.end_reason_wait.is_some()) {
                    crate::log_line!(
                        "player: release 202 body: state={:?} end_reason={:?} state_detail={:?}",
                        record.state,
                        record.end_reason,
                        record.state_detail
                    );
                    if !self.stale_record(&record) {
                        self.adopt_end_reason(&record);
                    }
                }
                self.stop_sent = true;
                self.server_cleanup_pending = false;
                self.next_stop_attempt_at_ms = None;
                ServerRelease::Released
            }
            // The server has already forgotten it. That is the outcome the release wanted, so it
            // is success — retrying a 404 would spend the whole budget achieving nothing.
            Err(ControlFailure::SessionGone) => {
                self.stop_sent = true;
                self.server_cleanup_pending = false;
                self.next_stop_attempt_at_ms = None;
                ServerRelease::Released
            }
            Err(error) => {
                self.server_cleanup_pending = true;
                // A 426 on the release is the version gate answering the DELETE too. Every retry
                // would get the same answer, so spending the backoff budget on it only holds the
                // session in `Stopping`; give up now and say so.
                let refused_by_version_gate = matches!(error, ControlFailure::Incompatible { .. });
                if refused_by_version_gate {
                    // Remember the refusal so no later path (sign-out included) sends another
                    // DELETE the gate will refuse, without touching `stop_attempts`: the count
                    // stays the number actually spent. No "may still hold this session" note
                    // either (see `note_unconfirmed_release`); the update-required problem is the
                    // one thing the user can act on.
                    //
                    // When this DELETE is the first call the gate refuses (a user Stop with an
                    // empty final stats flush, a sign-out), nothing else has raised the problem,
                    // so raise it here. A problem already standing wins: ACC-41's
                    // `UnsupportedTransport` is set before its DELETE precisely so a 426 on that
                    // DELETE does not replace it. `end_active_stream` makes the opposite call for
                    // its own media problem.
                    self.release_gate_refused = true;
                    self.server_cleanup_pending = false;
                    self.next_stop_attempt_at_ms = None;
                    let retry_note_only = self.release_retry_note
                        && self
                            .state
                            .problem
                            .as_ref()
                            .is_some_and(|problem| problem.kind == ProblemKind::Media);
                    self.release_retry_note = false;
                    // A standing sign-in problem (a 401 during the launch, #109) yields too:
                    // signing in again would only meet the same version gate, so updating is the
                    // one cure. It may also carry a retry note this refusal has made false (#126).
                    let sign_in_only = self
                        .state
                        .problem
                        .as_ref()
                        .is_some_and(|problem| problem.kind == ProblemKind::Authentication);
                    let raised_problem =
                        self.problem_slot_free() || retry_note_only || sign_in_only;
                    if raised_problem {
                        // No launch stage carried over: update-required has none to blame
                        // (see `fail_launch_with_kind`).
                        self.set_problem(compatibility_problem(&error));
                    }
                    return ServerRelease::GaveUpGated { raised_problem };
                }
                if self.stop_attempts >= MAX_STOP_ATTEMPTS {
                    // Stop trying, and say plainly what may have been left behind. Naming the id
                    // is the point: it is what an operator needs to reconcile against the server.
                    self.server_cleanup_pending = false;
                    self.next_stop_attempt_at_ms = None;
                    self.diagnostics.record_log(
                        LogLevel::Warning,
                        LogText::of(&[
                            &"the server did not confirm the end of the session, attempts: ",
                            &self.stop_attempts,
                            &", ",
                            &error.cause(),
                        ]),
                    );
                    self.note_unconfirmed_release(
                        session_id,
                        self.stop_attempts,
                        &error.to_string(),
                    );
                    return ServerRelease::GaveUp;
                }
                // Deliberately *not* `record_control_failure`: that replaces the whole
                // problem, and on this path the existing one is why the session ended — the
                // media failure, or the launch stage that stalled, with its typed attribution.
                // Publishing a transient "control error" once per retry would erase it and then
                // erase itself on the next success. The release annotates, never replaces; the
                // give-up note is where an unresolved teardown becomes visible.
                self.next_stop_attempt_at_ms = Some(
                    self.now_monotonic_ms
                        .saturating_add(stop_backoff_delay_ms(self.stop_attempts)),
                );
                ServerRelease::Retrying
            }
        }
    }

    /// Record that the server never confirmed the release, **without discarding why the session
    /// ended**.
    ///
    /// These two facts arrive separately and both matter: a launch that failed at a nameable stage
    /// and then could not be torn down needs to say both "presentation never started" and "the
    /// server may still hold it". Replacing the problem outright dropped the first — including its
    /// typed `launch_failure` — so a shell rendering the stage-specific card silently fell back to
    /// a generic one precisely when things had gone worst.
    /// Say plainly that a server session may have been left behind.
    ///
    /// `attempts` is the number actually spent, not [`MAX_STOP_ATTEMPTS`]: the message's whole job
    /// is to be accurate enough for an operator to reconcile against the server. A sign-out says
    /// nothing of it to the person ([`Self::log_release_left_at_sign_out`]).
    fn note_unconfirmed_release(&mut self, session_id: Uuid, attempts: u8, error: &str) {
        // Naming the id is the point, and it also makes this idempotent: two paths can give up on
        // one session, and appending the same sentence twice makes the message read as two
        // separate leaks.
        if self
            .state
            .problem
            .as_ref()
            .is_some_and(|problem| problem.message.contains(&session_id.to_string()))
        {
            return;
        }
        let attempt_word = if attempts == 1 { "attempt" } else { "attempts" };
        let note = format!(
            "the server did not confirm the session was torn down after {attempts} \
             {attempt_word} ({error}); it may still hold this session (id {session_id})"
        );
        match self.state.problem.as_mut() {
            // Annotate in place: the kind, the retry affordance and any `launch_failure` all
            // describe why the session ended, and the cleanup note is an addition to that story
            // rather than a replacement for it.
            Some(problem) => {
                problem.message = format!("{}; {note}", problem.message);
                // Whatever the original problem allowed, an unconfirmed release is not something
                // the user can retry their way out of.
                problem.retryable = false;
            }
            None => self.set_problem(PlayerProblem::new(
                ProblemKind::Control,
                format!("the session was ended locally, but {note}"),
                false,
            )),
        }
    }

    /// The engine down, and what the session still owes the server's statistics sent: its last
    /// health samples and its trace events, the peer connection's close among them. Before the
    /// release, wherever a session ends ([`Self::finish_stop`], [`Self::sign_out`]).
    fn end_media_and_flush(&mut self) {
        self.shutdown_media();
        // The engine's own `Stopped` is drained after the last post: the peer connection's close
        // is recorded now, so the session's trace ends with it.
        if let Some(trace) = self
            .trace_detector
            .on_media_event(self.now_unix_ms, &CandidateEvent::Stopped)
        {
            self.queue_trace_event(trace);
        }
        self.flush_health(true);
        self.flush_trace_events(TraceFlush::Force);
    }

    fn finish_stop(&mut self) {
        self.end_media_and_flush();
        // Before the release: a host-ended session's DELETE waits, bounded, for the record to
        // leave `running`, because the DELETE itself would freeze the record before the end
        // reason lands (ACC-144). Media is already down; only the release and `Stopped` wait.
        if self.await_end_reason() == EndReason::Pending {
            return;
        }
        let id = self.state.session.as_ref().and_then(|session| session.id);
        if let Some(id) = id {
            // Only a *pending* retry holds the session in `Stopping`. Giving up finishes it:
            // leaving the user in an unresolvable spinner because the network failed is a worse
            // outcome than telling them the server may not have been notified.
            if self.attempt_server_release(id) == ServerRelease::Retrying {
                return;
            }
        }
        self.end_reason_wait = None;
        self.apply_playback_event(PlaybackEvent::Stopped);
        if let Some(session) = self.state.session.as_mut() {
            session.server_state = Some(ServerSessionState::Stopped);
        }
        self.cancel.reset();
    }

    fn shutdown_media(&mut self) -> bool {
        let mut complete = true;
        if self.media_started {
            let outcome = lock(&self.media).execute(CandidateCommand::Stop);
            match outcome {
                Ok(()) => {
                    self.media_started = false;
                    self.cleanup_attempts = 0;
                }
                Err(error) => {
                    self.cleanup_attempts = self.cleanup_attempts.saturating_add(1);
                    // A launch that ended without ever playing on a sign-in or update-required
                    // problem keeps it: that says what the user must do, and a retryable media
                    // problem from its teardown's retried `Stop` would hide it (#126). The
                    // failure is still logged. Anywhere else (a detach, a mid-session stop) the
                    // failure is shown as before; either way the cleanup stays pending and a
                    // later heartbeat retries the `Stop`.
                    let ended_launch = !self.watchdog.ever_played
                        && self
                            .state
                            .session
                            .as_ref()
                            .is_some_and(|session| session.phase.is_terminal());
                    let actionable = self.state.problem.as_ref().is_some_and(|problem| {
                        matches!(
                            problem.kind,
                            ProblemKind::Authentication | ProblemKind::Compatibility
                        )
                    });
                    if ended_launch && actionable {
                        self.diagnostics.record_log(
                            LogLevel::Warning,
                            LogText::of(&[&"engine stop failed: ", &EngineCause::from(&error)]),
                        );
                    } else {
                        // A sign-out clears the problem before it is recorded, so the refusal
                        // has a line of its own: by kind, and once, not at every retried `Stop`.
                        if self.cleanup_attempts == 1 {
                            self.diagnostics.record_log(
                                LogLevel::Warning,
                                LogText::of(&[&"engine stop failed: ", &EngineCause::from(&error)]),
                            );
                        }
                        self.engine_problem(&error, true);
                    }
                    complete = false;
                }
            }
        }
        self.recovery.detached();
        self.signaling.socket_replaced(self.policy_now_ms());
        self.media_attached = false;
        self.media_ready = false;
        self.awaiting_video_after_recovery = false;
        self.video_owes_frame = false;
        self.reset_stall_watch();
        self.pending_signaling = None;
        // Takeover and audio retry timers belong to the engine's peer connections; with the engine
        // gone, a due time or a refusal count must not carry into the next session or socket.
        self.takeover_retry = [None; 2];
        self.audio_retry = None;
        self.video_answer_declined = false;
        complete
    }

    fn reset_media_runtime(&mut self) {
        self.takeover_retry = [None; 2];
        self.audio_lost = false;
        self.audio_retry = None;
        self.video_answer_declined = false;
        self.decoded_codec_mime_type = None;
        self.decoded_h264_profile = None;
        self.current_stream_profile_id = None;
        self.signaling_only_recovery = false;
        self.peer_connections_lost = false;
        self.host_lost_problem = None;
        self.media_recovery_in_flight = [false; 2];
        // The episode bound is per session, like the reattach budget.
        self.signaling.reset();
        self.signaling_episode_open = false;
        self.recovery.in_place_over();
        self.last_presentation_ns = None;
        self.presentation_fresh_until_ms = 0;
        // Discard whatever the candidate still has queued from the session that just ended.
        // `drain_media_events` only runs while `media_started` is `true`, and `shutdown_media`
        // clears that the moment `Stop` is issued — so the engine's own `Stopped` event (queued
        // by `Stop`'s execution, not drained until the *next* `drain_media_events` call) can sit
        // in the candidate's shared output queue across the whole "back to the library, launch
        // again" gap. Left there, it lands in the very first drain *after* this fresh attempt's
        // own `Attach` has already set `media_attached` back to `true`, and `apply_media_event`'s
        // `Stopped` handler retroactively flips it back to `false` — silently dropping every real
        // progress event this attempt reports from then on, `FirstFrame` included, so the launch
        // never leaves `WaitingForFirstFrame` and the presentation watchdog kills a session that
        // was, by every measure the engine has, already playing (accreleus/photon#197). Flushing
        // the queue here — before this attempt's own `Attach` exists to be sabotaged — means the
        // first drain this attempt ever sees only contains its own events.
        let _ = lock(&self.media).drain();
        self.pending_signaling = None;
        self.media_started = false;
        self.recovery.detached();
        self.signaling.socket_replaced(self.policy_now_ms());
        self.media_attached = false;
        self.media_ready = false;
        self.awaiting_video_after_recovery = false;
        self.video_owes_frame = false;
        self.reset_stall_watch();
        self.stop_sent = false;
        self.server_cleanup_pending = false;
        self.cleanup_attempts = 0;
        self.stop_attempts = 0;
        self.release_gate_refused = false;
        self.release_retry_note = false;
        self.next_stop_attempt_at_ms = None;
        self.end_reason_wait = None;
        self.next_attempt_at_ms = None;
        if let Some(session) = self.state.session.as_mut() {
            session.next_attempt_at_ms = None;
            session.swap_target = None;
        }
        self.swapping_to = None;
        self.swap_from = None;
        self.swap_announced = false;
        self.swap_seen_swapping = false;
        self.swap_fence = None;
        // A stale-resume fallback is only ever valid for the reattach that armed it; any fresh
        // `launch`/`reattach_to` runs through here first and must not inherit the last one's.
        self.reattach_relaunch = None;
        self.rejoin_only = false;
        // Re-arm the surface wait from the permanent opt-in for every fresh attempt (see
        // `awaiting_shell_surface`'s field doc): a shell that was merely slow attaching once — or
        // whose surface reverted to headless for some other reason between sessions — still gets
        // a full grace period rather than inheriting the previous attempt's exhausted one.
        self.awaiting_shell_surface = self.shell_surface_expected;
        self.surface_wait_started_ms = None;
        // `awaiting_shell_surface` above is only a wait *trigger* when paired with
        // `runtime.surface.kind == Headless` (see `attach_if_possible`) — and after a first
        // session, `runtime.surface` is whatever `attach_surface` last recorded: a *real* surface
        // handle onto the previous session's now-torn-down view. A second `launch` on the same
        // `Player` (one process, library → launch → stop → library → launch again) would read
        // that stale-but-not-Headless surface, skip the wait entirely, and attach straight onto a
        // dead layer pointer — the shell's fresh `attach_metal_layer` for the *new* view then has
        // nothing to rebind, because `headless_attach_awaiting_rebind` below never got set either.
        // Forcing the surface back to a headless placeholder here — for a shell caller only;
        // `quasar-harness` and friends never opt into the wait, so `shell_surface_expected` is
        // false for them and this is a no-op — re-arms the *same* wait a first launch gets, so
        // every fresh attempt blocks for a real `attach_surface` call instead of reusing whatever
        // the last attempt happened to leave behind. Dimensions are carried over rather than
        // collapsed to `1x1`: only `kind`/`handle` need to stop pointing at a dead surface, and
        // `NativeSurface::validate` rejects a zero size.
        if self.shell_surface_expected {
            self.runtime.surface = crate::media_candidate::NativeSurface::headless(
                self.runtime.surface.width_px,
                self.runtime.surface.height_px,
            );
            // The candidate's own copy of `runtime` (taken at `configure` time) must not survive
            // into a fresh attempt either: without this, `ensure_media_configured` sees
            // `media_configured` still `true` from the last session and never calls `configure`
            // again, so the engine attaches using the *previous* session's runtime — the same
            // stale-surface problem as above, one layer further down. Forcing a fresh `configure`
            // is cheap (the candidate is unattached at this point either way) and guarantees the
            // engine only ever configures against the surface this attempt actually ends up with.
            //
            // Scoped to `shell_surface_expected` like the surface reset above: a caller with no
            // shell (`quasar-harness` and friends) hands `Player::new` an already-final headless
            // surface that never changes between launches, and `re_applying_the_same_trust_
            // policy_does_not_reconfigure_the_engine` pins that a `configure` already matching
            // the current policy must not be redone just because a launch happened.
            self.media_configured = false;
        }
        // A rebind owed to the *previous* attach is moot once that attach's engine instance is
        // being torn down and rebuilt from scratch — the fresh one configures against whatever
        // `runtime.surface` holds right now, real or not, the ordinary way.
        self.headless_attach_awaiting_rebind = false;
        // `held` is not reset here. It describes one host session, and whether that host is still
        // the one being attached is known only once the session id is: a reattach to the same
        // session keeps it (its host still holds those presses), any other session drops it and
        // counts the drop ([`Player::begin_input_session`]). Sign-out and a launch that ends
        // without an id drop it too ([`Player::settle_held_input`]).
        self.state.round_trip_ms = None;
        // Cadence belongs to the stream that produced it: a fresh session must never open showing
        // the previous one's percentiles.
        self.stream_health.reset();
        // Same for the launch ladder: a new attempt must not inherit the last one's stage clock,
        // its latched failure, or its memory of having played.
        self.watchdog = LaunchWatchdog::default();
        self.peers_connected.clear();
        self.video_ice_pending = false;
        self.decoded_this_attach = false;
        // A fresh session must not inherit the previous one's sampling clock or a backoff a
        // struggling stats endpoint earned against a session that no longer exists.
        self.last_health_sample_at_ms = None;
        self.pending_health_started_at_ms = None;
        self.last_health_flush_at_ms = None;
        self.clock_post_gate.reset();
        self.health_flush_backoff_ms = 0;
        self.health_flush_retry_at_ms = None;
        // Trace events belong to their session too; the window's visibility does not.
        self.trace_queue.clear();
        self.trace_detector = crate::trace_events::TraceDetector::default();
        let _ = self
            .trace_detector
            .on_hidden(self.now_unix_ms, self.presentation.hidden);
        self.trace_started_at_ms = None;
    }

    fn retry_terminal_cleanup(&mut self) {
        self.shutdown_media();
        if !self.server_cleanup_pending {
            return;
        }
        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            self.server_cleanup_pending = false;
            return;
        };
        self.attempt_server_release(session_id);
    }

    fn fail_active_stream(&mut self, message: String) {
        self.fail_active_stream_because(message, ProblemCause::Unspecified);
    }

    /// [`Self::fail_active_stream`] for a failure that came from an engine or a request: `message`
    /// may quote it, `cause` is what the diagnostics get.
    fn fail_active_stream_because(&mut self, message: String, cause: ProblemCause) {
        self.end_active_stream(
            PlayerProblem::new(ProblemKind::Media, message, false).because(cause),
        );
    }

    /// End the stream because the sign-in was refused mid-session, showing `problem` (the
    /// sign-in prompt). No release is attempted: the only token there is was just refused.
    fn end_stream_signed_out(&mut self, problem: PlayerProblem) {
        self.release_held_input();
        self.shutdown_media();
        self.set_problem(problem);
        self.apply_playback_event(PlaybackEvent::Failed);
    }

    /// End the stream, release the server slot, and show `problem` as the reason.
    fn end_active_stream(&mut self, mut problem: PlayerProblem) {
        // Before the teardown forgets it.
        self.state.connection.failed = problem.kind == ProblemKind::Media && self.video_ice_pending;
        self.release_held_input();
        self.shutdown_media();
        let session_id = self.state.session.as_ref().and_then(|session| session.id);
        // Through the shared release rather than its own `control.stop`: inlining it meant this
        // attempt was not counted against the budget and the *next* one — the first retry — fired
        // with no backoff, so a failing control plane got two immediate calls before the
        // 250 ms schedule even began.
        let outcome = session_id.map(|session_id| self.attempt_server_release(session_id));
        // Still in progress: `retry_terminal_cleanup` picks it up on the next heartbeat. Say so,
        // rather than letting the message imply the session was released (POL-22).
        if outcome == Some(ServerRelease::Retrying) {
            problem.message = format!("{}{RELEASE_RETRY_NOTE}", problem.message);
            self.release_retry_note = true;
        }
        // The failure is the base problem — it is why the session ended — and is published
        // before any cleanup note so the note annotates it instead of the reverse.
        // A 426 on the release raised the update-required problem when nothing else stood. This
        // media problem is applied after the release, so it would erase that; the version gate
        // refusing this build is the actionable cause, so it stays on top. A Compatibility
        // problem that was already standing is not this case: only what the release itself
        // raised is kept.
        let release_raised_update_required = matches!(
            outcome,
            Some(ServerRelease::GaveUpGated {
                raised_problem: true
            })
        );
        if !release_raised_update_required {
            self.set_problem(problem);
        }
        if outcome == Some(ServerRelease::GaveUp) {
            if let Some(session_id) = session_id {
                self.note_unconfirmed_release(
                    session_id,
                    self.stop_attempts,
                    "the release was never acknowledged",
                );
            }
        }
        self.apply_playback_event(PlaybackEvent::Failed);
    }

    // --- input release ------------------------------------------------------------

    /// Send an up event for everything the host still believes is held.
    ///
    /// This runs precisely when the transport is in trouble, so a failed burst must not itself
    /// become the session's failure — but it must not be silent either. Whatever could not be
    /// sent stays held (so the next successful attachment releases it) and the user is told, which
    /// is the difference between "the host is holding your W key" and "nothing happened" (P92-7).
    ///
    /// Attempted only when a host can receive it ([`Self::input_host_reachable`]). Otherwise it
    /// is a no-op: nothing is sent, nothing fails, and no problem is raised. The record is left
    /// for a reattach to the same session, or dropped where its host is gone for good
    /// ([`Self::settle_held_input`], [`Self::begin_input_session`]).
    fn release_held_input(&mut self) {
        if !self.input_host_reachable() {
            return;
        }
        if let Err(failure) = self.input_sink().release_held() {
            self.held_release_problem(failure);
        }
    }

    /// Report a release burst that a capture event ([`InputSink::capture`]) could not finish.
    ///
    /// The capture path runs outside the policy lock, so it parks the failure and the next
    /// dispatch — a heartbeat is never far away — raises it here. What could not be sent is still
    /// held, so the next release retries it. Once the stream has gone, the exit path's own release
    /// has already spoken for whatever is left, and a stale capture failure must not replace the
    /// reason the session ended.
    ///
    /// Gated like the capture path itself (`playing` includes background media), then raised
    /// under the one precedence rule ([`Self::held_release_problem`]).
    fn report_capture_release_failure(&mut self) {
        let failure = lock(&self.capture_release_failure).take();
        let Some(failure) = failure else { return };
        let live = self.is_playing() || self.background_media_active();
        if live {
            self.held_release_problem(failure);
        }
    }

    /// A release burst was attempted against a reachable host and failed. The one precedence
    /// rule, for both burst paths: shown only while the problem slot is free (nothing shown, or
    /// only an informational problem), and shown as informational itself. So it never replaces a
    /// problem already on screen (a launch refusal, a compatibility problem, a refused action),
    /// and anything raised after it (the reason the session ended, a launch refusal) replaces it.
    fn held_release_problem(&mut self, failure: MediaFailure) {
        if self.problem_slot_free() {
            self.set_informational_problem(PlayerProblem::new(
                ProblemKind::Media,
                held_release_message(&failure),
                true,
            ));
        }
    }

    // --- telemetry ----------------------------------------------------------------

    fn report_health(
        &mut self,
        observed_at_unix_ms: i64,
        inputs: HealthInputs,
        telemetry: StreamTelemetry,
    ) {
        if self.live_session_id().is_none() {
            return self.invalid("health requires an active session");
        }
        if self.pending_health.is_empty() {
            let now = self.now_monotonic_ms;
            self.pending_health_started_at_ms = Some(match self.last_health_flush_at_ms {
                Some(last) if now.saturating_sub(last) < HEALTH_FLUSH_INTERVAL_MS => last,
                _ => now,
            });
        }
        self.pending_health.push(HealthSample {
            observed_at_unix_ms,
            inputs,
            telemetry,
        });
        // Backing off from a failing endpoint holds the batch past its cap: keep the newest
        // samples only, so the queue stays bounded however long the endpoint is down.
        let excess = self
            .pending_health
            .len()
            .saturating_sub(MAX_PENDING_HEALTH_SAMPLES);
        if excess > 0 {
            self.pending_health.drain(..excess);
        }
        self.flush_health(false);
    }

    /// Post the queued samples when the batch is full, when [`HEALTH_FLUSH_INTERVAL_MS`] has
    /// elapsed since the last flush attempt, or unconditionally when `force`.
    ///
    /// Posting one sample per synchronous request made the contract's ≤64-samples-per-request
    /// chunking dead code and put an HTTP round trip on every telemetry tick (POL-24). Flushing
    /// only at the cap left a slow-filling batch sitting for the length of a whole session
    /// (issue #50), so a time-based trigger was added alongside it.
    fn flush_health(&mut self, force: bool) {
        if self.pending_health.is_empty() {
            return;
        }
        if !force {
            let due_by_cap = self.pending_health.len() >= MAX_STATS_SAMPLES_PER_REQUEST;
            let due_by_time = self.pending_health_started_at_ms.is_some_and(|started| {
                self.now_monotonic_ms.saturating_sub(started) >= HEALTH_FLUSH_INTERVAL_MS
            });
            if !due_by_cap && !due_by_time {
                return;
            }
            if let Some(retry_at) = self.health_flush_retry_at_ms {
                if self.now_monotonic_ms < retry_at {
                    // Backing off from a recent failure; a forced flush (Stop) still bypasses
                    // this, since it is the last chance to post the tail at all.
                    return;
                }
            }
        }
        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            self.pending_health.clear();
            return;
        };
        let batch = std::mem::take(&mut self.pending_health);
        // The cadence's clock: the grid point this flush was due at, not the heartbeat that
        // noticed it, so the posts stay on a 5 s grid instead of stretching by a heartbeat each
        // time. A flush off the grid (the cap, a stop, a long gap) starts a new one now.
        let now = self.now_monotonic_ms;
        let grid = self
            .pending_health_started_at_ms
            .map(|started| started.saturating_add(HEALTH_FLUSH_INTERVAL_MS))
            .filter(|due| *due <= now && now - due < HEALTH_FLUSH_INTERVAL_MS && !force);
        self.last_health_flush_at_ms = Some(grid.unwrap_or(now));
        self.pending_health_started_at_ms = None;
        match self.timed(|control| control.report_health(session_id, &batch)) {
            Ok(()) => {
                self.health_flush_backoff_ms = 0;
                self.health_flush_retry_at_ms = None;
                // The trace events go out on the same tick as the stats.
                self.flush_trace_events(TraceFlush::WithStats);
            }
            // The one failure telemetry does not swallow: the version gate sits in the shared
            // bearer middleware, so this build is refused everywhere, not just here (P06-017).
            //
            // Called from `finish_stop` as well: a 426 on that final flush replaces any existing
            // problem with the update-required one, by design -- it is the actionable cause and
            // the session is already ending.
            Err(error @ ControlFailure::Incompatible { .. }) => {
                self.record_control_failure(error);
            }
            Err(error) => {
                // Telemetry is best-effort (#50): a failed stats POST must never surface as a
                // Player problem, affect the playback phase, or feed the admission watchdog --
                // unlike every other `ControlFailure`, this one deliberately does NOT go through
                // `record_control_failure`. The batch is dropped rather than retained (a retained
                // batch grows without bound while the server is unhappy), and future flushes back
                // off exponentially so a struggling or rate-limited endpoint is not hammered every
                // `HEALTH_FLUSH_INTERVAL_MS`.
                // Recorded for the diagnostics bundle, by its kind, and not printed.
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"stats POST failed, dropping a batch of ",
                        &batch.len(),
                        &" sample(s): ",
                        &error.cause(),
                    ]),
                );
                self.back_off_telemetry();
            }
        }
    }

    /// The shell's word on where the video is shown. A change of `hidden` during a session is a
    /// `client.visibility_changed` trace event; both values ride the next automatic samples.
    fn set_presentation_context(&mut self, context: PresentationContext) {
        let refresh = context
            .display_refresh_hz
            .filter(|hz| hz.is_finite() && *hz > 0.0);
        self.presentation = PresentationContext {
            hidden: context.hidden,
            display_refresh_hz: refresh,
        };
        let trace = self
            .trace_detector
            .on_hidden(self.now_unix_ms, context.hidden);
        if let (Some(trace), Some(_)) = (trace, self.live_session_id()) {
            self.queue_trace_event(trace);
        }
    }

    fn set_bench_tap(&mut self, tap: Option<crate::bench::BenchTap>) {
        self.bench = tap.clone();
        if self.media_configured {
            self.tell_engine_bench(tap);
        }
    }

    fn tell_engine_bench(&mut self, tap: Option<crate::bench::BenchTap>) {
        if let Err(error) = lock(&self.media).execute(CandidateCommand::SetBenchTap(tap)) {
            self.diagnostics.record_log(
                LogLevel::Warning,
                LogText::of(&[&"bench tap refused: ", &EngineCause::from(&error)]),
            );
        }
    }

    /// Bench mode, once a second while playing: the tap learns the current clock offset, and the
    /// windows it closed since go out as `bench.window` trace events.
    fn collect_bench_windows(&mut self, summary: &StreamHealth) {
        let Some(tap) = self.bench.clone() else {
            return;
        };
        let offset = summary.clock_offset_ms;
        let windows = tap.with(|meter| {
            meter.set_clock_offset(offset);
            meter.take_new_windows()
        });
        for window in windows {
            self.queue_bench_window(window.to_payload());
        }
    }

    fn queue_trace_event(&mut self, event: crate::trace_events::TraceEvent) {
        if self.trace_queue.is_empty() {
            self.trace_started_at_ms = Some(self.now_monotonic_ms);
        }
        self.trace_queue.push(event);
    }

    /// Queue one `bench.window` aggregate ([`crate::bench`]) for the next trace post. Ignored
    /// without a live session: the server stores events for a running session only.
    pub fn queue_bench_window(&mut self, payload: serde_json::Map<String, serde_json::Value>) {
        if self.live_session_id().is_none() {
            return;
        }
        let event = crate::trace_events::TraceEvent::bench_window(self.now_unix_ms, payload);
        self.queue_trace_event(event);
    }

    /// Post the queued trace events: with the stats (the same tick, [`TraceFlush::WithStats`]),
    /// on their own when nothing else posts ([`HEALTH_FLUSH_INTERVAL_MS`] after the oldest was
    /// queued, outside a backoff), or now when the session is ending. Best-effort like the
    /// stats, and under the same backoff: a failed post drops its batch, is logged to the bundle
    /// and backs both off ([`Self::back_off_telemetry`]); the version gate is the one failure
    /// surfaced.
    fn flush_trace_events(&mut self, when: TraceFlush) {
        if self.trace_queue.is_empty() {
            return;
        }
        if when == TraceFlush::Due {
            let due = self.trace_started_at_ms.is_some_and(|started| {
                self.now_monotonic_ms.saturating_sub(started) >= HEALTH_FLUSH_INTERVAL_MS
            });
            // While samples are queued the stats post carries the events on its tick.
            let stats_will_carry = !self.pending_health.is_empty();
            let waiting = self
                .health_flush_retry_at_ms
                .is_some_and(|retry_at| self.now_monotonic_ms < retry_at);
            if !due || waiting || stats_will_carry {
                return;
            }
        }
        let Some(session_id) = self.state.session.as_ref().and_then(|session| session.id) else {
            self.trace_queue.clear();
            self.trace_started_at_ms = None;
            return;
        };
        let batch = self.trace_queue.take();
        self.trace_started_at_ms = None;
        match self.timed(|control| control.report_trace_events(session_id, &batch)) {
            Ok(()) => {}
            Err(error @ ControlFailure::Incompatible { .. }) => self.record_control_failure(error),
            Err(error) => {
                self.diagnostics.record_log(
                    LogLevel::Warning,
                    LogText::of(&[
                        &"trace/events POST failed, dropping ",
                        &batch.len(),
                        &" event(s): ",
                        &error.cause(),
                    ]),
                );
                self.back_off_telemetry();
            }
        }
    }

    /// A telemetry post failed: the next unforced stats or trace post waits, the wait doubling
    /// from [`HEALTH_FLUSH_INTERVAL_MS`] to [`HEALTH_FLUSH_BACKOFF_MAX_MS`]. A successful stats
    /// post clears it.
    fn back_off_telemetry(&mut self) {
        self.health_flush_backoff_ms = if self.health_flush_backoff_ms == 0 {
            HEALTH_FLUSH_INTERVAL_MS
        } else {
            (self.health_flush_backoff_ms * 2).min(HEALTH_FLUSH_BACKOFF_MAX_MS)
        };
        self.health_flush_retry_at_ms = Some(
            self.now_monotonic_ms
                .saturating_add(self.health_flush_backoff_ms),
        );
    }

    // --- helpers ------------------------------------------------------------------

    /// How close the bearer token is to expiring, as of the last [`PlayerAction::Synchronize`].
    fn token_expiry(&self) -> TokenExpiry {
        match &self.state.authentication {
            AuthenticationState::SignedIn { expiry, .. } => *expiry,
            _ => TokenExpiry::Fresh,
        }
    }

    fn has_live_session(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|session| !session.phase.is_terminal())
    }

    fn live_session_id(&self) -> Option<Uuid> {
        self.state
            .session
            .as_ref()
            .filter(|session| session.phase.is_live())
            .and_then(|session| session.id)
    }

    fn session_phase_is_live(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|session| session.phase.is_live())
    }

    fn session_is_terminal(&self) -> bool {
        self.state
            .session
            .as_ref()
            .is_some_and(|session| session.phase.is_terminal())
    }

    /// Whether somebody is signed in, for a request that needs it; `what` says what it does. With
    /// nobody signed in the request is refused, and who sent it decides what that leaves: a
    /// request the app sent by itself (a heartbeat queued behind a sign-out) a log line, one the
    /// person asked for the notice "Sign in to `what`."
    fn signed_in_to(&mut self, what: &str) -> bool {
        if self.state.authentication.is_signed_in() {
            return true;
        }
        if self.sent_by_the_app {
            crate::log_line!("player: not sent, nobody is signed in: {what}");
        } else {
            self.invalid(&format!("Sign in to {what}."));
        }
        false
    }

    fn invalid(&mut self, message: &str) {
        // Every refusal on this path (Launch blocked by a live/cleaning-up session, an action that
        // needs a sign-in it does not have, a stale reattach id, …) used to be diagnosable only by
        // its absence: nothing about a silently-refused action distinguished it in a log from one
        // the shell simply never sent. `ProblemKind::InvalidAction` also has no dedicated shell-side
        // card (`AdmissionFailure` only classifies `noHost`/`quotaExceeded`; other kinds surface
        // through `LibraryView`'s generic advisory banner instead), so this is often the only trace
        // a refusal like this leaves at all.
        crate::log_line!("player: action refused — {message}");
        self.set_problem(PlayerProblem::new(
            ProblemKind::InvalidAction,
            message,
            false,
        ));
    }

    /// The media engine refused a command.
    fn engine_problem(&mut self, error: &CandidateFailure, retryable: bool) {
        self.set_problem(
            PlayerProblem::new(ProblemKind::Media, error.to_string(), retryable)
                .because(ProblemCause::Engine(EngineCause::from(error))),
        );
    }

    fn set_problem(&mut self, problem: PlayerProblem) {
        self.state.problem = Some(problem);
        self.problem_is_informational = false;
        // Any problem set from here on is not the failed poll's or a prior host-loss's: only
        // those branches remember it again, after this (#38, #136).
        self.transient_problem = None;
        self.host_lost_problem = None;
    }

    fn clear_host_lost_problem(&mut self) {
        if self.host_lost_problem.take().is_some_and(|raised| {
            raised.kind == ProblemKind::HostLost && self.state.problem.as_ref() == Some(&raised)
        }) {
            self.state.problem = None;
        }
    }

    /// Show `problem` without letting it hold back a later server reason for the session ending
    /// (see [`Self::problem_slot_free`]): the session goes on, minus what `problem` describes.
    fn set_informational_problem(&mut self, problem: PlayerProblem) {
        self.set_problem(problem);
        self.problem_is_informational = true;
    }

    /// Whether a server-supplied reason may take the problem slot: nothing is shown, or only an
    /// informational problem is.
    fn problem_slot_free(&self) -> bool {
        self.state.problem.is_none() || self.problem_is_informational
    }

    /// Extend the admission budget by a server `Retry-After`, capped at
    /// [`MAX_ADMISSION_GRACE_MS`] because the hint is the server's number and an absurd one must
    /// not disable the watchdog outright.
    fn grant_retry_after_grace(&mut self, secs: u64) {
        self.watchdog.admission_grace_ms = self
            .watchdog
            .admission_grace_ms
            .max(secs.saturating_mul(1_000))
            .min(MAX_ADMISSION_GRACE_MS);
    }

    fn record_control_failure(&mut self, error: ControlFailure) {
        let retry_after_secs = error.retry_after_secs();
        // Every control failure funnels through here, including the session poll that leaves a
        // queued launch alive and polling — which is the only place a `Retry-After` can actually
        // buy the launch more time. Applying it at the launch call sites was pointless: those
        // branches end the session in the next statement.
        //
        // A server that asks for patience gets it. Firing the admission watchdog inside a backoff
        // the server itself requested would turn its own rate limit into a client-side failure.
        if let Some(secs) = retry_after_secs {
            self.grant_retry_after_grace(secs);
        }
        self.set_problem(control_problem(&error));
        let update_required = matches!(error, ControlFailure::Incompatible { .. });
        // The version gate fires on any bearer request, so a 426 mid-session means the server will
        // refuse every further call this build makes: the poll, the signaling mint a reattach
        // needs, the stats and the release itself. Carrying on would only decay into a generic
        // "recovery exhausted". End the session now, through the ordinary stop path, and keep the
        // update-required problem rather than the teardown's own annotations replacing it
        // (P06-017).
        if update_required
            && self
                .state
                .session
                .as_ref()
                .is_some_and(|s| s.phase.is_live())
        {
            let problem = self.state.problem.clone();
            self.stop();
            if let Some(problem) = problem {
                let kept = self
                    .state
                    .problem
                    .as_ref()
                    .is_some_and(|now| now.kind == ProblemKind::Compatibility);
                if !kept {
                    self.set_problem(problem);
                }
            }
        }
    }
}

/// Appended to a failure whose server release is still being retried, so the message does not
/// imply the session was released (POL-22).
const RELEASE_RETRY_NOTE: &str =
    " (the session has not been torn down yet; the release is still being retried)";

/// The problem a control failure is reported as: the one mapping [`Player::record_control_failure`]
/// publishes, and that a resource which keeps its own failure (P06-097) carries without publishing.
fn control_problem(error: &ControlFailure) -> PlayerProblem {
    let retry_after_secs = error.retry_after_secs();
    let (kind, retryable, session_id) = match error {
        ControlFailure::Authentication => (ProblemKind::Authentication, false, None),
        ControlFailure::HttpsRequired { .. } => (ProblemKind::HttpsRequired, false, None),
        ControlFailure::Incompatible { .. } => (ProblemKind::Compatibility, false, None),
        ControlFailure::NoHost { refusal, .. } => {
            (ProblemKind::NoHost, refusal.user_retryable(), None)
        }
        ControlFailure::SessionInUse { session_id, .. } => {
            (ProblemKind::SessionInUse, false, *session_id)
        }
        ControlFailure::QuotaExceeded => (ProblemKind::QuotaExceeded, true, None),
        ControlFailure::SessionGone
        | ControlFailure::SessionNotReconnectable
        | ControlFailure::NoDeviceKey => (ProblemKind::Control, false, None),
        ControlFailure::Other { retryable, .. } => (ProblemKind::Control, *retryable, None),
    };
    // Carried separately from `message` so a shell renders the two versions structurally
    // (NCR-09 story 8) rather than matching them back out of the formatted string.
    let (min_client_version, latest_client_version) = match error {
        ControlFailure::Incompatible {
            min_client_version,
            latest_client_version,
            ..
        } => (min_client_version.clone(), latest_client_version.clone()),
        _ => (None, None),
    };
    // The refusal's typed kind, from the same mapping the retry policy uses. `holder_closing`
    // is false because a problem is only ever the final answer: a closing wait that ran out
    // reports the plain `HomeInUse` conflict, as `schedule_launch_retry` does.
    let launch_refusal = launch_outcome(error, 0, false, None).map(|outcome| outcome.kind);
    let home_in_use_reason = match error {
        ControlFailure::SessionInUse { reason, .. } => *reason,
        _ => None,
    };
    PlayerProblem {
        launch_failure: None,
        launch_refusal,
        home_in_use_reason,
        kind,
        message: error.to_string(),
        retryable,
        session_id,
        retry_after_secs,
        min_client_version,
        latest_client_version,
        server_failure: None,
        cause: ProblemCause::Request(error.cause()),
    }
}

/// The update-required problem for a 426, with the server's advisory versions carried structurally.
fn compatibility_problem(error: &ControlFailure) -> PlayerProblem {
    let (min_client_version, latest_client_version) = match error {
        ControlFailure::Incompatible {
            min_client_version,
            latest_client_version,
            ..
        } => (min_client_version.clone(), latest_client_version.clone()),
        _ => (None, None),
    };
    PlayerProblem {
        launch_failure: None,
        launch_refusal: None,
        kind: ProblemKind::Compatibility,
        message: error.to_string(),
        retryable: false,
        session_id: None,
        retry_after_secs: None,
        min_client_version,
        latest_client_version,
        server_failure: None,
        home_in_use_reason: None,
        cause: ProblemCause::Request(error.cause()),
    }
}

/// Wipe a password a `SignIn` carried. Every path that consumes the action ends here.
fn wipe_password(password: &mut String) {
    zeroize::Zeroize::zeroize(password);
    #[cfg(test)]
    PASSWORDS_WIPED.with(|wiped| wiped.set(wiped.get() + 1));
}

#[cfg(test)]
thread_local! {
    /// How many `SignIn` passwords this thread's players have wiped.
    pub(crate) static PASSWORDS_WIPED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Index of `peer` in the per-peer recovery flags.
fn peer_slot(peer: PeerConnection) -> usize {
    match peer {
        PeerConnection::Video => 0,
        PeerConnection::Audio => 1,
    }
}

/// `peer` as the protocol names it, for messages and logs.
fn peer_name(peer: PeerConnection) -> &'static str {
    match peer {
        PeerConnection::Video => "video",
        PeerConnection::Audio => "audio",
    }
}

/// Exponential backoff for reattach attempt `attempt` (1-based), capped.
fn backoff_delay_ms(attempt: u8) -> u64 {
    let shift = u32::from(attempt.saturating_sub(1)).min(16);
    REATTACH_BASE_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_REATTACH_BACKOFF_MS)
}

impl<T: HttpTransport + Send + 'static> ControlPlane for ControlClient<T> {
    fn set_request_limit(&mut self, limit: Option<Duration>) {
        ControlClient::set_request_limit(self, limit);
    }

    fn set_server_driven_wait(&mut self, on: bool) {
        ControlClient::set_server_driven_wait(self, on);
    }

    fn launch_idempotency(&self) -> bool {
        ControlClient::launch_idempotency(self)
    }

    fn restore_session(
        &mut self,
        access_token: &str,
        expires_at_unix_ms: Option<i64>,
    ) -> Result<SignInResult, ControlFailure> {
        let expires_at = expires_at_unix_ms.and_then(chrono::DateTime::from_timestamp_millis);
        self.restore_token(access_token, expires_at);
        // `GET /v1/me` is the confirmation: it is the cheapest call that proves the token is still
        // accepted *and* returns the account the rest of the state is keyed on.
        match self.me() {
            Ok(user) => Ok(SignInResult {
                account: Account {
                    id: user.id,
                    email: user.email,
                    username: user.username,
                },
                // The version advisories ride the login response only. A restored session carries
                // none rather than a stale copy — the next real sign-in supplies them.
                minimum_client_version: None,
                latest_client_version: None,
                expires_at_unix_ms,
            }),
            Err(error) => {
                let failure = map_api_error(error);
                // Only the server's own refusal proves the token dead. A restore that never got
                // an answer (no route, a timeout, a 5xx, a version gate) says nothing about the
                // token, so it stays held and `session_token` keeps returning it: a shell that
                // writes back what `session_token` returns must not delete a good token because
                // the network was down at launch.
                if matches!(failure, ControlFailure::Authentication) {
                    self.forget_token();
                }
                Err(failure)
            }
        }
    }

    fn session_token(&self) -> Option<SessionToken> {
        self.access_token().map(|token| SessionToken {
            access_token: token.to_string(),
            expires_at_unix_ms: self.token_expires_at().map(|at| at.timestamp_millis()),
        })
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Result<SignInResult, ControlFailure> {
        let response = self.login(email, password).map_err(map_api_error)?;
        // The launch wait needs to know whether a launch may be repeated before it launches
        // (ADR-0007 G2). A restored token reads it on its way in; a login's answer does not
        // carry it. Best effort: without it the answer stays no.
        if self.server_driven_wait() {
            let _ = self.me();
        }
        Ok(SignInResult {
            account: Account {
                id: response.user.id,
                email: response.user.email,
                username: response.user.username,
            },
            minimum_client_version: response.min_client_version,
            latest_client_version: response.latest_client_version,
            expires_at_unix_ms: response.expires_at.map(|at| at.timestamp_millis()),
        })
    }

    fn sign_out(&mut self) -> Result<(), SignOutFailure> {
        // Revoke with the token first, then forget it whatever the server said: "sign out"
        // means this client holds no token afterwards, or a shell that writes back
        // `session_token` after each publish would store it again.
        let revoked = self.revoke_token().map_err(SignOutFailure::from);
        self.forget_token();
        revoked
    }

    fn report_capabilities(&mut self, capabilities: &Capabilities) -> Result<(), ControlFailure> {
        let Some(device_key) = self.device_key().map(str::to_string) else {
            return Err(ControlFailure::NoDeviceKey);
        };
        let report = capabilities.clone().into_device_report(device_key);
        let outcome = self.post_device_capabilities(&report);
        // What the server was told and whether it stored it: the launch options' PyroWave row
        // is computed from the stored report, so this is the line that explains it. No body,
        // key, token or address: only the status and the two claims PyroWave needs.
        crate::log_line!(
            "player: capability report POST {} (webtransport: {}, webgpu: {})",
            match &outcome {
                Ok(()) => "stored".to_owned(),
                Err(error) => format!("not stored: {}", api_error_status(error)),
            },
            capabilities.claims_webtransport(),
            capabilities.claims_webgpu(),
        );
        outcome.map_err(map_api_error)
    }

    fn load_library(&mut self) -> Result<Vec<LibraryItem>, ControlFailure> {
        self.list_apps().map_err(map_api_error).map(|items| {
            items
                .into_iter()
                .map(|item| LibraryItem {
                    advertised_stream: Some(advertised_stream(&item)),
                    id: item.id,
                    name: item.name,
                    description: item.description,
                    cover_url: item.cover_url,
                    hero_url: item.hero_url,
                    logo_url: item.logo_url,
                    favourite: item.favourite,
                    kind: item.kind.into(),
                    genres: item.genres,
                    added_at_unix_ms: item.added_at.map(|at| at.timestamp_millis()),
                    external_source: item.external_source.to_string(),
                    parent_app_id: item.parent_app_id,
                    details: AppDetails {
                        developer: item.developer,
                        publisher: item.publisher,
                        release_date: item.release_date,
                        controller_support: item.controller_support.map(|c| c.to_string()),
                        profile_pin: (item.profile_policy
                            != crate::api::generated::ProfilePolicy::Inherit)
                            .then_some(item.default_profile_id)
                            .flatten(),
                        profile_forced: item.profile_policy
                            == crate::api::generated::ProfilePolicy::Force,
                    },
                })
                .collect()
        })
    }

    fn set_favourite(&mut self, app_id: Uuid, favourite: bool) -> Result<(), ControlFailure> {
        let app_id = app_id.to_string();
        if favourite {
            self.favourite_app(&app_id).map_err(map_api_error)
        } else {
            self.unfavourite_app(&app_id).map_err(map_api_error)
        }
    }

    fn load_highlights(&mut self) -> Result<Vec<HighlightItem>, ControlFailure> {
        let response = self.highlights().map_err(map_api_error)?;
        Ok(response
            .items
            .into_iter()
            .map(|item| HighlightItem {
                app_id: item.app_id,
                reason: item.reason.into(),
                session_id: item.session_id,
                session_started_at_unix_ms: item.session_started_at.map(|at| at.timestamp_millis()),
                play_seconds: item.play_seconds,
                last_played_at_unix_ms: item.last_played_at.map(|at| at.timestamp_millis()),
            })
            .collect())
    }

    fn load_profiles(&mut self) -> Result<Vec<ProfileOption>, ControlFailure> {
        let response = self.profiles().map_err(map_api_error)?;
        Ok(project_profiles(response))
    }

    fn load_app_profiles(&mut self, app_id: Uuid) -> Result<Vec<ProfileOption>, ControlFailure> {
        self.load_app_menu(app_id).map(|menu| menu.profiles)
    }

    fn load_app_menu(&mut self, app_id: Uuid) -> Result<ProfileMenu, ControlFailure> {
        let response = self.app_profiles(app_id).map_err(map_api_error)?;
        let network_measured = match response.confidence {
            crate::api::ProfilesResponseConfidence::High => Some(true),
            crate::api::ProfilesResponseConfidence::Low => Some(false),
            crate::api::ProfilesResponseConfidence::Unknown(_) => None,
        };
        Ok(ProfileMenu {
            profiles: project_profiles(response),
            network_measured,
        })
    }

    fn list_sessions(&mut self) -> Result<Vec<SessionRecord>, ControlFailure> {
        let list = ControlClient::list_sessions(self, None, None).map_err(map_api_error)?;
        Ok(list.items.into_iter().map(project_session).collect())
    }

    fn launch(
        &mut self,
        intent: &LaunchIntent,
        cancel: &CancellationToken,
    ) -> Result<LaunchResult, ControlFailure> {
        // This transport blocks, so the token can only be honoured at the boundaries. An async
        // transport polls it mid-flight; policy re-checks it on return either way, so a cancelled
        // launch is never left half-applied.
        if cancel.is_cancelled() {
            return Err(ControlFailure::other("launch cancelled", false));
        }
        let request = intent.request();
        let response = ControlClient::launch(self, &request).map_err(map_api_error)?;
        let mut session = project_session(response.session);
        // `transport_options` only ever accompanies a WebTransport session. If a server sends
        // them, believe them over `session.transport`: an absent field must not read as the
        // WebRTC default, and `webrtc` alongside a WebTransport token is contradictory. Either
        // way the safe reading is that a transport this client cannot play is on offer.
        if response.transport_options.is_some() {
            session.transport = Some("webtransport".to_string());
        }
        let webtransport = response.transport_options.map(|options| {
            let coords = options.webtransport;
            WebTransportCoordinates {
                url: coords.url,
                token: coords.token,
                cert_hashes: coords
                    .cert_hashes
                    .into_iter()
                    .map(|hash| (hash.algorithm.to_string(), hash.value))
                    .collect(),
            }
        });
        Ok(LaunchResult {
            session,
            signaling: project_signaling(response.signaling),
            webtransport,
        })
    }

    fn session(&mut self, session_id: Uuid) -> Result<SessionRecord, ControlFailure> {
        let gate = self.server_driven_wait();
        self.get_session(&session_id.to_string())
            .map(project_session)
            .map_err(|error| {
                // ADR-0007 C5: a read that says nothing about the session is never final.
                let stateless = gate && error.says_nothing_about_a_session();
                match map_api_error(error) {
                    ControlFailure::Other {
                        message,
                        retry_after_secs,
                        cause,
                        ..
                    } if stateless => ControlFailure::Other {
                        message,
                        retryable: true,
                        retry_after_secs,
                        cause,
                    },
                    failure => failure,
                }
            })
    }

    fn swap_app(&mut self, session_id: Uuid, app_id: Uuid) -> Result<(), ControlFailure> {
        self.swap_session(&session_id.to_string(), app_id)
            .map(|_| ())
            .map_err(map_api_error)
    }

    fn mint_signaling(&mut self, session_id: Uuid) -> Result<SignalingCoordinates, ControlFailure> {
        ControlClient::mint_signaling(self, &session_id.to_string())
            .map(project_signaling)
            .map_err(ControlFailure::from_signaling_mint)
    }

    fn report_health(
        &mut self,
        session_id: Uuid,
        samples: &[HealthSample],
    ) -> Result<(), ControlFailure> {
        let device_key = self.device_key().map(str::to_string);
        let items = samples
            .iter()
            .map(|sample| project_health_sample(sample, device_key.clone()))
            .collect();
        self.post_session_stats(&session_id.to_string(), &StatsRequest::native(items))
            .map_err(map_api_error)
    }

    fn report_clock_offset(
        &mut self,
        session_id: Uuid,
        client_offset_ms: f64,
        uncertainty_ms: f64,
    ) -> Result<(), ControlFailure> {
        self.post_session_trace_clock(&session_id.to_string(), client_offset_ms, uncertainty_ms)
            .map_err(map_api_error)
    }

    fn report_trace_events(
        &mut self,
        session_id: Uuid,
        events: &[crate::trace_events::TraceEvent],
    ) -> Result<(), ControlFailure> {
        self.post_session_trace_events(&session_id.to_string(), events)
            .map_err(map_api_error)
    }

    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure> {
        self.delete_session(&session_id.to_string())
            .map_err(map_api_error)
    }

    fn stop_returning_record(
        &mut self,
        session_id: Uuid,
    ) -> Result<Option<SessionRecord>, ControlFailure> {
        self.delete_session_returning(&session_id.to_string())
            .map(|session| session.map(project_session))
            .map_err(|error| {
                crate::log_line!("player: session release: {}", error.cause());
                map_api_error(error)
            })
    }

    fn set_credential_transport(&mut self, transport: crate::control::CredentialTransport) {
        ControlClient::set_credential_transport(self, transport);
    }

    fn load_account_profile(&mut self) -> Result<UserProfile, ControlFailure> {
        account::load_account_profile(self)
    }

    fn change_password(
        &mut self,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), PasswordChangeError> {
        account::change_password(self, current_password, new_password)
    }

    fn list_devices(&mut self) -> Result<Vec<DeviceRecord>, ControlFailure> {
        account::list_devices(self)
    }

    fn rename_device(
        &mut self,
        device_id: Uuid,
        name: &str,
    ) -> Result<DeviceRecord, ControlFailure> {
        account::rename_device(self, device_id, name)
    }

    fn revoke_device(&mut self, device_id: Uuid) -> Result<(), ControlFailure> {
        account::revoke_device(self, device_id)
    }

    fn set_device_trusted(
        &mut self,
        device_id: Uuid,
        trusted: bool,
    ) -> Result<DeviceRecord, ControlFailure> {
        account::set_device_trusted(self, device_id, trusted)
    }

    fn load_ui_preferences(&mut self) -> Result<UiPreferences, ControlFailure> {
        account::load_ui_preferences(self)
    }

    fn update_ui_preferences(
        &mut self,
        patch: &UiPreferences,
    ) -> Result<UiPreferences, ControlFailure> {
        account::update_ui_preferences(self, patch)
    }

    fn load_region_input(&mut self) -> Result<RegionInput, ControlFailure> {
        account::load_region_input(self)
    }

    fn load_settings_descriptor(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        account::load_settings_descriptor(self)
    }

    fn load_home_layout(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        account::load_home_layout(self)
    }

    fn update_region_input(
        &mut self,
        patch: &RegionInputPatch,
    ) -> Result<RegionInput, ControlFailure> {
        account::update_region_input(self, patch)
    }

    fn load_profile_preferences(&mut self) -> Result<ProfilePreferences, ControlFailure> {
        account::load_profile_preferences(self)
    }

    fn update_profile_preferences(
        &mut self,
        patch: &ProfilePreferencesPatch,
    ) -> Result<ProfilePreferences, ControlFailure> {
        account::update_profile_preferences(self, patch)
    }

    fn load_play_history(&mut self) -> Result<Vec<PlayHistoryEntry>, ControlFailure> {
        account::load_play_history(self)
    }

    fn load_storage(&mut self) -> Result<Vec<StorageItem>, ControlFailure> {
        account::load_storage(self)
    }

    fn session_history(&mut self, cursor: Option<&str>) -> Result<SessionHistory, ControlFailure> {
        account::session_history(self, cursor)
    }

    fn keep_steam_warm(&mut self) -> Result<(), ControlFailure> {
        account::keep_steam_warm(self)
    }

    fn update_session_display(
        &mut self,
        session_id: Uuid,
        update: &DisplayUpdate,
    ) -> Result<SessionRecord, ControlFailure> {
        account::update_session_display(self, session_id, update)
    }

    fn load_session_verdict(&mut self, session_id: Uuid) -> Result<SessionVerdict, ControlFailure> {
        account::load_session_verdict(self, session_id)
    }
}

/// Whether `sample` is direct evidence that a video frame was decoded or presented.
///
/// Used after an in-place video ICE recovery (#151) so `Playing` resumes on the first real
/// video frame rather than on ICE `Connected`/`Completed` alone, without requiring a new
/// `FirstFrame` event that in-place restarts do not re-emit.
fn is_video_frame_metric(sample: &crate::media_candidate::MetricSample) -> bool {
    use crate::media_candidate::MetricName;
    if !sample.value.is_finite() {
        return false;
    }
    match sample.name {
        MetricName::FramesDecoded
        | MetricName::FramesPresented
        | MetricName::PresentIntervalMs
        | MetricName::PresentSubmitIntervalMs => sample.value > 0.0,
        MetricName::DecodeMs | MetricName::FrameAgeMs => sample.value >= 0.0,
        _ => false,
    }
}

/// Map one `stream_health` window summary onto the two structs [`Player::report_health`] takes
/// (issue #50). `is_hidden` and `decode_failed` are left at their `HealthInputs` defaults: only a
/// shell can know either, which is exactly why [`PlayerAction::ReportHealth`] stays open for a
/// shell to report its own, better-informed sample alongside this automatic one.
#[cfg(test)]
fn health_snapshot(
    summary: &StreamHealth,
    frame_budget_ms: Option<f64>,
    codec_mime_type: Option<&str>,
) -> (HealthInputs, StreamTelemetry) {
    health_snapshot_in(
        summary,
        frame_budget_ms,
        codec_mime_type,
        PresentationContext::default(),
    )
}

/// [`health_snapshot`] with what the shell said about where the video is shown: `is_hidden` and
/// `display_refresh_hz` come from it.
fn health_snapshot_in(
    summary: &StreamHealth,
    frame_budget_ms: Option<f64>,
    codec_mime_type: Option<&str>,
    presentation: PresentationContext,
) -> (HealthInputs, StreamTelemetry) {
    let inputs = HealthInputs {
        decode_ms: summary.decode_ms.map(|p| p.p50),
        // The classifier reads the same 10 s window as the HUD's own classification, so the
        // posted `client_health` and the HUD cannot disagree, and a real stall (when the last
        // second holds fewer than five intervals, so the cadence block is absent) is still seen.
        // The one-second block gates key emission only, below.
        present_sd_ms: summary.present_sigma_ms,
        present_p95_ms: summary.present_interval_ms.map(|p| p.p95),
        // Freezes inside the window, not the session total: a total never expires, so the
        // classifier would stay at `presentation_degrading` for good after two early freezes.
        freeze_count: summary.freeze_count_window,
        is_hidden: presentation.hidden,
        profile_frame_budget_ms: frame_budget_ms,
        decode_failed: false,
    };
    let telemetry = StreamTelemetry {
        // The aggregator does not track a discrete frame-rate counter; the presentation
        // interval's own median is the faithful derivation (matches present_fps_median's
        // definition: fps from the interval that survives a doubled/missed vsync).
        fps: summary
            .present_interval_ms
            .filter(|p| p.p50 > 0.0)
            .map(|p| 1000.0 / p.p50),
        rtt_ms: summary.input_rtt_p50_ms,
        jitter_buffer_ms: summary.jitter_held_ms,
        // Running totals since the session began (control-api.md: `packets_lost` and
        // `frames_dropped` are cumulative), not this window's count.
        packets_lost: summary.packets_lost,
        frames_dropped: summary
            .frames_dropped_total
            .map(|total| i64::try_from(total).unwrap_or(i64::MAX)),
        // The receive bitrate over the window (the engine's `bytes-received` deltas), as the
        // contract's integer kbps; the window's median, as the browser posts one poll's delta.
        bitrate_kbps: summary
            .bitrate_kbps
            .filter(|p| p.p50.is_finite() && p.p50 >= 0.0)
            .map(|p| p.p50.round() as i64),
        playout_target_ms: summary.jitter_target_ms.filter(|t| t.is_finite()),
        display_refresh_hz: presentation.display_refresh_hz,
        // The whole `present_*` block comes from one place and is absent together below five
        // intervals. `present_fps` (the mean-based legacy key) is not posted at all.
        present_interval_median_ms: summary.cadence.map(|c| c.median_ms),
        codec_mime_type: codec_mime_type.map(str::to_string),
        present_fps_median: summary.cadence.map(|c| c.fps_median),
        present_interval_max_ms: summary.cadence.map(|c| c.max_ms),
        present_beat_fraction: summary.cadence.map(|c| c.beat_fraction),
        present_long_frames: summary.cadence.map(|c| i64::from(c.long_frames)),
        present_n: summary.cadence.map(|c| i64::from(c.n)),
        freeze_count_total: summary.freeze_count.map(i64::from),
        // The classifier inputs above are not wire keys here: sd and p95 are posted from the
        // one-second block, or not at all.
        classifier_only_present: true,
        present_interval_sd_ms: summary.cadence.and_then(|c| c.sigma_ms),
        present_interval_p95_ms: summary.cadence.map(|c| c.p95_ms),
        audio_concealed_samples: summary.audio_concealed_samples,
        audio_concealment_events: summary.audio_concealment_events,
    };
    (inputs, telemetry)
}

fn project_health_sample(
    sample: &HealthSample,
    device_key: Option<String>,
) -> StatsRequestSamplesItem {
    let result = classify(&sample.inputs);
    let telemetry = &sample.telemetry;
    // The wire's sd and p95. The automatic reporter posts the one-second block's; a shell-reported
    // sample posts its own inputs, but not when it says it saw fewer than five intervals.
    let wire_sd_p95 = if telemetry.classifier_only_present {
        (
            telemetry.present_interval_sd_ms,
            telemetry.present_interval_p95_ms,
        )
    } else if telemetry
        .present_n
        .is_some_and(|n| n < crate::stream_health::MIN_CADENCE_INTERVALS as i64)
    {
        (None, None)
    } else {
        (sample.inputs.present_sd_ms, sample.inputs.present_p95_ms)
    };
    let metrics = BrowserMetrics {
        bitrate_kbps: telemetry.bitrate_kbps,
        decode_ms: sample.inputs.decode_ms,
        fps: telemetry.fps,
        frames_dropped: telemetry.frames_dropped,
        // The running total on the wire; the classifier above saw the windowed count.
        freeze_count: telemetry
            .freeze_count_total
            .or(Some(i64::from(sample.inputs.freeze_count))),
        is_hidden: Some(i64::from(sample.inputs.is_hidden)),
        jitter_buffer_ms: telemetry.jitter_buffer_ms,
        packets_lost: telemetry.packets_lost,
        present_interval_median_ms: telemetry.present_interval_median_ms,
        present_interval_max_ms: telemetry.present_interval_max_ms,
        present_beat_fraction: telemetry.present_beat_fraction,
        present_long_frames: telemetry.present_long_frames,
        present_n: telemetry.present_n,
        present_fps_median: telemetry.present_fps_median,
        audio_concealed_samples: telemetry.audio_concealed_samples,
        audio_concealment_events: telemetry.audio_concealment_events,
        present_interval_p95_ms: wire_sd_p95.1,
        present_interval_sd_ms: wire_sd_p95.0,
        rtt_ms: telemetry.rtt_ms,
        playout_target_ms: telemetry.playout_target_ms,
        display_refresh_hz: telemetry.display_refresh_hz,
        ..Default::default()
    };
    StatsRequestSamplesItem {
        client_health: Some(project_health(result.class)),
        client_health_reason: (!result.reason.is_empty()).then_some(result.reason),
        codec_mime_type: telemetry.codec_mime_type.clone(),
        device_key,
        metrics,
        ts_unix_ms: sample.observed_at_unix_ms,
    }
}

/// Whether a profile may be offered as a launch option: it has a rung this build can decode, or
/// the server sent it with no rungs at all (an older server). Shared by every projection of
/// `GET /v1/me/profiles` so none of them can offer a profile made only of unrecognized codecs
/// (for example `pyrowave`; ACC-35 / P06-009).
pub(crate) fn profile_is_offerable(profile: &crate::api::LaunchProfileEvaluation) -> bool {
    profile.rungs.is_empty()
        || profile
            .rungs
            .iter()
            .any(|rung| !matches!(rung.codec, crate::api::CatalogCodec::Unknown(_)))
}

/// Project a whole `GET /v1/me/profiles` response into launch options.
///
/// Profiles that are not offerable are dropped. If that removes the profile the server
/// recommended, the recommendation falls to the tallest, then fastest, then highest-bitrate
/// *eligible* remaining profile by nominal size; if none is eligible, nothing is recommended.
fn project_profiles(response: crate::api::ProfilesResponse) -> Vec<ProfileOption> {
    let recommended_id = response.recommended_id;
    let mut scored: Vec<((i64, i64, i64), ProfileOption)> = response
        .profiles
        .into_iter()
        .filter(profile_is_offerable)
        .map(|profile| {
            let score = (
                profile.nominal.height,
                profile.nominal.fps,
                profile.nominal.bitrate_kbps,
            );
            let option = project_profile(profile, &recommended_id)
                .expect("an offerable profile always projects");
            (score, option)
        })
        .collect();
    // This fallback sees the server's verdicts only: a risky ladder is still `eligible: false`
    // here (the player resolves it against the decoders later), so it is never promoted to the
    // recommendation. That is the safe side, and matches the server, whose `recommended_id`
    // only ever names a fully eligible profile.
    if !scored.iter().any(|(_, option)| option.recommended) {
        let best = scored
            .iter()
            .enumerate()
            .filter(|(_, (_, option))| option.eligible)
            .max_by_key(|(_, (score, _))| *score)
            .map(|(index, _)| index);
        if let Some(index) = best {
            scored[index].1.recommended = true;
        }
    }
    scored.into_iter().map(|(_, option)| option).collect()
}

/// Project one `GET /v1/me/profiles` profile into the domain shape, or `None` when it must not be
/// offered as a launch option.
///
/// A rung whose codec this build does not recognize cannot be decoded here, so it is dropped rather
/// than shown as a choice with no codec. A profile left with no recognized rung is dropped with
/// them ([`profile_is_offerable`]).
///
/// When a rung was dropped, a server `eligible`/`risky` verdict may have been computed from it, so
/// eligibility is derived from the surviving rungs instead (the profile is eligible only if its
/// first surviving rung is). A server `ineligible` verdict stands either way: it says no rung is
/// eligible, and the server refuses a launch naming such a profile. With nothing dropped the
/// server's verdict is used unchanged.
///
/// A `risky` verdict is not flattened into `ineligible`: it is kept as [`ProfileOption::risky`]
/// with `eligible: false`, and the player resolves it against the device's confirmed decoders
/// ([`resolve_profile_eligibility`]). This projection has no capability report to resolve it with.
fn project_profile(
    profile: crate::api::LaunchProfileEvaluation,
    recommended_id: &str,
) -> Option<ProfileOption> {
    if !profile_is_offerable(&profile) {
        return None;
    }
    let sent_rungs = profile.rungs.len();
    let mut rungs: Vec<ProfileRung> = profile
        .rungs
        .into_iter()
        .map(project_profile_rung)
        .filter(|rung| rung.codec.is_some())
        .collect();
    rungs.sort_by_key(|rung| rung.position);
    let server_eligible = matches!(
        profile.eligibility,
        crate::api::LaunchProfileEvaluationEligibility::Eligible
    );
    let server_risky = matches!(
        profile.eligibility,
        crate::api::LaunchProfileEvaluationEligibility::Risky
    );
    let server_ineligible = matches!(
        profile.eligibility,
        crate::api::LaunchProfileEvaluationEligibility::Ineligible
    );
    let eligible = if rungs.len() < sent_rungs {
        // `ineligible` means no rung is (control-api.md: a launch profile is eligible if ANY
        // rung is), and the server refuses a launch naming it with `409 profile_ineligible`, so
        // the survivors never outvote it. Otherwise the verdict may be the dropped top rung's.
        !server_ineligible && rungs.first().is_some_and(|rung| rung.eligible)
    } else {
        // `risky` is not `eligible`: the server is saying this device probably cannot sustain the
        // rung, and offering it as a clean choice hides that. Whether another rung of the ladder
        // can stand in is the player's call, once it knows what this device decodes.
        server_eligible
    };
    let nominal = ProfileNominal {
        width: u32::try_from(profile.nominal.width).unwrap_or_default(),
        height: u32::try_from(profile.nominal.height).unwrap_or_default(),
        fps: u32::try_from(profile.nominal.fps).unwrap_or_default(),
        bitrate_kbps: u32::try_from(profile.nominal.bitrate_kbps).unwrap_or_default(),
    };
    let (reason_codes, reasons) = profile
        .reasons
        .into_iter()
        .map(|reason| (reason.code, reason.message))
        .unzip();
    let pyrowave = profile.pyrowave.map(|p| ProfilePyroWave {
        mode: p.mode.to_string(),
        available: p.available,
        reason: p.reason,
        auto: p.auto,
        auto_reason: p.auto_reason,
    });
    Some(ProfileOption {
        pyrowave,
        eligible,
        risky: server_risky && !eligible,
        recommended: recommended_id == profile.id,
        reasons,
        reason_codes,
        nominal,
        rungs,
        name: profile.display_name,
        id: profile.id,
    })
}

/// Resolve every [`ProfileOption::risky`] profile against the decoders this device confirmed
/// (ACC-141).
///
/// Quasar rates a launch profile by its top rung, so a `1080p60` ladder of AV1 > HEVC > H.264 is
/// `risky` ("client does not accept this rung's codec") on a device that reports no AV1, even
/// though its HEVC and H.264 rungs are `eligible`. Leaving it unselectable hid every 1080p+ tier
/// on such a device. A risky profile is offered when at least one of its rungs is cleanly
/// eligible (neither `risky` nor `ineligible`: a risky rung is still one the device probably
/// cannot sustain) **and** this device decodes it: its codec, at its height
/// ([`rung_fits_decoder`]). A profile risky for a reason no rung escapes (marginal bandwidth on
/// every rung) stays unselectable, as does every risky profile before a decoder report exists.
///
/// Server-`eligible` and server-`ineligible` profiles are not touched. The derivation reads only
/// the rungs, the `risky` flag and the decoder report, so it is safe to repeat when the decoders
/// change.
fn resolve_profile_eligibility(
    profiles: &mut [ProfileOption],
    decodable: Option<crate::capability::CodecMap>,
    decode_heights: [u32; 3],
) {
    for profile in profiles.iter_mut().filter(|profile| profile.risky) {
        profile.eligible = profile
            .rungs
            .iter()
            .any(|rung| rung_is_clean(rung) && rung_fits_decoder(rung, decodable, decode_heights));
    }
}

/// Whether this device confirmed it decodes `rung`: its codec, at a nonzero height no taller than
/// that codec's confirmed bound. The same bound `Player::launch_manual` and the shell's launch
/// options enforce.
fn rung_fits_decoder(
    rung: &ProfileRung,
    decodable: Option<crate::capability::CodecMap>,
    decode_heights: [u32; 3],
) -> bool {
    codec_decodable(decodable, rung.codec.as_ref())
        && rung.height > 0
        && rung.height <= launch_height_for_codec(decode_heights, rung.codec.clone())
}

/// The server rated this rung `eligible`: not `risky`, not `ineligible`.
fn rung_is_clean(rung: &ProfileRung) -> bool {
    rung.eligible && !rung.risky
}

/// Whether the same report may be stored at another try: not after the server has refused it as it is
/// (400, 404 and their like).
fn may_be_accepted_later(error: &ControlFailure) -> bool {
    let refused = matches!(
        error.cause(),
        RequestCause::Status(status) if (400..500).contains(&status) && !matches!(status, 408 | 429)
    );
    matches!(
        error,
        ControlFailure::Other {
            retryable: true,
            ..
        }
    ) && !refused
}

/// Whether this device confirmed it decodes `codec`. Nothing is decodable before a report, and a
/// codec this build does not recognize never is.
fn codec_decodable(
    decodable: Option<crate::capability::CodecMap>,
    codec: Option<&PlayerCodec>,
) -> bool {
    decodable.is_some_and(|caps| match codec {
        Some(PlayerCodec::H264) => caps.h264,
        Some(PlayerCodec::H265) => caps.hevc,
        Some(PlayerCodec::Av1) => caps.av1,
        None => false,
    })
}

/// Project one `GET /v1/me/profiles` rung (`ProfileEvaluation`) into the domain shape.
fn project_profile_rung(rung: crate::api::ProfileEvaluation) -> ProfileRung {
    let codec = match rung.codec {
        crate::api::CatalogCodec::H264 => Some(PlayerCodec::H264),
        crate::api::CatalogCodec::Hevc => Some(PlayerCodec::H265),
        crate::api::CatalogCodec::Av1 => Some(PlayerCodec::Av1),
        crate::api::CatalogCodec::Unknown(_) => None,
    };
    let (reason_codes, reasons) = rung
        .reasons
        .into_iter()
        .map(|reason| (reason.code, reason.message))
        .unzip();
    ProfileRung {
        position: rung.position.get(),
        codec,
        width: u32::try_from(rung.width).unwrap_or_default(),
        height: u32::try_from(rung.height).unwrap_or_default(),
        fps: u32::try_from(rung.fps).unwrap_or_default(),
        bitrate_kbps: u32::try_from(rung.nominal_bitrate_kbps).unwrap_or_default(),
        eligible: matches!(
            rung.eligibility,
            crate::api::ProfileEvaluationEligibility::Eligible
        ),
        risky: matches!(
            rung.eligibility,
            crate::api::ProfileEvaluationEligibility::Risky
        ),
        reasons,
        reason_codes,
    }
}

/// What the library advertises for one app: the `display_stream` the server resolved through the
/// launch profile, or the app's `default_*` columns when no profile resolved one.
fn advertised_stream(item: &crate::api::AppListItem) -> StreamDescription {
    // An app's advertised (pre-launch) `display_stream` never carries a rung table or an
    // external-resize verdict — those describe a *running* session's stream (`Session.stream`),
    // not the library's advertisement of one. See `project_session` for the running-session shape.
    match item.display_stream.as_ref() {
        Some(stream) => StreamDescription {
            width: u32::try_from(stream.width).unwrap_or_default(),
            height: u32::try_from(stream.height).unwrap_or_default(),
            fps: u32::try_from(stream.fps).unwrap_or_default(),
            bitrate_kbps: u32::try_from(stream.bitrate_kbps).unwrap_or_default(),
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
        None => StreamDescription {
            width: u32::try_from(item.default_width).unwrap_or_default(),
            height: u32::try_from(item.default_height).unwrap_or_default(),
            fps: u32::try_from(item.default_fps).unwrap_or_default(),
            bitrate_kbps: u32::try_from(item.default_bitrate_kbps).unwrap_or_default(),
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
    }
}

/// A revoked entitlement outranks a game exit: it says why the user lost the session, while
/// `game_exited` is only the last thing the in-container app reported before it ended. Unknown
/// values of either field read as absent, as the protocol requires.
fn unsupported_transport_problem(transport: &str) -> PlayerProblem {
    PlayerProblem::new(
        ProblemKind::UnsupportedTransport,
        format!("the server chose the {transport:?} transport, which this client does not support"),
        false,
    )
}

/// Absent means an older server, which only ever had WebRTC.
fn transport_is_webrtc(transport: Option<&str>) -> bool {
    transport.is_none_or(|transport| transport == "webrtc")
}

fn project_session(session: crate::control::Session) -> SessionRecord {
    let lifecycle = SessionLifecycle::from_wire(&session);
    let end_reason = match &lifecycle {
        Some(lifecycle) => lifecycle.end_reason,
        None => legacy_lifecycle::end_reason(&session),
    };
    let launch = record_launch(&session, lifecycle);
    let state = match session.state {
        ApiSessionState::Pending => ServerSessionState::Pending,
        ApiSessionState::Assigned => ServerSessionState::Assigned,
        ApiSessionState::Starting => ServerSessionState::Starting,
        ApiSessionState::Running => ServerSessionState::Running,
        ApiSessionState::Stopping => ServerSessionState::Stopping,
        ApiSessionState::Stopped => ServerSessionState::Stopped,
        ApiSessionState::Failed => ServerSessionState::Failed,
        ApiSessionState::Unknown(other) => ServerSessionState::Unknown(other),
    };
    // An unmodelled codec is reported as "no codec known", never as a wrong one.
    let codec = session.stream.codec.and_then(|codec| match codec {
        ApiCodec::H264 => Some(PlayerCodec::H264),
        ApiCodec::H265 => Some(PlayerCodec::H265),
        ApiCodec::Av1 => Some(PlayerCodec::Av1),
        ApiCodec::Unknown(_) => None,
    });
    // Amendment 84: the render size is a pair; half of one, or a non-positive side, is unknown.
    let render_size = session
        .stream
        .render_width
        .zip(session.stream.render_height)
        .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
        .filter(|&(w, h)| w > 0 && h > 0);
    SessionRecord {
        stream_profile_id: session.stream_profile_id,
        id: session.id,
        app_id: session.app_id,
        state,
        state_detail: session.state_detail,
        stream: StreamDescription {
            width: u32::try_from(session.stream.width).unwrap_or_default(),
            height: u32::try_from(session.stream.height).unwrap_or_default(),
            fps: u32::try_from(session.stream.fps).unwrap_or_default(),
            bitrate_kbps: u32::try_from(session.stream.bitrate_kbps).unwrap_or_default(),
            codec,
            microphone_granted: session.stream.mic.unwrap_or(false),
            rungs: session
                .stream
                .rungs
                .iter()
                .filter_map(|pair| {
                    let [width, height] = *pair;
                    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
                })
                .collect(),
            external_resize_supported: session.stream.external_resize_supported,
            external_width: session
                .stream
                .external_width
                .and_then(|w| u32::try_from(w).ok()),
            external_height: session
                .stream
                .external_height
                .and_then(|h| u32::try_from(h).ok()),
            external_owner: session.stream.external_owner.map(ExternalOwner::from),
            render_width: render_size.map(|(width, _)| width),
            render_height: render_size.map(|(_, height)| height),
            ui_scale: session.stream.ui_scale.and_then(UiScale::from_f64),
            playout0_ms: session
                .stream
                .playout0_ms
                .and_then(|ms| u32::try_from(ms).ok()),
        },
        started_at_unix_ms: session.started_at.map(|at| at.timestamp_millis()),
        host_id: session.host_id,
        end_reason,
        error_message: session.error_message,
        transport: session.transport.map(|transport| match transport {
            ApiTransport::Webrtc => "webrtc".to_string(),
            ApiTransport::Webtransport => "webtransport".to_string(),
            ApiTransport::Unknown(other) => other,
        }),
        launch,
    }
}

/// The record's launch fields (U7). The app boots while `launch_phase` is `booting`; an older
/// server says so in `app_launch_state` and `state_detail` (`legacy_lifecycle::app_booting`). The
/// shader figure counts only while booting, as the web client reads it (`launchProgress.ts`).
fn record_launch(
    session: &crate::control::Session,
    lifecycle: Option<SessionLifecycle>,
) -> RecordLaunch {
    use crate::api::generated::LaunchProgressStep;
    let app_booting = match &lifecycle {
        Some(lifecycle) => lifecycle.app_booting(),
        None => legacy_lifecycle::app_booting(session),
    };
    let shader_percent = session
        .launch_progress
        .as_ref()
        .filter(|progress| app_booting && progress.step == LaunchProgressStep::Shaders)
        .map(|progress| u8::try_from(progress.percent.clamp(0, 100)).unwrap_or(0));
    RecordLaunch {
        app_booting,
        shader_percent,
        failure_code: session
            .failure_code
            .clone()
            .filter(|code| !code.trim().is_empty()),
        app_log_tail: session
            .app_log_tail
            .clone()
            .filter(|tail| !tail.trim().is_empty()),
        lifecycle,
    }
}

fn project_signaling(coords: SignalingCoords) -> SignalingCoordinates {
    SignalingCoordinates {
        url: coords.url,
        token: coords.token,
        ice_servers: coords
            .ice_servers
            .into_iter()
            .map(|server| IceServerConfig {
                urls: server.urls,
                username: server.username,
                credential: server.credential,
            })
            .collect(),
    }
}

fn project_health(class: ClientHealth) -> StatsRequestSamplesItemClientHealth {
    match class {
        ClientHealth::Smooth => StatsRequestSamplesItemClientHealth::Smooth,
        ClientHealth::DecodeDegrading => StatsRequestSamplesItemClientHealth::DecodeDegrading,
        ClientHealth::PresentationDegrading => {
            StatsRequestSamplesItemClientHealth::PresentationDegrading
        }
        ClientHealth::BackgroundedOrHidden => {
            StatsRequestSamplesItemClientHealth::BackgroundedOrHidden
        }
        ClientHealth::ClientUnsupported => StatsRequestSamplesItemClientHealth::ClientUnsupported,
    }
}

/// Rewrite a `home_in_use` whose closing-wait ended (45 s elapsed, or the launch watchdog fired):
/// the session it names is the one that was closing, probably gone by now, so the problem must not
/// offer "go to your running session" for it.
fn drop_closed_holder(error: &mut ControlFailure) {
    if let ControlFailure::SessionInUse {
        session_id,
        message,
        ..
    } = error
    {
        *session_id = None;
        message.push_str(" Your previous session was still closing; try again in a moment.");
    }
}

/// The production adapter's mapping, exposed so a scripted control plane can produce exactly what
/// a given HTTP status and error body would.
impl From<ApiError> for ControlFailure {
    fn from(error: ApiError) -> Self {
        map_api_error(error)
    }
}

impl ControlFailure {
    /// What a refused `POST /v1/sessions/{id}/signaling-token` means. As [`From<ApiError>`], but
    /// for one answer: on this route **any** `409` is the session having ended or ending, whatever
    /// its code. The contract names `session_not_reconnectable`; every released control plane
    /// answers `conflict`. Read by its code alone, that verdict was never seen: the mint was
    /// retried until a budget ran out and the session then failed, instead of ending at once
    /// with the server's reason.
    ///
    /// It also settles which refusals of the mint a re-attach retries (`retryable`): a network
    /// error, an answer that is empty or cannot be read, any `5xx` and a `429`. A `404` and any
    /// other `4xx` are not.
    ///
    /// Only this route. A launch's `409` is `home_in_use` or another conflict with a meaning of
    /// its own, and stays what [`From<ApiError>`] makes of it.
    pub fn from_signaling_mint(error: ApiError) -> Self {
        let message = error.to_string();
        let cause = error.cause();
        match error {
            ApiError::Conflict { .. } => ControlFailure::SessionNotReconnectable,
            // An empty answer, or one that cannot be read, is a control plane mid-restart or a
            // proxy in front of it, like a network error: waited out.
            ApiError::Decode(_) => ControlFailure::Other {
                message,
                retryable: true,
                retry_after_secs: None,
                cause,
            },
            // A status the client has no name for: a `5xx` is waited out, anything else (a
            // `4xx` such as `405` or `422`) is a refusal no wait changes.
            ApiError::Server { status, .. } if !(500..600).contains(&status) => {
                ControlFailure::Other {
                    message,
                    retryable: false,
                    retry_after_secs: None,
                    cause,
                }
            }
            other => map_api_error(other),
        }
    }
}

/// A failed request's status for a log line: the HTTP status (and the server's error code) or the
/// kind of local failure. Never the transport's text, which can name the server.
fn api_error_status(error: &ApiError) -> String {
    match error {
        ApiError::NotAuthenticated => "not signed in".to_owned(),
        ApiError::Unauthorized => "401".to_owned(),
        ApiError::Forbidden | ApiError::HttpsRequired { .. } => "403".to_owned(),
        ApiError::NotFound => "404".to_owned(),
        ApiError::Validation(_) => "400 validation_failed".to_owned(),
        ApiError::RateLimited { .. } => "429 rate_limited".to_owned(),
        ApiError::Conflict { details } => {
            format!("409 {}", details.code.as_deref().unwrap_or("conflict"))
        }
        ApiError::ClientTooOld { .. } => "426 client_too_old".to_owned(),
        ApiError::Launch { error, .. } => format!("launch refusal: {error}"),
        ApiError::Server { status, details } => match details.code.as_deref() {
            Some(code) => format!("{status} {code}"),
            None => status.to_string(),
        },
        ApiError::Transport(_) => "transport failure".to_owned(),
        ApiError::Decode(_) => "undecodable answer".to_owned(),
        ApiError::InvalidCredentials => "401 invalid_credentials".to_owned(),
    }
}

fn map_api_error(error: ApiError) -> ControlFailure {
    let retry_after_secs = error.retry_after_secs();
    let message = error.to_string();
    let cause = error.cause();
    match error {
        ApiError::Unauthorized | ApiError::NotAuthenticated => ControlFailure::Authentication,
        ApiError::HttpsRequired { message } => ControlFailure::HttpsRequired { message },
        // The server does not have this session. For a release that is success, not an error —
        // see `ControlFailure::is_session_gone`.
        ApiError::NotFound => ControlFailure::SessionGone,
        ApiError::ClientTooOld {
            min_client_version,
            latest_client_version,
        } => ControlFailure::Incompatible {
            message,
            // The error type substitutes a placeholder when a server omits the floor; a typed
            // version field must not carry a non-version string to a shell.
            min_client_version: (min_client_version != crate::control::MIN_VERSION_UNKNOWN)
                .then_some(min_client_version),
            latest_client_version,
        },
        ApiError::Launch {
            error: LaunchError::SessionQuotaExceeded,
            ..
        } => ControlFailure::QuotaExceeded,
        ApiError::Launch {
            error:
                launch_error @ (LaunchError::NoHostAvailable
                | LaunchError::CapacityExhausted
                | LaunchError::HostNotReady),
            reason,
            message: server_message,
            ..
        } => ControlFailure::NoHost {
            retry_after_secs,
            refusal: match launch_error {
                LaunchError::CapacityExhausted => {
                    LaunchRefusal::from_capacity_reason(reason.as_deref())
                }
                LaunchError::HostNotReady => LaunchRefusal::HostNotReady,
                _ => LaunchRefusal::from_no_host_reason(reason.as_deref()),
            },
            message: server_message,
        },
        // `home_in_use` is the one conflict with an affordance behind it: the server names the
        // session that holds the home, so the shell can offer to go there instead of dead-ending.
        ApiError::Conflict { ref details } if details.code.as_deref() == Some("home_in_use") => {
            ControlFailure::SessionInUse {
                session_id: details.session_id,
                message: details
                    .message
                    .clone()
                    .unwrap_or_else(|| "another session is already running".to_string()),
                reason: HomeInUseReason::from_wire(details.reason.as_deref()),
            }
        }
        ApiError::Conflict { ref details }
            if details.code.as_deref() == Some("session_not_reconnectable") =>
        {
            ControlFailure::SessionNotReconnectable
        }
        ApiError::RateLimited { .. } | ApiError::Transport(_) | ApiError::Server { .. } => {
            ControlFailure::Other {
                message,
                retryable: true,
                retry_after_secs,
                cause,
            }
        }
        _ => ControlFailure::Other {
            message,
            retryable: false,
            retry_after_secs,
            cause,
        },
    }
}

/// Compare stable numeric semver cores without making pre-release spelling part of compatibility
/// policy.
///
/// Returns `None` when either version is not a plain `MAJOR.MINOR.PATCH` core — an unparsable
/// server advisory must never hard-gate an otherwise usable client, so every caller treats `None`
/// as "no opinion" rather than as "older".
pub fn version_is_older(current: &str, minimum: &str) -> Option<bool> {
    fn core(version: &str) -> Option<[u64; 3]> {
        let version = version.strip_prefix('v').unwrap_or(version);
        let numeric = version.split(['-', '+']).next()?;
        let mut parts = numeric.split('.');
        let parsed = [
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ];
        parts.next().is_none().then_some(parsed)
    }
    Some(core(current)? < core(minimum)?)
}

#[cfg(test)]
mod launch_refusal_mapping_tests {
    use super::*;
    use crate::control::ErrorDetails;

    fn launch_error(
        error: LaunchError,
        reason: Option<&str>,
        retry_after_secs: Option<u64>,
    ) -> ApiError {
        ApiError::Launch {
            error,
            retry_after_secs,
            reason: reason.map(str::to_string),
            message: Some("server words".into()),
        }
    }

    fn refusal(failure: ControlFailure) -> (LaunchRefusal, Option<u64>, String) {
        match failure {
            ControlFailure::NoHost {
                refusal,
                retry_after_secs,
                ..
            } => {
                let text = ControlFailure::NoHost {
                    refusal,
                    retry_after_secs,
                    message: Some("server words".into()),
                }
                .to_string();
                (refusal, retry_after_secs, text)
            }
            other => panic!("expected NoHost, got {other:?}"),
        }
    }

    #[test]
    fn each_503_code_and_reason_maps_to_its_refusal() {
        for (error, reason, expected) in [
            (
                LaunchError::NoHostAvailable,
                None,
                LaunchRefusal::NoHostAvailable,
            ),
            (
                LaunchError::NoHostAvailable,
                Some("compat_tool_missing"),
                LaunchRefusal::CompatToolMissing,
            ),
            (
                LaunchError::NoHostAvailable,
                Some("home_host_unavailable"),
                LaunchRefusal::HomeHostUnavailable,
            ),
            // `reason` is an open string: an unknown value reads as absent.
            (
                LaunchError::NoHostAvailable,
                Some("brand_new_reason"),
                LaunchRefusal::NoHostAvailable,
            ),
            (
                LaunchError::CapacityExhausted,
                None,
                LaunchRefusal::CapacityExhausted,
            ),
            (
                LaunchError::CapacityExhausted,
                Some("steam_restarting"),
                LaunchRefusal::SteamRestarting,
            ),
            (LaunchError::HostNotReady, None, LaunchRefusal::HostNotReady),
        ] {
            let (got, retry_after, text) =
                refusal(map_api_error(launch_error(error.clone(), reason, Some(2))));
            assert_eq!(got, expected, "{error:?} / {reason:?}");
            assert_eq!(retry_after, Some(2));
            assert_eq!(
                text, "server words",
                "the server's message is what is shown"
            );
        }
    }

    #[test]
    fn home_in_use_keeps_the_server_message_session_and_reason() {
        let holder = Uuid::from_u128(9);
        let conflict = |reason: Option<&str>| ApiError::Conflict {
            details: Box::new(ErrorDetails {
                code: Some("home_in_use".into()),
                message: Some("close Steam on your desktop first".into()),
                reason: reason.map(str::to_string),
                session_id: Some(holder),
                ..ErrorDetails::default()
            }),
        };
        for (wire, expected) in [
            (None, None),
            (
                Some("steam_library_open_in_desktop"),
                Some(HomeInUseReason::SteamLibraryOpenInDesktop),
            ),
            (
                Some("steam_game_running"),
                Some(HomeInUseReason::SteamGameRunning),
            ),
            (Some("brand_new_reason"), None),
        ] {
            assert_eq!(
                map_api_error(conflict(wire)),
                ControlFailure::SessionInUse {
                    session_id: Some(holder),
                    message: "close Steam on your desktop first".into(),
                    reason: expected,
                }
            );
        }
    }
}

#[cfg(test)]
mod wire_projection_tests {
    use super::*;

    /// A minimal `Session` fixture, mirroring the synthetic (non-real) shapes used elsewhere in
    /// this crate's tests. No token/id is a real credential or a real server's data.
    fn session_stream_json() -> serde_json::Value {
        serde_json::json!({
            "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000,
            "h264_profile": "main", "codec": "h264",
            "rungs": [[1280, 720], [1920, 1080]],
            "external_resize_supported": true,
            "external_width": 1920, "external_height": 1080,
            "external_owner": "auto",
            "render_width": 2560, "render_height": 1440, "ui_scale": 1.5
        })
    }

    // --- ControlClient-level transport projection (ACC-41) -------------------------------

    struct ScriptedHttp(crate::sync::Mutex<Vec<crate::control::HttpResponse>>);

    impl HttpTransport for ScriptedHttp {
        fn execute(
            &self,
            _request: crate::control::HttpRequest,
        ) -> Result<crate::control::HttpResponse, ApiError> {
            let mut queue = self.0.lock().unwrap();
            assert!(!queue.is_empty(), "no scripted response left");
            Ok(queue.remove(0))
        }
        fn exchange(
            &self,
            request: crate::control::HttpRequest,
        ) -> crate::control::exchange::Exchange {
            crate::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    fn launch_through_control_client(transport: Option<&str>, with_options: bool) -> LaunchResult {
        let mut session = serde_json::json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "user_id": "22222222-2222-2222-2222-222222222222",
            "app_id": "33333333-3333-3333-3333-333333333333",
            "host_id": "44444444-4444-4444-4444-444444444444",
            "state": "assigned", "state_detail": null, "error_message": null,
            "kind": "play", "launch_progress": null, "shared_home_app_id": null,
            "profile_id": "1080p60",
            "stream": session_stream_json(),
            "created_at": "2026-06-01T00:00:00Z", "started_at": null, "ended_at": null
        });
        if let Some(transport) = transport {
            session["transport"] = transport.into();
        }
        let mut body = serde_json::json!({
            "session": session,
            "signaling": {
                "url": "wss://cp/v1/signal", "token": "sig",
                "expires_at": "2026-06-01T12:01:00Z"
            }
        });
        if with_options {
            body["transport_options"] = serde_json::json!({
                "webtransport": {
                    "url": "https://192.0.2.10:4433/wt", "token": "wt",
                    "expires_at": "2026-06-01T12:01:00Z", "cert_hashes": []
                }
            });
        }
        let response = crate::control::HttpResponse::new(201, serde_json::to_vec(&body).unwrap());
        let mut client = ControlClient::new(
            ScriptedHttp(crate::sync::Mutex::new(vec![response])),
            crate::control::ClientConfig::new(),
            crate::control::CredentialTransport::from_base_url("https://quasar.test"),
        );
        client.restore_token("tok", None);
        let intent = LaunchIntent {
            manual_dimensions: None,
            codec: None,
            app_id: Uuid::from_u128(0x33333333_3333_3333_3333_333333333333),
            profile_id: None,
            microphone: false,
            pyrowave: false,
        };
        ControlPlane::launch(&mut client, &intent, &CancellationToken::default())
            .expect("the launch decodes")
    }

    /// The library's organising facts reach `LibraryItem`: genres, when the app was added, the
    /// provider it came through and the tile it was derived from (U4: grouping, the genre filter,
    /// "Recently added").
    #[test]
    fn the_library_carries_genres_dates_and_sources() {
        let app = |id: &str, extra: serde_json::Value| {
            let mut app = serde_json::json!({
                "id": id, "name": "Rally Forever", "description": "", "cover_url": null,
                "hero_url": null, "kind": "game", "parent_app_id": null,
                "external_source": "", "external_id": "", "favourite": false,
                "default_width": 1920, "default_height": 1080, "default_fps": 60,
                "default_bitrate_kbps": 15000, "default_profile_id": null,
                "profile_policy": "inherit", "enabled": true
            });
            if let (Some(app), Some(extra)) = (app.as_object_mut(), extra.as_object()) {
                app.extend(extra.clone());
            }
            app
        };
        let parent = "33333333-3333-3333-3333-333333333333";
        let body = serde_json::json!({
            "items": [
                app(parent, serde_json::json!({})),
                app("44444444-4444-4444-4444-444444444444", serde_json::json!({
                    "genres": ["Racing", "Sports"],
                    "added_at": "2026-03-01T09:00:00Z",
                    "external_source": "steam",
                    "parent_app_id": parent,
                    "developer": "Gravel Works",
                    "publisher": "Gravel Works",
                    "release_date": "12 Apr, 2023",
                    "controller_support": "full",
                    "profile_policy": "force",
                    "default_profile_id": "balanced-1080p60"
                })),
            ],
            "next_cursor": null
        });
        let response = crate::control::HttpResponse::new(200, serde_json::to_vec(&body).unwrap());
        let mut client = ControlClient::new(
            ScriptedHttp(crate::sync::Mutex::new(vec![response])),
            crate::control::ClientConfig::new(),
            crate::control::CredentialTransport::from_base_url("https://quasar.test"),
        );
        client.restore_token("tok", None);
        let items = ControlPlane::load_library(&mut client).expect("the library decodes");
        assert!(items[0].genres.is_empty());
        assert_eq!(items[0].added_at_unix_ms, None);
        assert_eq!(items[0].external_source, "");
        assert_eq!(items[0].parent_app_id, None);
        assert_eq!(
            items[0].details,
            AppDetails::default(),
            "nothing known, no pin"
        );
        assert_eq!(
            items[1].details,
            AppDetails {
                developer: Some("Gravel Works".into()),
                publisher: Some("Gravel Works".into()),
                release_date: Some("12 Apr, 2023".into()),
                controller_support: Some("full".into()),
                profile_pin: Some("balanced-1080p60".into()),
                profile_forced: true,
            }
        );
        assert_eq!(items[1].genres, ["Racing", "Sports"]);
        assert_eq!(items[1].added_at_unix_ms, Some(1_772_355_600_000));
        assert_eq!(items[1].external_source, "steam");
        assert_eq!(
            items[1].parent_app_id,
            Some(Uuid::from_u128(0x33333333_3333_3333_3333_333333333333))
        );
    }

    #[test]
    fn transport_options_without_a_session_transport_read_as_webtransport() {
        let launched = launch_through_control_client(None, true);
        assert_eq!(launched.session.transport.as_deref(), Some("webtransport"));
        assert!(!transport_is_webrtc(launched.session.transport.as_deref()));
    }

    #[test]
    fn webrtc_with_transport_options_is_contradictory_and_refused() {
        let launched = launch_through_control_client(Some("webrtc"), true);
        assert!(!transport_is_webrtc(launched.session.transport.as_deref()));
    }

    #[test]
    fn webrtc_without_options_and_an_absent_transport_are_fine() {
        let webrtc = launch_through_control_client(Some("webrtc"), false);
        assert_eq!(webrtc.session.transport.as_deref(), Some("webrtc"));
        assert!(transport_is_webrtc(webrtc.session.transport.as_deref()));
        let absent = launch_through_control_client(None, false);
        assert_eq!(absent.session.transport, None);
        assert!(transport_is_webrtc(absent.session.transport.as_deref()));
    }

    /// The browser build asks for WebRTC unless its developer switch claims WebTransport, so a
    /// `webtransport` profile or instance default plans WebRTC for it (the owner's install, where
    /// /play was handed a WebTransport session it could not play). A native build sends none.
    #[test]
    fn the_browser_build_asks_for_the_transport_it_plays() {
        use crate::api::TransportPreference;
        assert_eq!(
            launch_transport(true, false),
            Some(TransportPreference::Webrtc)
        );
        assert_eq!(
            launch_transport(true, true),
            Some(TransportPreference::Webtransport)
        );
        assert_eq!(launch_transport(false, false), None);
        assert_eq!(launch_transport(false, true), None);
        let body = serde_json::to_value(TransportPreference::Webrtc).unwrap();
        assert_eq!(body, serde_json::json!("webrtc"));
    }

    /// The browser build re-posts its report before every launch: the web app shares its device
    /// row and posts its own whenever it loads. A native build re-posts only a stale one.
    #[test]
    fn the_capability_report_is_reposted_before_a_launch_when_due() {
        let window = CAPABILITY_REPORT_MAX_AGE_MS;
        assert!(capability_report_due(Some(1_000), 1_001, true));
        assert!(!capability_report_due(Some(1_000), 1_000 + window, false));
        assert!(capability_report_due(Some(1_000), 1_001 + window, false));
        assert!(capability_report_due(None, 0, false));
    }

    #[test]
    fn project_session_reads_the_end_reason_from_the_wire_fields() {
        let project = |stop_reason: Option<&str>, launch_state: Option<&str>| {
            let mut json = serde_json::json!({
                "id": "11111111-1111-1111-1111-111111111111",
                "user_id": "22222222-2222-2222-2222-222222222222",
                "app_id": "33333333-3333-3333-3333-333333333333",
                "host_id": null,
                "state": "stopped", "state_detail": "game exited",
                "error_message": "prose from the server",
                "kind": "play", "launch_progress": null, "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": session_stream_json(),
                "created_at": "2026-06-01T00:00:00Z", "started_at": null,
                "ended_at": null,
                "stop_reason": stop_reason,
            });
            if let Some(state) = launch_state {
                json["app_launch_state"] = serde_json::json!(state);
            }
            let session: crate::control::Session = serde_json::from_value(json).unwrap();
            project_session(session)
        };
        let end = |s, l| project(s, l).end_reason;
        assert_eq!(
            end(None, Some("game_exited")),
            Some(SessionEndReason::GameExited)
        );
        assert_eq!(
            end(Some("entitlement_revoked"), None),
            Some(SessionEndReason::EntitlementRevoked)
        );
        // Both present: the revoked entitlement says why the user lost the session.
        assert_eq!(
            end(Some("entitlement_revoked"), Some("game_exited")),
            Some(SessionEndReason::EntitlementRevoked)
        );
        // Unknown values of either field read as absent.
        assert_eq!(end(Some("brand_new"), Some("brand_new")), None);
        assert_eq!(end(None, Some("game_running")), None);
        assert_eq!(end(None, None), None);
        assert_eq!(
            project(None, None).error_message.as_deref(),
            Some("prose from the server")
        );
    }

    #[test]
    fn project_session_reads_the_loader_fields_as_the_web_client_does() {
        let project = |state: &str, detail: Option<&str>, launch_state: Option<&str>| {
            let mut json = serde_json::json!({
                "id": "11111111-1111-1111-1111-111111111111",
                "user_id": "22222222-2222-2222-2222-222222222222",
                "app_id": "33333333-3333-3333-3333-333333333333",
                "host_id": null,
                "state": state, "state_detail": detail,
                "error_message": null,
                "kind": "play",
                "launch_progress": {"step": "shaders", "percent": 42},
                "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": session_stream_json(),
                "created_at": "2026-06-01T00:00:00Z", "started_at": null,
                "ended_at": null,
                "failure_code": "app_never_presented",
                "app_log_tail": "a\nb",
            });
            if let Some(launch_state) = launch_state {
                json["app_launch_state"] = serde_json::json!(launch_state);
            }
            let session: crate::control::Session = serde_json::from_value(json).unwrap();
            project_session(session).launch
        };
        let booting = project("running", Some("app booting"), None);
        assert!(booting.app_booting);
        assert_eq!(booting.shader_percent, Some(42));
        assert!(project("running", None, Some("starting")).app_booting);
        // Not booting: the figure is not shown, whatever the record carries.
        let presented = project("running", Some("app presented"), Some("game_running"));
        assert!(!presented.app_booting);
        assert_eq!(presented.shader_percent, None);
        assert_eq!(
            presented.failure_code.as_deref(),
            Some("app_never_presented")
        );
        assert_eq!(presented.app_log_tail.as_deref(), Some("a\nb"));
    }

    #[test]
    fn project_session_carries_the_rung_table_and_external_resize_verdict() {
        let session_json = serde_json::json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "user_id": "22222222-2222-2222-2222-222222222222",
            "app_id": "33333333-3333-3333-3333-333333333333",
            "host_id": "44444444-4444-4444-4444-444444444444",
            "state": "running", "state_detail": null, "error_message": null,
            "kind": "play", "launch_progress": null, "shared_home_app_id": null,
            "profile_id": "1080p60",
            "stream": session_stream_json(),
            "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
            "ended_at": null
        });
        let session: crate::control::Session = serde_json::from_value(session_json).unwrap();
        let record = project_session(session);

        assert_eq!(record.stream.rungs, vec![(1280, 720), (1920, 1080)]);
        assert_eq!(record.stream.external_resize_supported, Some(true));
        assert_eq!(record.stream.external_width, Some(1920));
        assert_eq!(record.stream.external_height, Some(1080));
        assert_eq!(record.stream.external_owner, Some(ExternalOwner::Auto));
        // Amendment 84: the live render size and UI scale the control plane caches.
        assert_eq!(record.stream.render_width, Some(2560));
        assert_eq!(record.stream.render_height, Some(1440));
        assert_eq!(record.stream.ui_scale.map(UiScale::get), Some(1.5));
    }

    #[test]
    fn project_session_carries_playout0_ms_when_non_negative() {
        let with_playout0 = |playout0: Option<i64>| {
            let mut stream = session_stream_json();
            if let Some(ms) = playout0 {
                stream["playout0_ms"] = serde_json::json!(ms);
            }
            let session_json = serde_json::json!({
                "id": "11111111-1111-1111-1111-111111111111",
                "user_id": "22222222-2222-2222-2222-222222222222",
                "app_id": "33333333-3333-3333-3333-333333333333",
                "host_id": "44444444-4444-4444-4444-444444444444",
                "state": "running", "state_detail": null, "error_message": null,
                "kind": "play", "launch_progress": null, "shared_home_app_id": null,
                "profile_id": "1080p60",
                "stream": stream,
                "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
                "ended_at": null
            });
            let session: crate::control::Session = serde_json::from_value(session_json).unwrap();
            project_session(session).stream.playout0_ms
        };
        assert_eq!(with_playout0(Some(50)), Some(50));
        assert_eq!(with_playout0(Some(0)), Some(0));
        assert_eq!(with_playout0(None), None);
        assert_eq!(with_playout0(Some(-5)), None);
    }

    #[test]
    fn advertised_stream_never_carries_a_rung_table() {
        // An app's pre-launch advertisement has no running session behind it, so there is no
        // rung table or external-resize verdict to report — only a running session's own
        // `stream` carries those (session-display-stream amendment).
        let app_json = serde_json::json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "name": "Foo", "description": "d", "cover_url": null, "hero_url": null,
            "kind": "game", "parent_app_id": null, "external_source": "", "external_id": "",
            "favourite": false, "default_width": 1920, "default_height": 1080,
            "default_fps": 60, "default_bitrate_kbps": 15000, "default_profile_id": null,
            "profile_policy": "inherit", "enabled": true
        });
        let item: crate::api::AppListItem = serde_json::from_value(app_json).unwrap();
        let stream = advertised_stream(&item);
        assert!(stream.rungs.is_empty());
        assert_eq!(stream.external_resize_supported, None);
        assert_eq!(stream.external_owner, None);
    }

    #[test]
    fn profile_projection_hides_unrecognized_codec_rungs_and_empty_profiles() {
        // ACC-35 / P06-009: a `pyrowave` rung decodes as `Unknown` and must not become an option.
        let rung = |codec: &str, position: u64| {
            serde_json::json!({
                "id": format!("r-{codec}"), "display_name": "r", "codec": codec,
                "width": 1920, "height": 1080, "fps": 60, "h264_profile": "main",
                "nominal_bitrate_kbps": 15000, "min_offer_bandwidth_kbps": 1000,
                "recommended_offer_bandwidth_kbps": 15000, "headroom_factor": 1.2,
                "abr_floor_kbps": 5000, "max_startup_rtt_ms": 200, "min_decode_height": 720,
                "high_refresh_display": "none", "hardware_encoder_required": false,
                "browser_client": "recommended", "playout0_ms": 100, "visibility": "user",
                "position": position, "eligibility": "eligible", "reasons": []
            })
        };
        let profile =
            |id: &str, rungs: Vec<serde_json::Value>| -> crate::api::LaunchProfileEvaluation {
                serde_json::from_value(serde_json::json!({
                    "id": id, "display_name": id, "description": "",
                    "nominal": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000 },
                    "eligibility": "eligible", "reasons": [], "rungs": rungs
                }))
                .unwrap()
            };

        let only_pyrowave = profile("ultra", vec![rung("pyrowave", 1)]);
        assert!(project_profile(only_pyrowave, "").is_none());

        let mixed = profile("mixed", vec![rung("pyrowave", 1), rung("h264", 2)]);
        let kept = project_profile(mixed, "mixed").expect("a recognized rung keeps the profile");
        assert!(kept.recommended);
        assert_eq!(kept.rungs.len(), 1);
        assert_eq!(kept.rungs[0].codec, Some(PlayerCodec::H264));

        let rungless = profile("legacy", vec![]);
        assert!(project_profile(rungless, "").is_some());
    }

    fn rung_json(codec: &str, position: u64, eligibility: &str) -> serde_json::Value {
        serde_json::json!({
            "id": format!("r-{codec}-{position}"), "display_name": "r", "codec": codec,
            "width": 1920, "height": 1080, "fps": 60, "h264_profile": "main",
            "nominal_bitrate_kbps": 15000, "min_offer_bandwidth_kbps": 1000,
            "recommended_offer_bandwidth_kbps": 15000, "headroom_factor": 1.2,
            "abr_floor_kbps": 5000, "max_startup_rtt_ms": 200, "min_decode_height": 720,
            "high_refresh_display": "none", "hardware_encoder_required": false,
            "browser_client": "recommended", "playout0_ms": 100, "visibility": "user",
            "position": position, "eligibility": eligibility, "reasons": []
        })
    }

    fn profile_json(
        id: &str,
        height: u64,
        eligibility: &str,
        rungs: Vec<serde_json::Value>,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id, "display_name": id, "description": "",
            "nominal": { "width": height * 16 / 9, "height": height, "fps": 60,
                         "bitrate_kbps": 15000 },
            "eligibility": eligibility, "reasons": [], "rungs": rungs
        })
    }

    fn response_json(
        recommended: &str,
        profiles: Vec<serde_json::Value>,
    ) -> crate::api::ProfilesResponse {
        serde_json::from_value(serde_json::json!({
            "recommended_id": recommended, "confidence": "high", "notes": [],
            "profiles": profiles
        }))
        .unwrap()
    }

    fn recommended_ids(options: &[ProfileOption]) -> Vec<&str> {
        options
            .iter()
            .filter(|option| option.recommended)
            .map(|option| option.id.as_str())
            .collect()
    }

    #[test]
    fn dropping_the_recommended_profile_recommends_the_tallest_eligible_remaining() {
        let response = response_json(
            "ultra",
            vec![
                profile_json(
                    "ultra",
                    2160,
                    "eligible",
                    vec![rung_json("pyrowave", 1, "eligible")],
                ),
                profile_json(
                    "p720",
                    720,
                    "eligible",
                    vec![rung_json("h264", 1, "eligible")],
                ),
                profile_json(
                    "p1080",
                    1080,
                    "eligible",
                    vec![rung_json("h264", 1, "eligible")],
                ),
                profile_json(
                    "p1440",
                    1440,
                    "ineligible",
                    vec![rung_json("h264", 1, "ineligible")],
                ),
            ],
        );
        let options = project_profiles(response);
        let ids: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
        assert_eq!(ids, ["p720", "p1080", "p1440"]);
        assert_eq!(recommended_ids(&options), ["p1080"]);
    }

    #[test]
    fn a_surviving_recommendation_is_kept_and_none_is_invented_without_an_eligible_profile() {
        let kept = project_profiles(response_json(
            "p720",
            vec![
                profile_json(
                    "p720",
                    720,
                    "eligible",
                    vec![rung_json("h264", 1, "eligible")],
                ),
                profile_json(
                    "p1080",
                    1080,
                    "eligible",
                    vec![rung_json("h264", 1, "eligible")],
                ),
            ],
        ));
        assert_eq!(recommended_ids(&kept), ["p720"]);

        let none = project_profiles(response_json(
            "ultra",
            vec![
                profile_json(
                    "ultra",
                    2160,
                    "eligible",
                    vec![rung_json("pyrowave", 1, "eligible")],
                ),
                profile_json(
                    "p1080",
                    1080,
                    "ineligible",
                    vec![rung_json("h264", 1, "ineligible")],
                ),
            ],
        ));
        assert!(recommended_ids(&none).is_empty());
    }

    #[test]
    fn mixed_profile_eligibility_comes_from_the_surviving_rungs() {
        // The server rated the profile by its (dropped) pyrowave top rung: `risky`, because a
        // lower rung is eligible (control-api.md, "eligible if ANY rung is").
        let response = response_json(
            "mixed",
            vec![profile_json(
                "mixed",
                1080,
                "risky",
                vec![
                    rung_json("pyrowave", 1, "ineligible"),
                    rung_json("h264", 2, "eligible"),
                ],
            )],
        );
        let options = project_profiles(response);
        assert!(options[0].eligible);
        assert_eq!(options[0].rungs.len(), 1);

        // `ineligible` means no rung is, and the server refuses a launch naming it with
        // `409 profile_ineligible`; a dropped rung does not make the survivors outvote that.
        let refused = project_profiles(response_json(
            "mixed",
            vec![profile_json(
                "mixed",
                1080,
                "ineligible",
                vec![
                    rung_json("pyrowave", 1, "ineligible"),
                    rung_json("h264", 2, "eligible"),
                ],
            )],
        ));
        assert!(!refused[0].eligible);
        assert!(!refused[0].risky);

        // With nothing dropped the server's verdict stands.
        let untouched = project_profiles(response_json(
            "plain",
            vec![profile_json(
                "plain",
                1080,
                "ineligible",
                vec![rung_json("h264", 1, "eligible")],
            )],
        ));
        assert!(!untouched[0].eligible);
    }

    #[test]
    fn a_risky_profile_verdict_is_kept_distinct_from_an_ineligible_one() {
        // ACC-141: a `risky` ladder is resolved against this device's decoders later, so the
        // projection must not flatten it into the same `false` an `ineligible` one gets.
        let ladder = || {
            vec![
                rung_json("av1", 1, "ineligible"),
                rung_json("hevc", 2, "eligible"),
                rung_json("h264", 3, "eligible"),
            ]
        };
        let options = project_profiles(response_json(
            "",
            vec![
                profile_json("risky", 1080, "risky", ladder()),
                profile_json("ineligible", 1440, "ineligible", ladder()),
                profile_json("eligible", 720, "eligible", ladder()),
            ],
        ));
        let by_id = |id: &str| options.iter().find(|option| option.id == id).unwrap();
        assert!(!by_id("risky").eligible, "not yet vouched for by a decoder");
        assert!(by_id("risky").risky);
        assert!(!by_id("ineligible").eligible);
        assert!(!by_id("ineligible").risky);
        assert!(by_id("eligible").eligible);
        assert!(!by_id("eligible").risky);

        // A dropped rung leaves the first survivor's verdict in charge. A clean survivor makes
        // the profile eligible outright; a refused one under a risky profile still defers to
        // the remaining rungs.
        let dropped = project_profiles(response_json(
            "",
            vec![
                profile_json(
                    "clean-first",
                    1080,
                    "risky",
                    vec![
                        rung_json("pyrowave", 1, "eligible"),
                        rung_json("h264", 2, "eligible"),
                    ],
                ),
                profile_json(
                    "refused-first",
                    1440,
                    "risky",
                    vec![
                        rung_json("pyrowave", 1, "eligible"),
                        rung_json("av1", 2, "ineligible"),
                        rung_json("h264", 3, "eligible"),
                    ],
                ),
            ],
        ));
        assert!(dropped[0].eligible && !dropped[0].risky);
        assert!(!dropped[1].eligible && dropped[1].risky);
    }

    #[test]
    fn a_risky_profile_is_offered_only_through_a_clean_rung_this_device_decodes() {
        let codecs = |h264, hevc, av1| crate::capability::CodecMap {
            h264,
            hevc,
            av1,
            vp9: false,
        };
        let rung = |position, codec, eligible, risky| ProfileRung {
            position,
            codec: Some(codec),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 8000,
            eligible,
            risky,
            reasons: vec![],
            reason_codes: vec![],
        };
        let profile = |eligible, risky, rungs| ProfileOption {
            id: "1080p60".into(),
            name: "1080p60".into(),
            eligible,
            risky,
            reasons: vec![],
            reason_codes: vec![],
            nominal: ProfileNominal::default(),
            recommended: false,
            rungs,
            pyrowave: None,
        };
        let av1_topped = || {
            vec![
                rung(1, PlayerCodec::Av1, false, false),
                rung(2, PlayerCodec::H265, true, false),
                rung(3, PlayerCodec::H264, true, false),
            ]
        };
        const TALL: [u32; 3] = [2160, 2160, 0];
        let resolved_within = |mut option: ProfileOption, decodable, heights| {
            resolve_profile_eligibility(std::slice::from_mut(&mut option), decodable, heights);
            option.eligible
        };
        let resolved = |option, decodable| resolved_within(option, decodable, TALL);
        let no_av1 = Some(codecs(true, true, false));

        // Decode height is per codec: a clean rung taller than its codec's bound does not count.
        assert!(
            resolved_within(profile(false, true, av1_topped()), no_av1, [1080, 720, 0]),
            "HEVC 1080p is too tall, H.264 1080p fits"
        );
        assert!(
            !resolved_within(profile(false, true, av1_topped()), no_av1, [720, 720, 0]),
            "no clean rung fits the decoder"
        );
        assert!(
            !resolved_within(profile(false, true, av1_topped()), no_av1, [0, 0, 0]),
            "no confirmed decode height"
        );

        assert!(resolved(profile(false, true, av1_topped()), no_av1));
        assert!(
            !resolved(profile(false, true, av1_topped()), None),
            "no decoder confirmed"
        );
        assert!(
            !resolved(
                profile(false, true, av1_topped()),
                Some(codecs(false, false, true))
            ),
            "the only decodable codec is the refused one"
        );
        assert!(
            !resolved(
                profile(
                    false,
                    true,
                    vec![
                        rung(1, PlayerCodec::H265, false, true),
                        rung(2, PlayerCodec::H264, false, true),
                    ]
                ),
                no_av1
            ),
            "risky rungs are not clean"
        );
        assert!(
            !resolved(profile(false, false, av1_topped()), no_av1),
            "server-ineligible stays unselectable"
        );
        assert!(
            resolved(profile(true, false, vec![]), None),
            "server-eligible is left alone"
        );

        // Re-resolving follows the device: losing HEVC and H.264 withdraws the offer again.
        let mut options = vec![profile(false, true, av1_topped())];
        resolve_profile_eligibility(&mut options, no_av1, TALL);
        assert!(options[0].eligible);
        resolve_profile_eligibility(&mut options, Some(codecs(false, false, true)), TALL);
        assert!(!options[0].eligible);
    }

    #[test]
    fn project_profile_rung_maps_eligibility_and_risky_distinctly() {
        let rung_json = serde_json::json!({
            "id": "1080p60-h264", "display_name": "1080p60", "codec": "h264",
            "width": 1920, "height": 1080, "fps": 60, "h264_profile": "main",
            "nominal_bitrate_kbps": 15000, "min_offer_bandwidth_kbps": 1000,
            "recommended_offer_bandwidth_kbps": 15000, "headroom_factor": 1.2,
            "abr_floor_kbps": 5000, "max_startup_rtt_ms": 200, "min_decode_height": 720,
            "high_refresh_display": "none", "hardware_encoder_required": false,
            "browser_client": "recommended", "playout0_ms": 100, "visibility": "user",
            "position": 1, "eligibility": "risky",
            "reasons": [{"code": "risky_network", "message": "network is marginal"}]
        });
        let rung: crate::api::ProfileEvaluation = serde_json::from_value(rung_json).unwrap();
        let projected = project_profile_rung(rung);
        assert_eq!(projected.position, 1);
        assert_eq!(projected.codec, Some(PlayerCodec::H264));
        assert_eq!(projected.width, 1920);
        assert!(!projected.eligible, "risky is not eligible");
        assert!(projected.risky);
        assert_eq!(projected.reasons, vec!["network is marginal".to_string()]);
    }

    #[test]
    fn stopping_with_idle_timeout_then_failed_without_end_reason_stops_without_a_problem() {
        use crate::media_candidate::{
            CandidateConfig, CandidateRuntime, NativeSurface, NoMediaEngine, SystemMeasurementClock,
        };

        let make_player = |ever_played: bool| {
            let control = ControlClient::new(
                ScriptedHttp(crate::sync::Mutex::new(Vec::new())),
                crate::control::ClientConfig::new(),
                crate::control::CredentialTransport::from_base_url("https://server.test"),
            );
            let runtime = CandidateRuntime {
                surface: NativeSurface::headless(1920, 1080),
                clock: Arc::new(SystemMeasurementClock::new()),
                config: CandidateConfig::default(),
            };
            let mut player = Player::new(Box::new(control), Box::new(NoMediaEngine), runtime);
            let session_id = Uuid::from_u128(1);
            let app_id = Uuid::from_u128(2);
            player.state.session = Some(ActiveSession {
                id: Some(session_id),
                app_id,
                phase: if ever_played {
                    PlaybackPhase::Playing
                } else {
                    PlaybackPhase::Connecting
                },
                server_state: Some(ServerSessionState::Running),
                stream: None,
                state_detail: None,
                reconnect_attempt: 0,
                next_attempt_at_ms: None,
                recovery: Default::default(),
                microphone: false,
                stream_health: StreamHealth::default(),
                background_media_active: false,
                audio_output: None,
                microphone_available: true,
                progress: LaunchProgress::default(),
                decoded_codec: None,
                transport_fallback: None,
                swap_target: None,
                started_at_unix_ms: None,
            });
            player.watchdog.ever_played = ever_played;
            player
        };
        let make_record =
            |state, end_reason, state_detail: Option<&str>, error_message: Option<&str>| {
                SessionRecord {
                    id: Uuid::from_u128(1),
                    app_id: Uuid::from_u128(2),
                    state,
                    state_detail: state_detail.map(str::to_owned),
                    stream: StreamDescription {
                        width: 1920,
                        height: 1080,
                        fps: 60,
                        bitrate_kbps: 15_000,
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
                    stream_profile_id: None,
                    started_at_unix_ms: None,
                    host_id: None,
                    end_reason,
                    error_message: error_message.map(str::to_owned),
                    transport: None,
                    launch: RecordLaunch::default(),
                }
            };

        // Played session: `stopping` carries `idle_timeout` ("tearing down"), then `failed`
        // arrives with only `error_message: "idle: transport lost"` (end_reason omitted).
        let mut player = make_player(true);
        player.apply_server_record(make_record(
            ServerSessionState::Stopping,
            Some(SessionEndReason::IdleTimeout),
            Some("tearing down"),
            None,
        ));
        assert_eq!(
            player.state.session.as_ref().map(|s| s.phase),
            Some(PlaybackPhase::Stopping)
        );
        assert_eq!(
            player.state.session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );

        player.apply_server_record(make_record(
            ServerSessionState::Failed,
            None,
            None,
            Some("idle: transport lost"),
        ));
        assert_eq!(
            player.state.session.as_ref().map(|s| s.phase),
            Some(PlaybackPhase::Stopped)
        );
        assert!(
            player.state.problem.is_none(),
            "unexpected problem: {:?}",
            player.state.problem
        );
        assert_eq!(
            player.state.session_end_reason,
            Some(SessionEndReason::IdleTimeout)
        );
        player.build_diagnostics();
        let bundle = player.diagnostics().expect("diagnostics bundle");
        assert!(
            bundle.json.contains(
                "server ended played session as failed (end_reason=IdleTimeout): no failure \
                 code, a message of 20 characters"
            ),
            "the end should be logged in diagnostics: {}",
            bundle.json
        );
        assert!(
            !bundle.json.contains("idle: transport lost"),
            "the server's own text: {}",
            bundle.json
        );

        // First writer wins: an earlier `stopping` with `host_draining` is not replaced by a
        // later `failed` carrying `idle_timeout`, so the `failed` stays a failure.
        let mut first_writer = make_player(true);
        first_writer.apply_server_record(make_record(
            ServerSessionState::Stopping,
            Some(SessionEndReason::HostDraining),
            Some("tearing down"),
            None,
        ));
        first_writer.apply_server_record(make_record(
            ServerSessionState::Failed,
            Some(SessionEndReason::IdleTimeout),
            None,
            Some("host drain fault"),
        ));
        assert_eq!(
            first_writer.state.session_end_reason,
            Some(SessionEndReason::HostDraining)
        );
        assert_eq!(
            first_writer.state.session.as_ref().map(|s| s.phase),
            Some(PlaybackPhase::Failed)
        );
        assert_eq!(
            first_writer.state.problem.as_ref().map(|p| &p.kind),
            Some(&ProblemKind::Control)
        );

        // Never-played session: `stopping` with `idle_timeout` then `failed` ("idle: transport
        // never established") stays a launch failure.
        let mut never_played = make_player(false);
        never_played.apply_server_record(make_record(
            ServerSessionState::Stopping,
            Some(SessionEndReason::IdleTimeout),
            Some("tearing down"),
            None,
        ));
        never_played.apply_server_record(make_record(
            ServerSessionState::Failed,
            Some(SessionEndReason::IdleTimeout),
            None,
            Some("idle: transport never established"),
        ));
        assert_eq!(
            never_played.state.session.as_ref().map(|s| s.phase),
            Some(PlaybackPhase::Failed)
        );
        let problem = never_played.state.problem.expect("failure card");
        assert_eq!(problem.kind, ProblemKind::Control);
        assert_eq!(problem.message, "idle: transport never established");
    }

    #[test]
    fn certification_present_fps_is_unaffected_by_counted_presented_rate() {
        use crate::media_candidate::{
            CandidateConfig, CandidateRuntime, MeasurementSource, MetricName, MetricSample,
            NativeSurface, NoMediaEngine, SystemMeasurementClock,
        };

        let control = ControlClient::new(
            ScriptedHttp(crate::sync::Mutex::new(Vec::new())),
            crate::control::ClientConfig::new(),
            crate::control::CredentialTransport::from_base_url("https://server.test"),
        );
        let runtime = CandidateRuntime {
            surface: NativeSurface::headless(1920, 1080),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        };
        let mut player = Player::new(Box::new(control), Box::new(NoMediaEngine), runtime);
        let session_id = Uuid::from_u128(1);
        let app_id = Uuid::from_u128(2);
        player.state.session = Some(ActiveSession {
            id: Some(session_id),
            app_id,
            phase: PlaybackPhase::Playing,
            server_state: Some(ServerSessionState::Running),
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            microphone: false,
            stream_health: StreamHealth::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: LaunchProgress::default(),
            decoded_codec: None,
            transport_fallback: None,
            swap_target: None,
            started_at_unix_ms: None,
        });
        player.decoded_codec_mime_type = Some("video/H264".into());
        player.current_stream_profile_id = Some("1080p60-h264".into());
        player.now_unix_ms = 1_700_000_000_000;
        player.now_monotonic_ms = HEALTH_SAMPLE_INTERVAL_MS;

        // 2 s of 60 fps decode + 30 fps counted presented + 16.7 ms intervals (full 1 s cadence
        // window active), followed by 2 s hidden (60 fps decode, 0 counted presented).
        const MS: u64 = 1_000_000;
        let sample = |name, at_ms: u64, value| MetricSample {
            name,
            source: MeasurementSource::PresentationAdapter,
            observed_at_ns: at_ms * MS,
            value,
        };
        let mut agg = crate::stream_health::StreamHealthAggregator::new();
        for i in 0..120u64 {
            let at_ms = 1_000 + (i * 1_000) / 60;
            agg.ingest(&[
                sample(MetricName::FramesDecoded, at_ms, 1.0),
                sample(MetricName::PresentIntervalMs, at_ms, 16.7),
            ]);
            if i % 2 == 0 {
                agg.ingest(&[sample(MetricName::FramesPresented, at_ms, 1.0)]);
            }
        }
        // First sample while visible (counted 30 fps vs interval ~60 fps).
        let visible = agg.summarize(Some(16.7));
        assert_eq!(visible.presented_fps_counted, Some(30.0));
        player.maybe_accumulate_health_sample(&visible, Some(16.7));
        let cert_visible = player
            .profile_certifications
            .get("1080p60-h264")
            .expect("certification recorded while visible");
        assert!(
            (cert_visible.present_fps.expect("present_fps") - (1000.0 / 16.7)).abs() < 0.5,
            "certification present_fps must come from interval median, got {:?}",
            cert_visible.present_fps
        );

        // Now hidden for 2 s (0 counted presented frames while decode continues).
        for i in 0..120u64 {
            let at_ms = 3_000 + (i * 1_000) / 60;
            agg.ingest(&[sample(MetricName::FramesDecoded, at_ms, 1.0)]);
        }
        player.now_monotonic_ms += HEALTH_SAMPLE_INTERVAL_MS;
        let hidden = agg.summarize(Some(16.7));
        player.maybe_accumulate_health_sample(&hidden, Some(16.7));
        let cert_hidden = player
            .profile_certifications
            .get("1080p60-h264")
            .expect("certification still recorded while hidden");
        assert!(
            (cert_hidden.present_fps.expect("present_fps") - (1000.0 / 16.7)).abs() < 0.5,
            "hidden tab must not overwrite certification present_fps with 0, got {:?}",
            cert_hidden.present_fps
        );
    }
}

#[cfg(test)]
mod stats_wire_tests;
