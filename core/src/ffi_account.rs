//! The UniFFI mirror of the Player's account state and actions (P06-097 / ACC-72).
//!
//! [`crate::player::AccountState`] crosses the boundary as [`FfiAccountState`], on
//! `FfiPlayerState::account`; the actions ride as appended `FfiPlayerAction` variants and are
//! mapped back here. Every resource has the same three-part shape as in the core: a status, the
//! last value the server confirmed, and the failure of the last request (the same
//! `FfiPlayerProblem` a shell already renders for the sticky problem).
//!
//! Additive only. Every enum here is new, so its variants can be ordered freely today; from the
//! first release on, new variants go on the end. Record fields a shell may build (the edit
//! payloads) carry UniFFI defaults so a later field does not break a Swift call site.
//!
//! Edits carry only what changes: a `nil` field in any edit record is left alone, and a field
//! that can be cleared takes an explicit `Clear`. The read shapes (`FfiRegionSettings`,
//! `FfiInputSettings`, `FfiUiPreferences`) are never sent back.

use crate::ffi_player::{
    project_problem, project_session_record, FfiPlayerProblem, FfiSessionRecord,
};
use crate::player::{
    AccountResource, AccountState, AccountStatus, DeviceRecord, DisplayUpdate, FieldUpdate,
    InputSettings, KeyboardLayout, MatchCursor, PasswordChangeFailure, PasswordChangeState,
    PlayHistoryEntry, ProfilePreferences, ProfilePreferencesPatch, RegionInput, RegionInputPatch,
    RegionSettings, SessionDisplay, SessionHistory, SteamDialogs, StripAutoHide, StripItems,
    StripPosition, StripPreset, UiPreferences, UiPreferencesEdit, UserProfile,
};

// --- shared --------------------------------------------------------------------------------

/// Where one account resource is in its load/save cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAccountStatus {
    Unloaded,
    Loading,
    Ready,
    /// A write is in flight; the value is the last confirmed one.
    Saving,
    /// The last request failed; `failure` says why and the value (if any) is the last good one.
    Failed,
}

fn status(status: AccountStatus) -> FfiAccountStatus {
    match status {
        AccountStatus::Unloaded => FfiAccountStatus::Unloaded,
        AccountStatus::Loading => FfiAccountStatus::Loading,
        AccountStatus::Ready => FfiAccountStatus::Ready,
        AccountStatus::Saving => FfiAccountStatus::Saving,
        AccountStatus::Failed => FfiAccountStatus::Failed,
    }
}

/// The status and failure of `resource`, with its value projected by `f`.
fn split<T, U>(
    resource: &AccountResource<T>,
    f: impl FnOnce(&T) -> U,
) -> (FfiAccountStatus, Option<U>, Option<FfiPlayerProblem>) {
    (
        status(resource.status),
        resource.value.as_ref().map(f),
        resource.failure.as_ref().map(project_problem),
    )
}

// --- profile and password ------------------------------------------------------------------

/// The signed-in user (`GET /v1/me`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiUserProfile {
    pub id: String,
    pub email: String,
    pub username: String,
    /// `user`, `admin`, or a role this build does not know, verbatim.
    pub role: String,
    pub created_at_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiProfileResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiUserProfile>,
    pub failure: Option<FfiPlayerProblem>,
}

/// Why a password change did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPasswordChangeFailure {
    /// The server address is plain HTTP: nothing was sent (or the server refused it as such).
    /// Show the problem's message and point the person at an `https://` address.
    HttpsRequired,
    /// The server did not accept the current password.
    CurrentPasswordRejected,
    /// Anything else; the problem's message says what.
    Rejected,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiPasswordChangeState {
    Idle,
    Changing,
    /// Changed. Every token was revoked, so the player is signed out: ask for the new password.
    Changed,
    Failed {
        reason: FfiPasswordChangeFailure,
        problem: FfiPlayerProblem,
    },
}

