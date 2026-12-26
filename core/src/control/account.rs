//! Account, preference and in-session display endpoints (P06-097 / ACC-72).
//!
//! The account pages and the session HUD read and write a handful of per-caller resources that the
//! launch path never touches. They live in their own `impl` block so the launch client in
//! [`super`] stays readable, but they are ordinary [`Client`] methods: every one goes through the
//! same `send`, so each carries the bearer and the `X-Quasar-Client-Version` header and maps a
//! `426` to [`ApiError::ClientTooOld`] exactly as the launch calls do (P06-017 / ACC-43). The
//! guard test at the bottom of this file holds that true for every method added here later.
//!
//! - `GET    /v1/me/devices` → [`Client::list_devices`] → `Vec<Device>`
//! - `PATCH  /v1/me/devices/{id}` → [`Client::rename_device`] → [`Device`]
//! - `DELETE /v1/me/devices/{id}` → [`Client::revoke_device`]
//! - `GET    /v1/me/ui-preferences` → [`Client::ui_preferences`] → [`UiPreferences`]
//! - `PATCH  /v1/me/ui-preferences` → [`Client::update_ui_preferences`] → [`UiPreferences`]
//! - `GET    /v1/me/region-input` → [`Client::region_input`] → [`RegionInputSettings`]
//! - `PATCH  /v1/me/region-input` → [`Client::update_region_input`] → [`RegionInputSettings`]
//! - `GET    /v1/me/profile-preferences` → [`Client::profile_preferences`]
//! - `PATCH  /v1/me/profile-preferences` → [`Client::update_profile_preferences`]
//! - `GET    /v1/me/home` → [`Client::home_layout`]
//! - `GET    /v1/me/play-history` → [`Client::play_history`] → [`PlayHistoryList`]
//! - `GET    /v1/me/storage` → [`Client::my_storage`] → [`MyStorageResponse`]
//! - `PUT    /v1/me/steam-warm` → [`Client::keep_steam_warm`]
//! - `PATCH  /v1/sessions/{id}/display` → [`Client::update_session_display`] → [`Session`]
//!
//! `GET /v1/me` ([`Client::me`]), `POST /v1/me/password` ([`Client::change_password`]) and
//! `GET /v1/sessions` ([`Client::list_sessions`], the session history) already live in [`super`].
//!
//! ## PATCH bodies
//! `region-input` and `profile-preferences` give `null` a meaning on `PATCH` ("clear it"), which the
//! generated models cannot express: their optional fields are skipped when `None`. Those two take
//! the body as a JSON value the caller built. `ui-preferences` has no `null` form, so it takes the
//! generated [`UiPreferences`], whose absent fields serialize to nothing.

use super::{ApiError, Client, HttpMethod, HttpTransport, Session};
use crate::api::generated::{
    MyStorageResponse, PlayHistoryList, ProfilePreferencesResponse, RegionInputSettings,
    SessionDisplayUpdate, UiPreferences,
};
use crate::api::Device;
use serde_json::Value;
use uuid::Uuid;

