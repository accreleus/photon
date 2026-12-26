//! Control-plane client — auth + library + launch + session lifecycle over `control-api.md`.
//!
//! This is the HTTP/JSON face of the control plane (the only server a client ever talks to;
//! the node agent is reached transparently via the signaling relay, architecture invariant #1).
//! The whole module is built over an **injectable** [`HttpTransport`] so the client logic is
//! unit-testable against a mock with no real I/O — every test in this crate drives login /
//! launch / poll / delete through [`tests::MockTransport`], asserting both the request shapes and
//! the decoded responses.
//!
//! ## Endpoints modelled (the native-client subset of `control-api.md`)
//! All request/response bodies are the OpenAPI-generated types in [`crate::api`] (Track A3) —
//! `control/model.rs`'s hand-rolled structs were deleted in favour of them.
//! - `POST /v1/auth/login` → [`Client::login`] → [`LoginResponse`]
//! - `POST /v1/auth/logout` → [`Client::logout`]
//! - `GET  /v1/me` → [`Client::me`] → [`User`]
//! - `GET  /v1/me/profiles` → [`Client::profiles`] → [`ProfilesResponse`]
//! - `GET  /v1/me/profiles?app_id=` → [`Client::app_profiles`] → [`ProfilesResponse`]
//! - `POST /v1/me/password` → [`Client::change_password`] → [`PasswordChangeOutcome`]
//! - `GET  /v1/apps` → [`Client::list_apps`] → `Vec<AppListItem>`
//! - `GET  /v1/apps/{id}` → [`Client::get_app`] → [`AppListItem`]
//! - `PUT  /v1/me/favourites/{app_id}` → [`Client::favourite_app`]
//! - `DELETE /v1/me/favourites/{app_id}` → [`Client::unfavourite_app`]
//! - `GET  /v1/me/highlights` → [`Client::highlights`] → [`HighlightList`]
//! - `POST /v1/sessions` → [`Client::launch`] → [`LaunchResponse`]
//! - `GET  /v1/sessions` → [`Client::list_sessions`] → [`SessionList`]
//! - `GET  /v1/sessions/{id}` → [`Client::get_session`] → [`Session`]
//! - `POST /v1/sessions/{id}/swap` → [`Client::swap_session`] → [`Session`]
//! - `DELETE /v1/sessions/{id}` → [`Client::delete_session`]
//! - `POST /v1/me/devices` → [`Client::post_device_capabilities`] (the `native-client.md` report)
//! - `POST /v1/sessions/{id}/stats` → [`Client::post_session_stats`]
//! - the account, preference and session-display routes (P06-097) → see [`account`]'s list
//!
//! ## Compatibility negotiation: on by default (NCR-19 / POL-07, POL-08)
//! `control-api.md` (P9-01) adds **optional** `client_version` / `contract_version` login fields,
//! and (P9-08 / #380) an `X-Quasar-Client-Version` header the shared auth middleware reads on
//! **every** bearer endpoint. Both are sent by default: negotiation the client suppresses is
//! negotiation that never happens, and the spec requires the current and previous compatible
//! protocol releases to be supported "through explicit negotiation".
//!
//! The earlier default-off posture came from a P9-03 spike against a pre-P9-01 server that
//! rejected the login fields with `400 "malformed JSON body"`. That is a *strictly older* server
//! than the pinned contract, and both fields are declared optional in `protocol/openapi.yaml` at
//! the pin, so the handshake is safe against every server this build claims to support.
//! [`ClientConfig::with_version_handshake`] still exists to turn it off for such a legacy server.
//!
//! Version skew in the other direction is `426 client_too_old`, mapped to
//! [`ApiError::ClientTooOld`] with the server-supplied `min_client_version` /
//! `latest_client_version` so a gated client can say what to upgrade to.

pub mod account;
mod certificate;
mod error;
pub mod exchange;
mod model;

pub use certificate::{
    fetch_tls_certificate, fingerprint_display, CertificateOffer, CERTIFICATE_FINGERPRINT_HEADER,
    TLS_CERTIFICATE_PATH,
};
pub use error::{
    is_credential_path, ApiError, ErrorDetails, LaunchError, TransportError, CREDENTIAL_PATHS,
    HTTPS_REQUIRED_FALLBACK, MIN_VERSION_UNKNOWN, PLAINTEXT_CREDENTIALS_REFUSED,
};
pub use model::{MAX_STATS_BODY_BYTES, MAX_STATS_SAMPLES_PER_REQUEST};

// The control-plane wire types are now the OpenAPI-generated models (Track A3). Re-exported here
// so downstream code (and this module's method signatures) keep referring to them as
// `control::App`, `control::Session`, … exactly as before the migration.
pub use crate::api::{
    App, AppListItem, DeviceUpsert, Highlight, HighlightList, HighlightReason,
    LaunchProfileEvaluation, LaunchRequest, LaunchResponse, LoginResponse, ProfileEvaluation,
    ProfileReason, ProfilesResponse, Session, SessionList, SessionState, SignalingCoords,
    SignalingEnvelope, StatsRequest, StatsRequestSamplesItem, Stream, User,
};

use serde_json::Value;
use uuid::Uuid;

/// Hard cap on the pages [`Client::list_apps`] will follow before giving up. Chosen as a bound
/// nowhere near a real catalogue (`control-api.md`: "generous defaults at N=1") but small enough
/// that a server stuck emitting a fresh `next_cursor` forever cannot turn one library load into
/// an unbounded request loop.
const MAX_APP_LIST_PAGES: u32 = 1000;

/// Percent-encode one query-string component (RFC 3986 unreserved set: `A-Za-z0-9-_.~` pass
/// through unescaped, everything else becomes `%XX`). Used for the opaque pagination cursor,
/// which nothing promises is already URL-safe — the web client applies the same
/// `encodeURIComponent` treatment to every cursor it sends (`web/src/api/admin.ts`).
fn percent_encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The outcome of a successful [`Client::change_password`] (`POST /v1/me/password`, CP-01).
///
/// A successful change revokes **every** active token (`control-api.md`: "log out everywhere"),
/// so the bearer used for the call is dead immediately after. Modeled as a struct with an explicit
/// `needs_relogin` flag — rather than a bare `()` — so the FFI/shell has a self-documenting signal
/// to route the user back to the login screen. `needs_relogin` is always `true` today; the struct
/// leaves room for a future partial-revocation mode without changing the method signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordChangeOutcome {
    /// `true` when the caller must re-authenticate (always, on the contract's `204`).
    pub needs_relogin: bool,
}

/// Why [`Client::revoke_token`] has no word from the server that the token is revoked.
#[derive(Debug, Clone, PartialEq)]
pub enum RevokeError {
    /// No answer. It says whether the request can have reached the server.
    Unanswered(exchange::Unanswered),
    /// The server answered with an error, or there was no token to revoke
    /// ([`ApiError::NotAuthenticated`]).
    Refused(ApiError),
}

/// The HTTP method for an [`HttpTransport`] request. A small closed enum (not a string) so a
/// mock can match exhaustively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    /// HTTP GET.
    Get,
    /// HTTP POST.
    Post,
    /// HTTP PUT.
    Put,
    /// HTTP DELETE.
    Delete,
    /// HTTP PATCH (the partial-merge account routes and the session display update, P06-097).
    /// Appended: a transport that matches on this enum must learn it.
    Patch,
}

impl HttpMethod {
    /// The uppercase wire name (`"GET"` / `"POST"` / `"PUT"` / `"DELETE"` / `"PATCH"`).
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Delete => "DELETE",
            HttpMethod::Patch => "PATCH",
        }
    }
}

/// One HTTP request, fully described, ready for a transport to execute.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    /// The HTTP method.
    pub method: HttpMethod,
    /// The path relative to the API base, beginning with `/v1/…`.
    pub path: String,
    /// Header name/value pairs (e.g. `Authorization`, `Content-Type`).
    pub headers: Vec<(String, String)>,
    /// The optional JSON request body.
    pub body: Option<Value>,
}

/// One HTTP response: a status code, the response headers, and the (possibly empty) raw body.
///
/// Headers are carried because `Retry-After` is a real server signal on `429 rate_limited` and
/// `503 capacity_exhausted`, and dropping it left the client with no server-directed backoff at
/// all (POL-19). A transport that cannot report headers passes an empty vector.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// Response header name/value pairs. Names are matched case-insensitively by [`Self::header`];
    /// a transport need not normalize them.
    pub headers: Vec<(String, String)>,
    /// The raw response body (JSON for this API; may be empty for `204`/`202`).
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// A response with no headers — the common case for a test or a transport that does not
    /// surface them.
    pub fn new(status: u16, body: Vec<u8>) -> Self {
        HttpResponse {
            status,
            headers: Vec::new(),
            body,
        }
    }

    /// The first value of `name`, matched case-insensitively (HTTP header names are).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// `Retry-After` in whole seconds.
    ///
    /// Only the delta-seconds form is honoured. The HTTP-date form is legal but the core carries
    /// no clock and no date parser, and guessing a delta from a date without one would be worse
    /// than falling back to the client's own backoff — so it reads as "no hint".
    pub fn retry_after_secs(&self) -> Option<u64> {
        self.header("Retry-After")?.trim().parse().ok()
    }

    /// The `Date` header, the server's clock when it answered, in Unix ms. `None` when it is
    /// absent or not a date after 1970 in the one form a server may send (RFC 9110 §5.6.7).
    pub fn date_unix_ms(&self) -> Option<u64> {
        let date = chrono::DateTime::parse_from_rfc2822(self.header("Date")?.trim()).ok()?;
        u64::try_from(date.timestamp_millis()).ok()
    }

    /// Parse the body as JSON, or `None` when the body is empty.
    fn json(&self) -> Result<Option<Value>, ApiError> {
        if self.body.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(&self.body)
            .map(Some)
            .map_err(|e| ApiError::Decode(e.to_string()))
    }
}

/// The injectable HTTP seam. One synchronous method takes a fully-formed [`HttpRequest`] and
/// returns an [`HttpResponse`] — no URL building, no header policy, no JSON handling leaks into
/// the implementation, which keeps it trivial to mock. A real implementation (P9-05+, on
/// `reqwest`) lives in the platform layer; this crate adds no networking dependency.
///
/// Synchronous by design: the [`Client`] logic is request/response sequential, so a sync seam
/// keeps the core async-runtime-agnostic. A real async transport wraps its client and blocks /
/// bridges at its own boundary.
pub trait HttpTransport {
    /// Execute one request. A transport-level failure (DNS, connect, TLS, timeout) is reported
    /// as [`ApiError::Transport`]; an HTTP error *status* is a normal [`HttpResponse`], not an
    /// `Err` (the [`Client`] maps statuses to typed errors itself).
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError>;

    /// Execute one request and say everything the transport knows about how it ended: an answer
    /// whose body was lost is still an answer, and a request with no answer says why, and whether
    /// it can have reached the server (ADR-0007 C1 to C4). The request on the wire is
    /// [`Self::execute`]'s.
    ///
    /// Required, so that no transport can forget it: one built on `execute` alone would report a
    /// lost body as silence and a refused certificate as an unreachable server. A test double
    /// that has no more to tell says so with [`exchange::Exchange::from_executed`].
    fn exchange(&self, request: HttpRequest) -> exchange::Exchange;

    /// Bound the requests this transport makes from now on to `limit`, or lift the bound with
    /// `None` (the transport's own timeout applies again). For a caller on a deadline (an app
    /// leaving the foreground, releasing its session) that cannot wait out the transport's
    /// default. Defaulted to "no per-request bound": a transport with no timeout of its own to
    /// shorten (a test double) ignores it.
    fn set_request_limit(&self, _limit: Option<crate::timing::Duration>) {}
}

/// A shared reference is a transport too — `execute` only needs `&self`.
impl<T: HttpTransport + ?Sized> HttpTransport for &T {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        (**self).execute(request)
    }
    fn exchange(&self, request: HttpRequest) -> exchange::Exchange {
        (**self).exchange(request)
    }
    fn set_request_limit(&self, limit: Option<crate::timing::Duration>) {
        (**self).set_request_limit(limit);
    }
}

/// So is an `Arc` of one — the shape a caller reaches for when a shared reference will not do,
/// because it needs `'static` (`quasar-harness trace`: [`Client`] over the transport moves into a
/// `Box<dyn ControlPlane>` inside a [`crate::player::Player`], which requires `'static`; a second
/// `Client` over `Arc::clone` of the same transport instance serves a post-teardown verification
/// read).
impl<T: HttpTransport + ?Sized> HttpTransport for std::sync::Arc<T> {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        (**self).execute(request)
    }
    fn exchange(&self, request: HttpRequest) -> exchange::Exchange {
        (**self).exchange(request)
    }
    fn set_request_limit(&self, limit: Option<crate::timing::Duration>) {
        (**self).set_request_limit(limit);
    }
}

/// A transport that reports the base URL it resolves every request path against (ACC-131).
///
/// The credential decision ([`CredentialTransport::bound`], ADR-0003) is made from what the
/// transport that will carry the request says about itself, never from a string a shell passes
/// alongside it: [`crate::server_player::build_player`] requires this, so a shell cannot declare
/// `https://` while its transport talks plain HTTP.
///
/// The value must not change for the life of the transport: a shell that points at a different
/// server builds a new transport and a new player.
///
/// An implementor that reports one URL and sends to another defeats the credential check: the
/// remaining trust is in the transport implementation.
pub trait TransportBaseUrl {
    fn transport_base_url(&self) -> String;
}

impl<T: TransportBaseUrl + ?Sized> TransportBaseUrl for &T {
    fn transport_base_url(&self) -> String {
        (**self).transport_base_url()
    }
}

impl<T: TransportBaseUrl + ?Sized> TransportBaseUrl for std::sync::Arc<T> {
    fn transport_base_url(&self) -> String {
        (**self).transport_base_url()
    }
}

/// Whether a base URL may carry a password (amendment 50).
///
/// **Fail closed, by construction.** The only way to obtain a permitting value is
/// [`CredentialTransport::from_base_url`] ([`CredentialTransport::refused`] can only refuse),
/// and the only URL it permits credentials on is one that
/// parses with the `https` scheme and a host. Everything else — `http://`, a typo, an empty
/// string, a scheme-less address — refuses. There is no "unspecified" value and no consent flag:
/// [`Client::new`] requires one of these, so a client that could send a password without having
/// been told the base URL's scheme cannot be built.
///
/// The owner's decision on ACC-128 removed the old plain-HTTP exception (a persisted LAN
/// acknowledgement used to let a password go out over `http://`). The LAN acknowledgement still
/// gates `ws://` signaling and nothing else; a LAN install signs in over `https://` with the
/// self-signed certificate pinned through [`fetch_tls_certificate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialTransport {
    https: bool,
}

impl CredentialTransport {
    /// Classify `base_url`, the address the transport resolves every request path against.
    ///
    /// Credentials are permitted only when it literally begins `https://` (any case) and parses
    /// as an absolute URL with the `https` scheme and a host. The literal prefix is checked as
    /// well as the parse because a WHATWG parser repairs `https:host` and `https:/host` into
    /// `https://host/`, and a shell's own URL type need not agree. Anything else is treated as
    /// plain and refused.
    pub fn from_base_url(base_url: &str) -> Self {
        let trimmed = base_url.trim();
        let https = trimmed
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
            && url::Url::parse(trimmed)
                .map(|url| url.scheme() == "https" && url.host_str().is_some_and(|h| !h.is_empty()))
                .unwrap_or(false);
        CredentialTransport { https }
    }

    /// The refusal, for a caller that already knows credentials must not be sent: the FFI uses
    /// it when the declared server URL and the transport's own base URL disagree (ACC-131). It
    /// can only refuse, so the type stays fail-closed.
    pub fn refused() -> Self {
        CredentialTransport { https: false }
    }

    /// Whether a credential route may be sent over this base URL.
    pub fn permits_credentials(self) -> bool {
        self.https
    }

    /// The credential decision for a player whose shell declared `declared` as its server URL
    /// over a transport that reports `transport_base` (ACC-131).
    ///
    /// Fail closed: credentials are permitted only when both strings name the same origin
    /// (scheme, host and port, after URL parsing) **and** each passes
    /// [`CredentialTransport::from_base_url`] on its own. A declared `https://` over an `http://`
    /// transport, a different host or port, or either string failing to parse all refuse. Only a
    /// disagreement between the two is logged; a plain `http://` server that both sides agree on
    /// is the ordinary refusal and says nothing extra.
    ///
    /// The one binding every player construction uses (`update_trust` and
    /// [`crate::server_player::build_player`]), so no shell decides it for itself.
    pub fn bound(declared: &str, transport_base: &str) -> Self {
        if !crate::server_url::same_origin(declared, transport_base) {
            crate::log_line!("{}", origin_mismatch_message(declared, transport_base));
            return CredentialTransport::refused();
        }
        let declared_decision = CredentialTransport::from_base_url(declared);
        if declared_decision.permits_credentials()
            && CredentialTransport::from_base_url(transport_base).permits_credentials()
        {
            declared_decision
        } else {
            CredentialTransport::refused()
        }
    }
}

