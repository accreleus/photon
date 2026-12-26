//! Typed errors for the control-plane client, mirroring `control-api.md`'s uniform error body
//! and status/code conventions.

use serde_json::Value;
use uuid::Uuid;

use super::exchange::{Sent, Unanswered};
use crate::failure_cause::{RequestCause, TransportCause};

/// The launch-specific admission-control rejections (`control-api.md` §Admission control). Kept
/// as their own enum so callers can branch on the exact condition and on retryability.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    /// `409 session_quota_exceeded` — the caller is at their per-user concurrent-session limit.
    /// Retryable once one of their sessions ends.
    #[error("session quota exceeded")]
    SessionQuotaExceeded,
    /// `503 no_host_available` — no online host/GPU can serve the request ("fleet down/empty").
    /// Retryable when a host comes online.
    #[error("no host available")]
    NoHostAvailable,
    /// `503 capacity_exhausted` — a matching GPU is online but full right now ("up but full").
    /// Retryable once an active session ends and frees its reservation.
    #[error("capacity exhausted")]
    CapacityExhausted,
    /// `503 host_not_ready` — a host that could otherwise serve the request is online, and the
    /// only reason none qualified is a failing evidence-based readiness check (amendment 11,
    /// #260). Listed retryable in `control-api.md`: the check can pass on the next attempt, even
    /// though the real remedy is the host admin's (#271).
    #[error("host not ready")]
    HostNotReady,
}

impl LaunchError {
    /// `true` for the rejections the contract marks retryable.
    pub fn is_retryable(&self) -> bool {
        // All four launch rejections are retryable per `control-api.md`. A `reason` on
        // `no_host_available` can still make one non-retryable; that is policy's call
        // (`launch_outcome`), because the reason lives beside the code, not in it.
        matches!(
            self,
            LaunchError::SessionQuotaExceeded
                | LaunchError::NoHostAvailable
                | LaunchError::CapacityExhausted
                | LaunchError::HostNotReady
        )
    }

    /// Map a launch response's status + `error.code` to a [`LaunchError`], or `None` when the
    /// response is not one of the admission-control rejections (success, or a generic error the
    /// [`ApiError`] mapping handles instead). The `error.code` is authoritative — both
    /// 503 codes share a status, so they are distinguished by code, not by status alone.
    ///
    /// A 503 (or 409) with no recognized code returns `None` on purpose: a bare gateway/infra
    /// 503 must **not** be laundered into the specific, retryable `NoHostAvailable` admission
    /// condition (quasar-client#9). It falls through to [`ApiError::Server`], which
    /// preserves the raw status and any code so the caller can tell "fleet empty" apart from
    /// "reverse proxy shrugged".
    pub fn from_response(status: u16, code: &Option<String>) -> Option<LaunchError> {
        match (status, code.as_deref()) {
            (409, Some("session_quota_exceeded")) => Some(LaunchError::SessionQuotaExceeded),
            (503, Some("no_host_available")) => Some(LaunchError::NoHostAvailable),
            (503, Some("capacity_exhausted")) => Some(LaunchError::CapacityExhausted),
            (503, Some("host_not_ready")) => Some(LaunchError::HostNotReady),
            _ => None,
        }
    }
}

/// Placeholder `min_client_version` for a `426` whose body omits the floor. It keeps the display
/// message readable; it is not a version, so the player maps it to `None` before it reaches a
/// typed field. Making the variant field an `Option` would ripple through every `ClientTooOld`
/// constructor and match for no behavioural gain.
pub const MIN_VERSION_UNKNOWN: &str = "a newer version";

