//! Account, preference and in-session display policy (P06-097 / ACC-72).
//!
//! The account pages (profile, password, devices, streaming and input preferences, appearance,
//! session history) and the session HUD (overlay preferences, the display pane) read and write a
//! set of per-caller resources. Every native shell needs the same behaviour from them, so it lives
//! here once: a shell dispatches an [`AccountAction`] through [`PlayerAction::Account`] and renders
//! [`PlayerState::account`].
//!
//! ## One shape per resource
//! Each resource is an [`AccountResource`]: a [`AccountStatus`], the last value the server
//! confirmed, and the failure of the last request, if it failed. The value survives a failed save
//! or a reload in flight, so a page keeps showing what it had rather than blanking.
//!
//! ## Where a failure is reported
//! Account pages are foreground and user-initiated, so their failures go to the resource **and**
//! to the sticky [`PlayerState::problem`], exactly as a failed library load does. Two calls run in
//! the background of something else — the Steam warm heartbeat (every 60 s while the library is
//! open) and the HUD's display change (mid-stream) — and a sticky banner for a transient failure
//! there would be noise. They report only on their resource, unless the failure is one the whole
//! player must act on: a `426` (the version gate, which also ends a live session, P06-017) or a
//! token the server no longer accepts.
//!
//! ## Edits name only what changes
//! `ui-preferences`, `region-input` and `profile-preferences` are partial merges on the server, and
//! an update action is an *edit*: it names only the fields the person changed (`None` leaves a
//! field alone; [`FieldUpdate::Clear`] unsets one where the route allows it). A whole desired value
//! built from a stale snapshot would let a second quick edit revert the first. Policy drops the part
//! of an edit that would not change the confirmed value and sends the rest, or nothing at all.
//! `strip_items` is merged whole on the server, so the items an edit names are laid over the
//! confirmed set and the merged set is sent.
//!
//! ## While a session owns the problem slot
//! A failure on an account resource while a stream is up (or media is still flowing through a
//! signaling-only recovery) stays on the resource. Publishing it would replace the session's own
//! problem, hold back the server's end reason and end background media. Only a `426` still goes to
//! the slot, because it ends the session anyway (P06-017).

use super::settings::{DescribedSettings, SettingsDescriptor};
use super::{
    control_problem, map_api_error, project_session, ControlFailure, Player, PlayerProblem,
    ProblemKind, ServerSessionState, SessionRecord,
};
use crate::api::generated as wire;
use crate::control::{ApiError, Client as ControlClient, HttpTransport};
use serde_json::{Map, Value};
use std::fmt;
use uuid::Uuid;
use zeroize::Zeroizing;

// --- the resource shape --------------------------------------------------------------------

/// Where one account resource is in its load/save cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    /// Never requested since sign-in.
    Unloaded,
    /// A read is in flight.
    Loading,
    /// The value is the server's latest answer.
    Ready,
    /// A write is in flight; the value is the last confirmed one.
    Saving,
    /// The last request failed; `failure` says why and the value (if any) is the last good one.
    Failed,
}

/// One account resource: its status, the last value the server confirmed, and why the last request
/// failed, if it did.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountResource<T> {
    pub status: AccountStatus,
    pub value: Option<T>,
    pub failure: Option<PlayerProblem>,
}

impl<T> Default for AccountResource<T> {
    fn default() -> Self {
        Self {
            status: AccountStatus::Unloaded,
            value: None,
            failure: None,
        }
    }
}

impl<T> AccountResource<T> {
    fn start(&mut self, status: AccountStatus) {
        self.status = status;
        self.failure = None;
    }

    fn settle(&mut self, value: T) {
        self.status = AccountStatus::Ready;
        self.value = Some(value);
        self.failure = None;
    }

    fn fail(&mut self, problem: PlayerProblem) {
        self.status = AccountStatus::Failed;
        self.failure = Some(problem);
    }
}

// --- profile and password ------------------------------------------------------------------

/// The signed-in user as `GET /v1/me` describes them. The protocol has no profile edit route;
/// the editable part of the profile page is the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserProfile {
    pub id: Uuid,
    pub email: String,
    pub username: String,
    /// `user`, `admin`, or a role this build does not know, verbatim.
    pub role: String,
    /// When the account was created, UNIX ms.
    pub created_at_unix_ms: Option<i64>,
}

/// The two passwords a change carries.
///
/// Both buffers are wiped when the value is dropped, its `Debug` prints neither, and it is not
/// `Clone`, so the policy holds exactly one copy. What it cannot wipe is outside it: the string the
/// shell handed across the FFI is moved in (not copied), but the JSON request body the HTTP client
/// builds and the transport's own buffers are ordinary memory.
#[derive(PartialEq, Eq)]
pub struct PasswordChange {
    pub current_password: Zeroizing<String>,
    pub new_password: Zeroizing<String>,
}

impl PasswordChange {
    /// Take ownership of both passwords; the buffers move in, so no unwiped copy is left behind.
    pub fn new(current_password: String, new_password: String) -> Self {
        Self {
            current_password: Zeroizing::new(current_password),
            new_password: Zeroizing::new(new_password),
        }
    }
}

impl fmt::Debug for PasswordChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordChange { .. }")
    }
}

/// Why a password change did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordChangeFailure {
    /// The server address is plain HTTP, so the request was never sent (ACC-128), or the server
    /// refused it for arriving over plain HTTP (amendment 50). The fix is an `https://` address.
    HttpsRequired,
    /// `401 invalid_credentials`: the current password is wrong. The session is fine, so this is
    /// reported on the form only, never as a sticky authentication problem.
    CurrentPasswordRejected,
    /// Anything else: a `400` on a new password the server will not take, a `401 unauthorized`
    /// (the token itself is dead), a `426`, a transport failure. The problem's message says which.
    Rejected,
}

/// What [`super::ControlPlane::change_password`] reports when the change did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordChangeError {
    /// `401 invalid_credentials`: the current password is wrong; the token is still good.
    CurrentPasswordRejected,
    /// Everything else, mapped as any other control failure is.
    Failed(ControlFailure),
}

/// The password form's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordChangeState {
    Idle,
    Changing,
    /// Changed. The server revoked every token, this one included, so the player is now signed
    /// out and the shell must ask for the new password.
    Changed,
    Failed {
        reason: PasswordChangeFailure,
        problem: PlayerProblem,
    },
}

// --- devices -------------------------------------------------------------------------------

/// One of the caller's devices (`GET /v1/me/devices`). The capability blob is left out: it is
/// the probe this client posts, not something an account page renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: Uuid,
    pub name: Option<String>,
    pub device_key: Option<String>,
    /// This is the device making the request.
    pub current: bool,
    pub trusted: bool,
    pub first_seen_at_unix_ms: i64,
    pub last_seen_at_unix_ms: i64,
    /// The live session running on this device, if any.
    pub active_session_id: Option<Uuid>,
}

// --- edits ---------------------------------------------------------------------------------

/// One field's change in an edit. A field the edit leaves `None` is not touched at all; `Clear`
/// exists only where the route gives `null` a meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldUpdate<T> {
    Set(T),
    Clear,
}

/// The part of `edit` that would change `current`: a `Set` to the value already held, or a `Clear`
/// of a field already unset, is dropped.
fn effective<T: PartialEq + Clone>(
    current: &Option<T>,
    edit: &Option<FieldUpdate<T>>,
) -> Option<FieldUpdate<T>> {
    match edit {
        Some(FieldUpdate::Set(value)) if current.as_ref() != Some(value) => {
            Some(FieldUpdate::Set(value.clone()))
        }
        Some(FieldUpdate::Clear) if current.is_some() => Some(FieldUpdate::Clear),
        _ => None,
    }
}

/// `edit` if it would change `current`, else `None`.
fn changed<T: PartialEq + Clone>(current: &Option<T>, edit: &Option<T>) -> Option<T> {
    edit.as_ref()
        .filter(|value| current.as_ref() != Some(*value))
        .cloned()
}

// --- ui preferences ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripPreset {
    Full,
    Minimal,
    Metrics,
    Custom,
    /// A value this build does not know, kept verbatim (POL-07).
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripPosition {
    Top,
    Bottom,
    Left,
    Right,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripAutoHide {
    OnCapture,
    AlwaysVisible,
    NeverVisible,
    Unknown(String),
}

/// Per-item strip visibility. In a read, `None` means the server holds no value, which reads as
/// visible. In an edit, `None` leaves that item alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StripItems {
    pub signal: Option<bool>,
    pub identity: Option<bool>,
    pub codec: Option<bool>,
    pub metrics: Option<bool>,
    pub hint: Option<bool>,
    pub capture: Option<bool>,
    pub exit: Option<bool>,
    pub mic: Option<bool>,
    pub fullscreen: Option<bool>,
}

impl StripItems {
    /// `self` with every item `edit` names overwritten.
    fn overlaid(mut self, edit: &StripItems) -> StripItems {
        for (slot, value) in [
            (&mut self.signal, edit.signal),
            (&mut self.identity, edit.identity),
            (&mut self.codec, edit.codec),
            (&mut self.metrics, edit.metrics),
            (&mut self.hint, edit.hint),
            (&mut self.capture, edit.capture),
            (&mut self.exit, edit.exit),
            (&mut self.mic, edit.mic),
            (&mut self.fullscreen, edit.fullscreen),
        ] {
            if value.is_some() {
                *slot = value;
            }
        }
        self
    }
}

