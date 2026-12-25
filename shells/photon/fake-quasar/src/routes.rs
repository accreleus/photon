//! The routes: `/v1` as core calls it, `/health`, artwork, and the `/__fake` control API.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, Request, State as Extract};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::Router;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::scenario::{AccountFailure, Launch, MintAnswer, MintRule, Sess, STOPPING_FOR};
use crate::{LoggedRequest, State};

type Shared = Extract<Arc<State>>;

/// Serve TLS connections until `stop` fires.
pub(crate) async fn serve(
    listener: tokio::net::TcpListener,
    config: Arc<rustls::ServerConfig>,
    state: Arc<State>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    let acceptor = tokio_rustls::TlsAcceptor::from(config);
    let router = router(state);
    loop {
        tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let acceptor = acceptor.clone();
                let router = router.clone();
                tokio::spawn(async move {
                    // A client that gives up on the handshake (the certificate review's first
                    // probe, under the public roots) is routine.
                    let Ok(tls) = acceptor.accept(stream).await else { return };
                    let service = hyper_util::service::TowerToHyperService::new(router);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tls), service)
                        .await;
                });
            }
        }
    }
}

fn router(state: Arc<State>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/tls/certificate.pem", get(certificate))
        .route("/v1/artwork/{asset}", get(artwork))
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/me", get(me))
        .route("/v1/me/devices", get(devices).post(device_report))
        .route(
            "/v1/me/devices/{id}",
            patch(rename_device).delete(revoke_device),
        )
        .route("/v1/me/storage", get(storage))
        .route("/v1/me/password", post(change_password))
        .route("/v1/me/profiles", get(profiles))
        .route(
            "/v1/me/profile-preferences",
            get(profile_preferences).patch(patch_profile_preferences),
        )
        .route(
            "/v1/me/ui-preferences",
            get(ui_preferences).patch(patch_ui_preferences),
        )
        .route(
            "/v1/me/region-input",
            get(region_input).patch(patch_region_input),
        )
        .route("/v1/settings/descriptor", get(settings_descriptor))
        .route("/v1/me/play-history", get(play_history))
        .route("/v1/me/highlights", get(highlights))
        .route("/v1/me/home", get(home_layout))
        .route("/v1/me/steam-warm", put(no_content))
        .route(
            "/v1/me/favourites/{app_id}",
            put(favourite).delete(unfavourite),
        )
        .route("/v1/apps", get(apps))
        .route("/v1/apps/{id}", get(app))
        .route("/v1/sessions", post(launch).get(sessions))
        .route("/v1/sessions/{id}", get(session).delete(stop_session))
        .route("/v1/sessions/{id}/signaling-token", post(signaling_token))
        .route("/v1/sessions/{id}/verdict", get(verdict))
        .route("/v1/sessions/{id}/swap", post(swap))
        .route("/v1/sessions/{id}/display", patch(display))
        .route("/v1/sessions/{id}/stats", post(stats))
        .route("/v1/sessions/{id}/trace/clock", post(trace_clock))
        .route("/v1/sessions/{id}/trace/events", post(trace_events))
        .route("/__fake/telemetry", get(telemetry).delete(clear_telemetry))
        .route("/__fake/scenario", post(set_scenario).get(get_scenario))
        .route("/__fake/live", post(add_live))
        .route("/__fake/requests", get(requests).delete(clear_requests))
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            log_request,
        ))
        .with_state(state)
}

/// The requests whose JSON body the log keeps, and the only top-level fields kept of each: what
/// a launch, a default-profile change and the HUD's changes asked for. Never a sign-in (it carries the password),
/// and no other field (a later contract could add a device key or a capability report): the
/// rest is dropped before it is logged.
const LOGGED_BODIES: &[(&str, &str, &[&str])] = &[
    (
        "POST",
        "/v1/sessions",
        &[
            "app_id",
            "client_type",
            "mic",
            "profile_id",
            "pyrowave",
            "stream",
            "transport",
        ],
    ),
    (
        "PATCH",
        "/v1/me/profile-preferences",
        &["default_profile_id", "steam_dialogs"],
    ),
    // The HUD (U8): its synced presentation, a display change and a switch of game.
    ("PATCH", "/v1/me/ui-preferences", &["session_overlay"]),
    // The Account page (U10): the region and input settings, and a device's name and trust. Never
    // `POST /v1/me/password`: its body is two passwords.
    ("PATCH", "/v1/me/region-input", &["region", "input"]),
    ("PATCH", "/v1/me/devices/{id}", &["name", "trusted"]),
    (
        "PATCH",
        "/v1/sessions/{id}/display",
        &[
            "render_width",
            "render_height",
            "ui_scale",
            "stream_width",
            "stream_height",
        ],
    ),
    ("POST", "/v1/sessions/{id}/swap", &["app_id"]),
];

/// Whether `path` is `pattern`, where a `{id}` segment matches any one segment.
fn path_matches(pattern: &str, path: &str) -> bool {
    let (mut pattern, mut path) = (pattern.split('/'), path.split('/'));
    loop {
        match (pattern.next(), path.next()) {
            (None, None) => return true,
            (Some("{id}"), Some(segment)) if !segment.is_empty() => {}
            (Some(want), Some(got)) if want == got => {}
            _ => return false,
        }
    }
}

