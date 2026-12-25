//! Policy tests for the account actions (P06-097): a success and a failure for every endpoint,
//! driven through [`Player::dispatch`] over a scripted control plane, plus a few through the real
//! HTTP client to pin what reaches the wire.

use super::*;
use crate::capability::Capabilities;
use crate::control::{
    ClientConfig, CredentialTransport, HttpMethod, HttpRequest, HttpResponse,
    PLAINTEXT_CREDENTIALS_REFUSED,
};
use crate::media_candidate::{
    CandidateConfig, CandidateRuntime, NativeSurface, NoMediaEngine, SystemMeasurementClock,
};
use crate::player::{
    Account, ActiveSession, AuthenticationState, CancellationToken, ControlPlane, HealthSample,
    LaunchIntent, LaunchResult, PlaybackPhase, PlayerAction, PlayerState, ProblemKind,
    SessionToken, SignInResult, SignOutFailure, SignalingCoordinates, StreamDescription,
};
use crate::sync::Mutex;
use std::sync::Arc;

// --- fixtures ------------------------------------------------------------------------------

fn uuid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn this_device() -> Uuid {
    uuid(0xD1)
}

fn other_device() -> Uuid {
    uuid(0xD2)
}

fn live_session() -> Uuid {
    uuid(0x5E55)
}

fn device(id: Uuid, name: &str, current: bool) -> DeviceRecord {
    DeviceRecord {
        id,
        name: Some(name.into()),
        device_key: None,
        current,
        trusted: false,
        first_seen_at_unix_ms: 1,
        last_seen_at_unix_ms: 2,
        active_session_id: None,
    }
}

fn stream(external: Option<(u32, u32)>) -> StreamDescription {
    StreamDescription {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: None,
        microphone_granted: false,
        rungs: vec![(1920, 1080), (1280, 720)],
        external_resize_supported: Some(true),
        external_width: external.map(|(w, _)| w),
        external_height: external.map(|(_, h)| h),
        external_owner: None,
        render_width: None,
        render_height: None,
        ui_scale: None,
        playout0_ms: None,
    }
}

fn record(id: Uuid, state: ServerSessionState) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id,
        app_id: uuid(0xA9),
        state,
        state_detail: None,
        stream: stream(None),
        started_at_unix_ms: None,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: Default::default(),
    }
}

fn transient() -> ControlFailure {
    ControlFailure::other("server error 503", true)
}

fn too_old() -> ControlFailure {
    ControlFailure::Incompatible {
        message: "update required".into(),
        min_client_version: Some("99.0.0".into()),
        latest_client_version: None,
    }
}

/// What the scripted server holds and what it was asked.
#[derive(Default)]
struct Server {
    /// When set, every account call fails with it.
    fail: Option<ControlFailure>,
    calls: Vec<&'static str>,
    devices: Vec<DeviceRecord>,
    ui: UiPreferences,
    ui_patches: Vec<UiPreferences>,
    region: RegionInput,
    region_patches: Vec<RegionInputPatch>,
    /// The settings descriptor served; `None` answers as an older server does (`404`).
    descriptor: Option<serde_json::Value>,
    /// The Home layout served; `None` answers as an older server does (`404`).
    home_layout: Option<serde_json::Value>,
    profile_preferences: ProfilePreferences,
    profile_patches: Vec<ProfilePreferencesPatch>,
    /// Pages of session history, served in order; the cursor of page `n` is `"page-n"`.
    history_pages: Vec<Vec<SessionRecord>>,
    history_cursors: Vec<Option<String>>,
    display_updates: Vec<(Uuid, DisplayUpdate)>,
    stops: Vec<Uuid>,
    signed_out: bool,
    /// When set, the password route answers `401 invalid_credentials`.
    wrong_current_password: bool,
}

#[derive(Clone, Default)]
struct Scripted(Arc<Mutex<Server>>);

impl Scripted {
    fn server(&self) -> std::sync::MutexGuard<'_, Server> {
        self.0.lock().unwrap()
    }

    fn call(&self, name: &'static str) -> Result<(), ControlFailure> {
        let mut server = self.server();
        server.calls.push(name);
        match &server.fail {
            Some(failure) => Err(failure.clone()),
            None => Ok(()),
        }
    }
}

impl ControlPlane for Scripted {
    fn sign_in(&mut self, _email: &str, _password: &str) -> Result<SignInResult, ControlFailure> {
        Ok(SignInResult {
            account: Account {
                id: uuid(7),
                email: "player@example.com".into(),
                username: "player".into(),
            },
            minimum_client_version: None,
            latest_client_version: None,
            expires_at_unix_ms: None,
        })
    }
    fn restore_session(
        &mut self,
        _access_token: &str,
        _expires_at_unix_ms: Option<i64>,
    ) -> Result<SignInResult, ControlFailure> {
        self.sign_in("", "")
    }
    fn session_token(&self) -> Option<SessionToken> {
        None
    }
    fn sign_out(&mut self) -> Result<(), SignOutFailure> {
        self.server().signed_out = true;
        Ok(())
    }
    fn report_capabilities(&mut self, _capabilities: &Capabilities) -> Result<(), ControlFailure> {
        Ok(())
    }
    fn load_library(&mut self) -> Result<Vec<crate::player::LibraryItem>, ControlFailure> {
        Ok(Vec::new())
    }
    fn set_favourite(&mut self, _app_id: Uuid, _favourite: bool) -> Result<(), ControlFailure> {
        Ok(())
    }
    fn load_highlights(&mut self) -> Result<Vec<crate::player::HighlightItem>, ControlFailure> {
        Ok(Vec::new())
    }
    fn load_profiles(&mut self) -> Result<Vec<crate::player::ProfileOption>, ControlFailure> {
        Ok(Vec::new())
    }
    fn list_sessions(&mut self) -> Result<Vec<SessionRecord>, ControlFailure> {
        Ok(Vec::new())
    }
    fn launch(
        &mut self,
        _intent: &LaunchIntent,
        _cancel: &CancellationToken,
    ) -> Result<LaunchResult, ControlFailure> {
        Err(ControlFailure::other("not in these tests", false))
    }
    fn session(&mut self, session_id: Uuid) -> Result<SessionRecord, ControlFailure> {
        Ok(record(session_id, ServerSessionState::Running))
    }
    fn swap_app(&mut self, _session_id: Uuid, _app_id: Uuid) -> Result<(), ControlFailure> {
        Ok(())
    }
    fn mint_signaling(
        &mut self,
        _session_id: Uuid,
    ) -> Result<SignalingCoordinates, ControlFailure> {
        Err(ControlFailure::other("not in these tests", false))
    }
    fn report_health(
        &mut self,
        _session_id: Uuid,
        _samples: &[HealthSample],
    ) -> Result<(), ControlFailure> {
        Ok(())
    }
    fn stop(&mut self, session_id: Uuid) -> Result<(), ControlFailure> {
        self.call("stop")?;
        self.server().stops.push(session_id);
        Ok(())
    }
    fn set_credential_transport(&mut self, _transport: CredentialTransport) {}