/// The session overlay's synced presentation (`session_overlay`). `None` is "the server holds no
/// value".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOverlayPreferences {
    pub strip_preset: Option<StripPreset>,
    pub strip_items: Option<StripItems>,
    pub strip_position: Option<StripPosition>,
    pub strip_auto_hide: Option<StripAutoHide>,
}

/// `GET /v1/me/ui-preferences`. One surface today. Also the shape of the `PATCH` body, where a
/// `None` field is not sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiPreferences {
    pub session_overlay: SessionOverlayPreferences,
}

/// An edit to the overlay preferences: only the fields it names change, and `None` leaves a field
/// alone (the route cannot clear one). `strip_items` names only the items to change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiPreferencesEdit {
    pub strip_preset: Option<StripPreset>,
    pub strip_items: Option<StripItems>,
    pub strip_position: Option<StripPosition>,
    pub strip_auto_hide: Option<StripAutoHide>,
}

/// The `PATCH` body for `edit` against the confirmed `current`: only the fields that would change,
/// or `None` when nothing would. The items `edit` names are laid over the confirmed set and the
/// merged set goes whole, because the server replaces `strip_items` whole.
pub fn ui_preferences_patch(
    current: &UiPreferences,
    edit: &UiPreferencesEdit,
) -> Option<UiPreferences> {
    let now = &current.session_overlay;
    let items = edit
        .strip_items
        .as_ref()
        .filter(|items| **items != StripItems::default())
        .map(|items| now.strip_items.clone().unwrap_or_default().overlaid(items));
    let patch = SessionOverlayPreferences {
        strip_preset: changed(&now.strip_preset, &edit.strip_preset),
        strip_items: changed(&now.strip_items, &items),
        strip_position: changed(&now.strip_position, &edit.strip_position),
        strip_auto_hide: changed(&now.strip_auto_hide, &edit.strip_auto_hide),
    };
    (patch != SessionOverlayPreferences::default()).then_some(UiPreferences {
        session_overlay: patch,
    })
}

// --- region and input ----------------------------------------------------------------------

/// Region settings. `None` is "not set": it resolves to the install default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegionSettings {
    /// An IANA zone name.
    pub timezone: Option<String>,
    /// `ll-RR`.
    pub language: Option<String>,
    /// `ll-RR`; unset means "as the language".
    pub region_format: Option<String>,
}

/// An xkeyboard-config layout and variant (`""` is the basic variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayout {
    pub layout: String,
    pub variant: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchCursor {
    Auto,
    On,
    Off,
    Unknown(String),
}

/// Input settings. `None` is "not set". The last five never reach the host: the client applies
/// them in the next session view it opens (`control-api.md` §What the client applies).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputSettings {
    pub keyboard: Option<KeyboardLayout>,
    pub match_cursor: Option<MatchCursor>,
    /// 0.25 to 4, inclusive.
    pub mouse_sensitivity: Option<f64>,
    pub raw_mouse: Option<bool>,
    pub flip_scroll: Option<bool>,
    pub nintendo_layout: Option<bool>,
}

/// `GET /v1/me/region-input`: the caller's values and the install defaults they fall back to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegionInput {
    pub region: RegionSettings,
    pub input: InputSettings,
    pub default_region: RegionSettings,
    pub default_input: InputSettings,
    /// Whether the last update stopped the caller's parked (warm Steam) session. Only a `PATCH`
    /// answers it; a read clears it.
    pub parked_session_stopped: bool,
}

impl RegionInput {
    /// An install-defaults block always carries a timezone and a language, so one with neither
    /// was absent from the response.
    fn has_defaults(&self) -> bool {
        self.default_region.timezone.is_some() || self.default_region.language.is_some()
    }
}

/// An edit to the Region and Input settings, and the `PATCH` it becomes. A field left `None` is
/// not sent; `Clear` sends `null`, which unsets the field; `keyboard` is replaced whole.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegionInputPatch {
    pub timezone: Option<FieldUpdate<String>>,
    pub language: Option<FieldUpdate<String>>,
    pub region_format: Option<FieldUpdate<String>>,
    pub keyboard: Option<FieldUpdate<KeyboardLayout>>,
    pub match_cursor: Option<FieldUpdate<MatchCursor>>,
    pub mouse_sensitivity: Option<FieldUpdate<f64>>,
    pub raw_mouse: Option<FieldUpdate<bool>>,
    pub flip_scroll: Option<FieldUpdate<bool>>,
    pub nintendo_layout: Option<FieldUpdate<bool>>,
}

/// The part of `edit` that would change the confirmed `current`, or `None` when nothing would.
pub fn region_input_patch(
    current: &RegionInput,
    edit: &RegionInputPatch,
) -> Option<RegionInputPatch> {
    let (region, input) = (&current.region, &current.input);
    let patch = RegionInputPatch {
        timezone: effective(&region.timezone, &edit.timezone),
        language: effective(&region.language, &edit.language),
        region_format: effective(&region.region_format, &edit.region_format),
        keyboard: effective(&input.keyboard, &edit.keyboard),
        match_cursor: effective(&input.match_cursor, &edit.match_cursor),
        mouse_sensitivity: effective(&input.mouse_sensitivity, &edit.mouse_sensitivity),
        raw_mouse: effective(&input.raw_mouse, &edit.raw_mouse),
        flip_scroll: effective(&input.flip_scroll, &edit.flip_scroll),
        nintendo_layout: effective(&input.nintendo_layout, &edit.nintendo_layout),
    };
    (patch != RegionInputPatch::default()).then_some(patch)
}

impl RegionInputPatch {
    /// The `PATCH` body: `{"region": {...}, "input": {...}}`, each group present only when it has
    /// a field to send.
    pub fn to_json(&self) -> Value {
        fn put<T>(
            map: &mut Map<String, Value>,
            key: &str,
            update: &Option<FieldUpdate<T>>,
            f: impl Fn(&T) -> Value,
        ) {
            match update {
                Some(FieldUpdate::Set(value)) => {
                    map.insert(key.into(), f(value));
                }
                Some(FieldUpdate::Clear) => {
                    map.insert(key.into(), Value::Null);
                }
                None => {}
            }
        }
        let text = |v: &String| Value::from(v.as_str());
        let mut region = Map::new();
        put(&mut region, "timezone", &self.timezone, text);
        put(&mut region, "language", &self.language, text);
        put(&mut region, "region_format", &self.region_format, text);
        let mut input = Map::new();
        put(
            &mut input,
            "keyboard",
            &self.keyboard,
            |k| serde_json::json!({ "layout": k.layout, "variant": k.variant }),
        );
        put(&mut input, "match_cursor", &self.match_cursor, |m| {
            Value::from(match m {
                MatchCursor::Auto => "auto",
                MatchCursor::On => "on",
                MatchCursor::Off => "off",
                MatchCursor::Unknown(other) => other.as_str(),
            })
        });
        put(
            &mut input,
            "mouse_sensitivity",
            &self.mouse_sensitivity,
            |v| Value::from(*v),
        );
        put(&mut input, "raw_mouse", &self.raw_mouse, |v| {
            Value::from(*v)
        });
        put(&mut input, "flip_scroll", &self.flip_scroll, |v| {
            Value::from(*v)
        });
        put(&mut input, "nintendo_layout", &self.nintendo_layout, |v| {
            Value::from(*v)
        });
        let mut body = Map::new();
        if !region.is_empty() {
            body.insert("region".into(), Value::Object(region));
        }
        if !input.is_empty() {
            body.insert("input".into(), Value::Object(input));
        }
        Value::Object(body)
    }
}

// --- profile preferences -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamDialogs {
    Show,
    DismissSafe,
    Unknown(String),
}

/// `GET /v1/me/profile-preferences`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfilePreferences {
    /// The caller's preferred launch profile; honoured only while `user_overrides_allowed`.
    pub default_profile_id: Option<String>,
    /// The instance-wide default, read-only.
    pub global_default_profile_id: Option<String>,
    /// Whether the admin lets users override the default, read-only.
    pub user_overrides_allowed: Option<bool>,
    pub steam_dialogs: Option<SteamDialogs>,
}

/// An edit to the profile preferences, and the `PATCH` it becomes. `None` is not sent;
/// `default_profile_id: Clear` sends `null` (no preference). `steam_dialogs` cannot be cleared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfilePreferencesPatch {
    pub default_profile_id: Option<FieldUpdate<String>>,
    pub steam_dialogs: Option<SteamDialogs>,
}

/// The part of `edit` that would change the confirmed `current`, or `None` when nothing would.
pub fn profile_preferences_patch(
    current: &ProfilePreferences,
    edit: &ProfilePreferencesPatch,
) -> Option<ProfilePreferencesPatch> {
    let patch = ProfilePreferencesPatch {
        default_profile_id: effective(&current.default_profile_id, &edit.default_profile_id),
        steam_dialogs: changed(&current.steam_dialogs, &edit.steam_dialogs),
    };
    (patch != ProfilePreferencesPatch::default()).then_some(patch)
}

