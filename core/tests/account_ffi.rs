//! The account actions at the UniFFI boundary (P06-097 / ACC-72): what a shell dispatches through
//! `FfiPlayer` reaches the wire as the policy promises, and nothing else does.

use quasar_client_core::ffi_account::{
    FfiAccountStatus, FfiPasswordChangeFailure, FfiPasswordChangeState, FfiRegionInputEdit,
    FfiStripPosition, FfiUiPreferencesEdit,
};
use quasar_client_core::ffi_player::{
    FfiHeader, FfiHttpRequest, FfiHttpResponse, FfiHttpTransport, FfiPlayer, FfiPlayerAction,
    FfiPlayerError, FfiPlayerState, FfiProblemKind, FfiTransportError, FfiTrustPolicy,
};
use std::sync::{Arc, Mutex};

const USER_ID: &str = "11111111-1111-1111-1111-111111111111";

/// Answers by route and records every request.
struct Server {
    /// The base URL this transport reports (ACC-131): the same string the test declares as
    /// `server_url`, so each case exercises the http/https rule, not the mismatch guard.
    base: String,
    seen: Mutex<Vec<FfiHttpRequest>>,
}

impl FfiHttpTransport for Server {
    fn execute(&self, request: FfiHttpRequest) -> Result<FfiHttpResponse, FfiTransportError> {
        let (status, body) = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/v1/me") => (
                200,
                serde_json::json!({ "user": { "id": USER_ID, "email": "p@example.com",
                                              "username": "p", "role": "user" } }),
            ),
            ("POST", "/v1/me/password") => (204, serde_json::Value::Null),
            (_, "/v1/me/ui-preferences") => (
                200,
                serde_json::json!({ "session_overlay": { "strip_position": "bottom",
                                                         "strip_preset": "full" } }),
            ),
            (_, "/v1/me/devices") => (
                200,
                serde_json::json!({ "devices": [ {
                    "id": "55555555-5555-5555-5555-555555555555", "name": "This Mac",
                    "current": true, "first_seen_at": "2026-01-01T00:00:00Z",
                    "last_seen_at": "2026-01-02T00:00:00Z" } ] }),
            ),
            _ => (404, serde_json::json!({ "error": { "code": "not_found" } })),
        };
        self.seen.lock().unwrap().push(request);
        Ok(FfiHttpResponse {
            status,
            headers: vec![FfiHeader {
                name: "Content-Type".into(),
                value: "application/json".into(),
            }],
            body: if body.is_null() {
                Vec::new()
            } else {
                serde_json::to_vec(&body).unwrap()
            },
        })
    }

    fn base_url(&self) -> String {
        self.base.clone()
    }
}

fn player(server_url: &str) -> (Arc<FfiPlayer>, Arc<Server>) {
    let server = Arc::new(Server {
        base: server_url.into(),
        seen: Mutex::new(Vec::new()),
    });
    let player = FfiPlayer::new(
        server.clone(),
        Some("device-1".into()),
        FfiTrustPolicy {
            server_url: server_url.into(),
            pin: None,
            allows_insecure_http: true,
        },
    );
    // Restore rather than sign in: sign-in itself is a credential route.
    let state = player
        .dispatch(FfiPlayerAction::RestoreSession {
            access_token: "stored-token".into(),
            expires_at_unix_ms: None,
        })
        .unwrap();
    assert!(state.problem.is_none(), "{:?}", state.problem);
    (player, server)
}

fn change_password(player: &FfiPlayer) -> FfiPlayerState {
    player
        .dispatch(FfiPlayerAction::ChangePassword {
            current_password: "old".into(),
            new_password: "a much better one".into(),
        })
        .unwrap()
}

#[test]
fn a_password_change_on_a_plain_http_server_is_https_required_and_sends_nothing() {
    // The LAN acknowledgement is set on purpose: it lifts nothing for a password (ACC-128).
    let (player, server) = player("http://192.168.1.20:8080");
    let state = change_password(&player);

    assert!(
        server
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|request| request.path != "/v1/me/password"),
        "the password must never reach the transport"
    );
    let account = state
        .account
        .expect("the core always publishes the account");
    match account.password_change {
        FfiPasswordChangeState::Failed { reason, problem } => {
            assert_eq!(reason, FfiPasswordChangeFailure::HttpsRequired);
            assert!(matches!(problem.kind, FfiProblemKind::HttpsRequired));
        }
        other => panic!("expected HttpsRequired, got {other:?}"),
    }
    assert!(matches!(
        state.problem.expect("the sticky problem").kind,
        FfiProblemKind::HttpsRequired
    ));
    assert!(
        player.session_token().is_some(),
        "the session is still good"
    );
}