impl<T: HttpTransport> Client<T> {
    /// `GET /v1/me/devices` — the caller's devices, newest first (LP-SEC-01). The body wraps the
    /// list in a `devices` envelope.
    pub fn list_devices(&self) -> Result<Vec<Device>, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/devices", true, None)?;
        self.decode_field(resp, &[200], "devices")
    }

    /// `PATCH /v1/me/devices/{id}` — rename an owned device. `403` for a device the caller does
    /// not own. Returns the updated device in the list's item shape.
    pub fn rename_device(&self, id: Uuid, name: &str) -> Result<Device, ApiError> {
        let body = serde_json::json!({ "name": name });
        let resp = self.send(
            HttpMethod::Patch,
            &format!("/v1/me/devices/{id}"),
            true,
            Some(body),
        )?;
        self.decode(resp, &[200])
    }

    /// `PATCH /v1/me/devices/{id}` with `trusted` only — mark an owned device trusted or not.
    pub fn set_device_trusted(&self, id: Uuid, trusted: bool) -> Result<Device, ApiError> {
        let body = serde_json::json!({ "trusted": trusted });
        let resp = self.send(
            HttpMethod::Patch,
            &format!("/v1/me/devices/{id}"),
            true,
            Some(body),
        )?;
        self.decode(resp, &[200])
    }

    /// `DELETE /v1/me/devices/{id}` — revoke an owned device. The server expires every token
    /// bound to it, so that device's next request is a `401`.
    pub fn revoke_device(&self, id: Uuid) -> Result<(), ApiError> {
        let resp = self.send(
            HttpMethod::Delete,
            &format!("/v1/me/devices/{id}"),
            true,
            None,
        )?;
        self.ok_status(&resp, &[200, 204])
    }

    /// `GET /v1/me/ui-preferences` — the caller's synced presentation preferences.
    pub fn ui_preferences(&self) -> Result<UiPreferences, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/ui-preferences", true, None)?;
        self.decode(resp, &[200])
    }

    /// `PATCH /v1/me/ui-preferences` — a partial merge one level deep. Only the fields set on
    /// `patch` are sent; the server leaves every other field alone and preserves top-level keys it
    /// does not know. Returns the merged result.
    pub fn update_ui_preferences(&self, patch: &UiPreferences) -> Result<UiPreferences, ApiError> {
        let body = serde_json::to_value(patch).map_err(|e| ApiError::Decode(e.to_string()))?;
        let resp = self.send(HttpMethod::Patch, "/v1/me/ui-preferences", true, Some(body))?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/region-input` — the caller's Region and Input settings with the install
    /// defaults (amendment 49).
    pub fn region_input(&self) -> Result<RegionInputSettings, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/region-input", true, None)?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/settings/descriptor` (amendment 109) — which settings the server describes for the
    /// caller, as raw JSON. Kept raw so the player can skip a group, field or option it does not
    /// know one at a time instead of losing the whole document to one strict decode. An older
    /// server answers `404` ([`ApiError::NotFound`]).
    pub fn settings_descriptor(&self) -> Result<Value, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/settings/descriptor", true, None)?;
        self.decode(resp, &[200])
    }

    /// `PATCH /v1/me/region-input` — partial merge one level deep: an absent field is unchanged,
    /// `null` clears it, `keyboard` is replaced whole. The response carries
    /// `parked_session_stopped`.
    pub fn update_region_input(&self, patch: &Value) -> Result<RegionInputSettings, ApiError> {
        let resp = self.send(
            HttpMethod::Patch,
            "/v1/me/region-input",
            true,
            Some(patch.clone()),
        )?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/profile-preferences` — the caller's default launch profile and Steam dialog
    /// preference, with the two policy fields echoed read-only.
    pub fn profile_preferences(&self) -> Result<ProfilePreferencesResponse, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/profile-preferences", true, None)?;
        self.decode(resp, &[200])
    }

    /// `PATCH /v1/me/profile-preferences`. `default_profile_id: null` clears the preference; an
    /// absent `steam_dialogs` leaves it unchanged.
    pub fn update_profile_preferences(
        &self,
        patch: &Value,
    ) -> Result<ProfilePreferencesResponse, ApiError> {
        let resp = self.send(
            HttpMethod::Patch,
            "/v1/me/profile-preferences",
            true,
            Some(patch.clone()),
        )?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/home` (amendment 101) — the caller's effective Home layout, as raw JSON so the
    /// player can decode each section through [`crate::api::HomeSection`] leniently and skip a
    /// malformed section instead of losing the whole layout. An older server answers `404`
    /// ([`ApiError::NotFound`]).
    pub fn home_layout(&self) -> Result<Value, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/home", true, None)?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/play-history` — one item per app played, newest first (amendment 38).
    /// Unpaginated; empty for a user who has never played.
    pub fn play_history(&self) -> Result<PlayHistoryList, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/play-history", true, None)?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/storage` — the caller's own managed save data, one row per app (P5-01).
    pub fn my_storage(&self) -> Result<MyStorageResponse, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/storage", true, None)?;
        self.decode(resp, &[200])
    }

    /// `PUT /v1/me/steam-warm` — the library heartbeat (amendment 39). No body; once
    /// authenticated the server always answers `204`, whatever it did.
    pub fn keep_steam_warm(&self) -> Result<(), ApiError> {
        let resp = self.send(HttpMethod::Put, "/v1/me/steam-warm", true, None)?;
        self.ok_status(&resp, &[200, 204])
    }

    /// `PATCH /v1/sessions/{id}/display` — change the live render size, UI scale or external
    /// stream size of a running session. `202` with the current session in a `session` envelope;
    /// a rejection (`409 session_not_running`, `display_update_rejected`,
    /// `external_resize_unsupported`) leaves the session exactly as it was.
    pub fn update_session_display(
        &self,
        id: Uuid,
        update: &SessionDisplayUpdate,
    ) -> Result<Session, ApiError> {
        let body = serde_json::to_value(update).map_err(|e| ApiError::Decode(e.to_string()))?;
        let resp = self.send(
            HttpMethod::Patch,
            &format!("/v1/sessions/{id}/display"),
            true,
            Some(body),
        )?;
        self.decode_field(resp, &[200, 202], "session")
    }

    /// `GET /v1/sessions/{id}/verdict` — the owner's Verdict (ST-09). Decoded leniently
    /// ([`VerdictWire`]): the control plane grows the verdict vocabulary, and an unknown word is
    /// data to show, not a decode failure. Observability only.
    pub fn session_verdict(&self, id: Uuid) -> Result<VerdictWire, ApiError> {
        let resp = self.send(
            HttpMethod::Get,
            &format!("/v1/sessions/{id}/verdict"),
            true,
            None,
        )?;
        self.decode(resp, &[200])
    }
}