impl ProfilePreferencesPatch {
    pub fn to_json(&self) -> Value {
        let mut body = Map::new();
        match &self.default_profile_id {
            Some(FieldUpdate::Set(id)) => {
                body.insert("default_profile_id".into(), Value::from(id.as_str()));
            }
            Some(FieldUpdate::Clear) => {
                body.insert("default_profile_id".into(), Value::Null);
            }
            None => {}
        }
        if let Some(dialogs) = &self.steam_dialogs {
            body.insert(
                "steam_dialogs".into(),
                Value::from(match dialogs {
                    SteamDialogs::Show => "show",
                    SteamDialogs::DismissSafe => "dismiss_safe",
                    SteamDialogs::Unknown(other) => other.as_str(),
                }),
            );
        }
        Value::Object(body)
    }
}

// --- play and session history --------------------------------------------------------------

/// One app's managed save data (`GET /v1/me/storage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageItem {
    pub app_id: Uuid,
    pub app_name: String,
    /// Bytes the app's managed home holds (a negative wire value reads as 0).
    pub bytes_used: u64,
    pub last_used_at_unix_ms: Option<i64>,
}

/// One app's play history (`GET /v1/me/play-history`). `app_id` joins the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayHistoryEntry {
    pub app_id: Uuid,
    pub last_played_at_unix_ms: i64,
    pub sessions: u64,
    pub total_seconds: u64,
}

/// The caller's sessions, newest first, every state included (`GET /v1/sessions`), as far as
/// they have been paged in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionHistory {
    pub items: Vec<SessionRecord>,
    /// The next page's cursor; `None` once the last page is in.
    pub next_cursor: Option<String>,
}

// --- session display -----------------------------------------------------------------------

/// A display change for the live session. Sizes go in pairs: both or neither.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayUpdate {
    /// The app-facing (internal) size; even, at least 16, at most the session's launch size.
    pub render_width: Option<u32>,
    pub render_height: Option<u32>,
    /// The compositor scale hint, 1.0 to 3.0.
    pub ui_scale: Option<f64>,
    /// The encoded (external) size; one of the session's `stream.rungs` pairs.
    pub stream_width: Option<u32>,
    pub stream_height: Option<u32>,
}

impl DisplayUpdate {
    /// Refuse what the server would refuse, locally and with a reason.
    fn validate(&self) -> Result<(), &'static str> {
        fn pair(w: Option<u32>, h: Option<u32>) -> Result<Option<(u32, u32)>, ()> {
            match (w, h) {
                (Some(w), Some(h)) => Ok(Some((w, h))),
                (None, None) => Ok(None),
                _ => Err(()),
            }
        }
        let render = pair(self.render_width, self.render_height)
            .map_err(|()| "a render size needs both a width and a height")?;
        let stream = pair(self.stream_width, self.stream_height)
            .map_err(|()| "a stream size needs both a width and a height")?;
        if render.is_none() && stream.is_none() && self.ui_scale.is_none() {
            return Err("a display change must change something");
        }
        if let Some((w, h)) = render {
            if w < 16 || h < 16 || w % 2 != 0 || h % 2 != 0 || w > 16_384 || h > 16_384 {
                return Err("a render size must be even and at least 16 pixels on each side");
            }
        }
        if let Some((w, h)) = stream {
            if w % 2 != 0 || h % 2 != 0 || w == 0 || h == 0 || w > 16_384 || h > 16_384 {
                return Err("a stream size must be even and non-zero");
            }
        }
        if let Some(scale) = self.ui_scale {
            if !scale.is_finite() || !(1.0..=3.0).contains(&scale) {
                return Err("the interface scale must be between 1.0 and 3.0");
            }
        }
        Ok(())
    }
}

/// The display values the server last acknowledged for one session. The server keeps them on the
/// host only (they are not on the session resource), so this is the client's own last-acked copy.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionDisplay {
    pub session_id: Uuid,
    pub render_width: Option<u32>,
    pub render_height: Option<u32>,
    pub ui_scale: Option<f64>,
    pub stream_width: Option<u32>,
    pub stream_height: Option<u32>,
}

impl SessionDisplay {
    fn empty(session_id: Uuid) -> Self {
        Self {
            session_id,
            render_width: None,
            render_height: None,
            ui_scale: None,
            stream_width: None,
            stream_height: None,
        }
    }

    fn acknowledge(&mut self, update: &DisplayUpdate) {
        if update.render_width.is_some() {
            self.render_width = update.render_width;
            self.render_height = update.render_height;
        }
        if update.ui_scale.is_some() {
            self.ui_scale = update.ui_scale;
        }
        if update.stream_width.is_some() {
            self.stream_width = update.stream_width;
            self.stream_height = update.stream_height;
        }
    }
}

// --- session verdict -----------------------------------------------------------------------

/// The server's Verdict on the playing session (`GET /v1/sessions/{id}/verdict`, ST-09): what it
/// concludes about the stream and the measurements behind it. Observability only.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionVerdict {
    pub session_id: Uuid,
    /// The control plane's word (`healthy`, `likely_network`, ...); an open vocabulary.
    pub verdict: String,
    /// One sentence.
    pub reason: String,
    pub evidence_tier: String,
    pub falsifiers: Vec<VerdictFalsifier>,
}

impl SessionVerdict {
    /// A `likely_*` verdict is a suspicion, shown as a warning rather than a fact.
    pub fn is_likely(&self) -> bool {
        self.verdict.starts_with("likely_")
    }
}

/// One measurement the verdict rests on.
#[derive(Debug, Clone, PartialEq)]
pub struct VerdictFalsifier {
    pub name: String,
    pub estimator: String,
    pub op: String,
    /// `None`: no samples.
    pub value: Option<f64>,
    pub threshold: f64,
    pub unit: String,
    pub holds: bool,
    pub n: i64,
}

// --- state and actions ---------------------------------------------------------------------

/// Everything the account pages and the HUD's synced preferences render. Cleared on sign-in and
/// sign-out: none of it may outlive the account it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountState {
    pub profile: AccountResource<UserProfile>,
    pub password_change: PasswordChangeState,
    pub devices: AccountResource<Vec<DeviceRecord>>,
    pub ui_preferences: AccountResource<UiPreferences>,
    pub region_input: AccountResource<RegionInput>,
    /// `GET /v1/settings/descriptor`: which settings the server describes (amendment 109). Quiet:
    /// a failure stays here, and the shell then draws its built-in settings.
    pub settings_descriptor: AccountResource<DescribedSettings>,
    pub profile_preferences: AccountResource<ProfilePreferences>,
    pub play_history: AccountResource<Vec<PlayHistoryEntry>>,
    /// `GET /v1/me/storage`; a failure stays here and never reaches the problem slot.
    pub storage: AccountResource<Vec<StorageItem>>,
    pub session_history: AccountResource<SessionHistory>,
    /// The value is when the server last acknowledged the heartbeat, UNIX ms.
    pub steam_warm: AccountResource<i64>,
    pub session_display: AccountResource<SessionDisplay>,
    /// The playing session's Verdict; a failure stays here and never reaches the problem slot.
    pub session_verdict: AccountResource<SessionVerdict>,
}

impl Default for AccountState {
    fn default() -> Self {
        Self {
            profile: AccountResource::default(),
            password_change: PasswordChangeState::Idle,
            devices: AccountResource::default(),
            ui_preferences: AccountResource::default(),
            region_input: AccountResource::default(),
            settings_descriptor: AccountResource::default(),
            profile_preferences: AccountResource::default(),
            play_history: AccountResource::default(),
            storage: AccountResource::default(),
            session_history: AccountResource::default(),
            steam_warm: AccountResource::default(),
            session_display: AccountResource::default(),
            session_verdict: AccountResource::default(),
        }
    }
}

impl AccountState {
    /// The descriptor a shell draws its described settings from, or `None` when it draws its
    /// built-in settings: nothing loaded yet, an older server (`404`), or a failure (client rule
    /// 9). A reload in flight keeps showing the one held, so a visit does not flicker.
    pub fn described_settings(&self) -> Option<&SettingsDescriptor> {
        let resource = &self.settings_descriptor;
        if resource.status == AccountStatus::Failed {
            return None;
        }
        resource.value.as_ref()?.descriptor()
    }
}