    fn load_account_profile(&mut self) -> Result<UserProfile, ControlFailure> {
        self.call("load_account_profile")?;
        Ok(UserProfile {
            id: uuid(7),
            email: "player@example.com".into(),
            username: "player".into(),
            role: "user".into(),
            created_at_unix_ms: Some(1_700_000_000_000),
        })
    }
    fn change_password(&mut self, _current: &str, _new: &str) -> Result<(), PasswordChangeError> {
        if self.server().wrong_current_password {
            self.server().calls.push("change_password");
            return Err(PasswordChangeError::CurrentPasswordRejected);
        }
        self.call("change_password")
            .map_err(PasswordChangeError::Failed)
    }
    fn list_devices(&mut self) -> Result<Vec<DeviceRecord>, ControlFailure> {
        self.call("list_devices")?;
        Ok(self.server().devices.clone())
    }
    fn set_device_trusted(
        &mut self,
        device_id: Uuid,
        trusted: bool,
    ) -> Result<DeviceRecord, ControlFailure> {
        self.call("set_device_trusted")?;
        let mut server = self.server();
        let device = server
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("known device");
        device.trusted = trusted;
        Ok(device.clone())
    }
    fn rename_device(
        &mut self,
        device_id: Uuid,
        name: &str,
    ) -> Result<DeviceRecord, ControlFailure> {
        self.call("rename_device")?;
        let mut server = self.server();
        let device = server
            .devices
            .iter_mut()
            .find(|d| d.id == device_id)
            .expect("known device");
        device.name = Some(name.into());
        Ok(device.clone())
    }
    fn revoke_device(&mut self, device_id: Uuid) -> Result<(), ControlFailure> {
        self.call("revoke_device")?;
        self.server().devices.retain(|d| d.id != device_id);
        Ok(())
    }
    fn load_ui_preferences(&mut self) -> Result<UiPreferences, ControlFailure> {
        self.call("load_ui_preferences")?;
        Ok(self.server().ui.clone())
    }
    fn update_ui_preferences(
        &mut self,
        patch: &UiPreferences,
    ) -> Result<UiPreferences, ControlFailure> {
        self.call("update_ui_preferences")?;
        let mut server = self.server();
        server.ui_patches.push(patch.clone());
        // The server's one-level merge.
        let (stored, sent) = (&mut server.ui.session_overlay, &patch.session_overlay);
        if sent.strip_preset.is_some() {
            stored.strip_preset = sent.strip_preset.clone();
        }
        if sent.strip_items.is_some() {
            stored.strip_items = sent.strip_items.clone();
        }
        if sent.strip_position.is_some() {
            stored.strip_position = sent.strip_position.clone();
        }
        if sent.strip_auto_hide.is_some() {
            stored.strip_auto_hide = sent.strip_auto_hide.clone();
        }
        Ok(server.ui.clone())
    }
    fn load_region_input(&mut self) -> Result<RegionInput, ControlFailure> {
        self.call("load_region_input")?;
        Ok(self.server().region.clone())
    }
    fn update_region_input(
        &mut self,
        patch: &RegionInputPatch,
    ) -> Result<RegionInput, ControlFailure> {
        self.call("update_region_input")?;
        let mut server = self.server();
        server.region_patches.push(patch.clone());
        fn apply<T: Clone>(slot: &mut Option<T>, update: &Option<FieldUpdate<T>>) {
            match update {
                Some(FieldUpdate::Set(value)) => *slot = Some(value.clone()),
                Some(FieldUpdate::Clear) => *slot = None,
                None => {}
            }
        }
        apply(&mut server.region.region.timezone, &patch.timezone);
        apply(&mut server.region.region.language, &patch.language);
        apply(&mut server.region.input.keyboard, &patch.keyboard);
        let mut answer = server.region.clone();
        answer.parked_session_stopped = patch.timezone.is_some();
        Ok(answer)
    }
    fn load_settings_descriptor(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        self.call("load_settings_descriptor")?;
        Ok(self.server().descriptor.clone())
    }
    fn load_home_layout(&mut self) -> Result<Option<serde_json::Value>, ControlFailure> {
        self.call("load_home_layout")?;
        Ok(self.server().home_layout.clone())
    }
    fn load_profile_preferences(&mut self) -> Result<ProfilePreferences, ControlFailure> {
        self.call("load_profile_preferences")?;
        Ok(self.server().profile_preferences.clone())
    }
    fn update_profile_preferences(
        &mut self,
        patch: &ProfilePreferencesPatch,
    ) -> Result<ProfilePreferences, ControlFailure> {
        self.call("update_profile_preferences")?;
        let mut server = self.server();
        server.profile_patches.push(patch.clone());
        match &patch.default_profile_id {
            Some(FieldUpdate::Set(id)) => {
                server.profile_preferences.default_profile_id = Some(id.clone())
            }
            Some(FieldUpdate::Clear) => server.profile_preferences.default_profile_id = None,
            None => {}
        }
        if let Some(dialogs) = &patch.steam_dialogs {
            server.profile_preferences.steam_dialogs = Some(dialogs.clone());
        }
        Ok(server.profile_preferences.clone())
    }
    fn load_play_history(&mut self) -> Result<Vec<PlayHistoryEntry>, ControlFailure> {
        self.call("load_play_history")?;
        Ok(vec![PlayHistoryEntry {
            app_id: uuid(0xA9),
            last_played_at_unix_ms: 1_700_000_000_000,
            sessions: 3,
            total_seconds: 5_400,
        }])
    }
    fn load_storage(&mut self) -> Result<Vec<StorageItem>, ControlFailure> {
        self.call("load_storage")?;
        Ok(vec![StorageItem {
            app_id: uuid(0xA9),
            app_name: "Rally".into(),
            bytes_used: 4_096,
            last_used_at_unix_ms: None,
        }])
    }
    fn session_history(&mut self, cursor: Option<&str>) -> Result<SessionHistory, ControlFailure> {
        self.call("session_history")?;
        let mut server = self.server();
        server.history_cursors.push(cursor.map(str::to_string));
        let page = cursor
            .and_then(|c| c.strip_prefix("page-"))
            .map_or(0, |n| n.parse::<usize>().unwrap());
        let next = page + 1;
        Ok(SessionHistory {
            items: server.history_pages.get(page).cloned().unwrap_or_default(),
            next_cursor: (next < server.history_pages.len()).then(|| format!("page-{next}")),
        })
    }
    fn keep_steam_warm(&mut self) -> Result<(), ControlFailure> {
        self.call("keep_steam_warm")
    }
    fn update_session_display(
        &mut self,
        session_id: Uuid,
        update: &DisplayUpdate,
    ) -> Result<SessionRecord, ControlFailure> {
        self.call("update_session_display")?;
        self.server()
            .display_updates
            .push((session_id, update.clone()));
        let mut answer = record(session_id, ServerSessionState::Running);
        answer.stream = stream(update.stream_width.zip(update.stream_height));
        Ok(answer)
    }
}

fn runtime() -> CandidateRuntime {
    CandidateRuntime {
        surface: NativeSurface::headless(1, 1),
        clock: Arc::new(SystemMeasurementClock::new()),
        config: CandidateConfig::default(),
    }
}