/// The parts of an error response the client keeps: the uniform `{ "error": { … } }` envelope
/// (`openapi.yaml` `Error`), the `426` advisory siblings, and the `Retry-After` header.
///
/// This exists because the previous mapping threw away exactly the fields that make an error
/// actionable — `session_id` on `409 home_in_use` is the only handle the server offers on
/// "go to / take over your running session" (POL-20), and `min_client_version` is a gated
/// client's only chance to learn what to upgrade to (POL-08).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorDetails {
    /// `error.code` (an open string — new codes are additive).
    pub code: Option<String>,
    /// `error.message`.
    pub message: Option<String>,
    /// `error.reason` (amendments 40, 53, 56, 59) — a machine-readable cause beside the code, on
    /// `503 no_host_available`, `503 capacity_exhausted` and `409 home_in_use`. An open string:
    /// a value this build does not know is read as absent by every consumer.
    pub reason: Option<String>,
    /// `error.session_id` — present on `409 home_in_use` when the conflicting live session is
    /// known.
    pub session_id: Option<Uuid>,
    /// Top-level `min_client_version` (always present on a `426`).
    pub min_client_version: Option<String>,
    /// Top-level `latest_client_version` (present only when the operator configured an advisory).
    pub latest_client_version: Option<String>,
    /// The `Retry-After` header in whole seconds, when the server sent one.
    pub retry_after_secs: Option<u64>,
}

impl ErrorDetails {
    /// Parse the fields this client cares about out of an error body. A body that is absent or
    /// not the uniform shape yields an all-`None` value rather than an error: the status is
    /// authoritative and a malformed body must not mask it.
    pub fn from_body(body: Option<&Value>) -> ErrorDetails {
        let Some(body) = body else {
            return ErrorDetails::default();
        };
        let error = body.get("error");
        ErrorDetails {
            code: string_at(error, "code"),
            message: string_at(error, "message"),
            reason: string_at(error, "reason"),
            session_id: error
                .and_then(|e| e.get("session_id"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok()),
            min_client_version: string_at(Some(body), "min_client_version"),
            latest_client_version: string_at(Some(body), "latest_client_version"),
            retry_after_secs: None,
        }
    }

    /// Attach the parsed `Retry-After` header value.
    pub fn with_retry_after(mut self, retry_after_secs: Option<u64>) -> ErrorDetails {
        self.retry_after_secs = retry_after_secs;
        self
    }
}

fn string_at(value: Option<&Value>, field: &str) -> Option<String> {
    value?.get(field)?.as_str().map(str::to_string)
}

/// A request that brought back no answer, or only part of one: the transport's own words, and the
/// cause as a value.
///
/// The two are apart because they go to different places. The words may name the server or its
/// certificate, and are for the person at the screen. The cause cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError {
    /// The transport's own words.
    pub message: String,
    pub cause: RequestCause,
}

impl TransportError {
    /// No status line came back.
    pub fn no_answer(
        sent: Sent,
        cause: impl Into<TransportCause>,
        message: impl Into<String>,
    ) -> TransportError {
        TransportError {
            message: message.into(),
            cause: RequestCause::NoAnswer {
                sent,
                cause: cause.into(),
            },
        }
    }

    /// The server answered with `status`, and the body did not arrive.
    pub fn body_lost(status: u16, message: impl Into<String>) -> TransportError {
        TransportError {
            message: message.into(),
            cause: RequestCause::body_lost(status),
        }
    }

    /// For a test double: words with no cause are read as a server that cannot be reached, and
    /// claim nothing about whether the request was sent. A transport that talks to a network
    /// knows more and must say it.
    pub fn words_only(message: impl Into<String>) -> TransportError {
        TransportError::no_answer(Sent::Maybe, TransportCause::Unreachable, message)
    }
}

/// The words alone, as every screen and log line had them.
impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<Unanswered> for TransportError {
    fn from(silent: Unanswered) -> Self {
        TransportError::no_answer(silent.sent, silent.cause, silent.message)
    }
}