/// The account vocabulary, carried by [`PlayerAction::Account`]. Not `Clone`: it can carry a
/// [`PasswordChange`].
#[derive(Debug, PartialEq)]
pub enum AccountAction {
    /// `GET /v1/me`.
    LoadProfile,
    /// `POST /v1/me/password`. Refused while a stream is live, because the change revokes the
    /// token the stream runs on. On success the player is signed out.
    ChangePassword(PasswordChange),
    LoadDevices,
    RenameDevice {
        device_id: Uuid,
        name: String,
    },
    /// Mark a device trusted or not (`PATCH /v1/me/devices/{id}` with `trusted`).
    SetDeviceTrusted {
        device_id: Uuid,
        trusted: bool,
    },
    /// Revoke another device. The current device is refused: signing out is how it leaves.
    RevokeDevice {
        device_id: Uuid,
    },
    LoadUiPreferences,
    /// Change only the fields the edit names. Of those, only the ones that differ from the
    /// confirmed value are sent.
    UpdateUiPreferences(UiPreferencesEdit),
    LoadRegionInput,
    /// Change only the fields the edit names; `Clear` unsets one.
    UpdateRegionInput(RegionInputPatch),
    /// `GET /v1/settings/descriptor`. Quiet: a failure is kept on the resource only. An unchanged
    /// `revision` keeps the model already held.
    LoadSettingsDescriptor,
    LoadProfilePreferences,
    /// Change only the fields the edit names; `default_profile_id: Clear` removes the preference.
    UpdateProfilePreferences(ProfilePreferencesPatch),
    LoadPlayHistory,
    /// `GET /v1/me/storage`. Quiet: a failure is kept on the resource only.
    LoadStorage,
    /// The first page of `GET /v1/sessions`, replacing whatever was paged in.
    LoadSessionHistory,
    /// The next page, appended.
    LoadMoreSessionHistory,
    /// End a session from the history. The player's own session (live or terminal) goes through
    /// the ordinary stop path, with its release gates; any other one is released with
    /// `DELETE /v1/sessions/{id}`.
    EndSession {
        session_id: Uuid,
    },
    /// `PUT /v1/me/steam-warm`, the library heartbeat. A shell sends it every 60 s while the
    /// library is on screen.
    KeepSteamWarm {
        now_unix_ms: i64,
    },
    /// `PATCH /v1/sessions/{id}/display` for the playing session.
    UpdateSessionDisplay(DisplayUpdate),
    /// `GET /v1/sessions/{id}/verdict` for the live session. Quiet: a refusal (403, 404, 429) is
    /// kept on the resource only, as the web client's stats pane stays quiet.
    LoadSessionVerdict,
}

impl AccountAction {
    /// [`PlayerAction::sent_by_the_app`] for the account actions: what a page reads and the
    /// heartbeat are the app's, a change is the person's.
    pub(super) fn sent_by_the_app(&self) -> bool {
        match self {
            AccountAction::LoadProfile
            | AccountAction::LoadDevices
            | AccountAction::LoadUiPreferences
            | AccountAction::LoadRegionInput
            | AccountAction::LoadSettingsDescriptor
            | AccountAction::LoadProfilePreferences
            | AccountAction::LoadPlayHistory
            | AccountAction::LoadStorage
            | AccountAction::LoadSessionHistory
            | AccountAction::KeepSteamWarm { .. }
            | AccountAction::LoadSessionVerdict => true,
            AccountAction::ChangePassword(_)
            | AccountAction::RenameDevice { .. }
            | AccountAction::SetDeviceTrusted { .. }
            | AccountAction::RevokeDevice { .. }
            | AccountAction::UpdateUiPreferences(_)
            | AccountAction::UpdateRegionInput(_)
            | AccountAction::UpdateProfilePreferences(_)
            | AccountAction::LoadMoreSessionHistory
            | AccountAction::EndSession { .. }
            | AccountAction::UpdateSessionDisplay(_) => false,
        }
    }
}

// --- policy --------------------------------------------------------------------------------

impl Player {
    pub(super) fn dispatch_account(&mut self, action: AccountAction) {
        match action {
            AccountAction::LoadProfile => self.load_account_profile(),
            AccountAction::ChangePassword(change) => self.change_password(change),
            AccountAction::LoadDevices => self.load_devices(),
            AccountAction::RenameDevice { device_id, name } => self.rename_device(device_id, name),
            AccountAction::SetDeviceTrusted { device_id, trusted } => {
                self.set_device_trusted(device_id, trusted)
            }
            AccountAction::RevokeDevice { device_id } => self.revoke_device(device_id),
            AccountAction::LoadUiPreferences => self.load_ui_preferences(),
            AccountAction::UpdateUiPreferences(edit) => self.update_ui_preferences(edit),
            AccountAction::LoadRegionInput => self.load_region_input(),
            AccountAction::UpdateRegionInput(edit) => self.update_region_input(edit),
            AccountAction::LoadSettingsDescriptor => self.load_settings_descriptor(),
            AccountAction::LoadProfilePreferences => self.load_profile_preferences(),
            AccountAction::UpdateProfilePreferences(edit) => self.update_profile_preferences(edit),
            AccountAction::LoadPlayHistory => self.load_play_history(),
            AccountAction::LoadStorage => self.load_storage(),
            AccountAction::LoadSessionHistory => self.load_session_history(None),
            AccountAction::LoadMoreSessionHistory => self.load_more_session_history(),
            AccountAction::EndSession { session_id } => self.end_session(session_id),
            AccountAction::KeepSteamWarm { now_unix_ms } => self.keep_steam_warm(now_unix_ms),
            AccountAction::UpdateSessionDisplay(update) => self.update_session_display(update),
            AccountAction::LoadSessionVerdict => self.load_session_verdict(),
        }
    }

    /// A stream is up, or media is still flowing through a signaling-only recovery. The problem
    /// slot belongs to the session then: a problem there replaces the session's own, holds back the
    /// server's end reason, and ends background media (and the input it carries).
    fn session_owns_the_problem_slot(&self) -> bool {
        self.has_live_session() || self.background_media_active() || self.session_end_is_shown()
    }

    /// The session has ended and the problem slot holds why (the end reason, the media failure,
    /// the "may still hold session X" note). An account failure must not replace that.
    fn session_end_is_shown(&self) -> bool {
        self.session_is_terminal() && !self.problem_slot_free()
    }

    /// Report a foreground failure the way every other control failure is reported, and hand back
    /// the problem for the resource to carry too. While a session owns the problem slot it is
    /// reported as a background failure instead.
    fn report_account_failure(&mut self, error: ControlFailure) -> PlayerProblem {
        if self.session_owns_the_problem_slot() {
            return self.report_background_failure(error);
        }
        self.publish_account_failure(error)
    }

    /// A background failure: on the resource only, unless the whole player must act on it — a
    /// `426` (it ends a live session, P06-017) unless an ended session's reason is on show, a
    /// dead token only when no session owns the problem slot.
    pub(super) fn report_background_failure(&mut self, error: ControlFailure) -> PlayerProblem {
        let escalate = match error {
            ControlFailure::Incompatible { .. } => !self.session_end_is_shown(),
            ControlFailure::Authentication => !self.session_owns_the_problem_slot(),
            _ => false,
        };
        if escalate {
            return self.publish_account_failure(error);
        }
        let problem = control_problem(&error);
        crate::log_line!("player: account request failed, kept off the problem slot — {error}");
        problem
    }

    fn publish_account_failure(&mut self, error: ControlFailure) -> PlayerProblem {
        let fallback = control_problem(&error);
        self.record_control_failure(error);
        self.state.problem.clone().unwrap_or(fallback)
    }