/// A signed-in player over `server`.
fn signed_in(server: &Scripted) -> Player {
    let mut player = Player::new(Box::new(server.clone()), Box::new(NoMediaEngine), runtime());
    player.dispatch(PlayerAction::SignIn {
        email: "player@example.com".into(),
        password: "pw".into(),
    });
    assert!(player.state().authentication.is_signed_in());
    player
}

fn act(player: &mut Player, action: AccountAction) -> PlayerState {
    player.dispatch(PlayerAction::Account(action))
}

/// Put a playing session on the player, as a launch that reached the first frame would.
fn playing(player: &mut Player) {
    player.state.session = Some(ActiveSession {
        id: Some(live_session()),
        app_id: uuid(0xA9),
        phase: PlaybackPhase::Playing,
        server_state: Some(ServerSessionState::Running),
        stream: Some(stream(None)),
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: Default::default(),
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    });
}

fn fail_with(server: &Scripted, failure: ControlFailure) {
    server.server().fail = Some(failure);
}

fn problem_kind(state: &PlayerState) -> Option<ProblemKind> {
    state.problem.as_ref().map(|p| p.kind.clone())
}

// --- profile -------------------------------------------------------------------------------

#[test]
fn loading_the_profile_projects_the_user() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadProfile);
    let profile = &state.account.profile;
    assert_eq!(profile.status, AccountStatus::Ready);
    assert_eq!(profile.value.as_ref().unwrap().role, "user");
    assert_eq!(state.problem, None);
}

#[test]
fn a_failed_profile_load_is_on_the_resource_and_the_problem() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadProfile);
    assert_eq!(state.account.profile.status, AccountStatus::Failed);
    assert!(state.account.profile.failure.as_ref().unwrap().retryable);
    assert_eq!(problem_kind(&state), Some(ProblemKind::Control));
}

#[test]
fn account_actions_need_a_sign_in() {
    let server = Scripted::default();
    let mut player = Player::new(Box::new(server.clone()), Box::new(NoMediaEngine), runtime());
    let state = act(&mut player, AccountAction::LoadDevices);
    assert_eq!(state.account.devices.status, AccountStatus::Unloaded);
    assert_eq!(state.problem, None, "a page's read is the app's");
    let state = act(&mut player, change());
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    assert!(server.server().calls.is_empty());
}

// --- password ------------------------------------------------------------------------------

fn change() -> AccountAction {
    AccountAction::ChangePassword(PasswordChange::new(
        "old".into(),
        "a much better one".into(),
    ))
}

#[test]
fn a_changed_password_signs_the_player_out_without_a_second_revoke() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadProfile);
    let state = act(&mut player, change());
    assert_eq!(state.account.password_change, PasswordChangeState::Changed);
    assert_eq!(state.authentication, AuthenticationState::SignedOut);
    assert_eq!(state.account.profile, AccountResource::default());
    assert!(!server.server().signed_out, "the token is already revoked");
    assert_eq!(state.problem, None);
}

#[test]
fn a_wrong_current_password_stays_on_the_form_and_publishes_no_problem() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    server.server().wrong_current_password = true;
    let state = act(&mut player, change());
    match &state.account.password_change {
        PasswordChangeState::Failed { reason, .. } => {
            assert_eq!(*reason, PasswordChangeFailure::CurrentPasswordRejected)
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert!(state.authentication.is_signed_in());
    assert_eq!(state.problem, None, "a typo is not a dead session");
}

#[test]
fn a_dead_token_on_a_password_change_is_an_authentication_problem() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    fail_with(&server, ControlFailure::Authentication);
    let state = act(&mut player, change());
    match &state.account.password_change {
        PasswordChangeState::Failed { reason, .. } => {
            assert_eq!(*reason, PasswordChangeFailure::Rejected)
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert_eq!(problem_kind(&state), Some(ProblemKind::Authentication));
}

#[test]
fn a_password_change_over_plain_http_is_the_https_required_outcome() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    fail_with(
        &server,
        ControlFailure::HttpsRequired {
            message: PLAINTEXT_CREDENTIALS_REFUSED.into(),
        },
    );
    let state = act(&mut player, change());
    match &state.account.password_change {
        PasswordChangeState::Failed { reason, problem } => {
            assert_eq!(*reason, PasswordChangeFailure::HttpsRequired);
            assert_eq!(problem.kind, ProblemKind::HttpsRequired);
        }
        other => panic!("expected HttpsRequired, got {other:?}"),
    }
    assert_eq!(problem_kind(&state), Some(ProblemKind::HttpsRequired));
    assert!(state.authentication.is_signed_in());
}

#[test]
fn a_password_change_is_refused_while_a_stream_is_live() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    playing(&mut player);
    let state = act(&mut player, change());
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    assert_eq!(state.account.password_change, PasswordChangeState::Idle);
    assert!(!server.server().calls.contains(&"change_password"));
}

// --- devices -------------------------------------------------------------------------------

fn with_devices() -> Scripted {
    let server = Scripted::default();
    server.server().devices = vec![
        device(this_device(), "This Mac", true),
        device(other_device(), "Old laptop", false),
    ];
    server
}

#[test]
fn a_device_is_marked_trusted() {
    let server = with_devices();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadDevices);
    let before = server.server().devices[1].trusted;
    let state = act(
        &mut player,
        AccountAction::SetDeviceTrusted {
            device_id: other_device(),
            trusted: !before,
        },
    );
    let devices = state.account.devices.value.as_ref().unwrap();
    assert_eq!(devices[1].trusted, !before);
    assert_eq!(state.account.devices.status, AccountStatus::Ready);
}

#[test]
fn devices_list_rename_and_revoke() {
    let server = with_devices();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadDevices);
    assert_eq!(state.account.devices.value.as_ref().unwrap().len(), 2);

    let state = act(
        &mut player,
        AccountAction::RenameDevice {
            device_id: other_device(),
            name: "  Living room  ".into(),
        },
    );
    let devices = state.account.devices.value.as_ref().unwrap();
    assert_eq!(devices[1].name.as_deref(), Some("Living room"));
    assert_eq!(state.account.devices.status, AccountStatus::Ready);

    let state = act(
        &mut player,
        AccountAction::RevokeDevice {
            device_id: other_device(),
        },
    );
    let devices = state.account.devices.value.as_ref().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, this_device());
}

#[test]
fn a_failed_device_change_keeps_the_list_as_it_was() {
    let server = with_devices();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadDevices);
    let before = player.state().account.devices.value.clone();
    fail_with(&server, ControlFailure::other("forbidden", false));
    let state = act(
        &mut player,
        AccountAction::RenameDevice {
            device_id: other_device(),
            name: "x".into(),
        },
    );
    assert_eq!(state.account.devices.status, AccountStatus::Failed);
    assert_eq!(state.account.devices.value, before);
    let state = act(
        &mut player,
        AccountAction::RevokeDevice {
            device_id: other_device(),
        },
    );
    assert_eq!(state.account.devices.value, before);
    assert_eq!(problem_kind(&state), Some(ProblemKind::Control));
}

#[test]
fn a_failed_device_list_is_failed() {
    let server = with_devices();
    let mut player = signed_in(&server);
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadDevices);
    assert_eq!(state.account.devices.status, AccountStatus::Failed);
    assert_eq!(state.account.devices.value, None);
}