/// Every error the control-plane client can surface.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    /// A method needing auth was called before [`super::Client::login`] succeeded.
    #[error("not authenticated (call login first)")]
    NotAuthenticated,
    /// `401` — missing/invalid/expired/revoked token, or bad credentials.
    #[error("unauthorized")]
    Unauthorized,
    /// `403` — authenticated but not permitted (e.g. non-owner session read).
    #[error("forbidden")]
    Forbidden,
    /// `403 forbidden` on a credential route (`POST /v1/auth/login`, `/v1/auth/register`,
    /// `/v1/me/password`): the request did not arrive over TLS (amendment 50). Not bad
    /// credentials and not a revoked session; the person must reach the server over HTTPS. The
    /// `message` is the server's own, written for the person at the form. It arrived over plain
    /// HTTP and is **unauthenticated**: shells must render it as plain text, with no link
    /// detection. It can also be [`PLAINTEXT_CREDENTIALS_REFUSED`] when the core refused locally.
    #[error("{message}")]
    HttpsRequired {
        /// The server's `error.message`, or a fixed fallback when the body carried none.
        message: String,
    },
    /// `404` — no such resource (or a terminal/hidden one).
    #[error("not found")]
    NotFound,
    /// `400 validation_failed` — malformed request.
    #[error("validation failed: {0}")]
    Validation(String),
    /// `429 rate_limited`, carrying the server's `Retry-After` when it sent one.
    #[error("rate limited")]
    RateLimited {
        /// `Retry-After` in whole seconds.
        retry_after_secs: Option<u64>,
    },
    /// `409 conflict` (other than the launch-specific ones below), carrying the whole error
    /// object — `home_in_use` names the conflicting session in `session_id` (POL-20).
    #[error("conflict: {}", .details.code.as_deref().unwrap_or("conflict"))]
    Conflict {
        /// The parsed error body. Boxed to keep `ApiError` small enough to sit in a `Result` on
        /// every client method without bloating the success path.
        details: Box<ErrorDetails>,
    },
    /// `426 client_too_old` — the presented client version is below the operator floor. Emitted
    /// both by `POST /v1/auth/login` (body `client_version`) and by the shared auth middleware on
    /// any bearer endpoint (header `X-Quasar-Client-Version`), with a byte-identical body.
    #[error(
        "client too old: this build is {}, the server requires {min_client_version} or newer",
        crate::CLIENT_BUILD_VERSION
    )]
    ClientTooOld {
        /// The operator-configured floor. Always present on a real `426`.
        min_client_version: String,
        /// The operator's latest-version advisory, when configured.
        latest_client_version: Option<String>,
    },
    /// A launch admission-control rejection (see [`LaunchError`]).
    #[error("{error}")]
    Launch {
        /// Which admission-control condition fired.
        error: LaunchError,
        /// `Retry-After` in whole seconds — the server's own backoff hint on `503`.
        retry_after_secs: Option<u64>,
        /// `error.reason`, when the server named one (e.g. `home_host_unavailable`,
        /// `compat_tool_missing`, `steam_restarting`).
        reason: Option<String>,
        /// `error.message`, kept so the shell can show the server's own words.
        message: Option<String>,
    },
    /// Any other non-success status, carrying the raw status and the parsed error body.
    #[error("server error {status}{}", .details.code.as_ref().map(|c| format!(" ({c})")).unwrap_or_default())]
    Server {
        /// The HTTP status code.
        status: u16,
        /// The parsed error body plus any `Retry-After`. Boxed for the same reason as
        /// [`ApiError::Conflict`].
        details: Box<ErrorDetails>,
    },
    /// A transport-level failure (DNS, connect, TLS, timeout) reported by the [`super::HttpTransport`].
    #[error("transport error: {0}")]
    Transport(TransportError),
    /// The response body could not be decoded as the expected JSON shape.
    #[error("decode error: {0}")]
    Decode(String),
    /// `401 invalid_credentials` on `POST /v1/me/password`: the current password is wrong. Kept
    /// apart from [`ApiError::Unauthorized`] (`401 unauthorized`, a dead token) because the
    /// session is still good and only the form should say so (P06-097).
    #[error("the current password is not correct")]
    InvalidCredentials,
}

/// Shown when a plaintext refusal arrives without a usable `error.message`.
pub const HTTPS_REQUIRED_FALLBACK: &str =
    "This server accepts sign-in, registration and password changes only over HTTPS.";