    fn load_account_profile(&mut self) {
        if !self.signed_in_to("load the account's profile") {
            return;
        }
        self.state.account.profile.start(AccountStatus::Loading);
        match self.control.load_account_profile() {
            Ok(profile) => self.state.account.profile.settle(profile),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.profile.fail(problem);
            }
        }
    }

    fn change_password(&mut self, change: PasswordChange) {
        if !self.signed_in_to("change your password") {
            return;
        }
        if self.has_live_session() {
            return self.invalid("stop the active stream before changing the password");
        }
        if self.server_cleanup_pending {
            return self
                .invalid("the last session is still being released; change the password then");
        }
        if change.current_password.is_empty() || change.new_password.is_empty() {
            return self.invalid("enter the current password and a new one");
        }
        self.state.account.password_change = PasswordChangeState::Changing;
        match self
            .control
            .change_password(&change.current_password, &change.new_password)
        {
            Ok(()) => {
                // Every token is revoked server-side, this one included: the adapter has already
                // dropped it, and the player follows. Nothing is sent to revoke it again.
                self.clear_signed_in_state();
                self.state.account.password_change = PasswordChangeState::Changed;
            }
            // The session is fine; only the form needs to say so. A sticky authentication problem
            // here would read as a dead session to a shell.
            Err(PasswordChangeError::CurrentPasswordRejected) => {
                self.state.account.password_change = PasswordChangeState::Failed {
                    reason: PasswordChangeFailure::CurrentPasswordRejected,
                    problem: PlayerProblem::new(
                        ProblemKind::Authentication,
                        "The current password is not correct.",
                        false,
                    ),
                };
            }
            Err(PasswordChangeError::Failed(error)) => {
                let reason = match error {
                    ControlFailure::HttpsRequired { .. } => PasswordChangeFailure::HttpsRequired,
                    _ => PasswordChangeFailure::Rejected,
                };
                let problem = self.report_account_failure(error);
                self.state.account.password_change =
                    PasswordChangeState::Failed { reason, problem };
            }
        }
    }

    fn load_devices(&mut self) {
        if !self.signed_in_to("list the devices") {
            return;
        }
        self.state.account.devices.start(AccountStatus::Loading);
        match self.control.list_devices() {
            Ok(devices) => self.state.account.devices.settle(devices),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.devices.fail(problem);
            }
        }
    }

    /// The loaded device `device_id`, or an invalid-action problem.
    fn loaded_device(&mut self, device_id: Uuid) -> Option<DeviceRecord> {
        let found = self
            .state
            .account
            .devices
            .value
            .as_ref()
            .and_then(|devices| devices.iter().find(|d| d.id == device_id).cloned());
        if found.is_none() {
            self.invalid("no such device in the loaded list");
        }
        found
    }

    fn rename_device(&mut self, device_id: Uuid, name: String) {
        if !self.signed_in_to("rename a device") {
            return;
        }
        let name = name.trim().to_string();
        if name.is_empty() {
            return self.invalid("a device name cannot be empty");
        }
        if self.loaded_device(device_id).is_none() {
            return;
        }
        self.state.account.devices.start(AccountStatus::Saving);
        match self.control.rename_device(device_id, &name) {
            Ok(updated) => {
                let mut devices = self.state.account.devices.value.take().unwrap_or_default();
                for device in devices.iter_mut().filter(|d| d.id == updated.id) {
                    *device = updated.clone();
                }
                self.state.account.devices.settle(devices);
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.devices.fail(problem);
            }
        }
    }

    fn set_device_trusted(&mut self, device_id: Uuid, trusted: bool) {
        if !self.signed_in_to("change which devices are trusted") {
            return;
        }
        if self.loaded_device(device_id).is_none() {
            return;
        }
        self.state.account.devices.start(AccountStatus::Saving);
        match self.control.set_device_trusted(device_id, trusted) {
            Ok(updated) => {
                let mut devices = self.state.account.devices.value.take().unwrap_or_default();
                for device in devices.iter_mut().filter(|d| d.id == updated.id) {
                    *device = updated.clone();
                }
                self.state.account.devices.settle(devices);
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.devices.fail(problem);
            }
        }
    }

    fn revoke_device(&mut self, device_id: Uuid) {
        if !self.signed_in_to("revoke a device") {
            return;
        }
        let Some(device) = self.loaded_device(device_id) else {
            return;
        };
        if device.current {
            // Revoking this device expires this player's own token; signing out says so honestly
            // and leaves the shell's credential store consistent.
            return self.invalid("this is the device in use; sign out instead of revoking it");
        }
        self.state.account.devices.start(AccountStatus::Saving);
        match self.control.revoke_device(device_id) {
            // A device the server no longer has is revoked as far as anyone can tell.
            Ok(()) | Err(ControlFailure::SessionGone) => {
                let mut devices = self.state.account.devices.value.take().unwrap_or_default();
                devices.retain(|d| d.id != device_id);
                self.state.account.devices.settle(devices);
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.devices.fail(problem);
            }
        }
    }

    fn load_ui_preferences(&mut self) {
        if !self.signed_in_to("load the overlay settings") {
            return;
        }
        self.state
            .account
            .ui_preferences
            .start(AccountStatus::Loading);
        match self.control.load_ui_preferences() {
            Ok(preferences) => self.state.account.ui_preferences.settle(preferences),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.ui_preferences.fail(problem);
            }
        }
    }

    fn update_ui_preferences(&mut self, edit: UiPreferencesEdit) {
        if edit == UiPreferencesEdit::default() {
            return;
        }
        if !self.signed_in_to("change the overlay settings") {
            return;
        }
        let Some(current) = self.state.account.ui_preferences.value.clone() else {
            return self.invalid("load UI preferences before changing them");
        };
        let Some(patch) = ui_preferences_patch(&current, &edit) else {
            return;
        };
        self.state
            .account
            .ui_preferences
            .start(AccountStatus::Saving);
        match self.control.update_ui_preferences(&patch) {
            Ok(merged) => self.state.account.ui_preferences.settle(merged),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.ui_preferences.fail(problem);
            }
        }
    }

    fn load_region_input(&mut self) {
        if !self.signed_in_to("load the region and input settings") {
            return;
        }
        self.state
            .account
            .region_input
            .start(AccountStatus::Loading);
        match self.control.load_region_input() {
            Ok(settings) => self.state.account.region_input.settle(settings),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.region_input.fail(problem);
            }
        }
    }

    fn update_region_input(&mut self, edit: RegionInputPatch) {
        if edit == RegionInputPatch::default() {
            return;
        }
        if !self.signed_in_to("change the region and input settings") {
            return;
        }
        if let Some(FieldUpdate::Set(sensitivity)) = edit.mouse_sensitivity {
            // Also keeps a NaN out of the state, where it would never compare equal again.
            if !sensitivity.is_finite() || !(0.25..=4.0).contains(&sensitivity) {
                return self.invalid("mouse sensitivity must be between 0.25 and 4");
            }
        }
        let Some(current) = self.state.account.region_input.value.clone() else {
            return self.invalid("load region and input settings before changing them");
        };
        let Some(patch) = region_input_patch(&current, &edit) else {
            return;
        };
        self.state.account.region_input.start(AccountStatus::Saving);
        match self.control.update_region_input(&patch) {
            Ok(mut settings) => {
                // The contract answers a `PATCH` with the `GET` body, defaults included; should a
                // server leave them out, the ones already shown stay rather than blanking.
                if !settings.has_defaults() {
                    settings.default_region = current.default_region;
                    settings.default_input = current.default_input;
                }
                self.state.account.region_input.settle(settings)
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.region_input.fail(problem);
            }
        }
    }

    fn load_settings_descriptor(&mut self) {
        if !self.signed_in_to("load the settings descriptor") {
            return;
        }
        let resource = &mut self.state.account.settings_descriptor;
        resource.start(AccountStatus::Loading);
        match self.control.load_settings_descriptor() {
            Ok(None) => resource.settle(DescribedSettings::NotServed),
            Ok(Some(document)) => {
                // Cached by revision: the same revision is the same content, so the model already
                // held stays as it is rather than being read again.
                let held = resource
                    .value
                    .as_ref()
                    .and_then(DescribedSettings::descriptor)
                    .filter(|held| {
                        SettingsDescriptor::revision_of(&document) == Some(held.revision.as_str())
                    })
                    .cloned();
                let parsed = match held {
                    Some(held) => Ok(held),
                    None => SettingsDescriptor::parse(&document),
                };
                match parsed {
                    Ok(descriptor) => resource.settle(DescribedSettings::Described(descriptor)),
                    Err(error) => {
                        crate::log_line!("player: {error}; the built-in settings stay");
                        // Not the held model either: rule 9 draws the built-in settings after
                        // any failure.
                        resource.value = None;
                        resource.fail(control_problem(&ControlFailure::other(
                            error.to_string(),
                            false,
                        )));
                    }
                }
            }
            Err(error) => {
                let problem = self.report_background_failure(error);
                self.state.account.settings_descriptor.fail(problem);
            }
        }
    }

    fn load_profile_preferences(&mut self) {
        if !self.signed_in_to("load the streaming settings") {
            return;
        }
        self.state
            .account
            .profile_preferences
            .start(AccountStatus::Loading);
        match self.control.load_profile_preferences() {
            Ok(preferences) => self.state.account.profile_preferences.settle(preferences),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.profile_preferences.fail(problem);
            }
        }
    }

    fn update_profile_preferences(&mut self, edit: ProfilePreferencesPatch) {
        if edit == ProfilePreferencesPatch::default() {
            return;
        }
        if !self.signed_in_to("change the streaming settings") {
            return;
        }
        let Some(current) = self.state.account.profile_preferences.value.clone() else {
            return self.invalid("load profile preferences before changing them");
        };
        let Some(patch) = profile_preferences_patch(&current, &edit) else {
            return;
        };
        self.state
            .account
            .profile_preferences
            .start(AccountStatus::Saving);
        match self.control.update_profile_preferences(&patch) {
            Ok(preferences) => self.state.account.profile_preferences.settle(preferences),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.profile_preferences.fail(problem);
            }
        }
    }

    fn load_play_history(&mut self) {
        if !self.signed_in_to("load the play history") {
            return;
        }
        self.state
            .account
            .play_history
            .start(AccountStatus::Loading);
        match self.control.load_play_history() {
            Ok(entries) => self.state.account.play_history.settle(entries),
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.play_history.fail(problem);
            }
        }
    }

    fn load_storage(&mut self) {
        if !self.signed_in_to("load the storage use") {
            return;
        }
        self.state.account.storage.start(AccountStatus::Loading);
        match self.control.load_storage() {
            Ok(items) => self.state.account.storage.settle(items),
            Err(error) => {
                let problem = self.report_background_failure(error);
                self.state.account.storage.fail(problem);
            }
        }
    }

    fn load_session_history(&mut self, cursor: Option<String>) {
        if !self.signed_in_to("load the session history") {
            return;
        }
        self.state
            .account
            .session_history
            .start(AccountStatus::Loading);
        match self.control.session_history(cursor.as_deref()) {
            Ok(page) => {
                // A session the history shows as resumable is offered for resume too, so the
                // history's "resume" goes through the ordinary `ReattachTo` gate.
                for record in page.items.iter().filter(|r| r.state.is_resumable()) {
                    if !self
                        .state
                        .resumable_sessions
                        .iter()
                        .any(|known| known.id == record.id)
                    {
                        self.state.resumable_sessions.push(record.clone());
                    }
                }
                let history = match (cursor, self.state.account.session_history.value.take()) {
                    (Some(_), Some(mut loaded)) => {
                        for record in page.items {
                            if !loaded.items.iter().any(|known| known.id == record.id) {
                                loaded.items.push(record);
                            }
                        }
                        loaded.next_cursor = page.next_cursor;
                        loaded
                    }
                    _ => page,
                };
                self.state.account.session_history.settle(history);
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.session_history.fail(problem);
            }
        }
    }

    fn load_more_session_history(&mut self) {
        if !self.signed_in_to("load the session history") {
            return;
        }
        let cursor = self
            .state
            .account
            .session_history
            .value
            .as_ref()
            .and_then(|history| history.next_cursor.clone());
        match cursor {
            Some(cursor) => self.load_session_history(Some(cursor)),
            None => self.invalid("there is no more session history to load"),
        }
    }

    fn end_session(&mut self, session_id: Uuid) {
        if !self.signed_in_to("end a session") {
            return;
        }
        let is_current = self
            .state
            .session
            .as_ref()
            .is_some_and(|session| session.id == Some(session_id));
        if is_current {
            // The player's own session ends the way every session ends, through the engine and
            // the audited release with its gates. A raw `DELETE` here would bypass them.
            if !self.session_is_terminal() {
                return self.stop();
            }
            return self.end_own_terminal_session(session_id);
        }
        match self.control.stop(session_id) {
            outcome @ (Ok(()) | Err(ControlFailure::SessionGone)) => {
                let now = if outcome.is_ok() {
                    ServerSessionState::Stopping
                } else {
                    ServerSessionState::Stopped
                };
                self.mark_session_ended(session_id, now);
            }
            Err(error) => {
                let problem = self.report_account_failure(error);
                self.state.account.session_history.fail(problem);
            }
        }
    }

    /// An explicit End on the player's own session after it went terminal.
    ///
    /// The heartbeat's cleanup retry gives up after [`super::MAX_STOP_ATTEMPTS`], and then
    /// nothing records that the server slot may still be held, so `server_cleanup_pending` alone
    /// cannot decide this. Nothing is left to do only when the release was confirmed
    /// (`stop_sent`) or the version gate refused it (`release_gate_refused`, which would refuse
    /// it again). Otherwise the person asked for it, so one more `DELETE` goes out now, past the
    /// backoff and, once, past the spent budget.
    fn end_own_terminal_session(&mut self, session_id: Uuid) {
        let attempts_before = self.stop_attempts;
        // Engine teardown, plus any release attempt that is already due.
        self.stop();
        if !self.stop_sent && !self.release_gate_refused && self.stop_attempts == attempts_before {
            self.next_stop_attempt_at_ms = None;
            self.stop_attempts = self.stop_attempts.min(super::MAX_STOP_ATTEMPTS - 1);
            self.attempt_server_release(session_id);
        }
        if self.stop_sent {
            self.mark_session_ended(session_id, ServerSessionState::Stopping);
        }
    }

    /// A released session is no longer offered for resume, and its history row says so.
    fn mark_session_ended(&mut self, session_id: Uuid, now: ServerSessionState) {
        self.state.resumable_sessions.retain(|r| r.id != session_id);
        if let Some(history) = self.state.account.session_history.value.as_mut() {
            for record in history.items.iter_mut().filter(|r| r.id == session_id) {
                if !record.state.is_terminal() {
                    record.state = now.clone();
                }
            }
        }
    }

    fn keep_steam_warm(&mut self, now_unix_ms: i64) {
        if !self.signed_in_to("keep Steam warm") {
            return;
        }
        self.state.account.steam_warm.start(AccountStatus::Saving);
        match self.control.keep_steam_warm() {
            Ok(()) => self.state.account.steam_warm.settle(now_unix_ms),
            Err(error) => {
                let problem = self.report_background_failure(error);
                self.state.account.steam_warm.fail(problem);
            }
        }
    }

    fn update_session_display(&mut self, update: DisplayUpdate) {
        if !self.signed_in_to("change the display settings") {
            return;
        }
        let Some(session_id) = self.live_session_id() else {
            return self.invalid("a display change needs a running session");
        };
        if !self.is_playing() {
            return self.invalid("a display change needs the stream to be playing");
        }
        if let Err(reason) = update.validate() {
            return self.invalid(reason);
        }
        self.state
            .account
            .session_display
            .start(AccountStatus::Saving);
        match self.control.update_session_display(session_id, &update) {
            Ok(record) => {
                let mut acked = match self.state.account.session_display.value.take() {
                    Some(display) if display.session_id == session_id => display,
                    _ => SessionDisplay::empty(session_id),
                };
                acked.acknowledge(&update);
                self.state.account.session_display.settle(acked);
                // The external size is mirrored on the session resource; keep the live session's
                // description current rather than waiting for the next poll.
                if let Some(session) = self.state.session.as_mut() {
                    if session.id == Some(record.id) {
                        session.stream = Some(record.stream);
                    }
                }
            }
            Err(error) => {
                let problem = self.report_background_failure(error);
                self.state.account.session_display.fail(problem);
            }
        }
    }
}