#[test]
fn the_current_device_cannot_be_revoked_and_unknown_ones_are_refused() {
    let server = with_devices();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadDevices);
    let state = act(
        &mut player,
        AccountAction::RevokeDevice {
            device_id: this_device(),
        },
    );
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    let state = act(
        &mut player,
        AccountAction::RenameDevice {
            device_id: uuid(0xFFFF),
            name: "x".into(),
        },
    );
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    let calls = server.server().calls.clone();
    assert_eq!(calls, vec!["list_devices"]);
}

// --- ui preferences ------------------------------------------------------------------------

fn with_ui() -> Scripted {
    let server = Scripted::default();
    server.server().ui = UiPreferences {
        session_overlay: SessionOverlayPreferences {
            strip_preset: Some(StripPreset::Full),
            strip_items: None,
            strip_position: Some(StripPosition::Bottom),
            strip_auto_hide: Some(StripAutoHide::OnCapture),
        },
    };
    server
}

#[test]
fn a_ui_preference_edit_sends_only_the_changed_key() {
    let server = with_ui();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadUiPreferences);
    let edit = UiPreferencesEdit {
        strip_position: Some(StripPosition::Left),
        ..UiPreferencesEdit::default()
    };
    let state = act(
        &mut player,
        AccountAction::UpdateUiPreferences(edit.clone()),
    );
    assert_eq!(
        server.server().ui_patches,
        vec![UiPreferences {
            session_overlay: SessionOverlayPreferences {
                strip_position: Some(StripPosition::Left),
                ..SessionOverlayPreferences::default()
            },
        }]
    );
    let confirmed = state.account.ui_preferences.value.unwrap();
    assert_eq!(
        confirmed.session_overlay.strip_position,
        Some(StripPosition::Left)
    );

    // Sending the same edit again changes nothing, so nothing is sent.
    act(&mut player, AccountAction::UpdateUiPreferences(edit));
    assert_eq!(server.server().ui_patches.len(), 1);
}

#[test]
fn two_quick_edits_built_from_the_same_snapshot_both_stick() {
    // A HUD builds both edits from the snapshot it rendered, before either is confirmed. Whole
    // desired values would let the second revert the first; edits name only their own field.
    let server = with_ui();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadUiPreferences);
    let dock = UiPreferencesEdit {
        strip_position: Some(StripPosition::Right),
        ..UiPreferencesEdit::default()
    };
    let preset = UiPreferencesEdit {
        strip_preset: Some(StripPreset::Minimal),
        ..UiPreferencesEdit::default()
    };
    act(&mut player, AccountAction::UpdateUiPreferences(dock));
    let state = act(&mut player, AccountAction::UpdateUiPreferences(preset));
    let overlay = state.account.ui_preferences.value.unwrap().session_overlay;
    assert_eq!(overlay.strip_position, Some(StripPosition::Right));
    assert_eq!(overlay.strip_preset, Some(StripPreset::Minimal));
    assert_eq!(
        server.server().ui.session_overlay.strip_position,
        Some(StripPosition::Right)
    );

    // The same holds for strip items: each edit names one item and both survive.
    act(
        &mut player,
        AccountAction::UpdateUiPreferences(UiPreferencesEdit {
            strip_items: Some(StripItems {
                metrics: Some(false),
                ..StripItems::default()
            }),
            ..UiPreferencesEdit::default()
        }),
    );
    let state = act(
        &mut player,
        AccountAction::UpdateUiPreferences(UiPreferencesEdit {
            strip_items: Some(StripItems {
                codec: Some(false),
                ..StripItems::default()
            }),
            ..UiPreferencesEdit::default()
        }),
    );
    let items = state
        .account
        .ui_preferences
        .value
        .unwrap()
        .session_overlay
        .strip_items
        .unwrap();
    assert_eq!((items.metrics, items.codec), (Some(false), Some(false)));
}

#[test]
fn a_failed_ui_preference_edit_keeps_the_confirmed_value() {
    let server = with_ui();
    let mut player = signed_in(&server);
    let loaded = act(&mut player, AccountAction::LoadUiPreferences)
        .account
        .ui_preferences
        .value
        .unwrap();
    fail_with(&server, transient());
    let state = act(
        &mut player,
        AccountAction::UpdateUiPreferences(UiPreferencesEdit {
            strip_preset: Some(StripPreset::Minimal),
            ..UiPreferencesEdit::default()
        }),
    );
    assert_eq!(state.account.ui_preferences.status, AccountStatus::Failed);
    assert_eq!(state.account.ui_preferences.value, Some(loaded));
}

#[test]
fn ui_preferences_load_failure_and_edit_before_load() {
    let server = with_ui();
    let mut player = signed_in(&server);
    let state = act(
        &mut player,
        AccountAction::UpdateUiPreferences(UiPreferencesEdit {
            strip_position: Some(StripPosition::Top),
            ..UiPreferencesEdit::default()
        }),
    );
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadUiPreferences);
    assert_eq!(state.account.ui_preferences.status, AccountStatus::Failed);
}

// --- region and input ----------------------------------------------------------------------

#[test]
fn a_region_input_edit_sends_its_fields_and_reports_a_stopped_parked_session() {
    let server = Scripted::default();
    server.server().region.region.timezone = Some("Europe/London".into());
    server.server().region.default_region.timezone = Some("UTC".into());
    let mut player = signed_in(&server);
    let loaded = act(&mut player, AccountAction::LoadRegionInput)
        .account
        .region_input
        .value
        .unwrap();
    assert!(!loaded.parked_session_stopped);
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            timezone: Some(FieldUpdate::Clear),
            ..RegionInputPatch::default()
        }),
    );
    assert_eq!(
        server.server().region_patches,
        vec![RegionInputPatch {
            timezone: Some(FieldUpdate::Clear),
            ..RegionInputPatch::default()
        }]
    );
    let settings = state.account.region_input.value.unwrap();
    assert_eq!(settings.region.timezone, None);
    assert!(settings.parked_session_stopped);
    assert_eq!(settings.default_region.timezone.as_deref(), Some("UTC"));
}

#[test]
fn two_quick_region_edits_both_stick() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadRegionInput);
    act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            timezone: Some(FieldUpdate::Set("Europe/Berlin".into())),
            ..RegionInputPatch::default()
        }),
    );
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            language: Some(FieldUpdate::Set("de-DE".into())),
            ..RegionInputPatch::default()
        }),
    );
    let region = state.account.region_input.value.unwrap().region;
    assert_eq!(region.timezone.as_deref(), Some("Europe/Berlin"));
    assert_eq!(region.language.as_deref(), Some("de-DE"));
    // The second request named only its own field.
    let patches = server.server().region_patches.clone();
    assert_eq!(patches[1].timezone, None);
}

#[test]
fn an_empty_region_edit_sends_nothing() {
    let server = Scripted::default();
    server.server().region.region.timezone = Some("Europe/London".into());
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadRegionInput);
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch::default()),
    );
    assert!(server.server().region_patches.is_empty());
    assert_eq!(
        state
            .account
            .region_input
            .value
            .unwrap()
            .region
            .timezone
            .as_deref(),
        Some("Europe/London"),
        "a default-built edit must not wipe anything"
    );
}