/// `body` with only the `kept` top-level fields; anything that is not an object is dropped.
fn redacted(body: Value, kept: &[&str]) -> Option<Value> {
    let Value::Object(fields) = body else {
        return None;
    };
    Some(Value::Object(
        fields
            .into_iter()
            .filter(|(key, _)| kept.contains(&key.as_str()))
            .collect(),
    ))
}

async fn log_request(Extract(state): Shared, request: Request, next: Next) -> Response {
    let method = request.method().to_string();
    let path = request
        .uri()
        .path_and_query()
        .map(|path| path.as_str().to_owned())
        .unwrap_or_default();
    let keep_body = LOGGED_BODIES
        .iter()
        .find(|(m, p, _)| *m == method && path_matches(p, request.uri().path()))
        .map(|(_, _, kept)| *kept);
    let (request, body) = if let Some(kept) = keep_body {
        let (parts, body) = request.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20)
            .await
            .unwrap_or_default();
        let logged = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|body| redacted(body, kept));
        (
            Request::from_parts(parts, axum::body::Body::from(bytes)),
            logged,
        )
    } else {
        (request, None)
    };
    let network = state.network();
    let api = path.starts_with("/v1/")
        && !path.starts_with("/v1/artwork/")
        && !path.starts_with("/v1/tls/");
    if api && (network.api_latency_ms > 0 || network.api_jitter_ms > 0) {
        tokio::time::sleep(
            state
                .dice
                .delay(network.api_latency_ms, network.api_jitter_ms),
        )
        .await;
    }
    let response = next.run(request).await;
    if !path.starts_with("/__fake") {
        let t_ms = u64::try_from(state.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        state.world().log.push(LoggedRequest {
            method,
            path,
            status: response.status().as_u16(),
            t_ms,
            body,
        });
    }
    response
}

// --- helpers --------------------------------------------------------------------------------

fn json_response(status: u16, body: Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, axum::Json(body)).into_response()
}

/// A recorded error body (`errors/<name>.json`).
fn error(state: &State, status: u16, name: &str) -> Response {
    let body = state
        .fixtures
        .errors
        .get(name)
        .cloned()
        .unwrap_or_else(|| json!({"error": {"code": name, "message": name}}));
    json_response(status, body)
}

fn authorized(state: &State, headers: &HeaderMap) -> bool {
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    presented == Some(state.token.as_str()) && !state.world().token_revoked
}

/// Return `401 unauthorized` from the handler unless the request carries the token.
macro_rules! authed {
    ($state:expr, $headers:expr) => {
        if !authorized(&$state, &$headers) {
            return error(&$state, 401, "unauthorized");
        }
    };
}