impl Player {
    fn load_session_verdict(&mut self) {
        if !self.signed_in_to("load the session verdict") {
            return;
        }
        let Some(session_id) = self.live_session_id() else {
            return self.invalid("a verdict needs a running session");
        };
        self.state
            .account
            .session_verdict
            .start(AccountStatus::Loading);
        match self.control.load_session_verdict(session_id) {
            Ok(verdict) => self.state.account.session_verdict.settle(verdict),
            Err(error) => {
                crate::log_line!(
                    "player: verdict request failed, kept off the problem slot — {error}"
                );
                let problem = control_problem(&error);
                self.state.account.session_verdict.fail(problem);
            }
        }
    }
}

// --- the production adapter ----------------------------------------------------------------
//
// The `ControlPlane` impl for the HTTP client delegates here, so the trait impl in `player.rs`
// stays one line per method and the projections sit beside the types they produce.

pub(super) fn load_account_profile<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<UserProfile, ControlFailure> {
    let user = client.me().map_err(map_api_error)?;
    Ok(UserProfile {
        id: user.id,
        email: user.email,
        username: user.username,
        role: user.role.to_string(),
        created_at_unix_ms: user.created_at.map(|at| at.timestamp_millis()),
    })
}

pub(super) fn change_password<T: HttpTransport>(
    client: &mut ControlClient<T>,
    current_password: &str,
    new_password: &str,
) -> Result<(), PasswordChangeError> {
    match client.change_password(current_password, new_password) {
        Ok(_) => Ok(()),
        Err(ApiError::InvalidCredentials) => Err(PasswordChangeError::CurrentPasswordRejected),
        Err(error) => Err(PasswordChangeError::Failed(map_api_error(error))),
    }
}

fn project_device(device: crate::api::Device) -> DeviceRecord {
    DeviceRecord {
        id: device.id,
        name: device.name,
        device_key: device.device_key,
        current: device.current.unwrap_or(false),
        trusted: device.trusted.unwrap_or(false),
        first_seen_at_unix_ms: device.first_seen_at.timestamp_millis(),
        last_seen_at_unix_ms: device.last_seen_at.timestamp_millis(),
        active_session_id: device.active_session_id,
    }
}

pub(super) fn list_devices<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<Vec<DeviceRecord>, ControlFailure> {
    let devices = client.list_devices().map_err(map_api_error)?;
    Ok(devices.into_iter().map(project_device).collect())
}

pub(super) fn rename_device<T: HttpTransport>(
    client: &ControlClient<T>,
    device_id: Uuid,
    name: &str,
) -> Result<DeviceRecord, ControlFailure> {
    client
        .rename_device(device_id, name)
        .map(project_device)
        .map_err(map_api_error)
}

pub(super) fn set_device_trusted<T: HttpTransport>(
    client: &ControlClient<T>,
    device_id: Uuid,
    trusted: bool,
) -> Result<DeviceRecord, ControlFailure> {
    client
        .set_device_trusted(device_id, trusted)
        .map(project_device)
        .map_err(map_api_error)
}

pub(super) fn revoke_device<T: HttpTransport>(
    client: &ControlClient<T>,
    device_id: Uuid,
) -> Result<(), ControlFailure> {
    client.revoke_device(device_id).map_err(map_api_error)
}