#[test]
fn defaults_missing_from_a_patch_response_are_carried_forward() {
    let server = Scripted::default();
    server.server().region.default_region.timezone = Some("UTC".into());
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadRegionInput);
    // This server answers the PATCH without a defaults block.
    server.server().region.default_region = RegionSettings::default();
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            raw_mouse: Some(FieldUpdate::Set(true)),
            ..RegionInputPatch::default()
        }),
    );
    let settings = state.account.region_input.value.unwrap();
    assert_eq!(settings.default_region.timezone.as_deref(), Some("UTC"));
}

#[test]
fn region_input_failures_and_bad_sensitivity() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let loaded = act(&mut player, AccountAction::LoadRegionInput)
        .account
        .region_input
        .value
        .unwrap();
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            mouse_sensitivity: Some(FieldUpdate::Set(f64::NAN)),
            ..RegionInputPatch::default()
        }),
    );
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    assert!(server.server().region_patches.is_empty());

    fail_with(
        &server,
        ControlFailure::other("validation failed: bad tz", false),
    );
    let state = act(
        &mut player,
        AccountAction::UpdateRegionInput(RegionInputPatch {
            timezone: Some(FieldUpdate::Set("Mars/Base".into())),
            ..RegionInputPatch::default()
        }),
    );
    assert_eq!(state.account.region_input.status, AccountStatus::Failed);
    assert_eq!(state.account.region_input.value, Some(loaded));
    let state = act(&mut player, AccountAction::LoadRegionInput);
    assert_eq!(state.account.region_input.status, AccountStatus::Failed);
}

// --- profile preferences -------------------------------------------------------------------

#[test]
fn a_profile_preference_edit_sends_only_what_changed() {
    let server = Scripted::default();
    server.server().profile_preferences = ProfilePreferences {
        default_profile_id: Some("high".into()),
        global_default_profile_id: None,
        user_overrides_allowed: Some(true),
        steam_dialogs: Some(SteamDialogs::Show),
    };
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadProfilePreferences);
    let state = act(
        &mut player,
        AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
            default_profile_id: Some(FieldUpdate::Set("high".into())),
            steam_dialogs: Some(SteamDialogs::DismissSafe),
        }),
    );
    assert_eq!(
        server.server().profile_patches,
        vec![ProfilePreferencesPatch {
            default_profile_id: None,
            steam_dialogs: Some(SteamDialogs::DismissSafe),
        }]
    );
    let preferences = state.account.profile_preferences.value.unwrap();
    assert_eq!(preferences.steam_dialogs, Some(SteamDialogs::DismissSafe));
    assert_eq!(preferences.default_profile_id.as_deref(), Some("high"));

    let state = act(
        &mut player,
        AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
            default_profile_id: Some(FieldUpdate::Clear),
            steam_dialogs: None,
        }),
    );
    let preferences = state.account.profile_preferences.value.unwrap();
    assert_eq!(preferences.default_profile_id, None);
    assert_eq!(preferences.steam_dialogs, Some(SteamDialogs::DismissSafe));
}

#[test]
fn profile_preferences_failures() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadProfilePreferences);
    fail_with(&server, transient());
    let state = act(
        &mut player,
        AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
            default_profile_id: Some(FieldUpdate::Set("low".into())),
            steam_dialogs: None,
        }),
    );
    assert_eq!(
        state.account.profile_preferences.status,
        AccountStatus::Failed
    );
    assert_eq!(
        state.account.profile_preferences.value,
        Some(ProfilePreferences::default())
    );
    let state = act(&mut player, AccountAction::LoadProfilePreferences);
    assert_eq!(
        state.account.profile_preferences.status,
        AccountStatus::Failed
    );
}

// --- play history --------------------------------------------------------------------------

#[test]
fn play_history_loads_and_fails() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadPlayHistory);
    assert_eq!(
        state.account.play_history.value.as_ref().unwrap()[0].total_seconds,
        5_400
    );
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadPlayHistory);
    assert_eq!(state.account.play_history.status, AccountStatus::Failed);
    assert!(
        state.account.play_history.value.is_some(),
        "the last good value stays"
    );
}

// --- settings descriptor -------------------------------------------------------------------

fn descriptor(revision: &str, label: &str) -> serde_json::Value {
    serde_json::json!({ "revision": revision, "groups": [ { "id": "input", "title": "Input",
        "fields": [ { "id": "input.raw_mouse", "resource": "region_input", "kind": "toggle",
                      "label": label } ] } ] })
}

fn described_label(state: &PlayerState) -> Option<String> {
    let described = state.account.settings_descriptor.value.as_ref()?;
    Some(described.descriptor()?.groups[0].fields[0].label.clone())
}

#[test]
fn an_older_server_describes_nothing_and_publishes_no_problem() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    let resource = &state.account.settings_descriptor;
    assert_eq!(resource.status, AccountStatus::Ready);
    assert_eq!(resource.value, Some(DescribedSettings::NotServed));
    assert!(state.problem.is_none());
}

#[test]
fn the_descriptor_is_cached_by_its_revision() {
    let server = Scripted::default();
    server.server().descriptor = Some(descriptor("r1", "Raw mouse"));
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    assert_eq!(described_label(&state).as_deref(), Some("Raw mouse"));
    // Same revision, so the same content: the held model stays.
    server.server().descriptor = Some(descriptor("r1", "Changed without a new revision"));
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    assert_eq!(described_label(&state).as_deref(), Some("Raw mouse"));
    // A new revision is read again.
    server.server().descriptor = Some(descriptor("r2", "Raw input"));
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    assert_eq!(described_label(&state).as_deref(), Some("Raw input"));
    // An older server now: back to the built-in settings.
    server.server().descriptor = None;
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    assert_eq!(
        state.account.settings_descriptor.value,
        Some(DescribedSettings::NotServed)
    );
}

#[test]
fn a_failed_or_unreadable_descriptor_stays_off_the_problem_slot() {
    let server = Scripted::default();
    server.server().descriptor = Some(serde_json::json!({ "groups": [] }));
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    let resource = &state.account.settings_descriptor;
    assert_eq!(resource.status, AccountStatus::Failed);
    assert_eq!(resource.value, None);
    assert!(state.problem.is_none());

    server.server().descriptor = Some(descriptor("r1", "Raw mouse"));
    act(&mut player, AccountAction::LoadSettingsDescriptor);
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadSettingsDescriptor);
    assert_eq!(
        state.account.settings_descriptor.status,
        AccountStatus::Failed
    );
    assert!(state.problem.is_none(), "the descriptor is quiet");
}