/// Returned locally, before any request is built, when a credential route is attempted over a
/// base URL that is not `https://`. There is no exception: a LAN acknowledgement does not lift it
/// (ACC-128).
pub const PLAINTEXT_CREDENTIALS_REFUSED: &str =
    "Not sent: this server address uses plain HTTP, and sign-in, registration and password \
     changes are only sent over HTTPS. Use an https:// address.";

/// The first-run claim (`control-api.md` amendment 33): it carries the setup token and the
/// founding admin's password (`SetupClaimRequest`), and is served over TLS only. Its plaintext
/// refusal is a `401`, not amendment 50's `403 forbidden`.
pub const SETUP_CLAIM_PATH: &str = "/v1/setup/claim";

/// Every route that carries a password, and so is refused locally on a non-`https://` base:
/// the three amendment 50 serves over TLS only (`control-api.md` §Auth, "Transport") plus the
/// amendment 33 first-run claim.
pub const CREDENTIAL_PATHS: [&str; 4] = [
    "/v1/auth/login",
    "/v1/auth/register",
    "/v1/me/password",
    SETUP_CLAIM_PATH,
];

/// Whether `path` names one of [`CREDENTIAL_PATHS`], however it is spelled.
///
/// The comparison is made on a normalised form, so a spelling a server router would still send
/// to the credential handler cannot slip past the guard: surrounding whitespace, the query and
/// the fragment are dropped, percent-escapes are decoded once, empty and `.` segments are removed
/// and `..` is resolved (so repeated, leading and trailing `/` do not matter), and the result is
/// compared ASCII case-insensitively.
pub fn is_credential_path(path: &str) -> bool {
    let normalized = normalize_route(path);
    CREDENTIAL_PATHS.iter().any(|route| *route == normalized)
}

fn normalize_route(path: &str) -> String {
    let path = path.trim();
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let decoded = percent_decode(&path[..end]);
    let mut segments: Vec<&str> = Vec::new();
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    format!("/{}", segments.join("/")).to_ascii_lowercase()
}