/// The Verdict body as a client reads it: open strings where the contract's enums may grow.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct VerdictWire {
    pub verdict: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub evidence_tier: String,
    #[serde(default)]
    pub falsifiers: Vec<FalsifierWire>,
}

/// One falsifier of a [`VerdictWire`].
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct FalsifierWire {
    pub name: String,
    #[serde(default)]
    pub estimator: String,
    #[serde(default)]
    pub op: String,
    pub value: Option<f64>,
    #[serde(default)]
    pub threshold: f64,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub holds: bool,
    #[serde(default)]
    pub n: i64,
}

#[cfg(test)]
mod tests {
    use super::super::{
        ClientConfig, CredentialTransport, HttpRequest, HttpResponse, TransportError,
    };
    use super::*;
    use crate::api::generated::{
        SessionOverlayPreferences, SessionOverlayPreferencesStripPosition,
    };
    use std::cell::RefCell;

    const DEVICE_ID: &str = "55555555-5555-5555-5555-555555555555";
    const SESSION_ID: &str = "33333333-3333-3333-3333-333333333333";

    /// Records every request and answers from a queue.
    struct Recorder {
        responses: RefCell<Vec<HttpResponse>>,
        requests: RefCell<Vec<HttpRequest>>,
    }

    impl HttpTransport for Recorder {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            self.requests.borrow_mut().push(request);
            let mut responses = self.responses.borrow_mut();
            if responses.is_empty() {
                return Err(ApiError::Transport(TransportError::words_only(
                    "no scripted response",
                )));
            }
            Ok(responses.remove(0))
        }
        fn exchange(
            &self,
            request: crate::control::HttpRequest,
        ) -> crate::control::exchange::Exchange {
            crate::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    fn json(status: u16, body: Value) -> HttpResponse {
        HttpResponse::new(status, serde_json::to_vec(&body).unwrap())
    }

    fn client(responses: Vec<HttpResponse>) -> Client<Recorder> {
        let mut client = Client::new(
            Recorder {
                responses: RefCell::new(responses),
                requests: RefCell::new(Vec::new()),
            },
            ClientConfig::new(),
            CredentialTransport::from_base_url("https://quasar.test"),
        );
        client.adopt_access_token("tok", None);
        client
    }

    fn last(client: &Client<Recorder>) -> HttpRequest {
        client.transport.requests.borrow().last().cloned().unwrap()
    }

    fn device_json(name: &str) -> Value {
        serde_json::json!({
            "id": DEVICE_ID, "name": name, "device_key": "dk", "trusted": false, "current": true,
            "first_seen_at": "2026-01-01T00:00:00Z", "last_seen_at": "2026-01-02T00:00:00Z",
            "active_session_id": null, "capabilities": {}
        })
    }

    fn session_json() -> Value {
        serde_json::json!({
            "id": SESSION_ID, "user_id": DEVICE_ID, "app_id": DEVICE_ID, "host_id": null,
            "state": "running", "state_detail": null, "error_message": null, "kind": "play",
            "profile_id": "1080p60",
            "stream": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000,
                        "external_width": 1280, "external_height": 720 },
            "created_at": "2026-06-01T00:00:00Z", "started_at": null, "ended_at": null
        })
    }

    fn device_id() -> Uuid {
        DEVICE_ID.parse().unwrap()
    }

    fn session_id() -> Uuid {
        SESSION_ID.parse().unwrap()
    }