#[test]
fn the_descriptor_route_maps_404_to_not_served_over_http() {
    let client = |status: u16, body: &str| {
        let mut client = crate::control::Client::new(
            OneAnswer(std::cell::RefCell::new(Some(HttpResponse::new(
                status,
                body.as_bytes().to_vec(),
            )))),
            ClientConfig::new(),
            CredentialTransport::from_base_url("https://quasar.example"),
        );
        client.adopt_access_token("tok", None);
        client
    };
    let old = client(
        404,
        r#"{"error":{"code":"not_found","message":"no route"}}"#,
    );
    assert_eq!(super::load_settings_descriptor(&old), Ok(None));
    let new = client(200, r#"{"revision":"r","groups":[]}"#);
    assert_eq!(
        super::load_settings_descriptor(&new),
        Ok(Some(serde_json::json!({ "revision": "r", "groups": [] })))
    );
}

/// A transport that answers one request.
struct OneAnswer(std::cell::RefCell<Option<HttpResponse>>);

impl crate::control::HttpTransport for OneAnswer {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        assert_eq!(request.method, HttpMethod::Get);
        assert_eq!(request.path, "/v1/settings/descriptor");
        Ok(self.0.borrow_mut().take().expect("one request"))
    }
    fn exchange(&self, request: crate::control::HttpRequest) -> crate::control::exchange::Exchange {
        crate::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

// --- home layout (amendment 101) -----------------------------------------------------------

struct OneHomeAnswer(std::cell::RefCell<Option<HttpResponse>>);

impl crate::control::HttpTransport for OneHomeAnswer {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        assert_eq!(request.method, HttpMethod::Get);
        assert_eq!(request.path, "/v1/me/home");
        Ok(self.0.borrow_mut().take().expect("one request"))
    }
    fn exchange(&self, request: crate::control::HttpRequest) -> crate::control::exchange::Exchange {
        crate::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

#[test]
fn home_layout_404_publishes_unavailable_with_no_problem() {
    use crate::player::HomeLayoutState;
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Unavailable);
    assert!(state.problem.is_none());
}

#[test]
fn home_layout_ready_parses_sections_leniently_and_resets_on_sign_out() {
    use crate::player::{HomeLayoutState, HomeSection, HomeSectionKind};
    let server = Scripted::default();
    server.server().home_layout = Some(serde_json::json!({
        "source": "admin",
        "sections": [
            { "id": "favs", "kind": "favourites", "title": "Pinned", "enabled": true, "params": {} },
            { "id": "future", "kind": "curated", "title": "Curated", "enabled": true, "params": {} },
            { "id": "broken" },
            { "id": "recent", "kind": "jump_back_in", "title": "Continue", "enabled": false, "params": { "k": 1 } },
            { "id": "picks", "kind": "highlights", "title": "Staff picks", "enabled": true, "params": {} }
        ]
    }));
    let mut player = signed_in(&server);
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(
        state.home_layout,
        HomeLayoutState::Ready(vec![
            HomeSection {
                id: "favs".into(),
                kind: HomeSectionKind::Favourites,
                title: "Pinned".into(),
                enabled: true,
            },
            HomeSection {
                id: "recent".into(),
                kind: HomeSectionKind::JumpBackIn,
                title: "Continue".into(),
                enabled: false,
            },
            HomeSection {
                id: "picks".into(),
                kind: HomeSectionKind::Highlights,
                title: "Staff picks".into(),
                enabled: true,
            },
        ])
    );
    assert!(state.problem.is_none());

    let signed_out = player.dispatch(PlayerAction::SignOut);
    assert_eq!(signed_out.home_layout, HomeLayoutState::Unloaded);
}

#[test]
fn home_layout_5xx_and_unreadable_envelope_publish_failed_quietly() {
    use crate::player::HomeLayoutState;
    let server = Scripted::default();
    server.server().home_layout = Some(serde_json::json!({ "sections": [] }));
    let mut player = signed_in(&server);
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Failed);
    assert!(state.problem.is_none());

    fail_with(&server, transient());
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Failed);
    assert!(state.problem.is_none(), "5xx stays off the problem slot");

    // 401 and 426 still escalate, matching every other control read.
    fail_with(&server, ControlFailure::Authentication);
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Failed);
    assert_eq!(
        state.problem.as_ref().map(|p| &p.kind),
        Some(&ProblemKind::Authentication)
    );

    player.dispatch(PlayerAction::DismissProblem);
    fail_with(&server, too_old());
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Failed);
    assert_eq!(
        state.problem.as_ref().map(|p| &p.kind),
        Some(&ProblemKind::Compatibility)
    );
}

#[test]
fn home_layout_requires_sign_in() {
    use crate::player::HomeLayoutState;
    let server = Scripted::default();
    let mut player = Player::new(Box::new(server), Box::new(NoMediaEngine), runtime());
    let state = player.dispatch(PlayerAction::LoadHomeLayout);
    assert_eq!(state.home_layout, HomeLayoutState::Unloaded, "not asked");
    assert_eq!(state.problem, None, "the app asked, not the person");
}

#[test]
fn the_home_layout_route_maps_404_200_and_500_over_http() {
    let client = |status: u16, body: &str| {
        let mut client = crate::control::Client::new(
            OneHomeAnswer(std::cell::RefCell::new(Some(HttpResponse::new(
                status,
                body.as_bytes().to_vec(),
            )))),
            ClientConfig::new(),
            CredentialTransport::from_base_url("https://quasar.example"),
        );
        client.adopt_access_token("tok", None);
        client
    };
    let old = client(
        404,
        r#"{"error":{"code":"not_found","message":"no route"}}"#,
    );
    assert_eq!(super::load_home_layout(&old), Ok(None));

    let new = client(200, r#"{"source":"builtin","sections":[]}"#);
    assert_eq!(
        super::load_home_layout(&new),
        Ok(Some(
            serde_json::json!({ "source": "builtin", "sections": [] })
        ))
    );

    let broken = client(500, r#"{"error":{"code":"internal","message":"boom"}}"#);
    assert!(super::load_home_layout(&broken).is_err());

    let unauth = client(
        401,
        r#"{"error":{"code":"unauthorized","message":"expired"}}"#,
    );
    assert_eq!(
        super::load_home_layout(&unauth),
        Err(ControlFailure::Authentication)
    );
}

// --- storage -------------------------------------------------------------------------------

#[test]
fn storage_loads_and_a_failure_stays_off_the_problem_slot() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadStorage);
    assert_eq!(
        state.account.storage.value.as_ref().unwrap()[0].bytes_used,
        4_096
    );
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::LoadStorage);
    assert_eq!(state.account.storage.status, AccountStatus::Failed);
    assert!(
        state.account.storage.value.is_some(),
        "the last good value stays"
    );
    assert!(state.problem.is_none(), "storage is quiet");
}

// --- session history -----------------------------------------------------------------------

#[test]
fn session_history_pages_in_and_offers_a_running_session_for_resume() {
    let server = Scripted::default();
    server.server().history_pages = vec![
        vec![
            record(uuid(1), ServerSessionState::Running),
            record(uuid(2), ServerSessionState::Stopped),
        ],
        vec![record(uuid(3), ServerSessionState::Failed)],
    ];
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::LoadSessionHistory);
    let history = state.account.session_history.value.as_ref().unwrap();
    assert_eq!(history.items.len(), 2);
    assert_eq!(history.next_cursor.as_deref(), Some("page-1"));
    assert_eq!(state.resumable_sessions.len(), 1);
    assert_eq!(state.resumable_sessions[0].id, uuid(1));

    let state = act(&mut player, AccountAction::LoadMoreSessionHistory);
    let history = state.account.session_history.value.as_ref().unwrap();
    assert_eq!(history.items.len(), 3);
    assert_eq!(history.next_cursor, None);
    assert_eq!(
        server.server().history_cursors,
        vec![None, Some("page-1".to_string())]
    );

    let state = act(&mut player, AccountAction::LoadMoreSessionHistory);
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
}