/// Decode `%XX` escapes once, as a server's router does before matching. A `%` not followed by
/// two hex digits is kept as it is.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl ApiError {
    /// Amendment 50: a `403 forbidden` on a credential route means "plain HTTP", not "bad
    /// credentials". Returns `None` for any other route, status or code, so a `403
    /// registration_closed` (and every non-credential `403`) keeps its ordinary mapping.
    pub fn credential_route_refusal(
        path: &str,
        status: u16,
        details: &ErrorDetails,
    ) -> Option<ApiError> {
        // The claim refuses plaintext with a `401`, so a `403` there is never this refusal.
        if status != 403 || !is_credential_path(path) || normalize_route(path) == SETUP_CLAIM_PATH {
            return None;
        }
        // The protocol always sends `forbidden` for the transport refusal. A 403 with another
        // code (register's `registration_closed`) or none at all is a proxy, WAF or captive
        // portal, possibly over HTTPS, and must not be reported as "use HTTPS".
        if details.code.as_deref() != Some("forbidden") {
            return None;
        }
        Some(ApiError::HttpsRequired {
            message: details
                .message
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| HTTPS_REQUIRED_FALLBACK.to_string()),
        })
    }

    /// Map a non-success status + parsed error details to the right variant.
    pub fn from_status(status: u16, details: ErrorDetails) -> ApiError {
        match status {
            401 => ApiError::Unauthorized,
            403 => ApiError::Forbidden,
            404 => ApiError::NotFound,
            400 => ApiError::Validation(
                details
                    .message
                    .unwrap_or_else(|| "validation failed".into()),
            ),
            426 => ApiError::ClientTooOld {
                // The contract makes `min_client_version` required on a 426; a server that omits
                // it still produces a usable error rather than a decode failure.
                min_client_version: details
                    .min_client_version
                    .unwrap_or_else(|| MIN_VERSION_UNKNOWN.into()),
                latest_client_version: details.latest_client_version,
            },
            429 => ApiError::RateLimited {
                retry_after_secs: details.retry_after_secs,
            },
            409 => ApiError::Conflict {
                details: Box::new(details),
            },
            _ => ApiError::Server {
                status,
                details: Box::new(details),
            },
        }
    }

    /// Whether this answer to `GET /v1/sessions/{id}` says nothing about the session (ADR-0007
    /// C5): not that it is gone, not that this account may not see it, and nothing about the
    /// token or this build. An unreadable body is one, and so is any other status.
    pub fn says_nothing_about_a_session(&self) -> bool {
        !matches!(
            self,
            ApiError::NotAuthenticated
                | ApiError::Unauthorized
                | ApiError::InvalidCredentials
                | ApiError::Forbidden
                | ApiError::HttpsRequired { .. }
                | ApiError::NotFound
                | ApiError::ClientTooOld { .. }
        )
    }

    /// Why the request failed, with nothing of any text: not the transport's, not the server's.
    pub fn cause(&self) -> RequestCause {
        match self {
            ApiError::NotAuthenticated => RequestCause::NotSignedIn,
            // The one refusal of this kind that is this client's own, before any request.
            ApiError::HttpsRequired { message } if message == PLAINTEXT_CREDENTIALS_REFUSED => {
                RequestCause::PlainHttp
            }
            ApiError::Transport(error) => error.cause,
            ApiError::Decode(_) => RequestCause::Unreadable,
            ApiError::Validation(_) => RequestCause::Status(400),
            ApiError::Unauthorized | ApiError::InvalidCredentials => RequestCause::Status(401),
            ApiError::Forbidden | ApiError::HttpsRequired { .. } => RequestCause::Status(403),
            ApiError::NotFound => RequestCause::Status(404),
            ApiError::Conflict { .. }
            | ApiError::Launch {
                error: LaunchError::SessionQuotaExceeded,
                ..
            } => RequestCause::Status(409),
            ApiError::ClientTooOld { .. } => RequestCause::Status(426),
            ApiError::RateLimited { .. } => RequestCause::Status(429),
            ApiError::Launch { .. } => RequestCause::Status(503),
            ApiError::Server { status, .. } => RequestCause::answered(*status),
        }
    }

    /// The server's `Retry-After` hint, when this error carried one.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            ApiError::RateLimited { retry_after_secs }
            | ApiError::Launch {
                retry_after_secs, ..
            } => *retry_after_secs,
            ApiError::Conflict { details } | ApiError::Server { details, .. } => {
                details.retry_after_secs
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(c: &str) -> Option<String> {
        Some(c.to_string())
    }

    fn details(code: &str) -> ErrorDetails {
        ErrorDetails {
            code: Some(code.to_string()),
            ..ErrorDetails::default()
        }
    }

    /// Every error has the cause a record may hold and the words a screen shows, and the player's
    /// own failure keeps both: the refusals that have a kind of their own by their status.
    #[test]
    fn an_error_keeps_its_cause_and_its_words_into_the_player() {
        use crate::failure_cause::CertificateReason;
        use crate::player::ControlFailure;

        let refused = TransportCause::Certificate(CertificateReason::PinMismatch);
        let no_answer = |sent, cause| RequestCause::NoAnswer { sent, cause };
        let transport =
            |sent, cause| ApiError::Transport(TransportError::no_answer(sent, cause, "the words"));
        let words = "transport error: the words";
        let server = |status| ApiError::from_status(status, details("a_code"));
        for (error, cause, says) in [
            (
                transport(Sent::No, refused),
                no_answer(Sent::No, refused),
                words,
            ),
            (
                transport(Sent::Maybe, TransportCause::Timeout),
                no_answer(Sent::Maybe, TransportCause::Timeout),
                words,
            ),
            (
                ApiError::Transport(TransportError::words_only("the words")),
                no_answer(Sent::Maybe, TransportCause::Unreachable),
                words,
            ),
            (
                ApiError::Transport(TransportError::body_lost(502, "the words")),
                RequestCause::BodyLost(502),
                words,
            ),
            (
                ApiError::Decode("the words".into()),
                RequestCause::Unreadable,
                "decode error: the words",
            ),
            (
                server(400),
                RequestCause::Status(400),
                "validation failed: validation failed",
            ),
            (server(403), RequestCause::Status(403), "forbidden"),
            (server(404), RequestCause::Status(404), "not found"),
            (server(409), RequestCause::Status(409), "conflict: a_code"),
            (server(429), RequestCause::Status(429), "rate limited"),
            (
                server(500),
                RequestCause::Status(500),
                "server error 500 (a_code)",
            ),
            // A browser's word for no status line.
            (
                server(0),
                no_answer(Sent::Maybe, TransportCause::Unreachable),
                "server error 0 (a_code)",
            ),
        ] {
            assert_eq!(error.cause(), cause, "{error:?}");
            assert_eq!(error.to_string(), says, "{error:?}");
            let failure = ControlFailure::from(error.clone());
            assert_eq!(failure.cause(), cause, "{error:?}");
            if !matches!(error, ApiError::NotFound) {
                assert_eq!(failure.to_string(), says, "{error:?}");
            }
            // The mint's own reading of an answer keeps its cause too.
            let mint = ControlFailure::from_signaling_mint(error.clone());
            assert_eq!(mint.cause(), cause, "{error:?}");
        }
        for (error, cause) in [
            (ApiError::NotAuthenticated, RequestCause::NotSignedIn),
            (ApiError::Unauthorized, RequestCause::Status(401)),
            (ApiError::InvalidCredentials, RequestCause::Status(401)),
            (server(426), RequestCause::Status(426)),
            (
                ApiError::Launch {
                    error: LaunchError::SessionQuotaExceeded,
                    retry_after_secs: None,
                    reason: None,
                    message: None,
                },
                RequestCause::Status(409),
            ),
            (
                ApiError::Launch {
                    error: LaunchError::HostNotReady,
                    retry_after_secs: None,
                    reason: None,
                    message: None,
                },
                RequestCause::Status(503),
            ),
        ] {
            assert_eq!(error.cause(), cause, "{error:?}");
        }
        // The refusal of a password over plain HTTP: this client's own, or the server's.
        for (message, cause) in [
            (PLAINTEXT_CREDENTIALS_REFUSED, RequestCause::PlainHttp),
            (HTTPS_REQUIRED_FALLBACK, RequestCause::Status(403)),
        ] {
            let error = ApiError::HttpsRequired {
                message: message.into(),
            };
            assert_eq!(error.cause(), cause);
            assert_eq!(ControlFailure::from(error).cause(), cause);
        }
    }

    #[test]
    fn coded_admission_rejections_map_to_launch_errors() {
        assert_eq!(
            LaunchError::from_response(409, &code("session_quota_exceeded")),
            Some(LaunchError::SessionQuotaExceeded)
        );
        assert_eq!(
            LaunchError::from_response(503, &code("no_host_available")),
            Some(LaunchError::NoHostAvailable)
        );
        assert_eq!(
            LaunchError::from_response(503, &code("capacity_exhausted")),
            Some(LaunchError::CapacityExhausted)
        );
    }

    #[test]
    fn bare_503_is_not_masked_as_no_host_available() {
        // quasar-client#9: a coded-less 503 (gateway/infra) must fall through to the generic
        // ApiError::Server mapping, NOT be laundered into the specific retryable NoHostAvailable.
        assert_eq!(LaunchError::from_response(503, &None), None);
        assert_eq!(
            ApiError::from_status(503, ErrorDetails::default()),
            ApiError::Server {
                status: 503,
                details: Box::new(ErrorDetails::default()),
            }
        );
    }

    #[test]
    fn unrecognized_codes_fall_through() {
        assert_eq!(LaunchError::from_response(409, &None), None);
        assert_eq!(
            LaunchError::from_response(503, &code("something_new")),
            None
        );
        assert_eq!(LaunchError::from_response(200, &None), None);
    }

    #[test]
    fn home_in_use_conflict_keeps_the_conflicting_session_id() {
        // POL-20: `session_id` is the only affordance the server offers for "go to your running
        // session"; collapsing 409 to a bare code threw it away.
        let session_id = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        let body = serde_json::json!({
            "error": {
                "code": "home_in_use",
                "message": "your home is already running an app",
                "session_id": session_id,
            }
        });
        let parsed = ErrorDetails::from_body(Some(&body));
        assert_eq!(parsed.session_id, Some(session_id));

        match ApiError::from_status(409, parsed) {
            ApiError::Conflict { details } => {
                assert_eq!(details.code.as_deref(), Some("home_in_use"));
                assert_eq!(details.session_id, Some(session_id));
                assert_eq!(
                    details.message.as_deref(),
                    Some("your home is already running an app")
                );
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn conflict_without_a_session_id_stays_usable() {
        let body =
            serde_json::json!({ "error": { "code": "profile_ineligible", "message": "no" } });
        match ApiError::from_status(409, ErrorDetails::from_body(Some(&body))) {
            ApiError::Conflict { details } => {
                assert_eq!(details.code.as_deref(), Some("profile_ineligible"));
                assert_eq!(details.session_id, None);
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn client_too_old_carries_the_server_supplied_floor() {
        // POL-08: a 426 used to surface as `server error 426`, discarding both advisory fields.
        let body = serde_json::json!({
            "error": { "code": "client_too_old", "message": "update required" },
            "min_client_version": "2.4.0",
            "latest_client_version": "2.9.1",
        });
        assert_eq!(
            ApiError::from_status(426, ErrorDetails::from_body(Some(&body))),
            ApiError::ClientTooOld {
                min_client_version: "2.4.0".into(),
                latest_client_version: Some("2.9.1".into()),
            }
        );
    }

    #[test]
    fn client_too_old_without_a_latest_advisory_still_reports_the_floor() {
        let body = serde_json::json!({
            "error": { "code": "client_too_old", "message": "update required" },
            "min_client_version": "2.4.0",
        });
        assert_eq!(
            ApiError::from_status(426, ErrorDetails::from_body(Some(&body))),
            ApiError::ClientTooOld {
                min_client_version: "2.4.0".into(),
                latest_client_version: None,
            }
        );
    }

    #[test]
    fn retry_after_survives_onto_the_typed_error() {
        // POL-19: without this the client has no server-directed backoff at all.
        let rate_limited = ApiError::from_status(
            429,
            ErrorDetails::from_body(Some(
                &serde_json::json!({ "error": { "code": "rate_limited", "message": "slow down" } }),
            ))
            .with_retry_after(Some(30)),
        );
        assert_eq!(
            rate_limited,
            ApiError::RateLimited {
                retry_after_secs: Some(30)
            }
        );
        assert_eq!(rate_limited.retry_after_secs(), Some(30));

        let unavailable =
            ApiError::from_status(503, ErrorDetails::default().with_retry_after(Some(5)));
        assert_eq!(unavailable.retry_after_secs(), Some(5));
    }

    #[test]
    fn a_malformed_error_body_does_not_mask_the_status() {
        let body = serde_json::json!(["not", "an", "envelope"]);
        assert_eq!(
            ErrorDetails::from_body(Some(&body)),
            ErrorDetails::default()
        );
        assert_eq!(ErrorDetails::from_body(None), ErrorDetails::default());
        assert!(matches!(
            ApiError::from_status(500, ErrorDetails::from_body(Some(&body))),
            ApiError::Server { status: 500, .. }
        ));
    }

    #[test]
    fn conflict_display_names_the_code() {
        assert_eq!(
            ApiError::Conflict {
                details: Box::new(details("home_in_use"))
            }
            .to_string(),
            "conflict: home_in_use"
        );
    }
}