fn project_ui_preferences(preferences: wire::UiPreferences) -> UiPreferences {
    let Some(overlay) = preferences.session_overlay else {
        return UiPreferences::default();
    };
    UiPreferences {
        session_overlay: SessionOverlayPreferences {
            strip_preset: overlay.strip_preset.map(|preset| match preset {
                wire::SessionOverlayPreferencesStripPreset::Full => StripPreset::Full,
                wire::SessionOverlayPreferencesStripPreset::Minimal => StripPreset::Minimal,
                wire::SessionOverlayPreferencesStripPreset::Metrics => StripPreset::Metrics,
                wire::SessionOverlayPreferencesStripPreset::Custom => StripPreset::Custom,
                wire::SessionOverlayPreferencesStripPreset::Unknown(other) => {
                    StripPreset::Unknown(other)
                }
            }),
            strip_items: overlay.strip_items.map(|items| StripItems {
                signal: items.signal,
                identity: items.identity,
                codec: items.codec,
                metrics: items.metrics,
                hint: items.hint,
                capture: items.capture,
                exit: items.exit,
                mic: items.mic,
                fullscreen: items.fullscreen,
            }),
            strip_position: overlay.strip_position.map(|position| match position {
                wire::SessionOverlayPreferencesStripPosition::Top => StripPosition::Top,
                wire::SessionOverlayPreferencesStripPosition::Bottom => StripPosition::Bottom,
                wire::SessionOverlayPreferencesStripPosition::Left => StripPosition::Left,
                wire::SessionOverlayPreferencesStripPosition::Right => StripPosition::Right,
                wire::SessionOverlayPreferencesStripPosition::Unknown(other) => {
                    StripPosition::Unknown(other)
                }
            }),
            strip_auto_hide: overlay.strip_auto_hide.map(|hide| match hide {
                wire::SessionOverlayPreferencesStripAutoHide::OnCapture => StripAutoHide::OnCapture,
                wire::SessionOverlayPreferencesStripAutoHide::AlwaysVisible => {
                    StripAutoHide::AlwaysVisible
                }
                wire::SessionOverlayPreferencesStripAutoHide::NeverVisible => {
                    StripAutoHide::NeverVisible
                }
                wire::SessionOverlayPreferencesStripAutoHide::Unknown(other) => {
                    StripAutoHide::Unknown(other)
                }
            }),
        },
    }
}

fn wire_ui_preferences(patch: &UiPreferences) -> wire::UiPreferences {
    let overlay = &patch.session_overlay;
    wire::UiPreferences {
        session_overlay: Some(wire::SessionOverlayPreferences {
            strip_preset: overlay.strip_preset.as_ref().map(|preset| match preset {
                StripPreset::Full => wire::SessionOverlayPreferencesStripPreset::Full,
                StripPreset::Minimal => wire::SessionOverlayPreferencesStripPreset::Minimal,
                StripPreset::Metrics => wire::SessionOverlayPreferencesStripPreset::Metrics,
                StripPreset::Custom => wire::SessionOverlayPreferencesStripPreset::Custom,
                StripPreset::Unknown(other) => {
                    wire::SessionOverlayPreferencesStripPreset::Unknown(other.clone())
                }
            }),
            strip_items: overlay.strip_items.as_ref().map(|items| {
                wire::SessionOverlayPreferencesStripItems {
                    signal: items.signal,
                    identity: items.identity,
                    codec: items.codec,
                    metrics: items.metrics,
                    hint: items.hint,
                    capture: items.capture,
                    exit: items.exit,
                    mic: items.mic,
                    fullscreen: items.fullscreen,
                }
            }),
            strip_position: overlay
                .strip_position
                .as_ref()
                .map(|position| match position {
                    StripPosition::Top => wire::SessionOverlayPreferencesStripPosition::Top,
                    StripPosition::Bottom => wire::SessionOverlayPreferencesStripPosition::Bottom,
                    StripPosition::Left => wire::SessionOverlayPreferencesStripPosition::Left,
                    StripPosition::Right => wire::SessionOverlayPreferencesStripPosition::Right,
                    StripPosition::Unknown(other) => {
                        wire::SessionOverlayPreferencesStripPosition::Unknown(other.clone())
                    }
                }),
            strip_auto_hide: overlay.strip_auto_hide.as_ref().map(|hide| match hide {
                StripAutoHide::OnCapture => wire::SessionOverlayPreferencesStripAutoHide::OnCapture,
                StripAutoHide::AlwaysVisible => {
                    wire::SessionOverlayPreferencesStripAutoHide::AlwaysVisible
                }
                StripAutoHide::NeverVisible => {
                    wire::SessionOverlayPreferencesStripAutoHide::NeverVisible
                }
                StripAutoHide::Unknown(other) => {
                    wire::SessionOverlayPreferencesStripAutoHide::Unknown(other.clone())
                }
            }),
        }),
    }
}

pub(super) fn load_ui_preferences<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<UiPreferences, ControlFailure> {
    client
        .ui_preferences()
        .map(project_ui_preferences)
        .map_err(map_api_error)
}

pub(super) fn update_ui_preferences<T: HttpTransport>(
    client: &ControlClient<T>,
    patch: &UiPreferences,
) -> Result<UiPreferences, ControlFailure> {
    client
        .update_ui_preferences(&wire_ui_preferences(patch))
        .map(project_ui_preferences)
        .map_err(map_api_error)
}

fn project_region(region: Option<wire::RegionSettings>) -> RegionSettings {
    let Some(region) = region else {
        return RegionSettings::default();
    };
    RegionSettings {
        timezone: region.timezone,
        language: region.language.map(String::from),
        region_format: region.region_format.map(String::from),
    }
}

fn project_input(input: Option<wire::InputSettings>) -> InputSettings {
    let Some(input) = input else {
        return InputSettings::default();
    };
    InputSettings {
        keyboard: input.keyboard.map(|keyboard| KeyboardLayout {
            layout: String::from(keyboard.layout),
            variant: String::from(keyboard.variant),
        }),
        match_cursor: input.match_cursor.map(|mode| match mode {
            wire::InputSettingsMatchCursor::Auto => MatchCursor::Auto,
            wire::InputSettingsMatchCursor::On => MatchCursor::On,
            wire::InputSettingsMatchCursor::Off => MatchCursor::Off,
            wire::InputSettingsMatchCursor::Unknown(other) => MatchCursor::Unknown(other),
        }),
        // A non-finite number cannot come out of JSON, but the state compares by `PartialEq`, so
        // the guard costs nothing and keeps a NaN from ever moving `revision` forever.
        mouse_sensitivity: input.mouse_sensitivity.filter(|v| v.is_finite()),
        raw_mouse: input.raw_mouse,
        flip_scroll: input.flip_scroll,
        nintendo_layout: input.nintendo_layout,
    }
}

fn project_region_input(settings: wire::RegionInputSettings) -> RegionInput {
    let (default_region, default_input) = match settings.defaults {
        Some(defaults) => (
            project_region(defaults.region),
            project_input(defaults.input),
        ),
        None => (RegionSettings::default(), InputSettings::default()),
    };
    RegionInput {
        region: project_region(settings.region),
        input: project_input(settings.input),
        default_region,
        default_input,
        parked_session_stopped: settings.parked_session_stopped.unwrap_or(false),
    }
}

pub(super) fn load_region_input<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<RegionInput, ControlFailure> {
    client
        .region_input()
        .map(project_region_input)
        .map_err(map_api_error)
}

/// The descriptor document, or `None` when the server is older and answers `404`.
pub(super) fn load_settings_descriptor<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<Option<Value>, ControlFailure> {
    match client.settings_descriptor() {
        Ok(document) => Ok(Some(document)),
        Err(ApiError::NotFound) => Ok(None),
        Err(error) => Err(map_api_error(error)),
    }
}

/// The caller's effective Home layout (`GET /v1/me/home`, amendment 101), or `None` when an older
/// server answers `404`.
pub(super) fn load_home_layout<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<Option<Value>, ControlFailure> {
    match client.home_layout() {
        Ok(document) => Ok(Some(document)),
        Err(ApiError::NotFound) => Ok(None),
        Err(error) => Err(map_api_error(error)),
    }
}

pub(super) fn update_region_input<T: HttpTransport>(
    client: &ControlClient<T>,
    patch: &RegionInputPatch,
) -> Result<RegionInput, ControlFailure> {
    client
        .update_region_input(&patch.to_json())
        .map(project_region_input)
        .map_err(map_api_error)
}

fn project_profile_preferences(response: wire::ProfilePreferencesResponse) -> ProfilePreferences {
    ProfilePreferences {
        default_profile_id: response.default_profile_id,
        global_default_profile_id: response.global_default_profile_id,
        user_overrides_allowed: response.user_overrides_allowed,
        steam_dialogs: response.steam_dialogs.map(|dialogs| match dialogs {
            wire::ProfilePreferencesResponseSteamDialogs::Show => SteamDialogs::Show,
            wire::ProfilePreferencesResponseSteamDialogs::DismissSafe => SteamDialogs::DismissSafe,
            wire::ProfilePreferencesResponseSteamDialogs::Unknown(other) => {
                SteamDialogs::Unknown(other)
            }
        }),
    }
}

pub(super) fn load_profile_preferences<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<ProfilePreferences, ControlFailure> {
    client
        .profile_preferences()
        .map(project_profile_preferences)
        .map_err(map_api_error)
}

pub(super) fn update_profile_preferences<T: HttpTransport>(
    client: &ControlClient<T>,
    patch: &ProfilePreferencesPatch,
) -> Result<ProfilePreferences, ControlFailure> {
    client
        .update_profile_preferences(&patch.to_json())
        .map(project_profile_preferences)
        .map_err(map_api_error)
}