#[test]
fn ending_a_session_from_the_history_releases_it() {
    let server = Scripted::default();
    server.server().history_pages = vec![vec![record(uuid(1), ServerSessionState::Running)]];
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadSessionHistory);
    let state = act(
        &mut player,
        AccountAction::EndSession {
            session_id: uuid(1),
        },
    );
    assert_eq!(server.server().stops, vec![uuid(1)]);
    assert!(state.resumable_sessions.is_empty());
    let history = state.account.session_history.value.unwrap();
    assert_eq!(history.items[0].state, ServerSessionState::Stopping);
}

#[test]
fn session_history_failures() {
    let server = Scripted::default();
    server.server().history_pages = vec![vec![record(uuid(1), ServerSessionState::Running)]];
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadSessionHistory);
    fail_with(&server, transient());
    let state = act(
        &mut player,
        AccountAction::EndSession {
            session_id: uuid(1),
        },
    );
    assert_eq!(state.account.session_history.status, AccountStatus::Failed);
    assert_eq!(state.resumable_sessions.len(), 1, "nothing was released");
    let state = act(&mut player, AccountAction::LoadSessionHistory);
    assert_eq!(state.account.session_history.status, AccountStatus::Failed);
    assert_eq!(problem_kind(&state), Some(ProblemKind::Control));
}

#[test]
fn ending_the_live_session_from_the_history_goes_through_stop() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    playing(&mut player);
    let state = act(
        &mut player,
        AccountAction::EndSession {
            session_id: live_session(),
        },
    );
    assert_eq!(server.server().stops, vec![live_session()], "one release");
    let phase = state.session.expect("the session record stays").phase;
    assert_ne!(phase, PlaybackPhase::Playing);
}

/// A player whose own session has ended, with its history row still saying `running`.
fn ended(server: &Scripted) -> Player {
    server.server().history_pages = vec![vec![record(live_session(), ServerSessionState::Running)]];
    let mut player = signed_in(server);
    act(&mut player, AccountAction::LoadSessionHistory);
    playing(&mut player);
    player.state.session.as_mut().unwrap().phase = PlaybackPhase::Stopped;
    player
}

fn end_own(player: &mut Player) -> PlayerState {
    act(
        player,
        AccountAction::EndSession {
            session_id: live_session(),
        },
    )
}

fn history_state(state: &PlayerState) -> ServerSessionState {
    state.account.session_history.value.as_ref().unwrap().items[0]
        .state
        .clone()
}

#[test]
fn ending_an_already_released_terminal_session_sends_nothing() {
    let server = Scripted::default();
    let mut player = ended(&server);
    player.stop_sent = true;
    end_own(&mut player);
    assert!(server.server().stops.is_empty());
}

#[test]
fn ending_a_terminal_session_the_version_gate_refused_sends_nothing() {
    let server = Scripted::default();
    let mut player = ended(&server);
    player.release_gate_refused = true;
    end_own(&mut player);
    assert!(
        server.server().stops.is_empty(),
        "the gate would refuse it again"
    );
}

#[test]
fn ending_a_terminal_session_with_a_release_owed_sends_exactly_one() {
    let server = Scripted::default();
    let mut player = ended(&server);
    player.server_cleanup_pending = true;
    let state = end_own(&mut player);
    assert_eq!(
        server.server().stops,
        vec![live_session()],
        "one DELETE, not two"
    );
    assert_eq!(history_state(&state), ServerSessionState::Stopping);
    assert!(state.resumable_sessions.is_empty());
}

#[test]
fn an_explicit_end_retries_a_release_the_heartbeat_gave_up_on() {
    // The retry budget is spent and nothing is pending any more, but nothing confirmed the
    // release either: the slot may still be held. The person asking to end it gets one more try.
    let server = Scripted::default();
    let mut player = ended(&server);
    player.server_cleanup_pending = false;
    player.stop_attempts = crate::player::MAX_STOP_ATTEMPTS;
    let state = end_own(&mut player);
    assert_eq!(server.server().stops, vec![live_session()]);
    assert!(player.stop_sent);
    assert_eq!(history_state(&state), ServerSessionState::Stopping);

    // Confirmed now, so a second End has nothing left to do.
    end_own(&mut player);
    assert_eq!(server.server().stops.len(), 1);
}

#[test]
fn an_account_failure_does_not_replace_why_the_session_ended() {
    let server = with_ui();
    let mut player = ended(&server);
    let reason = PlayerProblem::new(ProblemKind::HostLost, "the host went away", false);
    player.set_problem(reason.clone());
    for failure in [transient(), ControlFailure::Authentication, too_old()] {
        fail_with(&server, failure);
        let state = act(&mut player, AccountAction::LoadUiPreferences);
        assert_eq!(state.account.ui_preferences.status, AccountStatus::Failed);
        assert_eq!(state.problem, Some(reason.clone()));
    }
}

#[test]
fn an_account_failure_while_playing_leaves_the_problem_slot_alone() {
    let server = with_ui();
    server.server().history_pages = vec![vec![record(uuid(1), ServerSessionState::Running)]];
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadUiPreferences);
    playing(&mut player);
    let notice = PlayerProblem::new(ProblemKind::Media, "microphone unplugged", true);
    player.set_informational_problem(notice.clone());

    for failure in [transient(), ControlFailure::Authentication] {
        fail_with(&server, failure);
        let state = act(
            &mut player,
            AccountAction::UpdateUiPreferences(UiPreferencesEdit {
                strip_position: Some(StripPosition::Left),
                ..UiPreferencesEdit::default()
            }),
        );
        assert_eq!(state.account.ui_preferences.status, AccountStatus::Failed);
        assert!(state.account.ui_preferences.failure.is_some());
        let state = act(&mut player, AccountAction::LoadSessionHistory);
        assert_eq!(state.account.session_history.status, AccountStatus::Failed);
        let state = act(
            &mut player,
            AccountAction::EndSession {
                session_id: uuid(1),
            },
        );
        assert_eq!(
            state.problem,
            Some(notice.clone()),
            "the session's problem stays"
        );
        assert!(player.problem_is_informational, "and stays informational");
        assert_eq!(state.session.unwrap().phase, PlaybackPhase::Playing);
    }
}

// --- steam warm ----------------------------------------------------------------------------

#[test]
fn the_steam_warm_heartbeat_records_its_acknowledgement() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(
        &mut player,
        AccountAction::KeepSteamWarm { now_unix_ms: 42 },
    );
    assert_eq!(state.account.steam_warm.status, AccountStatus::Ready);
    assert_eq!(state.account.steam_warm.value, Some(42));
}