#[test]
fn a_password_change_over_https_signs_out_and_drops_the_stored_token() {
    let (player, server) = player("https://quasar.test");
    let state = change_password(&player);
    let account = state.account.unwrap();
    assert!(matches!(
        account.password_change,
        FfiPasswordChangeState::Changed
    ));
    assert!(matches!(
        state.authentication,
        quasar_client_core::ffi_player::FfiAuthenticationState::SignedOut
    ));
    assert!(player.session_token().is_none());
    let seen = server.seen.lock().unwrap();
    let password = seen.last().unwrap();
    assert_eq!(password.method, "POST");
    assert_eq!(password.path, "/v1/me/password");
}

#[test]
fn a_ui_preference_update_through_the_boundary_patches_only_the_changed_key() {
    let (player, server) = player("https://quasar.test");
    let state = player.dispatch(FfiPlayerAction::LoadUiPreferences).unwrap();
    let resource = state.account.unwrap().ui_preferences;
    assert_eq!(resource.status, FfiAccountStatus::Ready);
    assert!(resource.value.is_some());
    player
        .dispatch(FfiPlayerAction::UpdateUiPreferences {
            edit: FfiUiPreferencesEdit {
                strip_position: Some(FfiStripPosition::Right),
                ..FfiUiPreferencesEdit::default()
            },
        })
        .unwrap();
    let seen = server.seen.lock().unwrap();
    let patch = seen.last().unwrap();
    assert_eq!(patch.method, "PATCH");
    assert_eq!(patch.path, "/v1/me/ui-preferences");
    let body: serde_json::Value = serde_json::from_str(patch.body_json.as_ref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "session_overlay": { "strip_position": "right" } })
    );
}

#[test]
fn devices_project_across_the_boundary_and_a_bad_id_is_refused_before_policy() {
    let (player, _server) = player("https://quasar.test");
    let state = player.dispatch(FfiPlayerAction::LoadDevices).unwrap();
    let devices = state.account.unwrap().devices.value.unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].current);
    assert_eq!(devices[0].name.as_deref(), Some("This Mac"));

    let refused = player.dispatch(FfiPlayerAction::RevokeDevice {
        device_id: "not-a-uuid".into(),
    });
    assert!(matches!(refused, Err(FfiPlayerError::InvalidAction { .. })));
}

#[test]
fn a_failed_account_load_carries_its_problem_on_the_resource() {
    let (player, _server) = player("https://quasar.test");
    let state = player.dispatch(FfiPlayerAction::LoadPlayHistory).unwrap();
    let history = state.account.unwrap().play_history;
    assert_eq!(history.status, FfiAccountStatus::Failed);
    assert!(history.failure.is_some());
}

#[test]
fn a_default_built_region_edit_sends_nothing() {
    let (player, server) = player("https://quasar.test");
    let before = server.seen.lock().unwrap().len();
    let state = player
        .dispatch(FfiPlayerAction::UpdateRegionInput {
            edit: FfiRegionInputEdit::default(),
        })
        .unwrap();
    assert!(
        state.problem.is_none(),
        "an empty edit is a no-op, not an error"
    );
    assert_eq!(server.seen.lock().unwrap().len(), before);
}

#[test]
fn the_action_debug_output_never_carries_a_password() {
    let action = FfiPlayerAction::ChangePassword {
        current_password: "old-secret".into(),
        new_password: "new-secret".into(),
    };
    let printed = format!("{action:?}");
    assert!(!printed.contains("secret"), "{printed}");
    assert!(printed.starts_with("ChangePassword"));
    let sign_in = FfiPlayerAction::SignIn {
        email: "p@example.com".into(),
        password: "hunter2".into(),
    };
    assert!(!format!("{sign_in:?}").contains("hunter2"));
}