pub(super) fn load_play_history<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<Vec<PlayHistoryEntry>, ControlFailure> {
    let list = client.play_history().map_err(map_api_error)?;
    Ok(list
        .items
        .into_iter()
        .map(|item| PlayHistoryEntry {
            app_id: item.app_id,
            last_played_at_unix_ms: item.last_played_at.timestamp_millis(),
            sessions: item.sessions.get(),
            total_seconds: item.total_seconds,
        })
        .collect())
}

pub(super) fn load_storage<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<Vec<StorageItem>, ControlFailure> {
    let list = client.my_storage().map_err(map_api_error)?;
    Ok(list
        .items
        .into_iter()
        .map(|item| StorageItem {
            app_id: item.app_id,
            app_name: item.app_name,
            bytes_used: u64::try_from(item.bytes_used).unwrap_or(0),
            last_used_at_unix_ms: item.last_used_at.map(|at| at.timestamp_millis()),
        })
        .collect())
}

pub(super) fn session_history<T: HttpTransport>(
    client: &ControlClient<T>,
    cursor: Option<&str>,
) -> Result<SessionHistory, ControlFailure> {
    let list = client.list_sessions(None, cursor).map_err(map_api_error)?;
    Ok(SessionHistory {
        items: list.items.into_iter().map(project_session).collect(),
        // The deployed server sends `""` on the last page (quasar#99), as for the app list.
        next_cursor: list.next_cursor.filter(|cursor| !cursor.is_empty()),
    })
}

pub(super) fn keep_steam_warm<T: HttpTransport>(
    client: &ControlClient<T>,
) -> Result<(), ControlFailure> {
    client.keep_steam_warm().map_err(map_api_error)
}

pub(super) fn update_session_display<T: HttpTransport>(
    client: &ControlClient<T>,
    session_id: Uuid,
    update: &DisplayUpdate,
) -> Result<SessionRecord, ControlFailure> {
    let size = |value: Option<u32>| -> Result<Option<i32>, ControlFailure> {
        value
            .map(i32::try_from)
            .transpose()
            .map_err(|_| ControlFailure::other("display size out of range", false))
    };
    let request = wire::SessionDisplayUpdate {
        render_width: size(update.render_width)?,
        render_height: size(update.render_height)?,
        stream_width: size(update.stream_width)?,
        stream_height: size(update.stream_height)?,
        ui_scale: update.ui_scale,
    };
    client
        .update_session_display(session_id, &request)
        .map(project_session)
        .map_err(map_api_error)
}

pub(super) fn load_session_verdict<T: HttpTransport>(
    client: &ControlClient<T>,
    session_id: Uuid,
) -> Result<SessionVerdict, ControlFailure> {
    let wire = client.session_verdict(session_id).map_err(map_api_error)?;
    Ok(SessionVerdict {
        session_id,
        verdict: wire.verdict,
        reason: wire.reason,
        evidence_tier: wire.evidence_tier,
        falsifiers: wire
            .falsifiers
            .into_iter()
            .map(|f| VerdictFalsifier {
                name: f.name,
                estimator: f.estimator,
                op: f.op,
                value: f.value,
                threshold: f.threshold,
                unit: f.unit,
                holds: f.holds,
                n: f.n,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(position: Option<StripPosition>, items: Option<StripItems>) -> UiPreferences {
        UiPreferences {
            session_overlay: SessionOverlayPreferences {
                strip_preset: Some(StripPreset::Full),
                strip_items: items,
                strip_position: position,
                strip_auto_hide: Some(StripAutoHide::OnCapture),
            },
        }
    }

    #[test]
    fn an_edit_to_the_value_already_held_sends_nothing() {
        let current = overlay(Some(StripPosition::Top), None);
        let edit = UiPreferencesEdit {
            strip_position: Some(StripPosition::Top),
            strip_preset: Some(StripPreset::Full),
            ..UiPreferencesEdit::default()
        };
        assert_eq!(ui_preferences_patch(&current, &edit), None);
        assert_eq!(
            ui_preferences_patch(&current, &UiPreferencesEdit::default()),
            None
        );
    }

    #[test]
    fn only_the_edited_ui_preference_is_sent() {
        let current = overlay(Some(StripPosition::Top), None);
        let edit = UiPreferencesEdit {
            strip_position: Some(StripPosition::Left),
            ..UiPreferencesEdit::default()
        };
        let patch = ui_preferences_patch(&current, &edit).expect("a change");
        let body = serde_json::to_value(wire_ui_preferences(&patch)).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "session_overlay": { "strip_position": "left" } })
        );
    }

    #[test]
    fn an_edited_strip_item_is_merged_and_the_whole_set_is_sent() {
        let current = overlay(
            None,
            Some(StripItems {
                metrics: Some(false),
                ..StripItems::default()
            }),
        );
        let edit = UiPreferencesEdit {
            strip_items: Some(StripItems {
                codec: Some(false),
                ..StripItems::default()
            }),
            ..UiPreferencesEdit::default()
        };
        let patch = ui_preferences_patch(&current, &edit).expect("a change");
        let body = serde_json::to_value(wire_ui_preferences(&patch)).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "session_overlay": { "strip_items":
                { "metrics": false, "codec": false } } })
        );
    }

    fn region_input() -> RegionInput {
        RegionInput {
            region: RegionSettings {
                timezone: Some("Europe/London".into()),
                language: Some("en-GB".into()),
                region_format: None,
            },
            input: InputSettings {
                keyboard: Some(KeyboardLayout {
                    layout: "gb".into(),
                    variant: String::new(),
                }),
                mouse_sensitivity: Some(1.0),
                ..InputSettings::default()
            },
            ..RegionInput::default()
        }
    }

    #[test]
    fn a_region_edit_sends_what_it_names_and_null_only_for_an_explicit_clear() {
        let current = region_input();
        let edit = RegionInputPatch {
            timezone: Some(FieldUpdate::Clear),
            keyboard: Some(FieldUpdate::Set(KeyboardLayout {
                layout: "de".into(),
                variant: "nodeadkeys".into(),
            })),
            ..RegionInputPatch::default()
        };
        let patch = region_input_patch(&current, &edit).expect("a change");
        assert_eq!(
            patch.to_json(),
            serde_json::json!({
                "region": { "timezone": null },
                "input": { "keyboard": { "layout": "de", "variant": "nodeadkeys" } }
            })
        );
    }

    #[test]
    fn a_region_edit_that_changes_nothing_sends_nothing() {
        let current = region_input();
        assert_eq!(
            region_input_patch(&current, &RegionInputPatch::default()),
            None
        );
        let no_op = RegionInputPatch {
            timezone: Some(FieldUpdate::Set("Europe/London".into())),
            region_format: Some(FieldUpdate::Clear),
            mouse_sensitivity: Some(FieldUpdate::Set(1.0)),
            ..RegionInputPatch::default()
        };
        assert_eq!(region_input_patch(&current, &no_op), None);
    }

    #[test]
    fn profile_preferences_clear_the_default_and_leave_unnamed_fields_alone() {
        let current = ProfilePreferences {
            default_profile_id: Some("high".into()),
            steam_dialogs: Some(SteamDialogs::Show),
            ..ProfilePreferences::default()
        };
        let clear = ProfilePreferencesPatch {
            default_profile_id: Some(FieldUpdate::Clear),
            steam_dialogs: None,
        };
        let patch = profile_preferences_patch(&current, &clear).expect("a change");
        assert_eq!(
            patch.to_json(),
            serde_json::json!({ "default_profile_id": null })
        );
        let dialogs = ProfilePreferencesPatch {
            default_profile_id: None,
            steam_dialogs: Some(SteamDialogs::DismissSafe),
        };
        let patch = profile_preferences_patch(&current, &dialogs).expect("a change");
        assert_eq!(
            patch.to_json(),
            serde_json::json!({ "steam_dialogs": "dismiss_safe" })
        );
        let same = ProfilePreferencesPatch {
            default_profile_id: Some(FieldUpdate::Set("high".into())),
            steam_dialogs: Some(SteamDialogs::Show),
        };
        assert_eq!(profile_preferences_patch(&current, &same), None);
    }

    #[test]
    fn display_updates_are_validated_locally() {
        let ok = DisplayUpdate {
            render_width: Some(2560),
            render_height: Some(1440),
            ui_scale: Some(1.5),
            ..DisplayUpdate::default()
        };
        assert!(ok.validate().is_ok());
        for bad in [
            DisplayUpdate::default(),
            DisplayUpdate {
                render_width: Some(2560),
                ..DisplayUpdate::default()
            },
            DisplayUpdate {
                render_width: Some(2561),
                render_height: Some(1440),
                ..DisplayUpdate::default()
            },
            DisplayUpdate {
                ui_scale: Some(f64::NAN),
                ..DisplayUpdate::default()
            },
            DisplayUpdate {
                ui_scale: Some(3.5),
                ..DisplayUpdate::default()
            },
            DisplayUpdate {
                stream_height: Some(720),
                ..DisplayUpdate::default()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_password_change_never_prints_the_passwords() {
        let change = PasswordChange::new("old-secret".into(), "new-secret".into());
        let printed = format!("{:?}", AccountAction::ChangePassword(change));
        assert!(!printed.contains("secret"), "{printed}");
    }
}

#[cfg(test)]
mod policy_tests;