#[test]
fn a_transient_heartbeat_failure_stays_off_the_problem_slot_but_a_426_does_not() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::KeepSteamWarm { now_unix_ms: 1 });
    fail_with(&server, transient());
    let state = act(&mut player, AccountAction::KeepSteamWarm { now_unix_ms: 2 });
    assert_eq!(state.account.steam_warm.status, AccountStatus::Failed);
    assert_eq!(state.account.steam_warm.value, Some(1));
    assert_eq!(state.problem, None, "a background blip is not a banner");

    fail_with(&server, too_old());
    let state = act(&mut player, AccountAction::KeepSteamWarm { now_unix_ms: 3 });
    assert_eq!(problem_kind(&state), Some(ProblemKind::Compatibility));
    let problem = state.problem.unwrap();
    assert_eq!(problem.min_client_version.as_deref(), Some("99.0.0"));
}

// --- session display -----------------------------------------------------------------------

fn resize() -> DisplayUpdate {
    DisplayUpdate {
        render_width: Some(2560),
        render_height: Some(1440),
        ui_scale: Some(1.5),
        ..DisplayUpdate::default()
    }
}

#[test]
fn a_display_update_records_what_the_server_acknowledged() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    playing(&mut player);
    act(&mut player, AccountAction::UpdateSessionDisplay(resize()));
    let state = act(
        &mut player,
        AccountAction::UpdateSessionDisplay(DisplayUpdate {
            stream_width: Some(1280),
            stream_height: Some(720),
            ..DisplayUpdate::default()
        }),
    );
    let display = state.account.session_display.value.as_ref().unwrap();
    assert_eq!(display.session_id, live_session());
    assert_eq!(display.render_width, Some(2560), "an earlier ack is kept");
    assert_eq!(display.ui_scale, Some(1.5));
    assert_eq!(display.stream_width, Some(1280));
    let session_stream = state.session.as_ref().unwrap().stream.as_ref().unwrap();
    assert_eq!(session_stream.external_width, Some(1280));
    assert_eq!(server.server().display_updates.len(), 2);
    assert_eq!(server.server().display_updates[0].0, live_session());
}

#[test]
fn a_display_update_needs_a_playing_session_and_a_valid_change() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    let state = act(&mut player, AccountAction::UpdateSessionDisplay(resize()));
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    playing(&mut player);
    let state = act(
        &mut player,
        AccountAction::UpdateSessionDisplay(DisplayUpdate {
            ui_scale: Some(9.0),
            ..DisplayUpdate::default()
        }),
    );
    assert_eq!(problem_kind(&state), Some(ProblemKind::InvalidAction));
    assert!(server.server().display_updates.is_empty());
}

#[test]
fn a_rejected_display_update_leaves_the_stream_and_the_problem_slot_alone() {
    let server = Scripted::default();
    let mut player = signed_in(&server);
    playing(&mut player);
    fail_with(
        &server,
        ControlFailure::other("conflict: external_resize_unsupported", false),
    );
    let state = act(&mut player, AccountAction::UpdateSessionDisplay(resize()));
    assert_eq!(state.account.session_display.status, AccountStatus::Failed);
    assert!(state
        .account
        .session_display
        .failure
        .as_ref()
        .unwrap()
        .message
        .contains("external_resize_unsupported"));
    assert_eq!(state.problem, None);
    assert_eq!(state.session.unwrap().phase, PlaybackPhase::Playing);
}

// --- lifetime ------------------------------------------------------------------------------

#[test]
fn signing_out_and_back_in_clears_every_account_resource() {
    let server = with_devices();
    let mut player = signed_in(&server);
    act(&mut player, AccountAction::LoadDevices);
    act(&mut player, AccountAction::LoadPlayHistory);
    let state = player.dispatch(PlayerAction::SignOut);
    assert_eq!(state.account, AccountState::default());
    act(&mut player, AccountAction::LoadDevices);
    let state = player.dispatch(PlayerAction::SignIn {
        email: "someone@else".into(),
        password: "pw".into(),
    });
    assert_eq!(state.account, AccountState::default());
}

// --- through the HTTP client ---------------------------------------------------------------

/// An HTTP transport that answers by route and records what it was asked.
#[derive(Clone)]
struct Routes {
    seen: Arc<Mutex<Vec<HttpRequest>>>,
}

impl crate::control::HttpTransport for Routes {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, crate::control::ApiError> {
        let body = match (request.method, request.path.as_str()) {
            (HttpMethod::Get, "/v1/me") => serde_json::json!({ "user": {
                "id": uuid(7), "email": "p@example.com", "username": "p", "role": "user" } }),
            (_, "/v1/me/ui-preferences") => serde_json::json!({ "session_overlay": {
                "strip_position": "bottom", "strip_preset": "full",
                "strip_items": { "metrics": false } } }),
            _ => serde_json::json!({}),
        };
        self.seen.lock().unwrap().push(request);
        Ok(HttpResponse::new(200, serde_json::to_vec(&body).unwrap()))
    }
    fn exchange(&self, request: crate::control::HttpRequest) -> crate::control::exchange::Exchange {
        crate::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

fn http_player(base_url: &str) -> (Player, Routes) {
    let routes = Routes {
        seen: Arc::new(Mutex::new(Vec::new())),
    };
    let client = crate::control::Client::new(
        routes.clone(),
        ClientConfig::new(),
        CredentialTransport::from_base_url(base_url),
    );
    let mut player = Player::new(Box::new(client), Box::new(NoMediaEngine), runtime());
    // A restore, not a sign-in: the sign-in itself is a credential route.
    player.dispatch(PlayerAction::RestoreSession {
        access_token: "stored".into(),
        expires_at_unix_ms: None,
    });
    assert!(player.state().authentication.is_signed_in());
    (player, routes)
}

#[test]
fn on_the_wire_a_ui_preference_patch_carries_only_the_changed_key() {
    let (mut player, routes) = http_player("https://quasar.test");
    act(&mut player, AccountAction::LoadUiPreferences);
    act(
        &mut player,
        AccountAction::UpdateUiPreferences(UiPreferencesEdit {
            strip_position: Some(StripPosition::Top),
            ..UiPreferencesEdit::default()
        }),
    );
    let seen = routes.seen.lock().unwrap();
    let patch = seen.last().unwrap();
    assert_eq!(patch.method, HttpMethod::Patch);
    assert_eq!(patch.path, "/v1/me/ui-preferences");
    assert_eq!(
        patch.body,
        Some(serde_json::json!({ "session_overlay": { "strip_position": "top" } }))
    );
}

#[test]
fn on_a_plain_http_server_the_password_never_leaves_the_player() {
    let (mut player, routes) = http_player("http://nas.lan:8080");
    let state = act(&mut player, change());
    assert!(
        routes
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|request| request.path != "/v1/me/password"),
        "the password must not reach the transport"
    );
    match &state.account.password_change {
        PasswordChangeState::Failed { reason, problem } => {
            assert_eq!(*reason, PasswordChangeFailure::HttpsRequired);
            assert_eq!(problem.message, PLAINTEXT_CREDENTIALS_REFUSED);
        }
        other => panic!("expected HttpsRequired, got {other:?}"),
    }
    assert_eq!(problem_kind(&state), Some(ProblemKind::HttpsRequired));
    assert!(
        state.authentication.is_signed_in(),
        "the session is still good"
    );
}