/// The log line for [`CredentialTransport::bound`]'s refusal. Both URLs lose any
/// `user:password@` first: a declared URL that carries credentials is one reason for the refusal,
/// and the log must not repeat them.
fn origin_mismatch_message(declared: &str, transport_base: &str) -> String {
    format!(
        "quasar-core: refusing credentials: the declared server URL {:?} does not name the same \
         origin as the transport's base URL {:?}",
        crate::server_url::without_userinfo(declared),
        crate::server_url::without_userinfo(transport_base)
    )
}

/// Client configuration.
///
/// The API base URL is deliberately **not** here: [`HttpRequest`] carries only a path, and the
/// injected [`HttpTransport`] owns base-URL resolution (a real `reqwest` transport is constructed
/// with its own base; the headless harness already does this). A `base_url` field on this config
/// was dead — set but never read by [`Client::send`] — and would have misled the P9-05 transport
/// into thinking the core resolved URLs (quasar-client#9). It is removed rather than wired.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Whether to send the optional P9-01 `client_version` / `contract_version` login fields and
    /// the `X-Quasar-Client-Version` header on bearer requests.
    ///
    /// **Default `true`** (POL-07). Turn it off only against a pre-P9-01 server, which rejects
    /// the login fields outright.
    pub send_version_handshake: bool,

    /// This device's stable key (`device_key`), sent on login to bind the minted token to the
    /// device (LP-SEC-01) and used as the id of the `POST /v1/me/devices` capability probe.
    ///
    /// Native profile lift requires `client_type: "native"` **and** a matching stored probe
    /// (`control-api.md` §B.6), so a login that never names a device can only ever resolve
    /// against a missing probe. `None` reproduces the old, unbound behaviour.
    pub device_key: Option<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        ClientConfig {
            send_version_handshake: true,
            device_key: None,
        }
    }
}

impl ClientConfig {
    /// A config with compatibility negotiation on and no device key.
    pub fn new() -> Self {
        ClientConfig::default()
    }

    /// Set whether the P9-01 login handshake fields and the `X-Quasar-Client-Version` header are
    /// sent.
    pub fn with_version_handshake(mut self, on: bool) -> Self {
        self.send_version_handshake = on;
        self
    }

    /// Set the device key sent as `device_key` at login.
    pub fn with_device_key(mut self, device_key: impl Into<String>) -> Self {
        self.device_key = Some(device_key.into());
        self
    }
}

/// The control-plane client. Generic over the [`HttpTransport`] so production code injects a
/// real transport and tests inject a mock.
pub struct Client<T: HttpTransport> {
    transport: T,
    config: ClientConfig,
    /// The bearer token from [`Client::login`], attached to every authenticated request.
    access_token: Option<String>,
    /// `LoginResponse.expires_at`, retained so policy can re-authenticate before the token dies
    /// mid-stream. There is no refresh endpoint on the server, so expiry is a hard cliff and the
    /// only safe handling is to see it coming (POL-27).
    token_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether the base URL may carry a password ([`CredentialTransport`]). Required at
    /// construction, so there is no client that has not been told.
    credential_transport: CredentialTransport,
    /// [`crate::player::LaunchPolicy::server_driven_wait`], as the player told it.
    server_driven_wait: bool,
    /// What [`Client::launch_idempotency`] answers. Shared state only because [`Client::me`]
    /// takes `&self`.
    launch_idempotency: std::sync::atomic::AtomicBool,
    /// Stats samples this client dropped before sending (over the request byte bound, or not
    /// serializable); a diagnostics counter, read with [`Client::stats_samples_dropped`].
    stats_samples_dropped: std::sync::atomic::AtomicU64,
}