// --- devices -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiDevice {
    pub id: String,
    pub name: Option<String>,
    pub device_key: Option<String>,
    /// The device this player runs on. It cannot be revoked from here; sign out instead.
    pub current: bool,
    pub trusted: bool,
    pub first_seen_at_unix_ms: i64,
    pub last_seen_at_unix_ms: i64,
    pub active_session_id: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDevicesResource {
    pub status: FfiAccountStatus,
    pub value: Option<Vec<FfiDevice>>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- ui preferences ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiStripPreset {
    Full,
    Minimal,
    Metrics,
    Custom,
    Unknown { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiStripPosition {
    Top,
    Bottom,
    Left,
    Right,
    Unknown { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiStripAutoHide {
    OnCapture,
    AlwaysVisible,
    NeverVisible,
    Unknown { value: String },
}

/// Per-item strip visibility; `nil` reads as visible.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct FfiStripItems {
    #[uniffi(default = None)]
    pub signal: Option<bool>,
    #[uniffi(default = None)]
    pub identity: Option<bool>,
    #[uniffi(default = None)]
    pub codec: Option<bool>,
    #[uniffi(default = None)]
    pub metrics: Option<bool>,
    #[uniffi(default = None)]
    pub hint: Option<bool>,
    #[uniffi(default = None)]
    pub capture: Option<bool>,
    #[uniffi(default = None)]
    pub exit: Option<bool>,
    #[uniffi(default = None)]
    pub mic: Option<bool>,
    #[uniffi(default = None)]
    pub fullscreen: Option<bool>,
}

/// The overlay's synced presentation. `nil` reads as "no value" and, in an update, as "leave it".
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct FfiSessionOverlayPreferences {
    #[uniffi(default = None)]
    pub strip_preset: Option<FfiStripPreset>,
    #[uniffi(default = None)]
    pub strip_items: Option<FfiStripItems>,
    #[uniffi(default = None)]
    pub strip_position: Option<FfiStripPosition>,
    #[uniffi(default = None)]
    pub strip_auto_hide: Option<FfiStripAutoHide>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiUiPreferences {
    pub session_overlay: FfiSessionOverlayPreferences,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiUiPreferencesResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiUiPreferences>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- region and input ----------------------------------------------------------------------

/// `nil` is "not set": it resolves to the install default.
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct FfiRegionSettings {
    #[uniffi(default = None)]
    pub timezone: Option<String>,
    #[uniffi(default = None)]
    pub language: Option<String>,
    #[uniffi(default = None)]
    pub region_format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiKeyboardLayout {
    pub layout: String,
    /// `""` for the basic variant.
    pub variant: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiMatchCursor {
    Auto,
    On,
    Off,
    Unknown { value: String },
}

#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct FfiInputSettings {
    #[uniffi(default = None)]
    pub keyboard: Option<FfiKeyboardLayout>,
    #[uniffi(default = None)]
    pub match_cursor: Option<FfiMatchCursor>,
    /// 0.25 to 4.
    #[uniffi(default = None)]
    pub mouse_sensitivity: Option<f64>,
    #[uniffi(default = None)]
    pub raw_mouse: Option<bool>,
    #[uniffi(default = None)]
    pub flip_scroll: Option<bool>,
    #[uniffi(default = None)]
    pub nintendo_layout: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiRegionInput {
    pub region: FfiRegionSettings,
    pub input: FfiInputSettings,
    pub default_region: FfiRegionSettings,
    pub default_input: FfiInputSettings,
    /// The last update stopped the parked (warm Steam) session.
    pub parked_session_stopped: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiRegionInputResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiRegionInput>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- profile preferences -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSteamDialogs {
    Show,
    DismissSafe,
    Unknown { value: String },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiProfilePreferences {
    pub default_profile_id: Option<String>,
    pub global_default_profile_id: Option<String>,
    pub user_overrides_allowed: Option<bool>,
    pub steam_dialogs: Option<FfiSteamDialogs>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiProfilePreferencesResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiProfilePreferences>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- history -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiPlayHistoryEntry {
    pub app_id: String,
    pub last_played_at_unix_ms: i64,
    pub sessions: u64,
    pub total_seconds: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPlayHistoryResource {
    pub status: FfiAccountStatus,
    pub value: Option<Vec<FfiPlayHistoryEntry>>,
    pub failure: Option<FfiPlayerProblem>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionHistory {
    pub items: Vec<FfiSessionRecord>,
    /// `true` while `LoadMoreSessionHistory` has another page to fetch.
    pub has_more: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionHistoryResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiSessionHistory>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- steam warm and display ----------------------------------------------------------------

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSteamWarmResource {
    pub status: FfiAccountStatus,
    /// When the server last acknowledged the heartbeat, UNIX ms.
    pub last_acknowledged_at_unix_ms: Option<i64>,
    pub failure: Option<FfiPlayerProblem>,
}

/// The display values the server last acknowledged for `session_id`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiSessionDisplay {
    pub session_id: String,
    pub render_width: Option<u32>,
    pub render_height: Option<u32>,
    pub ui_scale: Option<f64>,
    pub stream_width: Option<u32>,
    pub stream_height: Option<u32>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionDisplayResource {
    pub status: FfiAccountStatus,
    pub value: Option<FfiSessionDisplay>,
    pub failure: Option<FfiPlayerProblem>,
}

// --- the whole -----------------------------------------------------------------------------

/// Everything the account pages and the HUD's synced preferences render.
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiAccountState {
    pub profile: FfiProfileResource,
    pub password_change: FfiPasswordChangeState,
    pub devices: FfiDevicesResource,
    pub ui_preferences: FfiUiPreferencesResource,
    pub region_input: FfiRegionInputResource,
    pub profile_preferences: FfiProfilePreferencesResource,
    pub play_history: FfiPlayHistoryResource,
    pub session_history: FfiSessionHistoryResource,
    pub steam_warm: FfiSteamWarmResource,
    pub session_display: FfiSessionDisplayResource,
}

// --- core → FFI ----------------------------------------------------------------------------

fn profile(value: &UserProfile) -> FfiUserProfile {
    FfiUserProfile {
        id: value.id.to_string(),
        email: value.email.clone(),
        username: value.username.clone(),
        role: value.role.clone(),
        created_at_unix_ms: value.created_at_unix_ms,
    }
}

fn device(value: &DeviceRecord) -> FfiDevice {
    FfiDevice {
        id: value.id.to_string(),
        name: value.name.clone(),
        device_key: value.device_key.clone(),
        current: value.current,
        trusted: value.trusted,
        first_seen_at_unix_ms: value.first_seen_at_unix_ms,
        last_seen_at_unix_ms: value.last_seen_at_unix_ms,
        active_session_id: value.active_session_id.map(|id| id.to_string()),
    }
}

fn strip_preset(value: &StripPreset) -> FfiStripPreset {
    match value {
        StripPreset::Full => FfiStripPreset::Full,
        StripPreset::Minimal => FfiStripPreset::Minimal,
        StripPreset::Metrics => FfiStripPreset::Metrics,
        StripPreset::Custom => FfiStripPreset::Custom,
        StripPreset::Unknown(value) => FfiStripPreset::Unknown {
            value: value.clone(),
        },
    }
}

fn strip_position(value: &StripPosition) -> FfiStripPosition {
    match value {
        StripPosition::Top => FfiStripPosition::Top,
        StripPosition::Bottom => FfiStripPosition::Bottom,
        StripPosition::Left => FfiStripPosition::Left,
        StripPosition::Right => FfiStripPosition::Right,
        StripPosition::Unknown(value) => FfiStripPosition::Unknown {
            value: value.clone(),
        },
    }
}

fn strip_auto_hide(value: &StripAutoHide) -> FfiStripAutoHide {
    match value {
        StripAutoHide::OnCapture => FfiStripAutoHide::OnCapture,
        StripAutoHide::AlwaysVisible => FfiStripAutoHide::AlwaysVisible,
        StripAutoHide::NeverVisible => FfiStripAutoHide::NeverVisible,
        StripAutoHide::Unknown(value) => FfiStripAutoHide::Unknown {
            value: value.clone(),
        },
    }
}

fn strip_items(value: &StripItems) -> FfiStripItems {
    FfiStripItems {
        signal: value.signal,
        identity: value.identity,
        codec: value.codec,
        metrics: value.metrics,
        hint: value.hint,
        capture: value.capture,
        exit: value.exit,
        mic: value.mic,
        fullscreen: value.fullscreen,
    }
}

fn ui_preferences(value: &UiPreferences) -> FfiUiPreferences {
    let overlay = &value.session_overlay;
    FfiUiPreferences {
        session_overlay: FfiSessionOverlayPreferences {
            strip_preset: overlay.strip_preset.as_ref().map(strip_preset),
            strip_items: overlay.strip_items.as_ref().map(strip_items),
            strip_position: overlay.strip_position.as_ref().map(strip_position),
            strip_auto_hide: overlay.strip_auto_hide.as_ref().map(strip_auto_hide),
        },
    }
}

fn region(value: &RegionSettings) -> FfiRegionSettings {
    FfiRegionSettings {
        timezone: value.timezone.clone(),
        language: value.language.clone(),
        region_format: value.region_format.clone(),
    }
}

fn match_cursor(value: &MatchCursor) -> FfiMatchCursor {
    match value {
        MatchCursor::Auto => FfiMatchCursor::Auto,
        MatchCursor::On => FfiMatchCursor::On,
        MatchCursor::Off => FfiMatchCursor::Off,
        MatchCursor::Unknown(value) => FfiMatchCursor::Unknown {
            value: value.clone(),
        },
    }
}

fn input(value: &InputSettings) -> FfiInputSettings {
    FfiInputSettings {
        keyboard: value.keyboard.as_ref().map(|k| FfiKeyboardLayout {
            layout: k.layout.clone(),
            variant: k.variant.clone(),
        }),
        match_cursor: value.match_cursor.as_ref().map(match_cursor),
        mouse_sensitivity: value.mouse_sensitivity,
        raw_mouse: value.raw_mouse,
        flip_scroll: value.flip_scroll,
        nintendo_layout: value.nintendo_layout,
    }
}

fn region_input(value: &RegionInput) -> FfiRegionInput {
    FfiRegionInput {
        region: region(&value.region),
        input: input(&value.input),
        default_region: region(&value.default_region),
        default_input: input(&value.default_input),
        parked_session_stopped: value.parked_session_stopped,
    }
}

fn steam_dialogs(value: &SteamDialogs) -> FfiSteamDialogs {
    match value {
        SteamDialogs::Show => FfiSteamDialogs::Show,
        SteamDialogs::DismissSafe => FfiSteamDialogs::DismissSafe,
        SteamDialogs::Unknown(value) => FfiSteamDialogs::Unknown {
            value: value.clone(),
        },
    }
}

fn profile_preferences(value: &ProfilePreferences) -> FfiProfilePreferences {
    FfiProfilePreferences {
        default_profile_id: value.default_profile_id.clone(),
        global_default_profile_id: value.global_default_profile_id.clone(),
        user_overrides_allowed: value.user_overrides_allowed,
        steam_dialogs: value.steam_dialogs.as_ref().map(steam_dialogs),
    }
}

fn play_history(value: &PlayHistoryEntry) -> FfiPlayHistoryEntry {
    FfiPlayHistoryEntry {
        app_id: value.app_id.to_string(),
        last_played_at_unix_ms: value.last_played_at_unix_ms,
        sessions: value.sessions,
        total_seconds: value.total_seconds,
    }
}

fn session_history(value: &SessionHistory) -> FfiSessionHistory {
    FfiSessionHistory {
        items: value.items.iter().map(project_session_record).collect(),
        has_more: value.next_cursor.is_some(),
    }
}

fn session_display(value: &SessionDisplay) -> FfiSessionDisplay {
    FfiSessionDisplay {
        session_id: value.session_id.to_string(),
        render_width: value.render_width,
        render_height: value.render_height,
        ui_scale: value.ui_scale,
        stream_width: value.stream_width,
        stream_height: value.stream_height,
    }
}

/// The FFI projection of [`AccountState`].
pub(crate) fn project_account(state: &AccountState) -> FfiAccountState {
    let (s, value, failure) = split(&state.profile, profile);
    let profile = FfiProfileResource {
        status: s,
        value,
        failure,
    };
    let password_change = match &state.password_change {
        PasswordChangeState::Idle => FfiPasswordChangeState::Idle,
        PasswordChangeState::Changing => FfiPasswordChangeState::Changing,
        PasswordChangeState::Changed => FfiPasswordChangeState::Changed,
        PasswordChangeState::Failed { reason, problem } => FfiPasswordChangeState::Failed {
            reason: match reason {
                PasswordChangeFailure::HttpsRequired => FfiPasswordChangeFailure::HttpsRequired,
                PasswordChangeFailure::CurrentPasswordRejected => {
                    FfiPasswordChangeFailure::CurrentPasswordRejected
                }
                PasswordChangeFailure::Rejected => FfiPasswordChangeFailure::Rejected,
            },
            problem: project_problem(problem),
        },
    };
    let (s, value, failure) = split(&state.devices, |d| d.iter().map(device).collect());
    let devices = FfiDevicesResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.ui_preferences, ui_preferences);
    let ui_preferences = FfiUiPreferencesResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.region_input, region_input);
    let region_input = FfiRegionInputResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.profile_preferences, profile_preferences);
    let profile_preferences = FfiProfilePreferencesResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.play_history, |e| {
        e.iter().map(play_history).collect()
    });
    let play_history = FfiPlayHistoryResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.session_history, session_history);
    let session_history = FfiSessionHistoryResource {
        status: s,
        value,
        failure,
    };
    let (s, value, failure) = split(&state.steam_warm, |at| *at);
    let steam_warm = FfiSteamWarmResource {
        status: s,
        last_acknowledged_at_unix_ms: value,
        failure,
    };
    let (s, value, failure) = split(&state.session_display, session_display);
    let session_display = FfiSessionDisplayResource {
        status: s,
        value,
        failure,
    };
    FfiAccountState {
        profile,
        password_change,
        devices,
        ui_preferences,
        region_input,
        profile_preferences,
        play_history,
        session_history,
        steam_warm,
        session_display,
    }
}

// --- edits (FFI → core) --------------------------------------------------------------------
//
// One rule across every edit record: a field left `nil` is not touched. Where the route lets a
// field be cleared, its type is an `…Update` enum, and `Clear` is the only way to unset it.

/// A change to a text field that can be cleared.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTextUpdate {
    Set { value: String },
    Clear,
}

/// A change to a yes/no field that can be cleared (back to the install default).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiFlagUpdate {
    Set { value: bool },
    Clear,
}

/// A change to a number field that can be cleared.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum FfiNumberUpdate {
    Set { value: f64 },
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiKeyboardUpdate {
    Set { value: FfiKeyboardLayout },
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiMatchCursorUpdate {
    Set { value: FfiMatchCursor },
    Clear,
}

/// An edit to the overlay preferences. Only the fields set change; the route cannot clear one.
/// `strip_items` names only the items to change (`nil` items are left as they are).
#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct FfiUiPreferencesEdit {
    #[uniffi(default = None)]
    pub strip_preset: Option<FfiStripPreset>,
    #[uniffi(default = None)]
    pub strip_items: Option<FfiStripItems>,
    #[uniffi(default = None)]
    pub strip_position: Option<FfiStripPosition>,
    #[uniffi(default = None)]
    pub strip_auto_hide: Option<FfiStripAutoHide>,
}

/// An edit to the Region and Input settings. `nil` leaves a field alone; `Clear` unsets it so it
/// falls back to the install default. An empty edit sends nothing.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct FfiRegionInputEdit {
    #[uniffi(default = None)]
    pub timezone: Option<FfiTextUpdate>,
    #[uniffi(default = None)]
    pub language: Option<FfiTextUpdate>,
    #[uniffi(default = None)]
    pub region_format: Option<FfiTextUpdate>,
    #[uniffi(default = None)]
    pub keyboard: Option<FfiKeyboardUpdate>,
    #[uniffi(default = None)]
    pub match_cursor: Option<FfiMatchCursorUpdate>,
    #[uniffi(default = None)]
    pub mouse_sensitivity: Option<FfiNumberUpdate>,
    #[uniffi(default = None)]
    pub raw_mouse: Option<FfiFlagUpdate>,
    #[uniffi(default = None)]
    pub flip_scroll: Option<FfiFlagUpdate>,
    #[uniffi(default = None)]
    pub nintendo_layout: Option<FfiFlagUpdate>,
}

fn text_update(value: FfiTextUpdate) -> FieldUpdate<String> {
    match value {
        FfiTextUpdate::Set { value } => FieldUpdate::Set(value),
        FfiTextUpdate::Clear => FieldUpdate::Clear,
    }
}

fn flag_update(value: FfiFlagUpdate) -> FieldUpdate<bool> {
    match value {
        FfiFlagUpdate::Set { value } => FieldUpdate::Set(value),
        FfiFlagUpdate::Clear => FieldUpdate::Clear,
    }
}

fn match_cursor_from_ffi(value: FfiMatchCursor) -> MatchCursor {
    match value {
        FfiMatchCursor::Auto => MatchCursor::Auto,
        FfiMatchCursor::On => MatchCursor::On,
        FfiMatchCursor::Off => MatchCursor::Off,
        FfiMatchCursor::Unknown { value } => MatchCursor::Unknown(value),
    }
}

pub(crate) fn ui_preferences_edit_from_ffi(value: FfiUiPreferencesEdit) -> UiPreferencesEdit {
    UiPreferencesEdit {
        strip_preset: value.strip_preset.map(|v| match v {
            FfiStripPreset::Full => StripPreset::Full,
            FfiStripPreset::Minimal => StripPreset::Minimal,
            FfiStripPreset::Metrics => StripPreset::Metrics,
            FfiStripPreset::Custom => StripPreset::Custom,
            FfiStripPreset::Unknown { value } => StripPreset::Unknown(value),
        }),
        strip_items: value.strip_items.map(|v| StripItems {
            signal: v.signal,
            identity: v.identity,
            codec: v.codec,
            metrics: v.metrics,
            hint: v.hint,
            capture: v.capture,
            exit: v.exit,
            mic: v.mic,
            fullscreen: v.fullscreen,
        }),
        strip_position: value.strip_position.map(|v| match v {
            FfiStripPosition::Top => StripPosition::Top,
            FfiStripPosition::Bottom => StripPosition::Bottom,
            FfiStripPosition::Left => StripPosition::Left,
            FfiStripPosition::Right => StripPosition::Right,
            FfiStripPosition::Unknown { value } => StripPosition::Unknown(value),
        }),
        strip_auto_hide: value.strip_auto_hide.map(|v| match v {
            FfiStripAutoHide::OnCapture => StripAutoHide::OnCapture,
            FfiStripAutoHide::AlwaysVisible => StripAutoHide::AlwaysVisible,
            FfiStripAutoHide::NeverVisible => StripAutoHide::NeverVisible,
            FfiStripAutoHide::Unknown { value } => StripAutoHide::Unknown(value),
        }),
    }
}

pub(crate) fn region_input_edit_from_ffi(value: FfiRegionInputEdit) -> RegionInputPatch {
    RegionInputPatch {
        timezone: value.timezone.map(text_update),
        language: value.language.map(text_update),
        region_format: value.region_format.map(text_update),
        keyboard: value.keyboard.map(|update| match update {
            FfiKeyboardUpdate::Set { value } => FieldUpdate::Set(KeyboardLayout {
                layout: value.layout,
                variant: value.variant,
            }),
            FfiKeyboardUpdate::Clear => FieldUpdate::Clear,
        }),
        match_cursor: value.match_cursor.map(|update| match update {
            FfiMatchCursorUpdate::Set { value } => FieldUpdate::Set(match_cursor_from_ffi(value)),
            FfiMatchCursorUpdate::Clear => FieldUpdate::Clear,
        }),
        mouse_sensitivity: value.mouse_sensitivity.map(|update| match update {
            FfiNumberUpdate::Set { value } => FieldUpdate::Set(value),
            FfiNumberUpdate::Clear => FieldUpdate::Clear,
        }),
        raw_mouse: value.raw_mouse.map(flag_update),
        flip_scroll: value.flip_scroll.map(flag_update),
        nintendo_layout: value.nintendo_layout.map(flag_update),
    }
}

pub(crate) fn profile_preferences_edit_from_ffi(
    default_profile_id: Option<FfiTextUpdate>,
    steam_dialogs: Option<FfiSteamDialogs>,
) -> ProfilePreferencesPatch {
    ProfilePreferencesPatch {
        default_profile_id: default_profile_id.map(text_update),
        steam_dialogs: steam_dialogs.map(|value| match value {
            FfiSteamDialogs::Show => SteamDialogs::Show,
            FfiSteamDialogs::DismissSafe => SteamDialogs::DismissSafe,
            FfiSteamDialogs::Unknown { value } => SteamDialogs::Unknown(value),
        }),
    }
}

pub(crate) fn display_update_from_ffi(
    render_width: Option<u32>,
    render_height: Option<u32>,
    ui_scale: Option<f64>,
    stream_width: Option<u32>,
    stream_height: Option<u32>,
) -> DisplayUpdate {
    DisplayUpdate {
        render_width,
        render_height,
        ui_scale,
        stream_width,
        stream_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::SessionOverlayPreferences;

    #[test]
    fn the_default_account_state_projects_as_unloaded_everywhere() {
        let projected = project_account(&AccountState::default());
        assert_eq!(projected.profile.status, FfiAccountStatus::Unloaded);
        assert!(matches!(
            projected.password_change,
            FfiPasswordChangeState::Idle
        ));
        assert_eq!(projected.devices.value, None);
        assert!(projected.session_display.failure.is_none());
        assert_eq!(projected.steam_warm.last_acknowledged_at_unix_ms, None);
    }

    #[test]
    fn an_empty_region_edit_touches_nothing_and_clear_is_explicit() {
        // The bug this shape closes: a page that sends a default-constructed edit must not wipe
        // every field. `nil` is "leave it"; only `Clear` unsets.
        assert_eq!(
            region_input_edit_from_ffi(FfiRegionInputEdit::default()),
            RegionInputPatch::default()
        );
        let edit = region_input_edit_from_ffi(FfiRegionInputEdit {
            timezone: Some(FfiTextUpdate::Clear),
            mouse_sensitivity: Some(FfiNumberUpdate::Set { value: 1.5 }),
            keyboard: Some(FfiKeyboardUpdate::Set {
                value: FfiKeyboardLayout {
                    layout: "de".into(),
                    variant: String::new(),
                },
            }),
            ..FfiRegionInputEdit::default()
        });
        assert_eq!(edit.timezone, Some(FieldUpdate::Clear));
        assert_eq!(edit.mouse_sensitivity, Some(FieldUpdate::Set(1.5)));
        assert_eq!(edit.language, None);
        assert!(matches!(edit.keyboard, Some(FieldUpdate::Set(_))));
    }

    #[test]
    fn a_ui_edit_carries_only_what_it_names_including_unknown_values() {
        let edit = ui_preferences_edit_from_ffi(FfiUiPreferencesEdit {
            strip_preset: Some(FfiStripPreset::Unknown {
                value: "compact".into(),
            }),
            strip_items: Some(FfiStripItems {
                mic: Some(false),
                ..FfiStripItems::default()
            }),
            ..FfiUiPreferencesEdit::default()
        });
        assert_eq!(
            edit,
            UiPreferencesEdit {
                strip_preset: Some(StripPreset::Unknown("compact".into())),
                strip_items: Some(StripItems {
                    mic: Some(false),
                    ..StripItems::default()
                }),
                strip_position: None,
                strip_auto_hide: None,
            }
        );
    }

    #[test]
    fn read_shapes_project_every_field() {
        let settings = InputSettings {
            keyboard: Some(KeyboardLayout {
                layout: "de".into(),
                variant: "nodeadkeys".into(),
            }),
            match_cursor: Some(MatchCursor::Off),
            mouse_sensitivity: Some(1.5),
            raw_mouse: Some(true),
            flip_scroll: None,
            nintendo_layout: Some(false),
        };
        let projected = input(&settings);
        assert_eq!(projected.mouse_sensitivity, Some(1.5));
        assert_eq!(projected.match_cursor, Some(FfiMatchCursor::Off));
        let preferences = UiPreferences {
            session_overlay: SessionOverlayPreferences {
                strip_position: Some(StripPosition::Right),
                ..SessionOverlayPreferences::default()
            },
        };
        assert_eq!(
            ui_preferences(&preferences).session_overlay.strip_position,
            Some(FfiStripPosition::Right)
        );
        let place = RegionSettings {
            timezone: Some("Europe/Berlin".into()),
            language: None,
            region_format: Some("de-DE".into()),
        };
        assert_eq!(region(&place).region_format.as_deref(), Some("de-DE"));
    }
}