fn body_json(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

/// One level of merge: every key of `patch` replaces the same key of `target`; an object value
/// is merged into an object one level down.
fn merge(target: &mut Value, patch: &Value) {
    let (Some(target), Some(patch)) = (target.as_object_mut(), patch.as_object()) else {
        return;
    };
    for (key, value) in patch {
        match (target.get_mut(key), value) {
            (Some(Value::Object(inner)), Value::Object(fields)) => {
                for (field, value) in fields {
                    inner.insert(field.clone(), value.clone());
                }
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

pub(crate) fn rfc3339(at: chrono::DateTime<chrono::Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn all_apps(state: &State) -> Vec<Value> {
    if let Some(cat) = state.catalogue() {
        return cat.items.clone();
    }
    state
        .fixtures
        .apps_pages
        .iter()
        .flat_map(|page| page["items"].as_array().cloned().unwrap_or_default())
        .collect()
}

fn with_favourite(state: &State, mut item: Value) -> Value {
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    item["favourite"] = Value::Bool(state.world().favourites.contains(&id));
    item
}

fn find_app(state: &State, id: &str) -> Option<Value> {
    if let Some(cat) = state.catalogue() {
        return cat.get(id).cloned();
    }
    all_apps(state)
        .into_iter()
        .find(|item| item["id"].as_str() == Some(id))
}

/// A session as the server would show it now.
fn session_json(state: &State, session: &Sess, now: Instant) -> Value {
    let view = session.view(now);
    let mut out = state.fixtures.session["session"].clone();
    out["id"] = json!(session.id);
    out["app_id"] = json!(view.app_id);
    out["user_id"] = state.fixtures.me["user"]["id"].clone();
    out["state"] = json!(view.state);
    out["state_detail"] = json!(view.state_detail);
    out["error_message"] = json!(view.error_message);
    out["failure_code"] = json!(view.failure_code);
    out["app_log_tail"] = json!(view.app_log_tail);
    if let Some(state) = view.app_launch_state {
        out["app_launch_state"] = json!(state);
    }
    out["launch_progress"] = match view.shader_percent {
        Some(percent) => json!({"step": "shaders", "percent": percent}),
        None => Value::Null,
    };
    out["created_at"] = json!(rfc3339(session.created_at));
    let at = |after: Duration| {
        rfc3339(session.created_at + chrono::Duration::from_std(after).unwrap_or_default())
    };
    out["started_at"] = json!(view.running_since.map(at));
    out["ended_at"] = json!(view.ended_after.map(at));
    // The launch's app sets the stream for good: an in-place swap changes only the pixels
    // flowing into the encoder (`signaling.md`, P2-02), so the stream keeps its size and rate
    // whatever the new app's defaults.
    if let Some(app) = find_app(state, &session.app_id.to_string()) {
        let stream = &mut out["stream"];
        for (field, default) in [
            ("width", "default_width"),
            ("height", "default_height"),
            ("fps", "default_fps"),
            ("bitrate_kbps", "default_bitrate_kbps"),
        ] {
            stream[field] = app[default].clone();
        }
    }
    for (field, value) in &session.display {
        out["stream"][field] = value.clone();
    }
    if session.mic {
        out["stream"]["mic"] = json!(true);
    }
    out
}

fn parse_id(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id).ok()
}

// --- unauthenticated ------------------------------------------------------------------------

async fn health() -> Response {
    json_response(200, json!({"status": "ok"}))
}

async fn certificate(Extract(state): Shared) -> Response {
    (
        [(header::CONTENT_TYPE, "application/x-pem-file")],
        state.cert_pem.clone(),
    )
        .into_response()
}

/// `^[0-9a-f]{64}\.(jpg|png|webp)$`.
pub(crate) fn artwork_name_ok(name: &str) -> bool {
    let Some((hash, extension)) = name.split_once('.') else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && matches!(extension, "jpg" | "png" | "webp")
}

/// The `w` the query names: `Ok(None)` when it names none, `Err` when it names one this route does
/// not serve (any value but 96, 320, 480 or 560, a repeat, or one that does not parse).
fn artwork_width(query: Option<&str>) -> Result<Option<u32>, ()> {
    let mut width = None;
    for pair in query.unwrap_or_default().split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key != "w" {
            continue;
        }
        if width.is_some() {
            return Err(());
        }
        width = Some(match value {
            "96" => 96,
            "320" => 320,
            "480" => 480,
            "560" => 560,
            _ => return Err(()),
        });
    }
    Ok(width)
}

async fn artwork(
    Extract(state): Shared,
    Path(asset): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let not_found = || error(&state, 404, "not_found");
    let Ok(width) = artwork_width(query.as_deref()) else {
        return not_found();
    };
    if !artwork_name_ok(&asset) {
        return not_found();
    }
    let network = state.network();
    if network.art_latency_ms > 0 || network.art_jitter_ms > 0 {
        tokio::time::sleep(
            state
                .dice
                .delay(network.art_latency_ms, network.art_jitter_ms),
        )
        .await;
    }
    if network.art_fail_rate > 0.0 && state.dice.roll() < network.art_fail_rate {
        return if state.dice.roll() < 0.5 {
            not_found()
        } else {
            error(&state, 500, "internal")
        };
    }
    let (bytes, content_type) = if let Some(bytes) = state.fixtures.artwork.get(&asset) {
        // Every fixture image is no wider than the smallest `w`, so any `w` gets the original.
        let content_type = if bytes.starts_with(b"\x89PNG") {
            "image/png"
        } else if bytes.starts_with(&[0xff, 0xd8]) {
            "image/jpeg"
        } else {
            "image/webp"
        };
        (bytes.clone(), content_type)
    } else {
        let Some(art) = state
            .catalogue()
            .and_then(|cat| cat.art.get(&asset).cloned())
        else {
            return not_found();
        };
        let store = state.art_store.clone();
        let drawn = tokio::task::spawn_blocking(move || store.get(&asset, &art, width)).await;
        match drawn {
            Ok(Ok((bytes, format))) => (bytes, format.content_type()),
            _ => return error(&state, 500, "internal"),
        }
    };
    let body = throttled(bytes, network.art_bandwidth_kbps);
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        body,
    )
        .into_response()
}

/// `bytes` as a body sent at `kbps` (16 KB chunks, each after its share of the time); the whole
/// at once when `kbps` is 0.
fn throttled(bytes: Vec<u8>, kbps: u64) -> axum::body::Body {
    if kbps == 0 {
        return axum::body::Body::from(bytes);
    }
    const CHUNK: usize = 16 * 1024;
    let per_chunk = Duration::from_micros((CHUNK as u64 * 8 * 1000) / kbps.max(1));
    let bytes = Bytes::from(bytes);
    let stream = futures_util::stream::unfold(0usize, move |at| {
        let bytes = bytes.clone();
        async move {
            if at >= bytes.len() {
                return None;
            }
            let end = (at + CHUNK).min(bytes.len());
            let share = per_chunk.mul_f64((end - at) as f64 / CHUNK as f64);
            tokio::time::sleep(share).await;
            Some((Ok::<_, std::convert::Infallible>(bytes.slice(at..end)), end))
        }
    });
    axum::body::Body::from_stream(stream)
}

async fn login(Extract(state): Shared, body: Bytes) -> Response {
    let body = body_json(&body);
    let password_ok = body["password"]
        .as_str()
        .is_some_and(|password| password == state.world().password);
    if body["email"].as_str() != Some(crate::EMAIL) || !password_ok {
        return error(&state, 401, "invalid_credentials");
    }
    // A fresh sign-in is a fresh token: not the one a sign-out, a password change or a revoked
    // device expired.
    state.world().token_revoked = false;
    let mut response = state.fixtures.login.clone();
    response["access_token"] = json!(state.token);
    response["expires_at"] = json!(rfc3339(chrono::Utc::now() + chrono::Duration::hours(8)));
    json_response(200, response)
}

async fn not_found(Extract(state): Shared) -> Response {
    error(&state, 404, "not_found")
}

// --- account --------------------------------------------------------------------------------

/// `POST /v1/auth/logout`: the presented token is revoked for every holder of it. Idempotent: a
/// token already revoked is `204` too (`control-api.md`).
async fn logout(Extract(state): Shared, headers: HeaderMap) -> Response {
    if authorized(&state, &headers) {
        state.world().token_revoked = true;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn no_content(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    StatusCode::NO_CONTENT.into_response()
}

/// Milliseconds since the fake started.
fn now_ms(state: &State) -> u64 {
    u64::try_from(state.started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `POST /v1/sessions/{id}/stats`: `202`, and the body checked and kept (`crate::telemetry`).
async fn stats(
    Extract(state): Shared,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let post = crate::telemetry::stats(now_ms(&state), &id, &body);
    state.telemetry().stats.push(post);
    json_response(202, json!({}))
}

/// `POST /v1/sessions/{id}/trace/events`: `202`, and the body checked and kept.
async fn trace_events(
    Extract(state): Shared,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let post = crate::telemetry::events(now_ms(&state), &id, &body);
    state.telemetry().events.push(post);
    json_response(202, json!({}))
}

/// `POST /v1/sessions/{id}/trace/clock`: `202`, and the body checked and kept.
async fn trace_clock(
    Extract(state): Shared,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let post = crate::telemetry::clock(now_ms(&state), &id, &body);
    state.telemetry().clock.push(post);
    json_response(202, json!({}))
}

async fn me(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    json_response(200, state.fixtures.me.clone())
}

async fn devices(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    if state.world().account == AccountFailure::DevicesFail {
        return error(&state, 500, "internal");
    }
    let devices = state.world().devices.clone();
    json_response(200, devices)
}

/// The capability report: upserted, nothing kept.
async fn device_report(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    json_response(200, json!({}))
}

/// `PATCH /v1/me/devices/{id}`: `name` and `trusted`, either or both; the updated device (the
/// contract's `Device`, not wrapped). `404` for a device the account does not hold.
async fn rename_device(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let body = body_json(&body);
    if !body["name"].is_null() && !body["name"].is_string()
        || !body["trusted"].is_null() && !body["trusted"].is_boolean()
    {
        return error(&state, 400, "validation_failed");
    }
    let mut world = state.world();
    let Some(device) = world.devices["devices"]
        .as_array_mut()
        .and_then(|devices| devices.iter_mut().find(|device| device["id"] == json!(id)))
    else {
        drop(world);
        return error(&state, 404, "not_found");
    };
    for field in ["name", "trusted"] {
        if !body[field].is_null() {
            device[field] = body[field].clone();
        }
    }
    let device = device.clone();
    drop(world);
    json_response(200, device)
}

/// `DELETE /v1/me/devices/{id}`: `204` and the device is gone; `404` for one the account does not
/// hold. Revoking the current device expires its token: every later authenticated request is
/// `401` until the next sign-in.
async fn revoke_device(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    authed!(state, headers);
    let mut world = state.world();
    let Some(devices) = world.devices["devices"].as_array_mut() else {
        drop(world);
        return error(&state, 404, "not_found");
    };
    let Some(at) = devices.iter().position(|device| device["id"] == json!(id)) else {
        drop(world);
        return error(&state, 404, "not_found");
    };
    let revoked = devices.remove(at);
    if revoked["current"] == json!(true) {
        world.token_revoked = true;
    }
    drop(world);
    StatusCode::NO_CONTENT.into_response()
}

/// `GET /v1/me/storage`: `storage.json`.
async fn storage(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    match state.catalogue() {
        Some(cat) => json_response(200, cat.storage.clone()),
        None => json_response(200, state.fixtures.storage.clone()),
    }
}

/// The shortest new password (`/v1/auth/register`'s rule), in characters.
const MIN_PASSWORD_CHARS: usize = 12;

/// `POST /v1/me/password`: `401 invalid_credentials` for a wrong current password, `400
/// validation_failed` for a new one under 12 characters, else `204`: the stored password is the
/// new one and every token is revoked until the next sign-in. The body is never logged.
async fn change_password(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    authed!(state, headers);
    let body = body_json(&body);
    let (Some(current), Some(new)) = (
        body["current_password"].as_str(),
        body["new_password"].as_str(),
    ) else {
        return error(&state, 400, "validation_failed");
    };
    if current != state.world().password {
        return error(&state, 401, "invalid_credentials");
    }
    if new.chars().count() < MIN_PASSWORD_CHARS {
        return error(&state, 400, "validation_failed");
    }
    let mut world = state.world();
    world.password = new.to_owned();
    world.token_revoked = true;
    drop(world);
    StatusCode::NO_CONTENT.into_response()
}

/// Each app's own launch menu (UI-P5's allow-list), where it is narrower than the catalogue:
/// Signal Lost offers only its high-refresh profile, so its game page shows a risky choice.
const APP_MENUS: &[(&str, &[&str])] =
    &[("a0000000-0000-4000-8000-000000000006", &["smooth-1080p120"])];

/// `GET /v1/me/profiles`, and with `?app_id=` the app's menu: `404` for an app the library does
/// not hold (never the whole catalogue), else the profiles it offers.
async fn profiles(
    Extract(state): Shared,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    authed!(state, headers);
    let app_id = query
        .as_deref()
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| pair.strip_prefix("app_id="));
    let mut body = state.fixtures.profiles.clone();
    let offered = {
        let world = state.world();
        world.pyrowave_offered || world.scenario.launch.webtransport()
    };
    if offered {
        if let Some(profiles) = body["profiles"].as_array_mut() {
            for profile in profiles {
                profile["pyrowave"] = crate::webtransport::profile_entry();
            }
        }
    }
    let Some(app_id) = app_id else {
        return json_response(200, body);
    };
    if find_app(&state, app_id).is_none() {
        return error(&state, 404, "not_found");
    }
    if let Some((_, menu)) = APP_MENUS.iter().find(|(id, _)| *id == app_id) {
        if let Some(profiles) = body["profiles"].as_array_mut() {
            profiles.retain(|profile| profile["id"].as_str().is_some_and(|id| menu.contains(&id)));
        }
        let recommended = body["recommended_id"].as_str().unwrap_or_default();
        if !menu.contains(&recommended) {
            body["recommended_id"] = json!("");
        }
    }
    json_response(200, body)
}

async fn profile_preferences(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    let body = state.world().profile_preferences.clone();
    json_response(200, body)
}

async fn patch_profile_preferences(
    Extract(state): Shared,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    if state.world().account == AccountFailure::PreferencesFail {
        return error(&state, 500, "internal");
    }
    let patch = body_json(&body);
    let mut world = state.world();
    merge(&mut world.profile_preferences, &patch);
    let body = world.profile_preferences.clone();
    drop(world);
    json_response(200, body)
}

async fn ui_preferences(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    let body = state.world().ui_preferences.clone();
    json_response(200, body)
}

async fn patch_ui_preferences(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    authed!(state, headers);
    if state.world().account == AccountFailure::PreferencesFail {
        return error(&state, 500, "internal");
    }
    let patch = body_json(&body);
    let mut world = state.world();
    merge(&mut world.ui_preferences, &patch);
    let body = world.ui_preferences.clone();
    drop(world);
    json_response(200, body)
}

async fn region_input(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    let body = state.world().region_input.clone();
    json_response(200, body)
}

/// The optional `settings-descriptor.json` fixture, else `404` as an older server answers.
async fn settings_descriptor(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    match &state.fixtures.settings_descriptor {
        Some(body) => json_response(200, body.clone()),
        None => error(&state, 404, "not_found"),
    }
}

async fn patch_region_input(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    authed!(state, headers);
    if state.world().account == AccountFailure::PreferencesFail {
        return error(&state, 500, "internal");
    }
    let patch = body_json(&body);
    let mut world = state.world();
    merge(&mut world.region_input, &patch);
    let body = world.region_input.clone();
    drop(world);
    json_response(200, body)
}

async fn play_history(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    match state.catalogue() {
        Some(cat) => json_response(200, cat.play_history.clone()),
        None => json_response(200, state.fixtures.play_history.clone()),
    }
}

async fn highlights(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    match state.catalogue() {
        Some(cat) => json_response(200, cat.highlights.clone()),
        None => json_response(200, state.fixtures.highlights.clone()),
    }
}

/// `GET /v1/me/home` (amendment 101): `404` by default (older server), or the layout enabled via
/// `POST /__fake/scenario {"home_layout": "custom" | {…}}`.
async fn home_layout(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    match state.world().home_layout.body() {
        Some(body) => json_response(200, body),
        None => error(&state, 404, "not_found"),
    }
}

async fn favourite(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(app_id): Path<String>,
) -> Response {
    authed!(state, headers);
    if find_app(&state, &app_id).is_none() {
        return error(&state, 404, "not_found");
    }
    state.world().favourites.insert(app_id);
    StatusCode::NO_CONTENT.into_response()
}

async fn unfavourite(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(app_id): Path<String>,
) -> Response {
    authed!(state, headers);
    state.world().favourites.remove(&app_id);
    StatusCode::NO_CONTENT.into_response()
}

// --- library --------------------------------------------------------------------------------

async fn apps(Extract(state): Shared, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    authed!(state, headers);
    let cursor = query
        .as_deref()
        .unwrap_or_default()
        .split('&')
        .find_map(|pair| {
            pair.strip_prefix("cursor=")
                .filter(|cursor| !cursor.is_empty())
        });
    if let Some(cat) = state.catalogue() {
        let Some(mut page) = cat.page(cursor) else {
            return error(&state, 400, "validation_failed");
        };
        let favourites = state.world().favourites.clone();
        if let Some(items) = page["items"].as_array_mut() {
            for item in items.iter_mut() {
                let id = item["id"].as_str().unwrap_or_default();
                item["favourite"] = Value::Bool(favourites.contains(id));
            }
        }
        return json_response(200, page);
    }
    let pages = &state.fixtures.apps_pages;
    // The page a cursor names is the one after the page whose `next_cursor` it is.
    let index = match cursor {
        None => 0,
        Some(cursor) => match pages
            .iter()
            .position(|page| page["next_cursor"].as_str() == Some(cursor))
        {
            Some(before) => before + 1,
            None => return error(&state, 400, "validation_failed"),
        },
    };
    let Some(page) = pages.get(index) else {
        return error(&state, 400, "validation_failed");
    };
    let mut page = page.clone();
    if let Some(items) = page["items"].as_array_mut() {
        for item in items.iter_mut() {
            *item = with_favourite(&state, item.take());
        }
    }
    json_response(200, page)
}

async fn app(Extract(state): Shared, headers: HeaderMap, Path(id): Path<String>) -> Response {
    authed!(state, headers);
    match find_app(&state, &id) {
        Some(item) => json_response(200, with_favourite(&state, item)),
        None => error(&state, 404, "not_found"),
    }
}

// --- sessions -------------------------------------------------------------------------------

fn retry_after(mut response: Response, seconds: u32) -> Response {
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// An error body naming the session that holds the home.
fn home_in_use(state: &State, name: &str, holder: Uuid) -> Response {
    let mut body = state
        .fixtures
        .errors
        .get(name)
        .cloned()
        .unwrap_or_else(|| json!({"error": {"code": "home_in_use", "message": "home in use"}}));
    body["error"]["session_id"] = json!(holder);
    json_response(409, body)
}

async fn launch(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    authed!(state, headers);
    let body = body_json(&body);
    let Some(app_id) = body["app_id"].as_str().and_then(parse_id) else {
        return error(&state, 400, "validation_failed");
    };
    if find_app(&state, &app_id.to_string()).is_none() {
        return error(&state, 404, "not_found");
    }
    let (scenario, attempt) = {
        let mut world = state.world();
        world.launch_attempts += 1;
        (world.scenario, world.launch_attempts)
    };
    let other_app = || {
        all_apps(&state)
            .into_iter()
            .filter_map(|item| item["id"].as_str().and_then(parse_id))
            .find(|id| *id != app_id)
            .unwrap_or(app_id)
    };
    let script = match scenario.launch {
        Launch::CapacityExhausted => {
            return retry_after(
                error(&state, 503, "capacity_exhausted"),
                scenario.retry_after_secs,
            )
        }
        Launch::CapacityExhaustedThenOk if attempt == 1 => {
            return retry_after(
                error(&state, 503, "capacity_exhausted"),
                scenario.retry_after_secs,
            )
        }
        Launch::NoHostAvailable(reason) => {
            let name = match reason {
                None => "no_host_available".to_owned(),
                Some(reason) => format!("no_host_available.{reason}"),
            };
            return error(&state, 503, &name);
        }
        Launch::HostNotReady => return error(&state, 503, "host_not_ready"),
        Launch::SessionQuotaExceeded => return error(&state, 409, "session_quota_exceeded"),
        Launch::ClientTooOld => return error(&state, 426, "client_too_old"),
        Launch::HomeInUse => {
            let holder = state.world().add_holder(other_app(), false);
            return home_in_use(&state, "home_in_use", holder);
        }
        Launch::HomeInUseStoppingThenOk if attempt == 1 => {
            let holder = state.world().add_holder(other_app(), true);
            return home_in_use(&state, "home_in_use.stopping", holder);
        }
        Launch::CapacityExhaustedThenOk | Launch::HomeInUseStoppingThenOk => Launch::Ok,
        other => other,
    };
    let now = Instant::now();
    let mut session = Sess {
        id: Uuid::new_v4(),
        app_id,
        created: now,
        created_at: chrono::Utc::now(),
        script,
        fail_after: Duration::from_millis(scenario.fail_after_ms),
        step_ms: scenario.step_ms,
        stop: None,
        swap: None,
        display: serde_json::Map::new(),
        mic: body["mic"].as_bool() == Some(true),
        mint: script.mint_rule(Duration::from_millis(scenario.rejoin_after_ms)),
        first_mint: None,
    };
    let mut response = state.fixtures.launch.clone();
    response["session"] = session_json(&state, &session, now);
    // The stream resolved at launch is the session's for good, as the server keeps it: a swap
    // (P2-02) or a later catalogue change does not move it. A display PATCH still overrides it.
    for field in ["width", "height", "fps", "bitrate_kbps"] {
        let value = response["session"]["stream"][field].clone();
        if !value.is_null() {
            session.display.entry(field.to_owned()).or_insert(value);
        }
    }
    if script.webtransport() {
        // The agent streams at the session's rate, as the host would: the launch's, which a
        // swap keeps (`session_json`).
        let fps = response["session"]["stream"]["fps"].as_u64().unwrap_or(60);
        let pin_mismatch = script == Launch::PyroWavePinMismatch;
        match state
            .wt_agents
            .launch(session.id, u32::try_from(fps).unwrap_or(60), pin_mismatch)
        {
            Ok(options) => {
                response["transport_options"] = options;
                response["session"]["transport"] = json!("webtransport");
                if body["pyrowave"] == true {
                    response["session"]["pyrowave"] = crate::webtransport::session_entry();
                }
            }
            Err(why) => {
                eprintln!("fake-quasar: the WebTransport agent did not start: {why}");
                return error(&state, 500, "internal");
            }
        }
    }
    let marker = script.engine_marker(session.step_ms, scenario.fail_after_ms);
    response["signaling"] = signaling(&state, session.id, marker);
    state.world().sessions.insert(session.id, session);
    json_response(201, response)
}

/// Signaling coordinates nothing listens at: the fake engine never connects, and a real engine
/// pointed at the fake fails its attach. `marker` is what the fake engine reads from the URL
/// (core's `media_fake`: a stall, or a slower step).
fn signaling(state: &State, session: Uuid, marker: Option<String>) -> Value {
    let mut out = state.fixtures.signaling["signaling"].clone();
    out["url"] = json!(format!(
        "{}/v1/signal{}",
        state.origin.replacen("https://", "wss://", 1),
        marker
            .map(|marker| format!("?{marker}"))
            .unwrap_or_default()
    ));
    out["token"] = json!(format!("fake-signal-{}", session.simple()));
    out["expires_at"] = json!(rfc3339(chrono::Utc::now() + chrono::Duration::minutes(1)));
    out
}

async fn sessions(Extract(state): Shared, headers: HeaderMap) -> Response {
    authed!(state, headers);
    let now = Instant::now();
    let mut live: Vec<Sess> = state
        .world()
        .sessions
        .values()
        .filter(|session| session.is_live(now))
        .cloned()
        .collect();
    live.sort_by_key(|session| std::cmp::Reverse(session.created));
    let mut items: Vec<Value> = live
        .iter()
        .map(|session| session_json(&state, session, now))
        .collect();
    let mut history = state.fixtures.sessions["items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // In catalogue mode the history is of the catalogue's most-played apps.
    if let Some(cat) = state.catalogue() {
        for (session, app) in history.iter_mut().zip(cat.played.iter().cycle()) {
            session["app_id"] = json!(app);
        }
    }
    items.extend(history);
    json_response(200, json!({"items": items, "next_cursor": null}))
}

fn with_session(
    state: &State,
    id: &str,
    then: impl FnOnce(&mut Sess, Instant) -> Response,
) -> Response {
    let Some(id) = parse_id(id) else {
        return error(state, 404, "not_found");
    };
    // The session is read and changed under the one world lock, so concurrent stop, display and
    // swap calls cannot lose each other's updates. `then` must not take the lock again: nothing
    // it calls here does (`session_json`, `error` and `find_app` read only the fixtures).
    let mut world = state.world();
    match world.sessions.get_mut(&id) {
        Some(session) => then(session, Instant::now()),
        None => {
            drop(world);
            error(state, 404, "not_found")
        }
    }
}

async fn session(Extract(state): Shared, headers: HeaderMap, Path(id): Path<String>) -> Response {
    authed!(state, headers);
    with_session(&state, &id, |session, now| {
        json_response(200, json!({"session": session_json(&state, session, now)}))
    })
}

/// `GET /v1/sessions/{id}/verdict`: the canned `verdict.json` for any session the fake knows, its
/// window the last five minutes. Nothing is measured.
async fn verdict(Extract(state): Shared, headers: HeaderMap, Path(id): Path<String>) -> Response {
    authed!(state, headers);
    with_session(&state, &id, |_, _| {
        let mut body = state.fixtures.verdict.clone();
        let now = chrono::Utc::now().timestamp_millis();
        body["window"]["from_ms"] = json!(now - 300_000);
        body["window"]["to_ms"] = json!(now);
        json_response(200, body)
    })
}

async fn stop_session(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    authed!(state, headers);
    with_session(&state, &id, |session, now| {
        if session.is_live(now) && session.stop.is_none() {
            session.stop = Some((now, STOPPING_FOR));
        }
        json_response(202, json!({"session": session_json(&state, session, now)}))
    })
}

async fn signaling_token(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    authed!(state, headers);
    with_session(&state, &id, |session, now| {
        if !session.is_live(now) {
            return error(&state, 409, "session_not_reconnectable");
        }
        let first = *session.first_mint.get_or_insert(now);
        match session.mint.answer(first, now) {
            // The host agent is reconnecting (`control-api.md`: retryable).
            MintAnswer::Reconnecting => error(&state, 503, "agent_not_connected"),
            // The agent's grace ran out: the session is over, and says so from now on.
            MintAnswer::Expired => {
                session.stop = Some((now, Duration::ZERO));
                session.mint = MintRule::Expired;
                error(&state, 409, "session_not_reconnectable")
            }
            MintAnswer::Created => {
                let marker = session.script.mint_marker(session.step_ms);
                json_response(
                    201,
                    json!({"signaling": signaling(&state, session.id, marker)}),
                )
            }
        }
    })
}

async fn swap(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let Some(target) = body_json(&body)["app_id"].as_str().and_then(parse_id) else {
        return error(&state, 400, "validation_failed");
    };
    with_session(&state, &id, |session, now| {
        if session.view(now).state != "running" {
            return error(&state, 409, "session_not_running");
        }
        session.swap = Some((target, now));
        json_response(202, json!({"session": session_json(&state, session, now)}))
    })
}

async fn display(
    Extract(state): Shared,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    authed!(state, headers);
    let update = body_json(&body);
    with_session(&state, &id, |session, now| {
        if session.view(now).state != "running" {
            return error(&state, 409, "session_not_running");
        }
        if let Some(fields) = update.as_object() {
            for (field, value) in fields {
                session.display.insert(field.clone(), value.clone());
            }
        }
        json_response(202, json!({"session": session_json(&state, session, now)}))
    })
}

// --- control --------------------------------------------------------------------------------

/// The control API takes the bearer token or `X-Fake: 1`. A browser page cannot set either on a
/// cross-origin request without a preflight this server never answers, so a page the person
/// happens to have open cannot drive the fake.
fn control_allowed(state: &State, headers: &HeaderMap) -> bool {
    authorized(state, headers)
        || headers
            .get("x-fake")
            .is_some_and(|value| value.as_bytes() == b"1")
}

/// Return `403 forbidden` from the handler unless [`control_allowed`].
macro_rules! control {
    ($state:expr, $headers:expr) => {
        if !control_allowed(&$state, &$headers) {
            return json_response(
                403,
                json!({"error": {"code": "forbidden",
                    "message": "the control API needs `X-Fake: 1` or the bearer token"}}),
            );
        }
    };
}

async fn set_scenario(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    control!(state, headers);
    let body = body_json(&body);
    // Generating a large catalogue takes a moment: off the async workers.
    let applied = {
        let state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || state.apply_scenario(&body)).await
    };
    match applied {
        Ok(Ok(reported)) => json_response(200, json!({"ok": true, "scenario": reported})),
        Ok(Err(message)) => json_response(400, json!({"ok": false, "error": message})),
        Err(_) => error(&state, 500, "internal"),
    }
}

/// `POST /__fake/live` `{"app_id"?, "running_for_ms"?, "grace_expired"?}`: a session of this
/// account left running (U9's Continue playing finds it). `app_id` defaults to the first app;
/// `running_for_ms` to 24 minutes.
async fn add_live(Extract(state): Shared, headers: HeaderMap, body: Bytes) -> Response {
    control!(state, headers);
    let body = body_json(&body);
    let app_id = match &body["app_id"] {
        Value::Null => all_apps(&state)
            .into_iter()
            .find_map(|item| item["id"].as_str().and_then(parse_id)),
        Value::String(id) => parse_id(id).filter(|id| find_app(&state, &id.to_string()).is_some()),
        _ => None,
    };
    let Some(app_id) = app_id else {
        return json_response(400, json!({"ok": false, "error": "app_id: not an app"}));
    };
    let running_for = match &body["running_for_ms"] {
        Value::Null => Duration::from_secs(24 * 60),
        value => match value.as_u64() {
            Some(ms) => Duration::from_millis(ms),
            None => {
                return json_response(
                    400,
                    json!({"ok": false, "error": "running_for_ms must be a whole number"}),
                )
            }
        },
    };
    let grace_expired = body["grace_expired"].as_bool().unwrap_or(false);
    let id = state.world().add_live(app_id, running_for, grace_expired);
    json_response(200, json!({"ok": true, "session_id": id, "app_id": app_id}))
}

async fn get_scenario(Extract(state): Shared, headers: HeaderMap) -> Response {
    control!(state, headers);
    let (scenario, account, home_layout) = {
        let world = state.world();
        (world.scenario, world.account, world.home_layout.clone())
    };
    json_response(
        200,
        json!({"scenario": state.scenario_json(scenario, account, &home_layout)}),
    )
}

async fn requests(Extract(state): Shared, headers: HeaderMap) -> Response {
    control!(state, headers);
    let log: Vec<Value> = state
        .world()
        .log
        .iter()
        .map(LoggedRequest::to_json)
        .collect();
    json_response(200, json!({"requests": log}))
}

async fn telemetry(Extract(state): Shared, headers: HeaderMap) -> Response {
    control!(state, headers);
    let body = state.telemetry().to_json();
    json_response(200, body)
}

async fn clear_telemetry(Extract(state): Shared, headers: HeaderMap) -> Response {
    control!(state, headers);
    state.telemetry().clear();
    StatusCode::NO_CONTENT.into_response()
}

async fn clear_requests(Extract(state): Shared, headers: HeaderMap) -> Response {
    control!(state, headers);
    state.world().log.clear();
    StatusCode::NO_CONTENT.into_response()
}