    #[test]
    fn a_verdict_with_a_word_this_client_does_not_know_is_read_not_refused() {
        let client = client(vec![json(
            200,
            serde_json::json!({
                "verdict": "likely_display_pacing", "reason": "Frames arrive late.",
                "evidence_tier": "measured", "thresholds_version": "1",
                "clock": {"quality": "measured"}, "evidence": [],
                "window": {"from_ms": 0, "to_ms": 1},
                "falsifiers": [{"name": "present_sigma", "estimator": "p95", "op": "<",
                    "value": null, "threshold": 4.0, "unit": "ms", "holds": false, "n": 0}]
            }),
        )]);
        let verdict = client.session_verdict(session_id()).unwrap();
        assert_eq!(verdict.verdict, "likely_display_pacing");
        assert_eq!(verdict.falsifiers[0].value, None);
        assert!(!verdict.falsifiers[0].holds);
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Get);
        assert_eq!(request.path, format!("/v1/sessions/{SESSION_ID}/verdict"));
    }

    #[test]
    fn list_devices_unwraps_the_devices_envelope() {
        let client = client(vec![json(
            200,
            serde_json::json!({ "devices": [device_json("Desk")] }),
        )]);
        let devices = client.list_devices().unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name.as_deref(), Some("Desk"));
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Get);
        assert_eq!(request.path, "/v1/me/devices");
    }

    #[test]
    fn rename_device_patches_only_the_name() {
        let client = client(vec![json(200, device_json("Living room"))]);
        let device = client.rename_device(device_id(), "Living room").unwrap();
        assert_eq!(device.name.as_deref(), Some("Living room"));
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Patch);
        assert_eq!(request.path, format!("/v1/me/devices/{DEVICE_ID}"));
        assert_eq!(
            request.body,
            Some(serde_json::json!({ "name": "Living room" }))
        );
    }

    #[test]
    fn revoke_device_deletes_and_accepts_204() {
        let client = client(vec![HttpResponse::new(204, Vec::new())]);
        client.revoke_device(device_id()).unwrap();
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Delete);
        assert_eq!(request.path, format!("/v1/me/devices/{DEVICE_ID}"));
    }

    #[test]
    fn revoking_someone_elses_device_is_forbidden() {
        let client = client(vec![json(
            403,
            serde_json::json!({ "error": { "code": "forbidden", "message": "no" } }),
        )]);
        assert_eq!(
            client.revoke_device(device_id()).unwrap_err(),
            ApiError::Forbidden
        );
    }

    #[test]
    fn ui_preferences_patch_sends_only_the_fields_set() {
        let client = client(vec![json(
            200,
            serde_json::json!({ "session_overlay": { "strip_position": "left",
                                                     "strip_preset": "full" } }),
        )]);
        let patch = UiPreferences {
            session_overlay: Some(SessionOverlayPreferences {
                strip_position: Some(SessionOverlayPreferencesStripPosition::Left),
                strip_auto_hide: None,
                strip_items: None,
                strip_preset: None,
            }),
        };
        let merged = client.update_ui_preferences(&patch).unwrap();
        assert!(merged.session_overlay.unwrap().strip_preset.is_some());
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Patch);
        assert_eq!(request.path, "/v1/me/ui-preferences");
        assert_eq!(
            request.body,
            Some(serde_json::json!({ "session_overlay": { "strip_position": "left" } }))
        );
    }

    #[test]
    fn region_input_patch_carries_null_verbatim() {
        let client = client(vec![json(
            200,
            serde_json::json!({ "region": { "timezone": null }, "parked_session_stopped": true }),
        )]);
        let patch = serde_json::json!({ "region": { "timezone": null } });
        let settings = client.update_region_input(&patch).unwrap();
        assert_eq!(settings.parked_session_stopped, Some(true));
        let request = last(&client);
        assert_eq!(request.path, "/v1/me/region-input");
        assert_eq!(request.body, Some(patch));
    }

    #[test]
    fn invalid_region_input_is_a_validation_error() {
        let client = client(vec![json(
            400,
            serde_json::json!({ "error": { "code": "validation_failed", "message": "bad tz" } }),
        )]);
        let error = client
            .update_region_input(&serde_json::json!({ "region": { "timezone": "Mars/Base" } }))
            .unwrap_err();
        assert!(matches!(error, ApiError::Validation(_)), "{error:?}");
    }

    #[test]
    fn profile_preferences_round_trip() {
        let client = client(vec![
            json(
                200,
                serde_json::json!({ "default_profile_id": "high", "steam_dialogs": "show",
                                    "global_default_profile_id": null,
                                    "user_overrides_allowed": true }),
            ),
            json(
                200,
                serde_json::json!({ "default_profile_id": null, "steam_dialogs": "show",
                                    "user_overrides_allowed": true }),
            ),
        ]);
        let read = client.profile_preferences().unwrap();
        assert_eq!(read.default_profile_id.as_deref(), Some("high"));
        let patch = serde_json::json!({ "default_profile_id": null });
        let written = client.update_profile_preferences(&patch).unwrap();
        assert_eq!(written.default_profile_id, None);
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Patch);
        assert_eq!(request.path, "/v1/me/profile-preferences");
        assert_eq!(request.body, Some(patch));
    }

    #[test]
    fn home_layout_decodes_200_and_maps_404_to_not_found() {
        let body = serde_json::json!({
            "source": "builtin",
            "sections": [
                { "id": "highlights", "kind": "highlights", "title": "Highlights", "enabled": true, "params": {} }
            ]
        });
        let client = client(vec![
            json(200, body.clone()),
            json(
                404,
                serde_json::json!({ "error": { "code": "not_found", "message": "no route" } }),
            ),
        ]);
        assert_eq!(client.home_layout().unwrap(), body);
        assert_eq!(last(&client).method, HttpMethod::Get);
        assert_eq!(last(&client).path, "/v1/me/home");
        assert_eq!(client.home_layout().unwrap_err(), ApiError::NotFound);
    }

    #[test]
    fn play_history_decodes_and_an_empty_list_is_not_an_error() {
        let client = client(vec![
            json(
                200,
                serde_json::json!({ "items": [ { "app_id": DEVICE_ID,
                    "last_played_at": "2026-02-01T00:00:00Z", "sessions": 3,
                    "total_seconds": 5400 } ] }),
            ),
            json(200, serde_json::json!({ "items": [] })),
        ]);
        let history = client.play_history().unwrap();
        assert_eq!(history.items[0].total_seconds, 5400);
        assert!(client.play_history().unwrap().items.is_empty());
        assert_eq!(last(&client).path, "/v1/me/play-history");
    }

    #[test]
    fn my_storage_decodes_its_rows() {
        let client = client(vec![json(
            200,
            serde_json::json!({ "items": [ { "app_id": DEVICE_ID, "app_name": "Rally",
                "bytes_used": 2048, "last_used_at": null } ] }),
        )]);
        let storage = client.my_storage().unwrap();
        assert_eq!(storage.items[0].bytes_used, 2048);
        assert_eq!(last(&client).path, "/v1/me/storage");
    }

    #[test]
    fn steam_warm_is_a_bodyless_put() {
        let client = client(vec![HttpResponse::new(204, Vec::new())]);
        client.keep_steam_warm().unwrap();
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Put);
        assert_eq!(request.path, "/v1/me/steam-warm");
        assert_eq!(request.body, None);
    }

    #[test]
    fn session_display_patch_decodes_the_202_session_envelope() {
        let client = client(vec![json(
            202,
            serde_json::json!({ "session": session_json() }),
        )]);
        let update = SessionDisplayUpdate {
            render_width: Some(2560),
            render_height: Some(1440),
            stream_height: None,
            stream_width: None,
            ui_scale: Some(1.5),
        };
        let session = client
            .update_session_display(session_id(), &update)
            .unwrap();
        assert_eq!(session.stream.external_width, Some(1280));
        let request = last(&client);
        assert_eq!(request.method, HttpMethod::Patch);
        assert_eq!(request.path, format!("/v1/sessions/{SESSION_ID}/display"));
        assert_eq!(
            request.body,
            Some(
                serde_json::json!({ "render_width": 2560, "render_height": 1440,
                                     "ui_scale": 1.5 })
            )
        );
    }

    #[test]
    fn a_rejected_display_update_is_a_conflict_with_its_code() {
        let client = client(vec![json(
            409,
            serde_json::json!({ "error": { "code": "external_resize_unsupported",
                                           "message": "no" } }),
        )]);
        let update = SessionDisplayUpdate {
            render_width: None,
            render_height: None,
            stream_height: Some(720),
            stream_width: Some(1280),
            ui_scale: None,
        };
        match client.update_session_display(session_id(), &update) {
            Err(ApiError::Conflict { details }) => {
                assert_eq!(details.code.as_deref(), Some("external_resize_unsupported"))
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    /// P06-017 for this file: every account call is a bearer call, so every one sends the version
    /// header and maps the shared middleware's `426` to the same typed error.
    #[test]
    fn every_account_request_sends_the_version_header_and_maps_a_426() {
        let gate = || {
            json(
                426,
                serde_json::json!({
                    "error": { "code": "client_too_old", "message": "update required" },
                    "min_client_version": "9.0.0",
                    "latest_client_version": "9.1.0",
                }),
            )
        };
        let client = client((0..17).map(|_| gate()).collect());
        let patch = serde_json::json!({});
        let results: Vec<(&str, Result<(), ApiError>)> = vec![
            ("list_devices", client.list_devices().map(drop)),
            (
                "rename_device",
                client.rename_device(device_id(), "x").map(drop),
            ),
            ("revoke_device", client.revoke_device(device_id())),
            (
                "set_device_trusted",
                client.set_device_trusted(device_id(), true).map(drop),
            ),
            ("ui_preferences", client.ui_preferences().map(drop)),
            (
                "update_ui_preferences",
                client
                    .update_ui_preferences(&UiPreferences {
                        session_overlay: None,
                    })
                    .map(drop),
            ),
            ("region_input", client.region_input().map(drop)),
            (
                "settings_descriptor",
                client.settings_descriptor().map(drop),
            ),
            (
                "update_region_input",
                client.update_region_input(&patch).map(drop),
            ),
            (
                "profile_preferences",
                client.profile_preferences().map(drop),
            ),
            (
                "update_profile_preferences",
                client.update_profile_preferences(&patch).map(drop),
            ),
            ("home_layout", client.home_layout().map(drop)),
            ("play_history", client.play_history().map(drop)),
            ("my_storage", client.my_storage().map(drop)),
            ("keep_steam_warm", client.keep_steam_warm()),
            (
                "update_session_display",
                client
                    .update_session_display(
                        session_id(),
                        &SessionDisplayUpdate {
                            render_width: None,
                            render_height: None,
                            stream_height: None,
                            stream_width: None,
                            ui_scale: Some(2.0),
                        },
                    )
                    .map(drop),
            ),
            (
                "session_verdict",
                client.session_verdict(session_id()).map(drop),
            ),
        ];
        let expected = ApiError::ClientTooOld {
            min_client_version: "9.0.0".into(),
            latest_client_version: Some("9.1.0".into()),
        };
        for (name, result) in &results {
            assert_eq!(result.as_ref().expect_err(name), &expected, "{name}");
        }
        let requests = client.transport.requests.borrow();
        assert_eq!(requests.len(), results.len());
        for request in requests.iter() {
            assert!(request.path.starts_with("/v1/"), "{}", request.path);
            let version = request
                .headers
                .iter()
                .find(|(name, _)| name == "X-Quasar-Client-Version")
                .map(|(_, value)| value.as_str());
            assert_eq!(version, Some(crate::CLIENT_VERSION), "{}", request.path);
            assert!(request
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer tok"));
        }
    }

    /// Guard for the sweep above, mirroring the one in `mod.rs`: a request-issuing method added to
    /// this file must be added to the sweep too.
    #[test]
    fn the_426_sweep_covers_every_account_method() {
        const COVERED: &[&str] = &[
            "list_devices",
            "rename_device",
            "revoke_device",
            "set_device_trusted",
            "ui_preferences",
            "update_ui_preferences",
            "region_input",
            "settings_descriptor",
            "update_region_input",
            "profile_preferences",
            "update_profile_preferences",
            "home_layout",
            "play_history",
            "my_storage",
            "keep_steam_warm",
            "update_session_display",
            "session_verdict",
        ];
        let source = include_str!("account.rs");
        let production = &source[..source.find("\nmod tests {").expect("tests module")];
        let mut missing = Vec::new();
        for chunk in production.split("    pub fn ").skip(1) {
            let name = chunk.split('(').next().unwrap();
            if chunk.contains("self.send(") && !COVERED.contains(&name) {
                missing.push(name.to_string());
            }
        }
        assert!(
            missing.is_empty(),
            "missing from the 426 sweep: {missing:?}"
        );
    }

    /// None of these routes carries a password, so none is refused on a plain-HTTP base.
    #[test]
    fn account_routes_are_not_credential_routes() {
        let mut client = Client::new(
            Recorder {
                responses: RefCell::new(vec![HttpResponse::new(204, Vec::new())]),
                requests: RefCell::new(Vec::new()),
            },
            ClientConfig::new(),
            CredentialTransport::from_base_url("http://nas.lan"),
        );
        client.adopt_access_token("tok", None);
        client.keep_steam_warm().unwrap();
        assert_eq!(client.transport.requests.borrow().len(), 1);
    }
}