impl<T: HttpTransport> Client<T> {
    /// How many stats samples were dropped client-side so far (see
    /// [`StatsRequest::into_bounded`]). Monotonic for the life of the client.
    pub fn stats_samples_dropped(&self) -> u64 {
        self.stats_samples_dropped
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Build a client over `transport` with `config`.
    ///
    /// `credential_transport` is required: it is what [`CredentialTransport::from_base_url`] made
    /// of the base URL `transport` resolves against, and it decides whether sign-in,
    /// registration and password change may be sent at all (amendment 50). Taking it here rather
    /// than through an optional builder means no client exists that could send a password
    /// without that decision having been made.
    pub fn new(
        transport: T,
        config: ClientConfig,
        credential_transport: CredentialTransport,
    ) -> Self {
        Client {
            transport,
            config,
            access_token: None,
            token_expires_at: None,
            credential_transport,
            server_driven_wait: false,
            launch_idempotency: std::sync::atomic::AtomicBool::new(false),
            stats_samples_dropped: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// [`HttpTransport::set_request_limit`] on this client's transport.
    pub fn set_request_limit(&self, limit: Option<crate::timing::Duration>) {
        self.transport.set_request_limit(limit);
    }

    /// Take the player's gate ([`crate::player::LaunchPolicy::server_driven_wait`]).
    pub fn set_server_driven_wait(&mut self, on: bool) {
        self.server_driven_wait = on;
    }

    /// The player's gate, off until [`Self::set_server_driven_wait`] says otherwise.
    pub fn server_driven_wait(&self) -> bool {
        self.server_driven_wait
    }

    /// Whether this server honours an `Idempotency-Key` on `POST /v1/sessions` (amendment 120):
    /// `true` only once `GET /v1/me` has advertised `launch_idempotency_v1` under the token held
    /// now. Every change of token or of server address takes it back to "no", so one server's
    /// yes never makes a second `POST` to another one look safe.
    pub fn launch_idempotency(&self) -> bool {
        self.launch_idempotency
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Hold this token, or none, and forget what was learned under the last one.
    fn hold_token(
        &mut self,
        access_token: Option<String>,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        self.access_token = access_token;
        self.token_expires_at = expires_at;
        *self.launch_idempotency.get_mut() = false;
    }

    /// Replace the credential decision, when the shell's stored server address changes under a
    /// live client.
    pub fn set_credential_transport(&mut self, credential_transport: CredentialTransport) {
        *self.launch_idempotency.get_mut() = false;
        self.credential_transport = credential_transport;
    }

    /// Whether this client will send a credential route at all.
    pub fn credential_transport(&self) -> CredentialTransport {
        self.credential_transport
    }

    /// Adopt a bearer token that was minted elsewhere.
    ///
    /// The live test rigs mint a throwaway identity and hand back only a token
    /// (`scripts/dev/rig-dev-login.sh`); there is no password to log in with, because the dev-minted
    /// identity's password is random and never returned. This is how an unattended verification
    /// run authenticates without an operator credential. It is deliberately explicit rather than
    /// a `ClientConfig` field: adopting a token skips the P9-01 login handshake, so the caller
    /// must know it is bypassing version negotiation.
    pub fn adopt_access_token(
        &mut self,
        token: impl Into<String>,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        self.hold_token(Some(token.into()), expires_at);
    }

    /// The current bearer token, if [`Client::login`] has succeeded.
    pub fn access_token(&self) -> Option<&str> {
        self.access_token.as_deref()
    }

    /// This client's configured device key, if any. It is the id of the `POST /v1/me/devices`
    /// capability probe and the `device_key` sent at login.
    pub fn device_key(&self) -> Option<&str> {
        self.config.device_key.as_deref()
    }

    /// When the current bearer token expires, if the server said (`LoginResponse.expires_at`).
    /// `None` means either "not signed in" or "the server declared no expiry".
    pub fn token_expires_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.token_expires_at
    }

    /// Adopt a bearer token minted by an earlier run of this client and kept in the shell's
    /// platform credential store.
    ///
    /// The token itself is the shell's to persist — a Keychain (or equivalent) is a platform
    /// facility no shared policy can own — but everything done *with* it stays here, so a restored
    /// session is indistinguishable from a fresh login on every subsequent call. There is no
    /// server-side refresh, so `expires_at` is carried through verbatim rather than re-derived:
    /// a restored token expires exactly when the one the server minted does.
    pub fn restore_token(
        &mut self,
        access_token: impl Into<String>,
        expires_at: Option<chrono::DateTime<chrono::Utc>>,
    ) {
        self.hold_token(Some(access_token.into()), expires_at);
    }

    /// Drop the stored token locally, without calling the server.
    ///
    /// This is for a token the server has already rejected: [`Client::logout`] revokes a *live*
    /// token, and calling it with a credential known to be dead can only fail again.
    pub fn forget_token(&mut self) {
        self.hold_token(None, None);
    }

    /// `POST /v1/auth/login`. On success the returned [`LoginResponse`]'s token is stored and used
    /// for subsequent authenticated calls. Sends the P9-01 handshake fields only when
    /// [`ClientConfig::send_version_handshake`] is set (see the module docs).
    pub fn login(&mut self, email: &str, password: &str) -> Result<LoginResponse, ApiError> {
        let mut body = serde_json::json!({ "email": email, "password": password });
        if self.config.send_version_handshake {
            body["client_version"] = Value::String(crate::CLIENT_VERSION.to_string());
            body["contract_version"] = Value::String(crate::CONTRACT_VERSION.to_string());
        }
        if let Some(device_key) = self.config.device_key.as_ref() {
            body["device_key"] = Value::String(device_key.clone());
        }
        let resp = self.send(HttpMethod::Post, "/v1/auth/login", false, Some(body))?;
        self.reject_plaintext_refusal("/v1/auth/login", &resp)?;
        let session: LoginResponse = self.decode(resp, &[200])?;
        self.hold_token(Some(session.access_token.clone()), session.expires_at);
        Ok(session)
    }

    /// `POST /v1/auth/logout` — revoke the presented bearer token (`204`, idempotent). The local
    /// token is dropped on success so a revoked token can't be reused for a subsequent call.
    pub fn logout(&mut self) -> Result<(), ApiError> {
        self.revoke_token().map_err(|error| match error {
            RevokeError::Unanswered(silent) => ApiError::Transport(silent.into()),
            RevokeError::Refused(error) => error,
        })?;
        self.hold_token(None, None);
        Ok(())
    }

    /// The request of [`Self::logout`], keeping the token and everything the transport knows about
    /// how it ended: a sign-out tells the person whether the server can have heard of it. A
    /// success status is the server's word, whether or not its body arrived.
    pub fn revoke_token(&self) -> Result<(), RevokeError> {
        match self.exchange(HttpMethod::Post, "/v1/auth/logout", None) {
            Ok(exchange::Exchange::Answered(answered)) => self
                .ok_status(&answered.response, &[200, 204])
                .map_err(RevokeError::Refused),
            Ok(exchange::Exchange::Unanswered(silent)) => Err(RevokeError::Unanswered(silent)),
            Err(error) => Err(RevokeError::Refused(error)),
        }
    }

    /// `GET /v1/me` — the current user. The body wraps the user in a `user` envelope
    /// (`control-api.md`), so the field is unwrapped before decoding. Also reads the capability
    /// beside it ([`Client::launch_idempotency`]).
    pub fn me(&self) -> Result<User, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me", true, None)?;
        let honoured = resp
            .json()
            .ok()
            .flatten()
            .is_some_and(|body| body["launch_idempotency_v1"] == Value::Bool(true));
        let user = self.decode_field(resp, &[200], "user")?;
        self.launch_idempotency
            .store(honoured, std::sync::atomic::Ordering::Relaxed);
        Ok(user)
    }

    /// `GET /v1/me/profiles` — stream-profile eligibility + recommendation for the caller's device
    /// (AS10-02). Feeds the launch-modal tier UI (Track C2): `recommended_id` + `confidence` plus a
    /// per-profile `eligibility` verdict and `reasons`.
    pub fn profiles(&self) -> Result<ProfilesResponse, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/profiles", true, None)?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/me/profiles?app_id=` (UI-P5) — the same evaluation narrowed to the launch profiles
    /// `app_id` offers (its allow-list intersected with eligibility). `404` when the app does not
    /// resolve for the caller. A convenience, not the gate: `POST /v1/sessions` enforces the
    /// allow-list itself.
    pub fn app_profiles(&self, app_id: Uuid) -> Result<ProfilesResponse, ApiError> {
        let path = format!("/v1/me/profiles?app_id={app_id}");
        let resp = self.send(HttpMethod::Get, &path, true, None)?;
        self.decode(resp, &[200])
    }

    /// `POST /v1/me/password` — self-service change-password (CP-01). On the contract's `204` the
    /// server has revoked **all** of the user's active tokens, so this drops the local token and
    /// signals [`PasswordChangeOutcome::needs_relogin`]: the caller must re-authenticate with the
    /// new password. `401 invalid_credentials` if `current_password` is wrong; `400` on a weak
    /// `new_password`.
    pub fn change_password(
        &mut self,
        current_password: &str,
        new_password: &str,
    ) -> Result<PasswordChangeOutcome, ApiError> {
        let body = serde_json::json!({
            "current_password": current_password,
            "new_password": new_password,
        });
        let resp = self.send(HttpMethod::Post, "/v1/me/password", true, Some(body))?;
        self.reject_plaintext_refusal("/v1/me/password", &resp)?;
        // A wrong current password is `401 invalid_credentials`; a dead token is `401
        // unauthorized`. Only the second means the session is gone.
        if resp.status == 401
            && self.error_details(&resp).code.as_deref() == Some("invalid_credentials")
        {
            return Err(ApiError::InvalidCredentials);
        }
        self.ok_status(&resp, &[204])?;
        // Every active token (including the bearer used for this call) is now revoked server-side.
        self.hold_token(None, None);
        Ok(PasswordChangeOutcome {
            needs_relogin: true,
        })
    }

    /// `GET /v1/apps` — the launchable library. Pagination is `?limit=&cursor=`
    /// (`control-api.md` §Pagination: "generous defaults at N=1; the shape is real"), so this
    /// follows `next_cursor` until it comes back `null` rather than trusting the first page to be
    /// the whole library — that held only by coincidence at N=1 and stops holding the moment a
    /// deployment's catalogue outgrows the default page size (CONNECT-SPEC step 4).
    ///
    /// The cursor is opaque and percent-encoded before it rides the query string — matching the
    /// web client (`web/src/api/admin.ts`'s `encodeURIComponent(cursor)` on every cursor-paginated
    /// call) — since nothing here promises it is already URL-safe.
    ///
    /// Bounded at [`MAX_APP_LIST_PAGES`] pages, and aborted the instant a page's `next_cursor`
    /// repeats a cursor already seen: a misbehaving or malicious server that never terminates the
    /// sequence must not spin this client forever chasing it.
    pub fn list_apps(&self) -> Result<Vec<AppListItem>, ApiError> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: std::collections::HashSet<String> = std::collections::HashSet::new();
        for _ in 0..MAX_APP_LIST_PAGES {
            let mut path = String::from("/v1/apps");
            if let Some(cursor) = cursor.as_deref() {
                path.push_str("?cursor=");
                path.push_str(&percent_encode_query_component(cursor));
            }
            let resp = self.send(HttpMethod::Get, &path, true, None)?;
            let value = self.decode_value(resp, &[200])?;
            let page_items = value
                .get("items")
                .ok_or_else(|| ApiError::Decode("missing `items` in app list".into()))?;
            let page: Vec<AppListItem> = serde_json::from_value(page_items.clone())
                .map_err(|e| ApiError::Decode(e.to_string()))?;
            items.extend(page);
            // The contract says `null` on the last page; the deployed server (quasar#99) sends
            // `""`. An empty cursor cannot name a page, so treat it as the end rather than
            // requesting `?cursor=` and tripping the repeat guard.
            let next_cursor = value
                .get("next_cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty());
            match next_cursor {
                Some(next) => {
                    if !seen_cursors.insert(next.to_string()) {
                        return Err(ApiError::Decode(format!(
                            "GET /v1/apps: server repeated cursor `{next}` — refusing to loop"
                        )));
                    }
                    cursor = Some(next.to_string());
                }
                None => return Ok(items),
            }
        }
        Err(ApiError::Decode(format!(
            "GET /v1/apps: exceeded {MAX_APP_LIST_PAGES} pages without a null next_cursor"
        )))
    }

    /// `GET /v1/apps/{id}`. Decodes the app object directly (unchanged from the pre-A3 behaviour);
    /// the generated [`App`] is a transparent newtype over [`AppListItem`], so the two are the same
    /// shape on the wire and this returns the flat item.
    pub fn get_app(&self, id: &str) -> Result<AppListItem, ApiError> {
        let resp = self.send(HttpMethod::Get, &format!("/v1/apps/{id}"), true, None)?;
        self.decode(resp, &[200])
    }

    /// `PUT /v1/me/favourites/{app_id}` — mark an app favourited for the caller (UI-P1). Resolved
    /// per bearer identity server-side; there is no request body. Idempotent: favouriting an
    /// already-favourited app is a no-op 200/204, not an error.
    pub fn favourite_app(&self, app_id: &str) -> Result<(), ApiError> {
        let resp = self.send(
            HttpMethod::Put,
            &format!("/v1/me/favourites/{app_id}"),
            true,
            None,
        )?;
        self.ok_status(&resp, &[200, 201, 204])
    }

    /// `DELETE /v1/me/favourites/{app_id}` — clear the caller's favourite mark. Unconditional: the
    /// contract never 404s here, so an app that was never favourited unfavourites cleanly.
    pub fn unfavourite_app(&self, app_id: &str) -> Result<(), ApiError> {
        let resp = self.send(
            HttpMethod::Delete,
            &format!("/v1/me/favourites/{app_id}"),
            true,
            None,
        )?;
        self.ok_status(&resp, &[200, 204])
    }

    /// `GET /v1/me/highlights` — the server-ranked, server-labelled featured rail (UI-Home). The
    /// server owns the ranking and the `reason` taxonomy; `items` must be rendered in the order
    /// given and never re-sorted or filtered by this client. An empty list is a normal `200`, not
    /// an absence of data.
    pub fn highlights(&self) -> Result<HighlightList, ApiError> {
        let resp = self.send(HttpMethod::Get, "/v1/me/highlights", true, None)?;
        self.decode(resp, &[200])
    }

    /// `POST /v1/sessions` — launch. Maps the admission-control rejections to [`LaunchError`]
    /// (`409 session_quota_exceeded`, `503 no_host_available`, `503 capacity_exhausted`).
    pub fn launch(&self, req: &LaunchRequest) -> Result<LaunchResponse, ApiError> {
        // Debug-only autodetect trace: fetch and log the app-specific recommendation after the
        // shell's probe. Nothing reads the answer (Auto still omits profile_id; the server
        // resolves app default/user preference/recommendation), so a release build must not pay
        // this blocking round trip before every launch.
        #[cfg(all(target_os = "tvos", debug_assertions))]
        {
            let path = format!("/v1/me/profiles?app_id={}", req.app_id);
            let recommendation: Result<serde_json::Value, ApiError> = self
                .send(HttpMethod::Get, &path, true, None)
                .and_then(|response| self.decode(response, &[200]));
            if let Ok(value) = &recommendation {
                crate::log_line!(
                    "photon-autodetect: app recommendation {}",
                    serde_json::json!({
                        "recommended_id": value["recommended_id"], "confidence": value["confidence"],
                        "notes": value["notes"], "profiles": value["profiles"],
                    })
                );
            }
            // An unavailable recommendation is the contract's omitted-profile fallback.
            let _ = recommendation;
        }
        let body = serde_json::to_value(req).map_err(|e| ApiError::Decode(e.to_string()))?;
        let resp = self.send(HttpMethod::Post, "/v1/sessions", true, Some(body))?;
        if [200, 201].contains(&resp.status) {
            let launched: LaunchResponse = self.decode(resp, &[200, 201])?;
            #[cfg(all(target_os = "tvos", debug_assertions))]
            crate::log_line!(
                "photon-autodetect: resolved stream {}",
                serde_json::json!({
                    "stream": launched.session.stream,
                    "codec_decision": launched.session.codec_decision,
                    "stream_profile_id": launched.session.stream_profile_id,
                })
            );
            return Ok(launched);
        }
        // Launch has its own typed error mapping before the generic status handling -- both read
        // the same error body, so parse it exactly once (#32) rather than once per mapping attempt.
        let details = self.error_details(&resp);
        if let Some(launch_err) = LaunchError::from_response(resp.status, &details.code) {
            return Err(ApiError::Launch {
                error: launch_err,
                retry_after_secs: details.retry_after_secs,
                reason: details.reason,
                message: details.message,
            });
        }
        Err(ApiError::from_status(resp.status, details))
    }

    /// `GET /v1/sessions` — the caller's sessions, newest-first, owner-scoped (`control-api.md`).
    /// Server-truth for the Track C1 "Continue playing" rail. Pagination is `?limit=&cursor=`; the
    /// response carries `next_cursor` (`null` at the end). Pass `None`/`None` for the first page
    /// with server defaults.
    pub fn list_sessions(
        &self,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<SessionList, ApiError> {
        let mut path = String::from("/v1/sessions");
        let mut params: Vec<String> = Vec::new();
        if let Some(limit) = limit {
            params.push(format!("limit={limit}"));
        }
        if let Some(cursor) = cursor {
            // Opaque, so nothing promises it is URL-safe; encoded like `list_apps`'s cursor.
            params.push(format!("cursor={}", percent_encode_query_component(cursor)));
        }
        if !params.is_empty() {
            path.push('?');
            path.push_str(&params.join("&"));
        }
        let resp = self.send(HttpMethod::Get, &path, true, None)?;
        self.decode(resp, &[200])
    }

    /// `GET /v1/sessions/{id}` — poll lifecycle. The body wraps the session in a `session`
    /// envelope (`control-api.md`), so the field is unwrapped before decoding.
    pub fn get_session(&self, id: &str) -> Result<Session, ApiError> {
        let resp = self.send(HttpMethod::Get, &format!("/v1/sessions/{id}"), true, None)?;
        self.decode_field(resp, &[200], "session")
    }

    /// `POST /v1/sessions/{id}/signaling-token` — mint fresh, single-use signaling coordinates
    /// for the same live session. This is the full-disconnect recovery path: it never launches a
    /// second session or consumes another encode reservation.
    pub fn mint_signaling(&self, id: &str) -> Result<SignalingCoords, ApiError> {
        let resp = self.send(
            HttpMethod::Post,
            &format!("/v1/sessions/{id}/signaling-token"),
            true,
            None,
        )?;
        let envelope: SignalingEnvelope = self.decode(resp, &[201])?;
        Ok(envelope.signaling)
    }

    /// `POST /v1/sessions/{id}/swap` — swap the running app **without** tearing down the WebRTC
    /// transport (P2-02). Seamlessness is the defining constraint: swap keeps the same
    /// PeerConnection / media track / DataChannel and does **not** renegotiate
    /// (`signaling.md` lines 96-99). The client just POSTs the target `app_id` and then polls
    /// [`Client::get_session`], watching `state_detail` go `swapping → ` a running detail; the
    /// top-level `state` stays `running` throughout. Returns the current session (its `app_id` is
    /// still the OLD app until the swap completes). Accepts the contract's `202` (and `200`
    /// defensively — the OpenAPI mirror and the prose disagree on the exact success status).
    pub fn swap_session(&self, id: &str, app_id: Uuid) -> Result<Session, ApiError> {
        let body = serde_json::json!({ "app_id": app_id });
        let resp = self.send(
            HttpMethod::Post,
            &format!("/v1/sessions/{id}/swap"),
            true,
            Some(body),
        )?;
        self.decode_field(resp, &[200, 202], "session")
    }

    /// `DELETE /v1/sessions/{id}` — request teardown. Idempotent server-side; accepts the
    /// `200`/`202` responses the contract returns.
    pub fn delete_session(&self, id: &str) -> Result<(), ApiError> {
        self.delete_session_returning(id).map(|_| ())
    }

    /// [`Self::delete_session`], also handing back the session the `202` body carries
    /// (`control-api.md`: "`202` with the current session body"). The release is what matters, so
    /// a missing or undecodable body is `None`, never an error.
    pub fn delete_session_returning(&self, id: &str) -> Result<Option<Session>, ApiError> {
        let resp = self.send(
            HttpMethod::Delete,
            &format!("/v1/sessions/{id}"),
            true,
            None,
        )?;
        self.ok_status(&resp, &[200, 202, 204])?;
        let session = resp
            .json()
            .ok()
            .flatten()
            .and_then(|mut value| value.get_mut("session").map(Value::take))
            .and_then(|inner| serde_json::from_value(inner).ok());
        Ok(session)
    }

    /// `POST /v1/me/devices` — post the native capability/metrics/certification report
    /// (`native-client.md`). The report rides in the `capabilities` object; the owner is the
    /// bearer identity (never a body field).
    pub fn post_device_capabilities(&self, report: &DeviceUpsert) -> Result<(), ApiError> {
        let body = serde_json::to_value(report).map_err(|e| ApiError::Decode(e.to_string()))?;
        let resp = self.send(HttpMethod::Post, "/v1/me/devices", true, Some(body))?;
        // Contract returns 200 (upserted); accept 201 defensively.
        self.ok_status(&resp, &[200, 201])?;
        #[cfg(all(target_os = "tvos", debug_assertions))]
        {
            // Development tracer: read back only our device and log capability fields,
            // never the bearer, device key, account, name, or full HTTP response.
            let stored: Result<serde_json::Value, ApiError> = self
                .send(HttpMethod::Get, "/v1/me/devices", true, None)
                .and_then(|response| self.decode(response, &[200]));
            if let Ok(value) = stored {
                if let Some(device) = value["devices"].as_array().and_then(|devices| {
                    devices.iter().find(|device| {
                        device["device_key"].as_str() == report.device_key.as_deref()
                    })
                }) {
                    let caps = &device["capabilities"];
                    crate::log_line!(
                        "photon-autodetect: stored probe {}",
                        serde_json::json!({
                            "codecs": caps["codecs"], "decode": caps["decode"],
                            "max_decode_height": caps["max_decode_height"], "display": caps["display"],
                            "bandwidth_kbps": caps["bandwidth_kbps"], "rtt_ms": caps["rtt_ms"],
                            "profiles": caps["profiles"],
                        })
                    );
                }
            } else {
                crate::log_line!("photon-autodetect: stored probe readback unavailable");
            }
        }
        Ok(())
    }

    /// `POST /v1/sessions/{id}/stats` — post live session telemetry (`control-api.md`). The batch
    /// is sent in chunks of at most [`MAX_STATS_SAMPLES_PER_REQUEST`] samples and
    /// [`MAX_STATS_BODY_BYTES`] (the contract's ≤ 64 samples / ≤ 32 KB per request bounds); each request is tagged with the batch's `client` discriminator
    /// (`"native"` for this crate → `session_metrics.source="native"`). Accepts `202`; a `429` is
    /// surfaced as [`ApiError::RateLimited`] so the caller can back off. An empty batch is a no-op.
    pub fn post_session_stats(
        &self,
        session_id: &str,
        batch: &StatsRequest,
    ) -> Result<(), ApiError> {
        if batch.samples.is_empty() {
            return Ok(());
        }
        let path = format!("/v1/sessions/{session_id}/stats");
        let bounded = batch.clone().into_bounded();
        if bounded.dropped > 0 {
            self.stats_samples_dropped
                .fetch_add(bounded.dropped as u64, std::sync::atomic::Ordering::Relaxed);
            crate::log_line!(
                "photon: dropped {} stats sample(s) over the {} byte request bound",
                bounded.dropped,
                MAX_STATS_BODY_BYTES
            );
        }
        // One bad chunk must not cost the chunks behind it their delivery: keep going and report
        // the first failure. The exceptions stop at once because every later chunk would meet the
        // same answer: the version gate, a rate limit, a missing or rejected token, and a session
        // the server no longer has.
        let mut first_error = None;
        for request in bounded.requests {
            let result = serde_json::to_value(&request)
                .map_err(|e| ApiError::Decode(e.to_string()))
                .and_then(|body| self.send(HttpMethod::Post, &path, true, Some(body)))
                .and_then(|resp| self.ok_status(&resp, &[202]));
            match result {
                Ok(()) => {
                    #[cfg(all(target_os = "tvos", debug_assertions))]
                    crate::log_line!(
                        "photon-autodetect: stats accepted status=202 samples={} codec={:?}",
                        request.samples.len(),
                        request
                            .samples
                            .last()
                            .and_then(|sample| sample.codec_mime_type.as_deref())
                    );
                }
                Err(error) => {
                    let stop = matches!(
                        error,
                        ApiError::ClientTooOld { .. }
                            | ApiError::RateLimited { .. }
                            | ApiError::NotAuthenticated
                            | ApiError::Unauthorized
                            | ApiError::NotFound
                    );
                    first_error.get_or_insert(error);
                    if stop {
                        break;
                    }
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// `POST /v1/sessions/{id}/trace/clock` -- post the client-to-host clock-offset estimate
    /// (`control-api.md`; `TraceClockRequest`). Both values must be finite; a non-finite one is
    /// refused here rather than sent for the server to drop. Accepts `202`.
    pub fn post_session_trace_clock(
        &self,
        session_id: &str,
        client_offset_ms: f64,
        uncertainty_ms: f64,
    ) -> Result<(), ApiError> {
        if !client_offset_ms.is_finite() || !uncertainty_ms.is_finite() || uncertainty_ms < 0.0 {
            return Err(ApiError::Decode(
                "clock offset must be finite with a non-negative uncertainty".into(),
            ));
        }
        let body = serde_json::to_value(crate::api::generated::TraceClockRequest {
            client_offset_ms,
            uncertainty_ms,
        })
        .map_err(|e| ApiError::Decode(e.to_string()))?;
        let path = format!("/v1/sessions/{session_id}/trace/clock");
        let resp = self.send(HttpMethod::Post, &path, true, Some(body))?;
        self.ok_status(&resp, &[202])
    }

    /// `POST /v1/sessions/{id}/trace/events` -- post client trace events (`control-api.md`;
    /// `TraceEventsRequest`), tagged `client: "native"`, in requests of at most 64 events and
    /// 32 KB ([`crate::trace_events::bounded_requests`]). Accepts `202`. An empty batch is a
    /// no-op. Stops at the first refusal that every later request would also meet, as the stats
    /// post does.
    pub fn post_session_trace_events(
        &self,
        session_id: &str,
        events: &[crate::trace_events::TraceEvent],
    ) -> Result<(), ApiError> {
        if events.is_empty() {
            return Ok(());
        }
        let path = format!("/v1/sessions/{session_id}/trace/events");
        let (requests, dropped) = crate::trace_events::bounded_requests(events);
        if dropped > 0 {
            crate::log_line!(
                "photon: dropped {dropped} trace event(s) over the {} byte request bound",
                crate::trace_events::MAX_TRACE_BODY_BYTES
            );
        }
        let mut first_error = None;
        for request in requests {
            let result = serde_json::to_value(&request)
                .map_err(|e| ApiError::Decode(e.to_string()))
                .and_then(|body| self.send(HttpMethod::Post, &path, true, Some(body)))
                .and_then(|resp| self.ok_status(&resp, &[202]));
            if let Err(error) = result {
                let stop = matches!(
                    error,
                    ApiError::ClientTooOld { .. }
                        | ApiError::RateLimited { .. }
                        | ApiError::NotAuthenticated
                        | ApiError::Unauthorized
                        | ApiError::NotFound
                );
                first_error.get_or_insert(error);
                if stop {
                    break;
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    // --- a launch's requests, as exchanges (ADR-0007 C1 to C4) -----------------------
    //
    // The same requests as `launch`, `get_session`, `list_sessions` and `mint_signaling`, with
    // everything the transport knows about the answer. `crate::control_answer` says what each
    // answer means. The one error is local and nothing was sent: there is no token to send.

    /// `POST /v1/sessions` with this body, as it is: every repeat of one launch sends the same.
    pub fn exchange_launch(&self, body: &Value) -> Result<exchange::Exchange, ApiError> {
        self.exchange(HttpMethod::Post, "/v1/sessions", Some(body.clone()))
    }

    /// `GET /v1/sessions/{id}`.
    pub fn exchange_session(&self, id: Uuid) -> Result<exchange::Exchange, ApiError> {
        self.exchange(HttpMethod::Get, &format!("/v1/sessions/{id}"), None)
    }

    /// `GET /v1/sessions`, the first page with the server's defaults: the newest sessions.
    pub fn exchange_sessions(&self) -> Result<exchange::Exchange, ApiError> {
        self.exchange(HttpMethod::Get, "/v1/sessions", None)
    }

    /// `POST /v1/sessions/{id}/signaling-token` or `…/transport-token`.
    pub fn exchange_mint(
        &self,
        id: Uuid,
        route: crate::launch_wait::TokenKind,
    ) -> Result<exchange::Exchange, ApiError> {
        let route = match route {
            crate::launch_wait::TokenKind::Signaling => "signaling-token",
            crate::launch_wait::TokenKind::Transport => "transport-token",
        };
        self.exchange(
            HttpMethod::Post,
            &format!("/v1/sessions/{id}/{route}"),
            None,
        )
    }

    // --- internals ---------------------------------------------------------------

    fn exchange(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<Value>,
    ) -> Result<exchange::Exchange, ApiError> {
        let request = self.request(method, path, true, body)?;
        Ok(self.transport.exchange(request))
    }

    /// Build and execute a request, attaching auth + JSON headers as needed.
    fn send(
        &self,
        method: HttpMethod,
        path: &str,
        auth: bool,
        body: Option<Value>,
    ) -> Result<HttpResponse, ApiError> {
        let request = self.request(method, path, auth, body)?;
        self.transport.execute(request)
    }

    /// Build a request, attaching auth + JSON headers as needed.
    fn request(
        &self,
        method: HttpMethod,
        path: &str,
        auth: bool,
        body: Option<Value>,
    ) -> Result<HttpRequest, ApiError> {
        // Amendment 50, enforced before a body exists: a password must never be put on the wire
        // over plain HTTP, so the refusal is local rather than waiting for the server's 403.
        if is_credential_path(path) && !self.credential_transport.permits_credentials() {
            return Err(ApiError::HttpsRequired {
                message: PLAINTEXT_CREDENTIALS_REFUSED.to_string(),
            });
        }
        let mut headers = Vec::new();
        if body.is_some() {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        if auth {
            let token = self
                .access_token
                .as_ref()
                .ok_or(ApiError::NotAuthenticated)?;
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
            // P9-08 / #380: the version gate is enforced once, in the shared auth middleware, so
            // the header rides *every* bearer request rather than any particular endpoint. It is
            // paired with the login handshake because both are the same negotiation: omitting it
            // reads as "web/legacy client" and silently evades the gate.
            if self.config.send_version_handshake {
                headers.push((
                    "X-Quasar-Client-Version".to_string(),
                    crate::CLIENT_VERSION.to_string(),
                ));
            }
        }
        Ok(HttpRequest {
            method,
            path: path.to_string(),
            headers,
            body,
        })
    }

    /// Decode a success response body into `D`, mapping non-success statuses to [`ApiError`].
    fn decode<D: serde::de::DeserializeOwned>(
        &self,
        resp: HttpResponse,
        ok: &[u16],
    ) -> Result<D, ApiError> {
        let value = self.decode_value(resp, ok)?;
        serde_json::from_value(value).map_err(|e| ApiError::Decode(e.to_string()))
    }

    /// Decode the named envelope field of a success body into `D` (e.g. the `session` wrapper on
    /// `GET /v1/sessions/{id}`), mapping non-success statuses to [`ApiError`].
    fn decode_field<D: serde::de::DeserializeOwned>(
        &self,
        resp: HttpResponse,
        ok: &[u16],
        field: &str,
    ) -> Result<D, ApiError> {
        let mut value = self.decode_value(resp, ok)?;
        let inner = value
            .get_mut(field)
            .map(Value::take)
            .ok_or_else(|| ApiError::Decode(format!("missing `{field}` envelope")))?;
        serde_json::from_value(inner).map_err(|e| ApiError::Decode(e.to_string()))
    }

    /// Validate the status and return the parsed JSON body, or a typed error.
    fn decode_value(&self, resp: HttpResponse, ok: &[u16]) -> Result<Value, ApiError> {
        if !ok.contains(&resp.status) {
            return Err(self.status_error(&resp));
        }
        resp.json()?
            .ok_or_else(|| ApiError::Decode("expected a JSON body, got none".into()))
    }

    /// Validate the status of a bodyless (or body-ignored) response.
    fn ok_status(&self, resp: &HttpResponse, ok: &[u16]) -> Result<(), ApiError> {
        if ok.contains(&resp.status) {
            Ok(())
        } else {
            Err(self.status_error(resp))
        }
    }

    /// Amendment 50: turn a `403 forbidden` from a credential route into
    /// [`ApiError::HttpsRequired`] before the generic status mapping can call it a permissions
    /// failure. Deliberately leaves the token alone: the session is valid, only the transport was
    /// refused.
    fn reject_plaintext_refusal(&self, path: &str, resp: &HttpResponse) -> Result<(), ApiError> {
        match ApiError::credential_route_refusal(path, resp.status, &self.error_details(resp)) {
            Some(refusal) => Err(refusal),
            None => Ok(()),
        }
    }

    /// Map a non-success status to the appropriate [`ApiError`], reading the uniform error body
    /// and the `Retry-After` header.
    fn status_error(&self, resp: &HttpResponse) -> ApiError {
        ApiError::from_status(resp.status, self.error_details(resp))
    }

    /// Parse the error envelope plus `Retry-After` out of a response.
    fn error_details(&self, resp: &HttpResponse) -> ErrorDetails {
        ErrorDetails::from_body(resp.json().ok().flatten().as_ref())
            .with_retry_after(resp.retry_after_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        BrowserMetrics, DeviceUpsert, H264Profile, LaunchProfileEvaluationEligibility,
        LaunchRequest, ProfilesResponseConfidence, Role,
    };
    use std::cell::RefCell;

    #[test]
    fn the_binding_refusal_log_never_repeats_credentials() {
        let message = origin_mismatch_message(
            "https://player:hunter2@nas.lan:8443",
            "https://svc:token@other.lan",
        );
        assert!(
            !message.contains("hunter2") && !message.contains("player:"),
            "{message}"
        );
        assert!(
            !message.contains("token") && !message.contains("svc:"),
            "{message}"
        );
        assert!(message.contains("nas.lan:8443") && message.contains("other.lan"));
    }

    #[test]
    fn bound_credential_transport_is_strict_about_both_sides() {
        let permits = |declared: &str, base: &str| {
            CredentialTransport::bound(declared, base).permits_credentials()
        };
        assert!(permits("https://nas.lan:8443", "https://nas.lan:8443"));
        assert!(!permits("https://nas.lan:8443", "http://nas.lan:8443"));
        assert!(!permits("http://nas.lan:8080", "https://nas.lan:8080"));
        assert!(!permits("http://nas.lan:8080", "http://nas.lan:8080"));
        assert!(!permits("https://nas.lan", "https://nas.lan.evil"));
        assert!(!permits("https:nas.lan", "https://nas.lan"));
        assert!(!permits("", ""));
    }

    /// A scripted [`HttpTransport`] mock: it records every request and replies from a queue of
    /// canned responses, so a test asserts the *request shape* the client built and feeds back a
    /// decoded response — all with zero real I/O.
    pub struct MockTransport {
        responses: RefCell<Vec<HttpResponse>>,
        pub requests: RefCell<Vec<HttpRequest>>,
    }

    impl MockTransport {
        fn new(responses: Vec<HttpResponse>) -> Self {
            MockTransport {
                responses: RefCell::new(responses),
                requests: RefCell::new(Vec::new()),
            }
        }

        fn last(&self) -> HttpRequest {
            self.requests
                .borrow()
                .last()
                .cloned()
                .expect("a request was made")
        }
    }

    impl HttpTransport for MockTransport {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            self.requests.borrow_mut().push(request);
            let mut r = self.responses.borrow_mut();
            if r.is_empty() {
                return Err(ApiError::Transport(TransportError::words_only(
                    "mock: no more scripted responses",
                )));
            }
            Ok(r.remove(0))
        }
        fn exchange(
            &self,
            request: crate::control::HttpRequest,
        ) -> crate::control::exchange::Exchange {
            crate::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    fn ok(status: u16, json: Value) -> HttpResponse {
        HttpResponse::new(status, serde_json::to_vec(&json).unwrap())
    }

    fn err(status: u16, code: &str) -> HttpResponse {
        ok(
            status,
            serde_json::json!({ "error": { "code": code, "message": "x" } }),
        )
    }

    fn header<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
        req.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    // Valid UUIDs for the generated `uuid::Uuid` id fields (the pre-A3 fixtures used "u1"/"app1"
    // string ids, which no longer deserialize).
    const USER_ID: &str = "11111111-1111-1111-1111-111111111111";
    const APP_ID: &str = "22222222-2222-2222-2222-222222222222";
    const APP2_ID: &str = "aaaaaaaa-2222-2222-2222-222222222222";
    const SESSION_ID: &str = "33333333-3333-3333-3333-333333333333";
    const HOST_ID: &str = "44444444-4444-4444-4444-444444444444";

    /// The `POST /v1/auth/login` `200` body (control-api.md §login) — note the login `user` has
    /// no `created_at`, unlike `GET /v1/me`.
    fn login_resp() -> HttpResponse {
        ok(
            200,
            serde_json::json!({
                "access_token": "tok-abc",
                "token_type": "Bearer",
                "expires_at": "2026-06-02T12:00:00Z",
                "user": { "id": USER_ID, "email": "a@b.com", "username": "ada", "role": "user" },
                "min_client_version": "1.0.0",
                "latest_client_version": "1.3.0"
            }),
        )
    }

    /// A contract-shaped `AppListItem` (control-api.md library shape).
    fn app_json() -> Value {
        serde_json::json!({
            "id": APP_ID, "name": "Foo", "description": "desc", "cover_url": "https://c",
            "hero_url": null, "kind": "game", "parent_app_id": null,
            "external_source": "", "external_id": "", "favourite": false,
            "default_width": 1920, "default_height": 1080, "default_fps": 60,
            "default_bitrate_kbps": 15000, "default_profile_id": "1080p60",
            "profile_policy": "inherit", "enabled": true
        })
    }

    /// A contract-shaped `Session` body (control-api.md `GET /v1/sessions/{id}`).
    fn session_json(state: &str, state_detail: Value) -> Value {
        serde_json::json!({
            "id": SESSION_ID, "user_id": USER_ID, "app_id": APP_ID, "host_id": HOST_ID,
            "state": state, "state_detail": state_detail, "error_message": null,
            "kind": "play", "launch_progress": null, "shared_home_app_id": null,
            "profile_id": "1080p60",
            "stream": { "width": 1920, "height": 1080, "fps": 60,
                        "bitrate_kbps": 15000, "h264_profile": "main" },
            "created_at": "2026-06-01T00:00:00Z", "started_at": "2026-06-01T00:00:01Z",
            "ended_at": null
        })
    }

    fn me_resp(capability: Option<Value>) -> HttpResponse {
        let mut body = serde_json::json!({
            "user": { "id": USER_ID, "email": "a@b.com", "username": "ada", "role": "user" }
        });
        if let Some(value) = capability {
            body["launch_idempotency_v1"] = value;
        }
        ok(200, body)
    }

    /// Amendment 120: no until it is read, and only a plain `true` is yes. A failed read
    /// teaches nothing either way.
    #[test]
    fn launch_idempotency_is_no_until_me_says_yes() {
        let reads = [
            (Some(serde_json::json!(true)), true),
            (Some(serde_json::json!(false)), false),
            (None, false),
            (Some(serde_json::json!("true")), false),
            (Some(serde_json::json!(1)), false),
            (Some(Value::Null), false),
        ];
        for (served, honoured) in reads {
            let mock = MockTransport::new(vec![
                me_resp(served.clone()),
                err(503, "x"),
                HttpResponse::new(200, b"{\"launch_idempotency_v1\":true}".to_vec()),
            ]);
            let mut client = Client::new(mock, ClientConfig::new(), https());
            client.restore_token("t", None);
            assert!(!client.launch_idempotency(), "not read yet");
            client.me().unwrap();
            assert_eq!(client.launch_idempotency(), honoured, "{served:?}");
            client.me().unwrap_err();
            assert_eq!(client.launch_idempotency(), honoured, "a 503 says nothing");
            client.me().unwrap_err();
            assert_eq!(client.launch_idempotency(), honoured, "nor does no user");
        }
        // The latest answer wins: a server that was rolled back no longer honours the key.
        let mock = MockTransport::new(vec![me_resp(Some(true.into())), me_resp(None)]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.restore_token("t", None);
        client.me().unwrap();
        assert!(client.launch_idempotency());
        client.me().unwrap();
        assert!(!client.launch_idempotency());
    }

    /// It must not survive a sign-out, another account, or another server.
    #[test]
    fn launch_idempotency_is_forgotten_with_the_token_and_the_server() {
        type Step = fn(&mut Client<MockTransport>);
        let steps: [(&str, Vec<HttpResponse>, Step); 7] = [
            ("sign out", vec![HttpResponse::new(204, vec![])], |c| {
                c.logout().unwrap();
            }),
            ("a dead token", vec![], |c| c.forget_token()),
            ("another token", vec![], |c| c.restore_token("t2", None)),
            ("an adopted token", vec![], |c| {
                c.adopt_access_token("t2", None);
            }),
            ("a sign-in", vec![login_resp()], |c| {
                c.login("a@b.com", "pw").unwrap();
            }),
            (
                "a new password",
                vec![HttpResponse::new(204, vec![])],
                |c| {
                    c.change_password("a", "b").unwrap();
                },
            ),
            ("another server", vec![], |c| {
                c.set_credential_transport(https());
            }),
        ];
        for (name, answers, step) in steps {
            let mut responses = vec![me_resp(Some(true.into()))];
            responses.extend(answers);
            let mut client =
                Client::new(MockTransport::new(responses), ClientConfig::new(), https());
            client.restore_token("t", None);
            client.me().unwrap();
            assert!(client.launch_idempotency(), "{name}: read");
            step(&mut client);
            assert!(!client.launch_idempotency(), "{name}: still a yes");
        }
    }

    #[test]
    fn login_sends_the_version_handshake_by_default_and_stores_the_token() {
        // POL-07: the handshake used to default off, so compatibility negotiation never ran.
        let mock = MockTransport::new(vec![login_resp()]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        let session = client.login("a@b.com", "pw").unwrap();

        assert_eq!(session.access_token, "tok-abc");
        assert_eq!(
            session.expires_at.unwrap().to_rfc3339(),
            "2026-06-02T12:00:00+00:00"
        );
        assert_eq!(session.user.role, Role::User);
        assert_eq!(session.user.id.to_string(), USER_ID);
        assert_eq!(session.min_client_version.as_deref(), Some("1.0.0"));
        assert_eq!(client.access_token(), Some("tok-abc"));

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, "/v1/auth/login");
        assert_eq!(header(&req, "Content-Type"), Some("application/json"));
        let body = req.body.unwrap();
        assert_eq!(body["email"], "a@b.com");
        assert_eq!(body["password"], "pw");
        assert_eq!(body["client_version"], crate::CLIENT_VERSION);
        assert_eq!(body["contract_version"], crate::CONTRACT_VERSION);
        assert!(
            body.get("device_key").is_none(),
            "no device key configured must mean no device_key field, not a null"
        );
    }

    #[test]
    fn login_tracks_the_token_expiry_and_clears_it_on_logout() {
        // POL-27: expires_at was decoded and dropped, so nothing could see the cliff coming.
        let mock = MockTransport::new(vec![login_resp(), ok(204, serde_json::json!(null))]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        assert_eq!(
            client.token_expires_at().map(|at| at.to_rfc3339()),
            Some("2026-06-02T12:00:00+00:00".to_string())
        );

        client.logout().unwrap();
        assert_eq!(client.access_token(), None);
        assert_eq!(client.token_expires_at(), None);
    }

    #[test]
    fn login_sends_the_configured_device_key() {
        // POL-21 groundwork: native profile lift needs the token bound to a device whose
        // capability probe the server can find.
        let mock = MockTransport::new(vec![login_resp()]);
        let cfg = ClientConfig::new().with_device_key("photon-macos-abc123");
        let mut client = Client::new(mock, cfg, https());
        client.login("a@b.com", "pw").unwrap();

        let body = client.transport.last().body.unwrap();
        assert_eq!(body["device_key"], "photon-macos-abc123");
    }

    #[test]
    fn login_with_handshake_disabled_omits_the_version_fields() {
        // The escape hatch for a pre-P9-01 server, which rejects the fields with a 400.
        let mock = MockTransport::new(vec![login_resp()]);
        let cfg = ClientConfig::new().with_version_handshake(false);
        let mut client = Client::new(mock, cfg, https());
        client.login("a@b.com", "pw").unwrap();

        let body = client.transport.last().body.unwrap();
        assert!(body.get("client_version").is_none());
        assert!(body.get("contract_version").is_none());
    }

    #[test]
    fn every_bearer_request_carries_the_client_version_header() {
        // POL-08: the gate is enforced in shared auth middleware, so the header has to ride every
        // authenticated call — not just login.
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(200, serde_json::json!({ "items": [], "next_cursor": null })),
            ok(202, serde_json::json!(null)),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let login = client.transport.last();
        assert_eq!(
            header(&login, "X-Quasar-Client-Version"),
            None,
            "login is unauthenticated; it negotiates through the body fields"
        );

        client.list_apps().unwrap();
        assert_eq!(
            header(&client.transport.last(), "X-Quasar-Client-Version"),
            Some(crate::CLIENT_VERSION)
        );

        client.delete_session(SESSION_ID).unwrap();
        assert_eq!(
            header(&client.transport.last(), "X-Quasar-Client-Version"),
            Some(crate::CLIENT_VERSION)
        );
    }

    #[test]
    fn the_client_version_header_follows_the_handshake_switch() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(200, serde_json::json!({ "items": [], "next_cursor": null })),
        ]);
        let mut client = Client::new(
            mock,
            ClientConfig::new().with_version_handshake(false),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        client.list_apps().unwrap();

        assert_eq!(
            header(&client.transport.last(), "X-Quasar-Client-Version"),
            None
        );
    }

    #[test]
    fn a_426_becomes_a_typed_client_too_old_with_the_server_floor() {
        // POL-08: this used to surface as `ApiError::Server { status: 426 }` with both advisory
        // fields discarded, i.e. "server error 426" in the UI.
        let body = serde_json::json!({
            "error": { "code": "client_too_old", "message": "update required" },
            "min_client_version": "3.1.0",
            "latest_client_version": "3.4.2",
        });
        let mock = MockTransport::new(vec![login_resp(), ok(426, body)]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        assert_eq!(
            client.list_apps().unwrap_err(),
            ApiError::ClientTooOld {
                min_client_version: "3.1.0".into(),
                latest_client_version: Some("3.4.2".into()),
            }
        );
    }

    #[test]
    fn retry_after_reaches_the_typed_error() {
        // POL-19: HttpResponse carried no headers, so Retry-After was unreadable by construction.
        let mut throttled = err(429, "rate_limited");
        throttled
            .headers
            .push(("Retry-After".to_string(), "12".to_string()));
        let mock = MockTransport::new(vec![login_resp(), throttled]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        assert_eq!(
            client.list_apps().unwrap_err(),
            ApiError::RateLimited {
                retry_after_secs: Some(12)
            }
        );
    }

    #[test]
    fn retry_after_on_capacity_exhausted_rides_the_launch_error() {
        let mut full = err(503, "capacity_exhausted");
        full.headers
            .push(("retry-after".to_string(), "30".to_string()));
        let client = authed_client(vec![full]);
        let error = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();

        assert_eq!(
            error,
            ApiError::Launch {
                error: LaunchError::CapacityExhausted,
                retry_after_secs: Some(30),
                reason: None,
                message: Some("x".into()),
            }
        );
        assert_eq!(error.retry_after_secs(), Some(30));
    }

    #[test]
    fn an_http_date_retry_after_reads_as_no_hint() {
        // The core has no clock, so a date form cannot be turned into a delta; falling back to the
        // client's own backoff beats inventing one.
        let response = HttpResponse {
            status: 503,
            headers: vec![(
                "Retry-After".to_string(),
                "Wed, 21 Oct 2026 07:28:00 GMT".to_string(),
            )],
            body: Vec::new(),
        };
        assert_eq!(response.retry_after_secs(), None);
    }

    #[test]
    fn home_in_use_conflict_reaches_the_caller_with_its_session_id() {
        // POL-20: the 409 body's session_id is the only handle on "go to your running session".
        let conflict = ok(
            409,
            serde_json::json!({
                "error": {
                    "code": "home_in_use",
                    "message": "your home is already running an app",
                    "session_id": SESSION_ID,
                }
            }),
        );
        let client = authed_client(vec![conflict]);
        let error = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();

        match error {
            ApiError::Conflict { details } => {
                assert_eq!(details.code.as_deref(), Some("home_in_use"));
                assert_eq!(details.session_id, Some(SESSION_ID.parse().unwrap()));
            }
            other => panic!("expected a typed conflict, got {other:?}"),
        }
    }

    #[test]
    fn an_unknown_session_state_still_decodes() {
        // POL-07: before the additive-decoding post-processing this was `ApiError::Decode`, which
        // the policy read as a non-retryable failure — one new server state killed the session.
        let mut body = session_json("running", serde_json::json!("pipeline live"));
        body["state"] = serde_json::json!("hibernating");
        let client = authed_client(vec![ok(200, serde_json::json!({ "session": body }))]);

        let session = client.get_session(SESSION_ID).unwrap();
        assert_eq!(
            session.state,
            SessionState::Unknown("hibernating".to_string())
        );
        // …and it round-trips, so re-serializing a decoded body is lossless.
        assert_eq!(
            serde_json::to_value(&session.state).unwrap(),
            serde_json::json!("hibernating")
        );
    }

    #[test]
    fn a_known_session_state_still_decodes_to_its_named_variant() {
        let client = authed_client(vec![ok(
            200,
            serde_json::json!({ "session": session_json("running", serde_json::json!("live")) }),
        )]);
        assert_eq!(
            client.get_session(SESSION_ID).unwrap().state,
            SessionState::Running
        );
    }

    #[test]
    fn login_bad_credentials_maps_to_unauthorized() {
        let mock = MockTransport::new(vec![err(401, "invalid_credentials")]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        let e = client.login("a@b.com", "bad").unwrap_err();
        assert!(matches!(e, ApiError::Unauthorized));
    }

    #[test]
    fn authenticated_request_attaches_bearer() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(200, serde_json::json!({ "items": [], "next_cursor": null })),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        client.list_apps().unwrap();

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Get);
        assert_eq!(req.path, "/v1/apps");
        assert_eq!(header(&req, "Authorization"), Some("Bearer tok-abc"));
    }

    #[test]
    fn list_and_get_app_decode() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(
                200,
                serde_json::json!({ "items": [app_json()], "next_cursor": null }),
            ),
            ok(200, app_json()),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let apps = client.list_apps().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id.to_string(), APP_ID);
        assert_eq!(apps[0].name, "Foo");
        assert_eq!(apps[0].default_fps, 60);
        assert_eq!(apps[0].cover_url.as_deref(), Some("https://c"));

        let app = client.get_app(APP_ID).unwrap();
        assert_eq!(app.id.to_string(), APP_ID);
        assert_eq!(client.transport.last().path, format!("/v1/apps/{APP_ID}"));
    }

    #[test]
    fn favourite_app_sends_a_put_with_no_body() {
        let client = authed_client(vec![ok(200, serde_json::json!({}))]);
        client.favourite_app(APP_ID).unwrap();

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Put);
        assert_eq!(req.path, format!("/v1/me/favourites/{APP_ID}"));
        assert!(req.body.is_none());
    }

    #[test]
    fn favourite_app_accepts_204_with_no_body() {
        let client = authed_client(vec![HttpResponse::new(204, Vec::new())]);
        client.favourite_app(APP_ID).unwrap();
    }

    #[test]
    fn unfavourite_app_sends_a_delete() {
        let client = authed_client(vec![HttpResponse::new(204, Vec::new())]);
        client.unfavourite_app(APP_ID).unwrap();

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Delete);
        assert_eq!(req.path, format!("/v1/me/favourites/{APP_ID}"));
    }

    /// The server's ranking must survive decoding verbatim: item order, reason, and the `live`
    /// session fields.
    #[test]
    fn highlights_decodes_the_ranked_list_in_server_order() {
        let client = authed_client(vec![ok(
            200,
            serde_json::json!({
                "items": [
                    {
                        "app_id": APP_ID,
                        "reason": "live",
                        "session_id": SESSION_ID,
                        "session_started_at": "2026-06-01T00:00:01Z",
                        "play_seconds": 120,
                        "last_played_at": null
                    },
                    {
                        "app_id": APP2_ID,
                        "reason": "recently_added",
                        "session_id": null,
                        "session_started_at": null,
                        "play_seconds": 0,
                        "last_played_at": null
                    }
                ]
            }),
        )]);

        let list = client.highlights().unwrap();
        assert_eq!(client.transport.last().path, "/v1/me/highlights");
        assert_eq!(list.items.len(), 2);
        assert_eq!(list.items[0].app_id.to_string(), APP_ID);
        assert_eq!(list.items[0].reason, crate::api::HighlightReason::Live);
        assert_eq!(
            list.items[0].session_id.map(|id| id.to_string()),
            Some(SESSION_ID.to_string())
        );
        assert_eq!(
            list.items[1].reason,
            crate::api::HighlightReason::RecentlyAdded
        );
    }

    /// POL-07: an unmodelled reason must decode, not fail the whole highlights fetch.
    #[test]
    fn highlights_tolerates_an_unmodelled_reason() {
        let client = authed_client(vec![ok(
            200,
            serde_json::json!({
                "items": [{
                    "app_id": APP_ID,
                    "reason": "trending",
                    "session_id": null,
                    "session_started_at": null,
                    "play_seconds": 0,
                    "last_played_at": null
                }]
            }),
        )]);

        let list = client.highlights().unwrap();
        assert_eq!(
            list.items[0].reason,
            crate::api::HighlightReason::Unknown("trending".to_string())
        );
    }

    #[test]
    fn highlights_empty_list_is_not_an_error() {
        let client = authed_client(vec![ok(200, serde_json::json!({ "items": [] }))]);
        let list = client.highlights().unwrap();
        assert!(list.items.is_empty());
    }

    /// CONNECT-SPEC step 4 / `control-api.md` §Pagination: `next_cursor` is real, not a shape
    /// nobody hits — `list_apps` must follow it until `null` rather than stopping at page one.
    /// The cursor also carries base64-ish bytes (`+`, `/`, `=`) unsafe in a raw query string, so
    /// this doubles as the percent-encoding test: the client must send exactly what the web
    /// client would (`encodeURIComponent`), not the raw opaque string.
    #[test]
    fn list_apps_follows_next_cursor_until_null_and_percent_encodes_it() {
        let mut page2 = app_json();
        page2["id"] = serde_json::json!(APP2_ID);
        page2["name"] = serde_json::json!("Bar");
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(
                200,
                serde_json::json!({ "items": [app_json()], "next_cursor": "opa/que+cur=sor" }),
            ),
            ok(
                200,
                serde_json::json!({ "items": [page2], "next_cursor": null }),
            ),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let apps = client.list_apps().unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].id.to_string(), APP_ID);
        assert_eq!(apps[1].id.to_string(), APP2_ID);
        assert_eq!(apps[1].name, "Bar");

        let requests = client.transport.requests.borrow();
        assert_eq!(requests[1].path, "/v1/apps");
        assert_eq!(requests[2].path, "/v1/apps?cursor=opa%2Fque%2Bcur%3Dsor");
    }

    /// A server that echoes back a `next_cursor` it already served (buggy pagination, or a
    /// deliberately hostile one) must not spin this client in an infinite request loop.
    #[test]
    fn list_apps_treats_an_empty_next_cursor_as_the_last_page() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(
                200,
                serde_json::json!({ "items": [app_json()], "next_cursor": "" }),
            ),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let apps = client.list_apps().unwrap();
        assert_eq!(apps.len(), 1);
        // login + exactly one list page: an empty cursor is the end, not a page to request.
        assert_eq!(client.transport.requests.borrow().len(), 2);
    }

    #[test]
    fn list_apps_refuses_to_loop_on_a_repeated_cursor() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(
                200,
                serde_json::json!({ "items": [app_json()], "next_cursor": "loop-cursor" }),
            ),
            ok(
                200,
                serde_json::json!({ "items": [], "next_cursor": "loop-cursor" }),
            ),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let error = client.list_apps().unwrap_err();
        assert!(matches!(error, ApiError::Decode(msg) if msg.contains("repeated cursor")));
        // Exactly two app-list requests were made: the loop stopped on the repeat, it did not
        // fetch a third page.
        assert_eq!(client.transport.requests.borrow().len(), 3); // login + 2 list pages
    }

    /// A server whose `next_cursor` never comes back `null` and never repeats a cursor (e.g. a
    /// counter that always increments) is still bounded — [`MAX_APP_LIST_PAGES`] caps the loop.
    #[test]
    fn list_apps_gives_up_after_the_page_cap() {
        let mut responses = vec![login_resp()];
        for page in 0..MAX_APP_LIST_PAGES {
            responses.push(ok(
                200,
                serde_json::json!({ "items": [], "next_cursor": format!("cursor-{page}") }),
            ));
        }
        let mock = MockTransport::new(responses);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let error = client.list_apps().unwrap_err();
        assert!(matches!(error, ApiError::Decode(msg) if msg.contains("exceeded")));
        // login + MAX_APP_LIST_PAGES list requests, then it gave up rather than asking again.
        assert_eq!(
            client.transport.requests.borrow().len(),
            1 + MAX_APP_LIST_PAGES as usize
        );
    }

    /// The generated `AppListItem` renders the 3.1 `cover_url: ["string","null"]` union as
    /// `Option<String>` — a `null` cover deserializes to `None` (the openapi-generator regression
    /// the ADR flagged would have made this a hard error).
    #[test]
    fn app_null_cover_url_decodes_to_none() {
        let mut item = app_json();
        item["cover_url"] = Value::Null;
        let app: AppListItem = serde_json::from_value(item).unwrap();
        assert_eq!(app.cover_url, None);
    }

    fn launch_ok_resp() -> HttpResponse {
        ok(
            201,
            serde_json::json!({
                "session": session_json("assigned", serde_json::json!("admitted")),
                "signaling": {
                    "url": "wss://cp/v1/signal",
                    "token": "sig-xyz",
                    "expires_at": "2026-06-01T12:01:00Z"
                }
            }),
        )
    }

    fn authed_client(extra: Vec<HttpResponse>) -> Client<MockTransport> {
        let mut responses = vec![login_resp()];
        responses.extend(extra);
        let mut client = Client::new(MockTransport::new(responses), ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        client
    }

    #[test]
    fn launch_request_shape_and_decode() {
        let client = authed_client(vec![launch_ok_resp()]);
        let req = LaunchRequest::native_with_profile(APP_ID.parse().unwrap(), "1080p60");
        let out = client.launch(&req).unwrap();

        // Request shape.
        let sent = client.transport.last();
        assert_eq!(sent.method, HttpMethod::Post);
        assert_eq!(sent.path, "/v1/sessions");
        let body = sent.body.unwrap();
        assert_eq!(body["app_id"], APP_ID);
        assert_eq!(body["profile_id"], "1080p60");
        assert_eq!(body["client_type"], "native");
        assert!(
            body.get("stream").is_none(),
            "absent stream must be omitted"
        );

        // Decoded response.
        assert_eq!(out.session.id.to_string(), SESSION_ID);
        assert_eq!(out.session.state, SessionState::Assigned);
        assert_eq!(out.session.stream.h264_profile, Some(H264Profile::Main));
        assert_eq!(out.signaling.url, "wss://cp/v1/signal");
        assert_eq!(out.signaling.token, "sig-xyz");
    }

    #[test]
    fn launch_native_helpers_default_to_native_client_type() {
        let client = authed_client(vec![launch_ok_resp(), launch_ok_resp()]);

        client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap();
        let body = client.transport.last().body.unwrap();
        assert_eq!(body["client_type"], "native");

        client
            .launch(&LaunchRequest::native_with_profile(
                APP_ID.parse().unwrap(),
                "1080p60",
            ))
            .unwrap();
        let body = client.transport.last().body.unwrap();
        assert_eq!(body["client_type"], "native");
    }

    #[test]
    fn launch_request_omits_client_type_when_none() {
        let client = authed_client(vec![launch_ok_resp()]);
        let req = LaunchRequest {
            app_id: APP_ID.parse().unwrap(),
            mic: None,
            profile_id: None,
            stream: None,
            client_type: None,
            pyrowave: None,
            transport: None,
        };
        client.launch(&req).unwrap();
        let body = client.transport.last().body.unwrap();
        assert!(
            body.get("client_type").is_none(),
            "absent client_type must be omitted, not sent as null"
        );
    }

    #[test]
    fn launch_quota_exceeded_409() {
        let client = authed_client(vec![err(409, "session_quota_exceeded")]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        assert!(matches!(
            e,
            ApiError::Launch {
                error: LaunchError::SessionQuotaExceeded,
                ..
            }
        ));
    }

    #[test]
    fn launch_no_host_available_503() {
        let client = authed_client(vec![err(503, "no_host_available")]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        assert!(matches!(
            e,
            ApiError::Launch {
                error: LaunchError::NoHostAvailable,
                ..
            }
        ));
    }

    fn err_with_reason(status: u16, code: &str, reason: &str) -> HttpResponse {
        ok(
            status,
            serde_json::json!({
                "error": { "code": code, "reason": reason, "message": "server words" }
            }),
        )
    }

    #[test]
    fn launch_host_not_ready_503_is_a_typed_launch_error() {
        // #271: a failing readiness check is retryable per control-api.md, and must not fall
        // through to the generic server error.
        let client = authed_client(vec![err(503, "host_not_ready")]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        assert!(matches!(
            e,
            ApiError::Launch {
                error: LaunchError::HostNotReady,
                ..
            }
        ));
        assert!(LaunchError::HostNotReady.is_retryable());
    }

    #[test]
    fn launch_503_keeps_reason_and_message_beside_the_code() {
        for (code, reason) in [
            ("no_host_available", "compat_tool_missing"),
            ("no_host_available", "home_host_unavailable"),
            ("capacity_exhausted", "steam_restarting"),
        ] {
            let client = authed_client(vec![err_with_reason(503, code, reason)]);
            let e = client
                .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
                .unwrap_err();
            match e {
                ApiError::Launch {
                    reason: got_reason,
                    message,
                    ..
                } => {
                    assert_eq!(got_reason.as_deref(), Some(reason));
                    assert_eq!(message.as_deref(), Some("server words"));
                }
                other => panic!("expected a launch error for {code}/{reason}, got {other:?}"),
            }
        }
    }

    #[test]
    fn launch_home_in_use_409_keeps_its_reason() {
        let client = authed_client(vec![err_with_reason(
            409,
            "home_in_use",
            "steam_library_open_in_desktop",
        )]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        match e {
            ApiError::Conflict { details } => {
                assert_eq!(details.code.as_deref(), Some("home_in_use"));
                assert_eq!(
                    details.reason.as_deref(),
                    Some("steam_library_open_in_desktop")
                );
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn launch_capacity_exhausted_503() {
        let client = authed_client(vec![err(503, "capacity_exhausted")]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        assert!(matches!(
            e,
            ApiError::Launch {
                error: LaunchError::CapacityExhausted,
                ..
            }
        ));
    }

    #[test]
    fn launch_falls_through_to_the_generic_status_mapping_when_the_code_is_not_a_launch_error() {
        // #32: launch() used to call error_details() twice on this path -- once for the typed
        // LaunchError probe, again inside decode()'s generic status handling -- reparsing the same
        // body. Not observable from the outside (parsing is pure), but this pins the behaviour the
        // single-parse refactor must preserve: an unrecognized code on a non-2xx status still
        // reaches ApiError::Server with the code intact, it just no longer reparses to get there.
        let client = authed_client(vec![err(500, "unexpected_admission_failure")]);
        let e = client
            .launch(&LaunchRequest::native(APP_ID.parse().unwrap()))
            .unwrap_err();
        match e {
            ApiError::Server { status, details } => {
                assert_eq!(status, 500);
                assert_eq!(
                    details.code.as_deref(),
                    Some("unexpected_admission_failure")
                );
            }
            other => panic!("expected ApiError::Server, got {other:?}"),
        }
    }

    #[test]
    fn poll_session_advances() {
        let running = ok(
            200,
            serde_json::json!({ "session": session_json("running", serde_json::json!("pipeline live")) }),
        );
        let client = authed_client(vec![running]);
        let s = client.get_session(SESSION_ID).unwrap();
        assert_eq!(s.state, SessionState::Running);
        assert_eq!(s.host_id.unwrap().to_string(), HOST_ID);
        assert_eq!(s.state_detail.as_deref(), Some("pipeline live"));
        assert_eq!(
            client.transport.last().path,
            format!("/v1/sessions/{SESSION_ID}")
        );
    }

    #[test]
    fn mint_signaling_reuses_the_session_and_decodes_fresh_coordinates() {
        let response = ok(
            201,
            serde_json::json!({
                "signaling": {
                    "url": "wss://cp/v1/signal",
                    "token": "fresh-single-use-token",
                    "expires_at": "2026-06-01T12:01:00Z",
                    "ice_servers": []
                }
            }),
        );
        let client = authed_client(vec![response]);
        let signaling = client.mint_signaling(SESSION_ID).unwrap();
        assert_eq!(signaling.token, "fresh-single-use-token");
        let request = client.transport.last();
        assert_eq!(request.method, HttpMethod::Post);
        assert_eq!(
            request.path,
            format!("/v1/sessions/{SESSION_ID}/signaling-token")
        );
        assert!(request.body.is_none());
    }

    /// #213: every released control plane answers the signaling-token mint for an ended session
    /// with `409 conflict`, not the contract's `409 session_not_reconnectable`. The player's
    /// control plane reads any `409` from that route as the session having ended, and from no
    /// other route: a launch's `409 conflict` stays an ordinary refusal.
    #[test]
    fn the_players_mint_reads_any_409_as_the_session_ended_and_a_launch_does_not() {
        use crate::player::{CancellationToken, ControlFailure, ControlPlane, LaunchIntent};

        for code in ["conflict", "session_not_reconnectable", "anything"] {
            let mut client = authed_client(vec![err(409, code)]);
            assert_eq!(
                ControlPlane::mint_signaling(&mut client, SESSION_ID.parse().unwrap()),
                Err(ControlFailure::SessionNotReconnectable),
                "{code}"
            );
            assert_eq!(
                client.transport.last().path,
                format!("/v1/sessions/{SESSION_ID}/signaling-token")
            );
        }
        let mut client = authed_client(vec![err(404, "not_found")]);
        assert_eq!(
            ControlPlane::mint_signaling(&mut client, SESSION_ID.parse().unwrap()),
            Err(ControlFailure::SessionGone)
        );

        let mut client = authed_client(vec![err(409, "conflict")]);
        let intent = LaunchIntent {
            manual_dimensions: None,
            codec: None,
            app_id: APP_ID.parse().unwrap(),
            profile_id: None,
            microphone: false,
            pyrowave: false,
        };
        let refused = ControlPlane::launch(&mut client, &intent, &CancellationToken::new());
        assert!(
            matches!(
                refused,
                Err(ControlFailure::Other {
                    retryable: false,
                    ..
                })
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn delete_session_accepts_202() {
        let client = authed_client(vec![HttpResponse::new(202, vec![])]);
        client.delete_session(SESSION_ID).unwrap();
        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Delete);
        assert_eq!(req.path, format!("/v1/sessions/{SESSION_ID}"));
    }

    /// ACC-144: the `202` carries the current session, and with it any end reason the server
    /// recorded. An empty or unreadable body is still a successful release.
    #[test]
    fn delete_session_returning_hands_back_the_202_session() {
        let mut body = session_json("stopping", serde_json::json!("stopping"));
        body["app_launch_state"] = serde_json::json!("game_exited");
        let client = authed_client(vec![ok(202, serde_json::json!({ "session": body }))]);
        let session = client
            .delete_session_returning(SESSION_ID)
            .unwrap()
            .expect("the 202 body's session");
        assert_eq!(session.state, SessionState::Stopping);
        assert_eq!(
            session.app_launch_state,
            Some(crate::api::generated::SessionAppLaunchState::GameExited)
        );

        let client = authed_client(vec![HttpResponse::new(202, vec![])]);
        assert!(client
            .delete_session_returning(SESSION_ID)
            .unwrap()
            .is_none());
        let client = authed_client(vec![HttpResponse::new(202, b"not json".to_vec())]);
        assert!(client
            .delete_session_returning(SESSION_ID)
            .unwrap()
            .is_none());
    }

    #[test]
    fn post_device_capabilities_shape() {
        let client = authed_client(vec![HttpResponse::new(200, vec![])]);
        let report = DeviceUpsert::for_capabilities(
            "dev-key-1",
            serde_json::json!({ "report_version": 1, "client_type": "native",
                                "codecs": { "h264": true, "hevc": false, "av1": false, "vp9": false } }),
        );
        client.post_device_capabilities(&report).unwrap();

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, "/v1/me/devices");
        let body = req.body.unwrap();
        assert_eq!(body["device_key"], "dev-key-1");
        assert_eq!(body["capabilities"]["report_version"], 1);
        assert_eq!(body["capabilities"]["client_type"], "native");
    }

    #[test]
    fn unauthenticated_call_errors_before_io() {
        let client = Client::new(MockTransport::new(vec![]), ClientConfig::new(), https());
        let e = client.list_apps().unwrap_err();
        assert!(matches!(e, ApiError::NotAuthenticated));
        // No request was made.
        assert!(client.transport.requests.borrow().is_empty());
    }

    #[test]
    fn transport_failure_propagates() {
        // Empty queue => the mock returns a transport error on first execute.
        let mut client = Client::new(MockTransport::new(vec![]), ClientConfig::new(), https());
        let e = client.login("a@b.com", "pw").unwrap_err();
        assert!(matches!(e, ApiError::Transport(_)));
    }

    // --- A4: the six added endpoints -------------------------------------------------

    #[test]
    fn logout_revokes_and_clears_local_token() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp(), HttpResponse::new(204, vec![])]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        assert!(client.access_token().is_some());

        client.logout().unwrap();
        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, "/v1/auth/logout");
        // Token dropped so a revoked bearer can't be reused.
        assert!(client.access_token().is_none());
    }

    #[test]
    fn me_unwraps_user_envelope_with_created_at() {
        // GET /v1/me carries created_at, unlike the login user (control-api.md §me).
        let me = ok(
            200,
            serde_json::json!({ "user": {
                "id": USER_ID, "email": "a@b.com", "username": "ada", "role": "user",
                "created_at": "2026-01-02T03:04:05Z"
            }}),
        );
        let client = authed_client(vec![me]);
        let user = client.me().unwrap();
        assert_eq!(user.id.to_string(), USER_ID);
        assert_eq!(user.role, Role::User);
        assert_eq!(
            user.created_at.unwrap().to_rfc3339(),
            "2026-01-02T03:04:05+00:00"
        );
        assert_eq!(client.transport.last().path, "/v1/me");
    }

    #[test]
    fn profiles_decodes_recommendation_and_per_profile_eligibility() {
        // Trimmed from the control-api.md §profiles `200` example (AS10-02).
        let resp = ok(
            200,
            serde_json::json!({
                "recommended_id": "1080p60",
                "confidence": "high",
                "notes": [ { "code": "probe_missing", "message": "no probe" } ],
                "profiles": [ {
                    "id": "1080p60", "display_name": "1080p · 60 FPS",
                    "description": "Balanced 1080p launch profile",
                    "nominal": { "width": 1920, "height": 1080, "fps": 60,
                                 "bitrate_kbps": 12000 },
                    "eligibility": "eligible",
                    "reasons": [ { "code": "bandwidth_too_low", "message": "..." } ],
                    "rungs": [ {
                        "id": "1080p60-h264", "display_name": "1080p H.264",
                        "codec": "h264", "width": 1920, "height": 1080, "fps": 60,
                        "h264_profile": "high", "nominal_bitrate_kbps": 12000,
                        "min_offer_bandwidth_kbps": 14400,
                        "recommended_offer_bandwidth_kbps": 18000, "headroom_factor": 1.5,
                        "abr_floor_kbps": 4000, "max_startup_rtt_ms": 0,
                        "min_decode_height": 1080, "high_refresh_display": "none",
                        "hardware_encoder_required": false, "browser_client": "recommended",
                        "playout0_ms": 50, "visibility": "internal", "position": 1,
                        "eligibility": "eligible", "reasons": []
                    } ]
                } ]
            }),
        );
        let client = authed_client(vec![resp]);
        let profiles = client.profiles().unwrap();
        assert_eq!(profiles.recommended_id, "1080p60");
        assert_eq!(profiles.confidence, ProfilesResponseConfidence::High);
        assert_eq!(profiles.profiles.len(), 1);
        let p = &profiles.profiles[0];
        assert_eq!(p.id, "1080p60");
        assert_eq!(p.eligibility, LaunchProfileEvaluationEligibility::Eligible);
        assert_eq!(p.reasons[0].code, "bandwidth_too_low");
        assert_eq!(client.transport.last().path, "/v1/me/profiles");
    }

    /// UI-P5: one app's menu is the same shape, asked for with `?app_id=`.
    #[test]
    fn app_profiles_asks_with_the_app_id() {
        let resp = ok(
            200,
            serde_json::json!({
                "recommended_id": "", "confidence": "low", "notes": [], "profiles": []
            }),
        );
        let client = authed_client(vec![resp]);
        let app = Uuid::from_u128(5);
        let profiles = client.app_profiles(app).unwrap();
        assert!(profiles.profiles.is_empty());
        assert_eq!(
            client.transport.last().path,
            format!("/v1/me/profiles?app_id={app}")
        );
    }

    /// ACC-35 / P06-009 (#277): a 0.6 server adds fields to Session, the launch response and the
    /// launch profiles. None of them may break decoding on a client built before the field existed.
    #[test]
    fn extra_fields_on_session_launch_response_and_profile_still_decode() {
        let mut session = session_json("assigned", serde_json::json!("admitted"));
        session["added_in_a_later_release"] = serde_json::json!({ "nested": [1, 2, 3] });
        let launch = ok(
            201,
            serde_json::json!({
                "session": session,
                "signaling": {
                    "url": "wss://cp/v1/signal", "token": "sig-xyz",
                    "expires_at": "2026-06-01T12:01:00Z", "added_signaling_field": true
                },
                "added_launch_field": "x"
            }),
        );
        let client = authed_client(vec![launch]);
        let req = LaunchRequest::native_with_profile(APP_ID.parse().unwrap(), "1080p60");
        let out = client.launch(&req).unwrap();
        assert_eq!(out.session.id.to_string(), SESSION_ID);

        let profiles = ok(
            200,
            serde_json::json!({
                "recommended_id": "1080p60", "confidence": "high", "notes": [],
                "added_envelope_field": 1,
                "profiles": [ {
                    "id": "1080p60", "display_name": "1080p", "description": "",
                    "nominal": { "width": 1920, "height": 1080, "fps": 60,
                                 "bitrate_kbps": 12000, "added_nominal_field": 1 },
                    "eligibility": "eligible", "reasons": [],
                    "pyrowave_mode": "allow", "added_profile_field": ["a"],
                    "rungs": [ profile_rung_json("h264", 1) ]
                } ]
            }),
        );
        let client = authed_client(vec![profiles]);
        let decoded = client.profiles().unwrap();
        assert_eq!(decoded.profiles[0].rungs.len(), 1);
    }

    #[test]
    fn load_profiles_over_the_transport_hides_a_pyrowave_only_profile() {
        use crate::player::ControlPlane;
        let resp = ok(
            200,
            serde_json::json!({
                "recommended_id": "ultra", "confidence": "high", "notes": [],
                "profiles": [
                    { "id": "ultra", "display_name": "Ultra", "description": "",
                      "nominal": { "width": 3840, "height": 2160, "fps": 60, "bitrate_kbps": 1000 },
                      "eligibility": "eligible", "reasons": [],
                      "rungs": [ profile_rung_json("pyrowave", 1) ] },
                    { "id": "1080p60", "display_name": "1080p", "description": "",
                      "nominal": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 12000 },
                      "eligibility": "eligible", "reasons": [],
                      "rungs": [ profile_rung_json("h264", 1) ] }
                ]
            }),
        );
        let mut client = authed_client(vec![resp]);
        let options = client.load_profiles().unwrap();
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].id, "1080p60");
        assert!(options[0].recommended);
    }

    #[test]
    fn an_app_menu_over_the_transport_keeps_codes_nominal_and_confidence() {
        use crate::player::ControlPlane;
        let mut rung = profile_rung_json("h264", 1);
        rung["eligibility"] = serde_json::json!("risky");
        rung["reasons"] = serde_json::json!([
            { "code": "bandwidth_too_low", "message": "little headroom" }
        ]);
        let resp = ok(
            200,
            serde_json::json!({
                "recommended_id": "1080p60", "confidence": "low", "notes": [],
                "profiles": [
                    { "id": "1080p60", "display_name": "1080p", "description": "",
                      "nominal": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 12000 },
                      "eligibility": "risky",
                      "reasons": [ { "code": "bandwidth_too_low", "message": "little headroom" } ],
                      "rungs": [ rung ] }
                ]
            }),
        );
        let mut client = authed_client(vec![resp]);
        let menu = client.load_app_menu(uuid::Uuid::nil()).unwrap();
        assert_eq!(menu.network_measured, Some(false));
        let profile = &menu.profiles[0];
        assert_eq!(profile.reason_codes, ["bandwidth_too_low"]);
        assert_eq!(profile.reasons, ["little headroom"]);
        assert_eq!(
            profile.nominal,
            crate::player::ProfileNominal {
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 12000
            }
        );
        assert_eq!(profile.rungs[0].reason_codes, ["bandwidth_too_low"]);
        assert!(profile.rungs[0].risky);
    }

    #[test]
    fn a_pyrowave_rung_decodes_to_the_unknown_codec() {
        let mut rung = profile_rung_json("pyrowave", 2);
        rung["added_rung_field"] = serde_json::json!(true);
        let decoded: crate::api::ProfileEvaluation = serde_json::from_value(rung).unwrap();
        assert_eq!(
            decoded.codec,
            crate::api::CatalogCodec::Unknown("pyrowave".to_string())
        );
    }

    #[test]
    fn a_session_without_kind_from_a_pre_0_6_server_decodes_as_play() {
        // R3a: `kind` became required in protocol ab2f4ac; a 0.5.x server never sends it.
        let mut session = session_json("running", serde_json::json!(null));
        session.as_object_mut().unwrap().remove("kind");
        let decoded: crate::api::Session = serde_json::from_value(session).unwrap();
        assert_eq!(decoded.kind, crate::api::generated::SessionKind::Play);

        let mut parked = session_json("running", serde_json::json!(null));
        parked["kind"] = serde_json::json!("parked");
        let decoded: crate::api::Session = serde_json::from_value(parked).unwrap();
        assert_eq!(decoded.kind, crate::api::generated::SessionKind::Parked);
    }

    fn profile_rung_json(codec: &str, position: u64) -> Value {
        serde_json::json!({
            "id": format!("1080p60-{codec}"), "display_name": "1080p",
            "codec": codec, "width": 1920, "height": 1080, "fps": 60,
            "h264_profile": "high", "nominal_bitrate_kbps": 12000,
            "min_offer_bandwidth_kbps": 14400, "recommended_offer_bandwidth_kbps": 18000,
            "headroom_factor": 1.5, "abr_floor_kbps": 4000, "max_startup_rtt_ms": 0,
            "min_decode_height": 1080, "high_refresh_display": "none",
            "hardware_encoder_required": false, "browser_client": "recommended",
            "playout0_ms": 50, "visibility": "internal", "position": position,
            "eligibility": "eligible", "reasons": []
        })
    }

    #[test]
    fn list_sessions_newest_first_with_pagination_params() {
        let resp = ok(
            200,
            serde_json::json!({
                "items": [ session_json("running", serde_json::json!("pipeline live")) ],
                "next_cursor": "opaque-cursor-2"
            }),
        );
        let client = authed_client(vec![resp]);
        let list = client.list_sessions(Some(20), Some("cur-1")).unwrap();
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].id.to_string(), SESSION_ID);
        assert_eq!(list.next_cursor.as_deref(), Some("opaque-cursor-2"));
        assert_eq!(
            client.transport.last().path,
            "/v1/sessions?limit=20&cursor=cur-1"
        );
    }

    #[test]
    fn list_sessions_percent_encodes_an_opaque_cursor() {
        let resp = ok(200, serde_json::json!({ "items": [], "next_cursor": null }));
        let client = authed_client(vec![resp]);
        client.list_sessions(Some(20), Some("a/b+c==")).unwrap();
        assert_eq!(
            client.transport.last().path,
            "/v1/sessions?limit=20&cursor=a%2Fb%2Bc%3D%3D"
        );
    }

    #[test]
    fn list_sessions_no_params_hits_bare_path() {
        let resp = ok(200, serde_json::json!({ "items": [], "next_cursor": null }));
        let client = authed_client(vec![resp]);
        client.list_sessions(None, None).unwrap();
        assert_eq!(client.transport.last().path, "/v1/sessions");
    }

    #[test]
    fn swap_posts_app_id_and_decodes_swapping_session() {
        // 202 body is the current session with state_detail = "swapping" (control-api.md §swap).
        let resp = ok(
            202,
            serde_json::json!({ "session": session_json("running", serde_json::json!("swapping")) }),
        );
        let client = authed_client(vec![resp]);
        let s = client
            .swap_session(SESSION_ID, APP2_ID.parse().unwrap())
            .unwrap();
        // Top-level state stays running throughout a swap; only state_detail moves.
        assert_eq!(s.state, SessionState::Running);
        assert_eq!(s.state_detail.as_deref(), Some("swapping"));

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, format!("/v1/sessions/{SESSION_ID}/swap"));
        assert_eq!(req.body.unwrap()["app_id"], APP2_ID);
    }

    #[test]
    fn change_password_204_signals_relogin_and_clears_token() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp(), HttpResponse::new(204, vec![])]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();

        let outcome = client.change_password("old-pw", "new-strong-pw").unwrap();
        assert!(outcome.needs_relogin);
        // All tokens revoked server-side → local token dropped.
        assert!(client.access_token().is_none());

        let req = client.transport.last();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(req.path, "/v1/me/password");
        let body = req.body.unwrap();
        assert_eq!(body["current_password"], "old-pw");
        assert_eq!(body["new_password"], "new-strong-pw");
    }

    #[test]
    fn change_password_wrong_current_is_invalid_credentials_not_a_dead_token() {
        let mut client = Client::new(
            MockTransport::new(vec![
                login_resp(),
                err(401, "invalid_credentials"),
                err(401, "unauthorized"),
            ]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        let e = client.change_password("bad", "new-strong-pw").unwrap_err();
        assert_eq!(e, ApiError::InvalidCredentials);
        assert!(client.access_token().is_some(), "the session is still good");
        let e = client.change_password("old", "new-strong-pw").unwrap_err();
        assert_eq!(e, ApiError::Unauthorized);
    }

    // --- amendment 50: HTTPS-only credentials (P06-010) --------------------------------

    const HTTPS_MESSAGE: &str = "This server accepts sign-in only over HTTPS: https://host:8443";

    fn plaintext_refusal() -> HttpResponse {
        ok(
            403,
            serde_json::json!({ "error": { "code": "forbidden", "message": HTTPS_MESSAGE } }),
        )
    }

    #[test]
    fn login_403_forbidden_is_https_required_with_the_server_message() {
        let mut client = Client::new(
            MockTransport::new(vec![plaintext_refusal()]),
            ClientConfig::new(),
            https(),
        );
        let e = client.login("a@b.com", "pw").unwrap_err();
        assert_eq!(
            e,
            ApiError::HttpsRequired {
                message: HTTPS_MESSAGE.into()
            }
        );
    }

    #[test]
    fn password_403_forbidden_is_https_required_and_keeps_the_session() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp(), plaintext_refusal()]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        let e = client.change_password("old", "new-strong-pw").unwrap_err();
        assert_eq!(
            e,
            ApiError::HttpsRequired {
                message: HTTPS_MESSAGE.into()
            }
        );
        // 403, not 401: the session is valid and only the transport was refused, so the token
        // must survive (a client that ends its session here would sign the person out for nothing).
        assert!(client.access_token.is_some());
    }

    #[test]
    fn register_403_forbidden_is_https_required_but_registration_closed_is_not() {
        let details = |code: Option<&str>| ErrorDetails {
            code: code.map(str::to_string),
            message: Some(HTTPS_MESSAGE.into()),
            ..ErrorDetails::default()
        };
        assert_eq!(
            ApiError::credential_route_refusal(
                "/v1/auth/register",
                403,
                &details(Some("forbidden"))
            ),
            Some(ApiError::HttpsRequired {
                message: HTTPS_MESSAGE.into()
            })
        );
        // The register route's second 403: a different outcome, left to the generic mapping.
        assert_eq!(
            ApiError::credential_route_refusal(
                "/v1/auth/register",
                403,
                &details(Some("registration_closed"))
            ),
            None
        );
    }

    #[test]
    fn the_refusal_applies_only_to_credential_routes_and_403() {
        let details = ErrorDetails {
            code: Some("forbidden".into()),
            ..ErrorDetails::default()
        };
        assert_eq!(
            ApiError::credential_route_refusal("/v1/sessions/abc", 403, &details),
            None
        );
        assert_eq!(
            ApiError::credential_route_refusal("/v1/auth/login", 401, &details),
            None
        );
        // No message from the server: a fixed fallback, never an empty string.
        let Some(ApiError::HttpsRequired { message }) =
            ApiError::credential_route_refusal("/v1/auth/login", 403, &details)
        else {
            panic!("expected HttpsRequired");
        };
        assert_eq!(message, HTTPS_REQUIRED_FALLBACK);
    }

    #[test]
    fn a_non_credential_403_stays_forbidden() {
        let client = authed_client(vec![err(403, "forbidden")]);
        assert!(matches!(
            client.get_session(SESSION_ID).unwrap_err(),
            ApiError::Forbidden
        ));
    }

    // --- local enforcement and the 403 edge cases (review of P06-010) -------------------

    #[test]
    fn a_code_less_403_on_login_or_password_is_not_https_required() {
        // A proxy, WAF or captive portal, possibly over HTTPS.
        let bare = || HttpResponse::new(403, b"<html>blocked</html>".to_vec());
        let mut client = Client::new(
            MockTransport::new(vec![bare()]),
            ClientConfig::new(),
            https(),
        );
        assert_eq!(
            client.login("a@b.com", "pw").unwrap_err(),
            ApiError::Forbidden
        );

        let mut client = Client::new(
            MockTransport::new(vec![login_resp(), bare()]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        assert_eq!(
            client.change_password("o", "new-strong-pw").unwrap_err(),
            ApiError::Forbidden
        );
    }

    #[test]
    fn a_non_forbidden_403_on_password_stays_forbidden() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp(), err(403, "something_else")]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        assert_eq!(
            client.change_password("o", "new-strong-pw").unwrap_err(),
            ApiError::Forbidden
        );
    }

    #[test]
    fn a_blank_server_message_falls_back_to_the_default_text() {
        for body in [
            serde_json::json!({ "error": { "code": "forbidden", "message": "  \n " } }),
            serde_json::json!({ "error": { "code": "forbidden" } }),
        ] {
            let mut client = Client::new(
                MockTransport::new(vec![ok(403, body)]),
                ClientConfig::new(),
                https(),
            );
            assert_eq!(
                client.login("a@b.com", "pw").unwrap_err(),
                ApiError::HttpsRequired {
                    message: HTTPS_REQUIRED_FALLBACK.into()
                }
            );
        }
    }

    // --- local enforcement: fail closed, no plain-HTTP exception (ACC-128) -------------

    /// The credential decision for the `https://` base every other test in this module runs
    /// against.
    fn https() -> CredentialTransport {
        CredentialTransport::from_base_url("https://quasar.test:8443")
    }

    fn plain_client() -> Client<MockTransport> {
        Client::new(
            MockTransport::new(vec![login_resp(), login_resp()]),
            ClientConfig::new(),
            CredentialTransport::from_base_url("http://nas.lan"),
        )
    }

    #[test]
    fn a_credential_request_on_an_http_base_sends_nothing() {
        let mut client = plain_client();
        let e = client.login("a@b.com", "hunter2").unwrap_err();
        assert_eq!(
            e,
            ApiError::HttpsRequired {
                message: PLAINTEXT_CREDENTIALS_REFUSED.into()
            }
        );
        assert!(
            client.transport.requests.borrow().is_empty(),
            "the password must never reach the transport"
        );

        // Password change is guarded the same way, and keeps the token it already holds.
        let mut client = plain_client();
        client.adopt_access_token("tok", None);
        assert!(matches!(
            client.change_password("old", "new-strong-pw"),
            Err(ApiError::HttpsRequired { .. })
        ));
        assert!(client.transport.requests.borrow().is_empty());
        assert!(client.access_token.is_some());

        // Register has no Client method, but the guard is on the shared send path and keyed on
        // the one CREDENTIAL_PATHS list.
        let refused = client.send(
            HttpMethod::Post,
            "/v1/auth/register",
            false,
            Some(serde_json::json!({ "password": "x" })),
        );
        assert!(matches!(refused, Err(ApiError::HttpsRequired { .. })));
        assert!(client.transport.requests.borrow().is_empty());
    }

    /// The owner's decision on ACC-128: the LAN acknowledgement is not consent to send a
    /// password in clear. `from_base_url` takes no acknowledgement at all, so an `http://` base
    /// with one is the same value as an `http://` base without — and login sends nothing.
    #[test]
    fn http_with_the_lan_acknowledgement_still_sends_nothing_and_is_https_required() {
        // What a shell holds for a LAN server the person acknowledged: an http:// URL. The
        // acknowledgement has nowhere to go in the credential decision.
        let acknowledged = CredentialTransport::from_base_url("http://192.168.1.20:8080");
        assert!(!acknowledged.permits_credentials());
        let mut client = Client::new(
            MockTransport::new(vec![login_resp()]),
            ClientConfig::new(),
            acknowledged,
        );
        assert_eq!(
            client.login("a@b.com", "pw").unwrap_err(),
            ApiError::HttpsRequired {
                message: PLAINTEXT_CREDENTIALS_REFUSED.into()
            }
        );
        assert!(client.transport.requests.borrow().is_empty());
    }

    #[test]
    fn non_credential_routes_are_not_blocked_on_an_http_base() {
        let client = plain_client();
        let resp = client.send(HttpMethod::Get, "/health", false, None);
        assert!(resp.is_ok());
        assert_eq!(client.transport.requests.borrow().len(), 1);
    }

    #[test]
    fn only_an_https_base_with_a_host_permits_credentials() {
        for permitted in [
            "https://qdev.examples.test",
            "HTTPS://qdev.examples.test",
            "  https://10.0.0.5:8443  ",
            "https://[::1]:8443",
        ] {
            assert!(
                CredentialTransport::from_base_url(permitted).permits_credentials(),
                "{permitted:?} should permit credentials"
            );
        }
        // Anything that is not https://host is plain, including every malformed spelling: the
        // decision fails closed.
        for refused in [
            "http://nas.lan",
            "HTTP://nas.lan",
            "nas.lan",
            "nas.lan:8443",
            "https:nas.lan",
            "https:/nas.lan",
            "https://",
            "",
            "   ",
            "ws://nas.lan",
            "wss://nas.lan",
            "ftp://nas.lan",
            "httpsx://nas.lan",
            "http://https.example",
        ] {
            assert!(
                !CredentialTransport::from_base_url(refused).permits_credentials(),
                "{refused:?} must not permit credentials"
            );
        }
    }

    #[test]
    fn an_https_base_is_never_blocked_locally() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp()]),
            ClientConfig::new(),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();
        assert_eq!(client.transport.requests.borrow().len(), 1);
    }

    #[test]
    fn set_credential_transport_takes_effect_on_the_next_request() {
        let mut client = plain_client();
        assert!(client.login("a@b.com", "pw").is_err());
        assert!(client.transport.requests.borrow().is_empty());

        client.set_credential_transport(https());
        client.login("a@b.com", "pw").unwrap();
        assert_eq!(client.transport.requests.borrow().len(), 1);

        client.set_credential_transport(CredentialTransport::from_base_url("http://nas.lan"));
        assert!(matches!(
            client.change_password("old", "new-strong-pw"),
            Err(ApiError::HttpsRequired { .. })
        ));
        assert_eq!(client.transport.requests.borrow().len(), 1);
    }

    #[test]
    fn the_guard_matches_every_spelling_of_a_credential_route() {
        for spelling in [
            "/v1/auth/login",
            "/v1/auth/login/",
            "/v1/auth/login//",
            "/V1/Auth/LOGIN",
            "/v1/auth/login?next=/",
            "/v1/auth/login#frag",
            "/v1/auth/login/?a=b#c",
            "v1/auth/login",
            "//v1//auth//login",
            "/v1/./auth/login",
            "/v1/x/../auth/login",
            "/v1/auth/log%69n",
            "/v1/auth%2Flogin",
            " /v1/auth/login ",
            "/v1/auth/register/",
            "/V1/AUTH/REGISTER?invite=x",
            "/v1/me/password/",
            "/v1/ME/Password#",
            "/v1/setup/claim",
            "/V1/Setup/Claim/?x=1",
            "/v1/setup/%63laim",
        ] {
            assert!(is_credential_path(spelling), "{spelling:?} must be guarded");
            let client = plain_client();
            let refused = client.send(
                HttpMethod::Post,
                spelling,
                false,
                Some(serde_json::json!({ "password": "x" })),
            );
            assert!(
                matches!(refused, Err(ApiError::HttpsRequired { .. })),
                "{spelling:?} must be refused on an http:// base"
            );
            assert!(client.transport.requests.borrow().is_empty());
        }
        for other in [
            "/v1/auth/logout",
            "/v1/auth/login-help",
            "/v1/me",
            "/v1/me/passwords",
            "/health",
            "/v1/tls/certificate.pem",
            "/v1/setup/status",
            "/v1/setup/complete",
        ] {
            assert!(
                !is_credential_path(other),
                "{other:?} is not a credential route"
            );
        }
    }

    #[test]
    fn the_server_refusal_mapping_uses_the_same_normalised_match() {
        let details = ErrorDetails {
            code: Some("forbidden".into()),
            message: Some(HTTPS_MESSAGE.into()),
            ..ErrorDetails::default()
        };
        assert!(ApiError::credential_route_refusal("/V1/auth/login/", 403, &details).is_some());
        assert!(ApiError::credential_route_refusal("/v1/me/password#x", 403, &details).is_some());
        // The claim is guarded locally, but its plaintext refusal is a 401: a 403 there keeps
        // its ordinary mapping.
        assert!(ApiError::credential_route_refusal("/v1/setup/claim", 403, &details).is_none());
    }

    // --- one instance, and only one (stories 41/42) ----------------------------------

    /// Every request this client can make names a **relative** path.
    ///
    /// Stories 41 and 42 ask that health and metrics reach the configured instance and nowhere
    /// else. The strongest form of that is not a filter over outgoing hosts — it is that this
    /// crate cannot name a host at all. [`HttpRequest`] has no authority field; [`Client::send`]
    /// takes a path; the injected transport, constructed with one base URL, resolves it. So there
    /// is no code path, and no server response, that can redirect a telemetry post somewhere else:
    /// a `host` in a launch or signaling response reaches the *engine's* WebSocket, never this.
    ///
    /// The sweep covers every method that issues a request. Most fail here — the mock is scripted
    /// with one login and nothing else — and that is deliberate: `execute` records the request
    /// before it answers, so a failing call is still evidence about what was sent, and a method
    /// that only builds a path on the error path is covered too.
    #[test]
    fn every_request_names_a_relative_path_so_only_the_configured_instance_is_reachable() {
        let mut client = Client::new(
            MockTransport::new(vec![login_resp()]),
            ClientConfig::new().with_device_key("device-1"),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();

        // Return values are irrelevant; the recorded paths are the subject.
        let _ = client.me();
        let _ = client.profiles();
        let _ = client.list_apps();
        let _ = client.get_app(APP_ID);
        let _ = client.change_password("old-pw", "new-strong-pw");
        let _ = client.launch(&LaunchRequest {
            app_id: uuid::Uuid::nil(),
            client_type: None,
            mic: None,
            profile_id: None,
            stream: None,
            pyrowave: None,
            transport: None,
        });
        let _ = client.list_sessions(None, None);
        let _ = client.get_session(SESSION_ID);
        let _ = client.mint_signaling(SESSION_ID);
        let _ = client.swap_session(SESSION_ID, uuid::Uuid::nil());
        let _ = client.post_device_capabilities(&DeviceUpsert::default());
        let _ = client.post_session_stats(SESSION_ID, &StatsRequest::native(vec![sample(1, 60.0)]));
        let _ = client.delete_session(SESSION_ID);
        let _ = client.logout();

        let requests = client.transport.requests.borrow();
        assert!(
            requests.len() >= 14,
            "the sweep should have exercised every request-issuing method, saw {}",
            requests.len()
        );
        for request in requests.iter() {
            assert!(
                request.path.starts_with("/v1/"),
                "{} {} is not a relative /v1 path",
                request.method.as_str(),
                request.path
            );
            assert!(
                !request.path.contains("://") && !request.path.starts_with("//"),
                "{} carries an authority; only the transport may name a host",
                request.path
            );
        }

        // The telemetry post specifically, since that is what stories 41/42 are about.
        let stats: Vec<_> = requests
            .iter()
            .filter(|request| request.path.ends_with("/stats"))
            .collect();
        assert_eq!(stats.len(), 1, "the stats post should have been recorded");
        assert_eq!(stats[0].path, format!("/v1/sessions/{SESSION_ID}/stats"));
    }

    /// P06-017: the version gate sits in shared bearer middleware, so it can answer **any**
    /// authenticated request with `426`. Every request builder must therefore send a valid
    /// `MAJOR.MINOR.PATCH` in `X-Quasar-Client-Version`, and every one must map a `426` to the
    /// same typed [`ApiError::ClientTooOld`] carrying both advisory versions.
    #[test]
    fn every_bearer_request_sends_a_semver_header_and_maps_a_426_to_client_too_old() {
        let gate = || {
            ok(
                426,
                serde_json::json!({
                    "error": { "code": "client_too_old", "message": "update required" },
                    "min_client_version": "3.1.0",
                    "latest_client_version": "3.4.2",
                }),
            )
        };
        let mut responses = vec![login_resp()];
        responses.extend((0..32).map(|_| gate()));
        let mut client = Client::new(
            MockTransport::new(responses),
            ClientConfig::new().with_device_key("device-1"),
            https(),
        );
        client.login("a@b.com", "pw").unwrap();

        let launch = LaunchRequest::native(APP_ID.parse().unwrap());
        let batch = StatsRequest::native(vec![sample(1, 60.0)]);
        let results: Vec<(&str, Result<(), ApiError>)> = vec![
            ("me", client.me().map(drop)),
            ("profiles", client.profiles().map(drop)),
            (
                "app_profiles",
                client.app_profiles(uuid::Uuid::nil()).map(drop),
            ),
            ("list_apps", client.list_apps().map(drop)),
            ("get_app", client.get_app(APP_ID).map(drop)),
            ("favourite_app", client.favourite_app(APP_ID)),
            ("unfavourite_app", client.unfavourite_app(APP_ID)),
            ("highlights", client.highlights().map(drop)),
            ("launch", client.launch(&launch).map(drop)),
            ("list_sessions", client.list_sessions(None, None).map(drop)),
            ("get_session", client.get_session(SESSION_ID).map(drop)),
            (
                "mint_signaling",
                client.mint_signaling(SESSION_ID).map(drop),
            ),
            (
                "swap_session",
                client.swap_session(SESSION_ID, uuid::Uuid::nil()).map(drop),
            ),
            (
                "post_device_capabilities",
                client.post_device_capabilities(&DeviceUpsert::default()),
            ),
            (
                "post_session_stats",
                client.post_session_stats(SESSION_ID, &batch),
            ),
            (
                "post_session_trace_clock",
                client.post_session_trace_clock(SESSION_ID, 1.0, 0.5),
            ),
            (
                "post_session_trace_events",
                client.post_session_trace_events(
                    SESSION_ID,
                    &[crate::trace_events::TraceEvent::bench_window(
                        1,
                        serde_json::Map::new(),
                    )],
                ),
            ),
            ("delete_session", client.delete_session(SESSION_ID)),
            (
                "delete_session_returning",
                client.delete_session_returning(SESSION_ID).map(drop),
            ),
            ("logout", client.logout()),
        ];

        let expected = ApiError::ClientTooOld {
            min_client_version: "3.1.0".into(),
            latest_client_version: Some("3.4.2".into()),
        };
        for (name, result) in &results {
            assert_eq!(
                result.as_ref().expect_err(name),
                &expected,
                "{name} must surface a 426 as ClientTooOld"
            );
        }
        let change = client.change_password("old", "new-strong-pw").unwrap_err();
        assert_eq!(change, expected, "change_password must surface a 426");

        let requests = client.transport.requests.borrow();
        // One login, one request per method above (stats is a single chunk), and the password change.
        assert_eq!(requests.len(), 2 + results.len());
        for request in requests.iter().skip(1) {
            let value = header(request, "X-Quasar-Client-Version").unwrap_or_else(|| {
                panic!(
                    "{} {} sent no version header",
                    request.method.as_str(),
                    request.path
                )
            });
            let parts: Vec<&str> = value.split('.').collect();
            assert!(
                parts.len() == 3
                    && parts
                        .iter()
                        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
                "{} {} header {value:?} is not MAJOR.MINOR.PATCH",
                request.method.as_str(),
                request.path
            );
        }
    }

    /// Guard for the sweep above: a new request-issuing `Client` method must be added to it, or
    /// this fails. Scans the non-test source for every `pub fn` that calls `self.send(`.
    #[test]
    fn the_426_sweep_covers_every_request_issuing_client_method() {
        const COVERED: &[&str] = &[
            "login",
            "me",
            "profiles",
            "app_profiles",
            "list_apps",
            "get_app",
            "favourite_app",
            "unfavourite_app",
            "highlights",
            "launch",
            "list_sessions",
            "get_session",
            "mint_signaling",
            "swap_session",
            "post_device_capabilities",
            "post_session_stats",
            "post_session_trace_clock",
            "post_session_trace_events",
            "delete_session",
            "delete_session_returning",
            "logout",
            "change_password",
        ];
        let source = include_str!("mod.rs");
        let production = &source[..source.find("\nmod tests {").expect("tests module")];
        let mut missing = Vec::new();
        for chunk in production.split("    pub fn ").skip(1) {
            let name = chunk.split('(').next().unwrap();
            // A chunk runs to the next `pub fn`, so it holds exactly this method's body.
            if chunk.contains("self.send(") && !COVERED.contains(&name) {
                missing.push(name.to_string());
            }
        }
        assert!(
            missing.is_empty(),
            "request-issuing Client methods missing from the 426/header sweep: {missing:?}"
        );
    }

    /// There is no unauthenticated telemetry path.
    ///
    /// The companion half of the same guarantee: a client with no token cannot post stats at all,
    /// so telemetry cannot escape before a server has been chosen and signed in to. It fails at
    /// the auth check, *before* a request is built — nothing is sent anywhere.
    #[test]
    fn telemetry_cannot_be_posted_before_there_is_a_server_to_post_it_to() {
        let client = Client::new(MockTransport::new(Vec::new()), ClientConfig::new(), https());
        let failure = client
            .post_session_stats(SESSION_ID, &StatsRequest::native(vec![sample(1, 60.0)]))
            .expect_err("telemetry with no token must be refused");
        assert!(matches!(failure, ApiError::NotAuthenticated));
        assert!(
            client.transport.requests.borrow().is_empty(),
            "a refused telemetry post must not reach the transport at all"
        );
    }

    // --- stats (post_session_stats) --------------------------------------------------

    fn sample(ts: i64, fps: f64) -> StatsRequestSamplesItem {
        StatsRequestSamplesItem {
            ts_unix_ms: ts,
            metrics: BrowserMetrics {
                present_fps: Some(fps),
                glass_to_glass_ms: Some(71.0),
                ..Default::default()
            },
            client_health: None,
            client_health_reason: None,
            codec_mime_type: None,
            device_key: None,
        }
    }

    #[test]
    fn post_session_stats_sends_native_batch_and_accepts_202() {
        let mock = MockTransport::new(vec![login_resp(), ok(202, Value::Null)]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let batch = StatsRequest::native(vec![sample(1, 59.6), sample(2, 59.8)]);
        client.post_session_stats(SESSION_ID, &batch).unwrap();

        let req = client.transport.last();
        assert_eq!(req.path, format!("/v1/sessions/{SESSION_ID}/stats"));
        assert_eq!(req.method, HttpMethod::Post);
        let body = req.body.unwrap();
        assert_eq!(body["client"], "native");
        assert_eq!(body["samples"].as_array().unwrap().len(), 2);
        // Unmeasured metrics are omitted, not sent as a number.
        assert!(body["samples"][0]["metrics"].get("decode_ms").is_none());
        assert_eq!(body["samples"][0]["metrics"]["present_fps"], 59.6);
        assert_eq!(body["samples"][0]["metrics"]["glass_to_glass_ms"], 71.0);
    }

    #[test]
    fn post_session_stats_chunks_over_the_64_sample_cap() {
        // 150 samples => ceil(150/64) = 3 requests, each <= 64.
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(202, Value::Null),
            ok(202, Value::Null),
            ok(202, Value::Null),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();

        let samples: Vec<_> = (0..150).map(|i| sample(i, 60.0)).collect();
        client
            .post_session_stats(SESSION_ID, &StatsRequest::native(samples))
            .unwrap();

        let reqs = client.transport.requests.borrow();
        let stats_reqs: Vec<_> = reqs.iter().filter(|r| r.path.ends_with("/stats")).collect();
        assert_eq!(stats_reqs.len(), 3);
        for r in &stats_reqs {
            let n = r.body.as_ref().unwrap()["samples"]
                .as_array()
                .unwrap()
                .len();
            assert!(
                n <= MAX_STATS_SAMPLES_PER_REQUEST,
                "chunk of {n} exceeds cap"
            );
        }
        assert_eq!(
            stats_reqs
                .iter()
                .map(|r| r.body.as_ref().unwrap()["samples"]
                    .as_array()
                    .unwrap()
                    .len())
                .sum::<usize>(),
            150
        );
    }

    #[test]
    fn post_session_trace_clock_sends_the_two_values_and_accepts_202() {
        let mock = MockTransport::new(vec![login_resp(), ok(202, Value::Null)]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        client
            .post_session_trace_clock(SESSION_ID, -3.2, 1.8)
            .unwrap();
        let req = client.transport.last();
        assert_eq!(req.path, format!("/v1/sessions/{SESSION_ID}/trace/clock"));
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(
            req.body.unwrap(),
            serde_json::json!({ "client_offset_ms": -3.2, "uncertainty_ms": 1.8 })
        );
    }

    #[test]
    fn post_session_trace_events_sends_native_batches_and_accepts_202() {
        use crate::trace_events::TraceEvent;
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(202, Value::Null),
            ok(202, Value::Null),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        client.post_session_trace_events(SESSION_ID, &[]).unwrap();
        let events: Vec<TraceEvent> = (0..70)
            .map(|i| {
                TraceEvent::bench_window(
                    i,
                    serde_json::json!({"n": i}).as_object().unwrap().clone(),
                )
            })
            .collect();
        client
            .post_session_trace_events(SESSION_ID, &events)
            .unwrap();
        let requests = client.transport.requests.borrow();
        let posts: Vec<_> = requests
            .iter()
            .filter(|r| r.path == format!("/v1/sessions/{SESSION_ID}/trace/events"))
            .collect();
        assert_eq!(
            posts.len(),
            2,
            "70 events are two requests, an empty batch none"
        );
        let body = posts[0].body.as_ref().unwrap();
        assert_eq!(body["client"], "native");
        assert_eq!(body["events"].as_array().unwrap().len(), 64);
        assert_eq!(body["events"][0]["type"], "bench.window");
    }

    #[test]
    fn post_session_trace_clock_refuses_non_finite_values_without_a_request() {
        let mock = MockTransport::new(vec![login_resp()]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        for (offset, uncertainty) in [(f64::NAN, 1.0), (1.0, f64::INFINITY), (1.0, -0.5)] {
            assert!(client
                .post_session_trace_clock(SESSION_ID, offset, uncertainty)
                .is_err());
        }
        assert!(!client
            .transport
            .requests
            .borrow()
            .iter()
            .any(|r| r.path.ends_with("/trace/clock")));
    }

    #[test]
    fn a_failing_chunk_does_not_cost_the_later_chunks_their_delivery() {
        // 130 samples = 3 chunks. The first is refused with a 500; the others must still go, and
        // the first error is what comes back.
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(500, Value::Null),
            ok(202, Value::Null),
            ok(202, Value::Null),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        let samples: Vec<_> = (0..130).map(|i| sample(i, 60.0)).collect();
        let result = client.post_session_stats(SESSION_ID, &StatsRequest::native(samples));
        assert!(result.is_err());
        let posted = client
            .transport
            .requests
            .borrow()
            .iter()
            .filter(|r| r.path.ends_with("/stats"))
            .count();
        assert_eq!(posted, 3);
    }

    #[test]
    fn a_session_the_server_forgot_stops_the_stats_loop() {
        let mock = MockTransport::new(vec![
            login_resp(),
            ok(404, Value::Null),
            ok(202, Value::Null),
        ]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        let samples: Vec<_> = (0..130).map(|i| sample(i, 60.0)).collect();
        let result = client.post_session_stats(SESSION_ID, &StatsRequest::native(samples));
        assert!(matches!(result, Err(ApiError::NotFound)));
        let posted = client
            .transport
            .requests
            .borrow()
            .iter()
            .filter(|r| r.path.ends_with("/stats"))
            .count();
        assert_eq!(posted, 1, "every later chunk would meet the same 404");
    }

    #[test]
    fn dropped_stats_samples_are_counted_for_the_caller() {
        let mock = MockTransport::new(vec![login_resp(), ok(202, Value::Null)]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        let mut huge = sample(1, 60.0);
        huge.client_health_reason = Some("x".repeat(40_000));
        let batch = StatsRequest::native(vec![huge, sample(2, 60.0)]);
        client.post_session_stats(SESSION_ID, &batch).unwrap();
        assert_eq!(client.stats_samples_dropped(), 1);
    }

    #[test]
    fn post_session_stats_empty_batch_is_a_noop() {
        let mock = MockTransport::new(vec![login_resp()]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        client
            .post_session_stats(SESSION_ID, &StatsRequest::native(vec![]))
            .unwrap();
        // Only the login request was made; no stats POST.
        assert!(!client
            .transport
            .requests
            .borrow()
            .iter()
            .any(|r| r.path.ends_with("/stats")));
    }

    #[test]
    fn post_session_stats_rate_limited_surfaces_for_backoff() {
        let mock = MockTransport::new(vec![login_resp(), err(429, "rate_limited")]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        let e = client
            .post_session_stats(SESSION_ID, &StatsRequest::native(vec![sample(1, 60.0)]))
            .unwrap_err();
        assert!(matches!(e, ApiError::RateLimited { .. }));
    }

    #[test]
    fn post_session_stats_5xx_surfaces_as_a_retryable_server_error() {
        // Issue #50: the shape a struggling stats endpoint actually returns, distinct from the
        // 429 case above -- `player::map_api_error` turns this into `ControlFailure::Other {
        // retryable: true, .. }`, which is exactly what `Player::flush_health` treats as
        // best-effort (dropped, backed off, never surfaced as a Player problem). That Player-side
        // behavior is proved in core/tests/player_policy.rs
        // (`a_failed_stats_post_never_becomes_a_player_problem_and_is_not_retried_immediately`);
        // this test proves the wire shape that feeds it.
        let mock = MockTransport::new(vec![login_resp(), err(503, "service_unavailable")]);
        let mut client = Client::new(mock, ClientConfig::new(), https());
        client.login("a@b.com", "pw").unwrap();
        let e = client
            .post_session_stats(SESSION_ID, &StatsRequest::native(vec![sample(1, 60.0)]))
            .unwrap_err();
        assert!(
            matches!(e, ApiError::Server { .. }),
            "expected a Server error for a 503, got {e:?}"
        );
    }
}
