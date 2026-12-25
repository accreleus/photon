//! The control-plane HTTP transport, and the certificate review a server is added with
//! (`http-client` feature).
//!
//! Ported from `shells/linux/src/transport.rs` and the client-building half of
//! `shells/linux/src/tls.rs`, so the next Rust shell links this instead of writing a third copy.
//! Every decision here is one the core already owned; this module only applies them to a real
//! HTTP client:
//!
//! - **Which address.** [`ControlTransport::new`] accepts only what
//!   [`server_url::connect_candidates`] yields: a bare `scheme://host[:port]`, `https` unless the
//!   server carries the player's LAN acknowledgement, never a path, credentials, query or fragment.
//! - **Which certificate.** The TLS configuration is [`tls_pin::client_config`], the same function
//!   the engine's signaling socket is built from, so the control plane and signaling agree about
//!   what "trusted" means (#102): public roots, or the player's pin.
//! - **Which redirects.** Same origin and `https` only ([`server_url::is_allowed_redirect`]), at
//!   most [`server_url::MAX_REDIRECTS`] hops. A refused redirect is handed back as the `3xx`
//!   response, never followed: a `307`/`308` replays the body, which on sign-in is the password.
//! - **Credentials.** Not decided here. The control client refuses credential routes locally
//!   unless the declared server URL and the base URL this transport reports for itself
//!   ([`TransportBaseUrl`]) name the same `https://` origin
//!   ([`crate::control::CredentialTransport::bound`], applied by
//!   [`crate::server_player::build_player`]).
//!
//! An HTTP error *status* is a normal response, not an `Err`. Only a transport-level failure
//! (DNS, connect, TLS, timeout) is [`ApiError::Transport`], and [`ControlTransport::last_failure`]
//! says whether it was a refused certificate or an unreachable server: the fix for the first is a
//! trust decision, for the second a retry.

// In the browser build (#23) the blocking transport and the certificate review are compiled out
// (the browser's own trust decides there); the types the shell names stay, and what only those
// items use would warn.
#![cfg_attr(target_family = "wasm", allow(unused_imports, dead_code))]

use crate::sync::Mutex;
use crate::timing::{Duration, Instant};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

use crate::control::exchange::{Exchange, Sent};
use crate::control::{
    fetch_tls_certificate, ApiError, CertificateOffer, CredentialTransport, HttpMethod,
    HttpRequest, HttpResponse, HttpTransport, TransportBaseUrl,
};
use crate::launch_wait::SilenceCause;
use crate::media_candidate::TrustPolicy;
use crate::server_url::{self, ServerUrlError};
use crate::tls_pin;

/// How long one control-plane request may take end to end.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a connect (TCP and TLS) may take before the server counts as unreachable.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long each request of a certificate review may take.
pub const REVIEW_TIMEOUT: Duration = Duration::from_secs(10);
/// The most a certificate review reads of one response, from a server nobody trusts yet: the
/// Apple shells' `CertificateOfferTransport.maxResponseBytes`. A PEM leaf is a few KiB.
pub const MAX_REVIEW_RESPONSE_BYTES: usize = 64 * 1024;
/// The most any single ordinary control-plane response may carry. The cap is per response, not a
/// total: a library load can follow many pages, each read under its own cap.
///
/// The largest thing the control API returns to a player is one page of `GET /v1/apps`: the
/// contract sets no page-size bound ("generous defaults at N=1"), so a deployment may answer with
/// its whole catalogue in one page. An `AppListItem` is about 1–2 KiB of JSON (id, name,
/// description, two image URLs, kind, stream defaults), so 16 MiB holds several thousand apps
/// with long descriptions — far past any self-hosted library — while a server that streams
/// without end costs this client 16 MiB, not all of its memory.
pub const MAX_CONTROL_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Why a request failed below HTTP, in the only distinction a screen needs to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    /// The presented certificate did not satisfy the server's trust policy: neither the public
    /// roots nor the pin accept it. The fix is a trust decision, not a retry.
    Certificate(String),
    /// Everything else: DNS, connect refused, timeout, protocol error.
    Unreachable(String),
}

impl TransportFailure {
    pub fn message(&self) -> &str {
        match self {
            TransportFailure::Certificate(message) | TransportFailure::Unreachable(message) => {
                message
            }
        }
    }

    pub fn is_certificate(&self) -> bool {
        matches!(self, TransportFailure::Certificate(_))
    }
}

/// Why a transport could not be built for a server.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportSetupError {
    /// The address is not one the connect flow accepts (see [`server_url::connect_candidates`]),
    /// including an `http://` address without the LAN acknowledgement.
    #[error(transparent)]
    Address(#[from] ServerUrlError),
    /// The trust policy could not be turned into a TLS configuration (an unusable CA pin).
    #[error("{0}")]
    Tls(String),
}

/// One control plane's transport: a blocking client bound to one base URL and one trust policy.
///
/// A player built over it must not outlive a change of trust: a shell that pins a certificate,
/// revokes one or changes the address builds a new transport and a new player.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
pub struct ControlTransport {
    /// `scheme://host[:port]`, no trailing slash; the core's paths (`/v1/…`) append to it.
    base: String,
    client: reqwest::blocking::Client,
    last_failure: Mutex<Option<TransportFailure>>,
    /// A bound on each request shorter than [`REQUEST_TIMEOUT`], while a caller on a deadline has
    /// set one ([`HttpTransport::set_request_limit`]).
    request_limit: Mutex<Option<Duration>>,
    /// How many redirects this client has followed. A request during which it moved may have been
    /// read by a server although its last connection failed ([`no_answer`]).
    followed: Arc<AtomicU64>,
}

/// Hand-written: a derived `Debug` would print the client, which owns the TLS configuration (the
/// pin) and is where a bearer token would sit if one were ever attached at this layer.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl fmt::Debug for ControlTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ControlTransport")
            .field("base", &self.base)
            .field("client", &"<redacted: TLS configuration and headers>")
            .finish()
    }
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl ControlTransport {
    /// Build the transport for `server_url` under `trust`.
    ///
    /// `server_url` goes through [`server_url::connect_candidates`] with the policy's LAN
    /// acknowledgement, so a scheme-less address becomes `https://` and an `http://` address
    /// without the acknowledgement is refused here, before any client exists.
    pub fn new(server_url: &str, trust: &TrustPolicy) -> Result<Self, TransportSetupError> {
        let base = server_url::connect_candidates(server_url, trust.allow_insecure_http)?
            .into_iter()
            .next()
            .ok_or(TransportSetupError::Address(ServerUrlError::Invalid))?;
        let tls = tls_pin::client_config(trust).map_err(TransportSetupError::Tls)?;
        // Proxies: honoured, from `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY` (reqwest's
        // default; this build has no macOS system-proxy feature). That is what both old shells
        // did for the control plane: `shells/linux/src/tls.rs`'s `blocking_client` is a default
        // reqwest builder, and the Apple `PlayerTransport` is a `URLSessionConfiguration.ephemeral`
        // session, which uses the system proxy settings. TLS runs end to end through a `CONNECT`
        // tunnel, so the pin is still checked against the server's own certificate. The
        // certificate review is different and never uses a proxy (see `review_client`).
        let followed = Arc::new(AtomicU64::new(0));
        let client = reqwest::blocking::Client::builder()
            .use_preconfigured_tls(tls)
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(redirect_policy(Arc::clone(&followed)))
            .build()
            .map_err(|error| TransportSetupError::Tls(error.to_string()))?;
        Ok(ControlTransport {
            base,
            client,
            last_failure: Mutex::new(None),
            request_limit: Mutex::new(None),
            followed,
        })
    }

    /// The base URL every request path is resolved against: the normalised server address.
    /// [`crate::server_player::build_player`] reads it through [`TransportBaseUrl`] for the
    /// credential decision.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// The most recent transport-level failure, cleared by the next response that arrives.
    pub fn last_failure(&self) -> Option<TransportFailure> {
        self.last_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Warm round-trip time to `HEAD /health`, in whole milliseconds, for the capability report.
    ///
    /// One untimed request first, so the timed ones measure the network rather than TCP and TLS
    /// setup (#146: a cold fetch read 107 ms on a 5 ms LAN), then the minimum of three. `None`
    /// when unmeasured — on failure or a `5xx` — never a made-up number (#146/#147). The same
    /// procedure the macOS shell's `CapabilityProbe.probeWarmRttMs` ran, over this transport's
    /// trust policy.
    pub fn measure_warm_rtt_ms(&self) -> Option<i64> {
        let url = format!("{}/health", self.base);
        let head = || self.client.head(&url).send();
        let _ = head();
        let mut best: Option<Duration> = None;
        for _ in 0..3 {
            let started = Instant::now();
            match head() {
                Ok(response) if response.status().is_server_error() => return None,
                Ok(_) => {
                    let elapsed = started.elapsed();
                    best = Some(best.map_or(elapsed, |best| best.min(elapsed)));
                }
                Err(_) => break,
            }
        }
        best.map(|rtt| (rtt.as_secs_f64() * 1000.0).round().max(1.0) as i64)
    }

    fn record(&self, failure: TransportFailure) -> ApiError {
        let message = failure.message().to_owned();
        *self
            .last_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(failure);
        ApiError::Transport(message)
    }
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl TransportBaseUrl for ControlTransport {
    fn transport_base_url(&self) -> String {
        self.base.clone()
    }
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl HttpTransport for ControlTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let response = match self.send(request) {
            Ok(response) => response,
            Err(
                SendError::NoAnswer { failure, .. }
                | SendError::BodyLost {
                    why: BodyLoss::Transport(failure),
                    ..
                },
            ) => return Err(self.record(failure)),
            Err(SendError::BodyLost {
                why: BodyLoss::TooLarge(message),
                ..
            }) => {
                // The server answered, so the connection is not what failed.
                self.clear_failure();
                return Err(ApiError::Decode(message));
            }
        };
        self.clear_failure();
        Ok(response)
    }

    fn exchange(&self, request: HttpRequest) -> Exchange {
        match self.send(request) {
            Ok(response) => {
                self.clear_failure();
                Exchange::read(response)
            }
            Err(SendError::BodyLost {
                status,
                headers,
                why,
            }) => {
                // A status line is contact, whatever became of the body.
                self.clear_failure();
                Exchange::body_lost(status, headers, why.into_message())
            }
            Err(SendError::NoAnswer {
                failure,
                sent,
                cause,
            }) => {
                let message = failure.message().to_owned();
                self.record(failure);
                Exchange::silent(sent, cause, message)
            }
        }
    }

    fn set_request_limit(&self, limit: Option<Duration>) {
        *self
            .request_limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = limit;
    }
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl ControlTransport {
    /// [`send`] over this transport, within the request limit a caller has set.
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, SendError> {
        let limit = *self
            .request_limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        send(
            &self.client,
            &self.base,
            request,
            MAX_CONTROL_RESPONSE_BYTES,
            limit,
            &self.followed,
        )
    }

    fn clear_failure(&self) {
        *self
            .last_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Why [`send`] produced no response.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
enum SendError {
    /// No status line: DNS, connect, TLS, timeout, or a connection lost before the answer.
    NoAnswer {
        failure: TransportFailure,
        sent: Sent,
        cause: SilenceCause,
    },
    /// The status line and the headers arrived, and the body did not.
    BodyLost {
        status: u16,
        headers: Vec<(String, String)>,
        why: BodyLoss,
    },
}

/// Why a body could not be had.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
enum BodyLoss {
    /// The connection failed inside it.
    Transport(TransportFailure),
    /// It grew past the caller's cap while it was being read.
    TooLarge(String),
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl BodyLoss {
    fn into_message(self) -> String {
        match self {
            BodyLoss::Transport(failure) => failure.message().to_owned(),
            BodyLoss::TooLarge(message) => message,
        }
    }
}

/// What a request that got no status line says about itself.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn no_answer(error: &reqwest::Error, redirected: bool) -> SendError {
    let failure = classify(error);
    let cause = if failure.is_certificate() {
        SilenceCause::Certificate
    } else if error.is_timeout() {
        SilenceCause::Timeout
    } else {
        SilenceCause::Unreachable
    };
    // Certainly not sent: it could not be built, or its connection never came up (TCP, TLS, the
    // pin). Not so after a redirect: the first server had the request, and only the second
    // connection failed. Everything else, a timeout above all, may have been written.
    let sent = if (error.is_connect() || error.is_builder()) && !redirected {
        Sent::No
    } else {
        Sent::Maybe
    };
    SendError::NoAnswer {
        failure,
        sent,
        cause,
    }
}

/// Execute one request against `base` and read the response, at most `max_body_bytes` of body.
///
/// The cap is enforced while reading, one bounded read past it at most, so a server that streams
/// without end (or sends no `Content-Length`, or a false one) costs `max_body_bytes`, never more.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn send(
    client: &reqwest::blocking::Client,
    base: &str,
    request: HttpRequest,
    max_body_bytes: usize,
    limit: Option<Duration>,
    followed: &AtomicU64,
) -> Result<HttpResponse, SendError> {
    let method = match request.method {
        HttpMethod::Get => reqwest::Method::GET,
        HttpMethod::Post => reqwest::Method::POST,
        HttpMethod::Put => reqwest::Method::PUT,
        HttpMethod::Delete => reqwest::Method::DELETE,
        HttpMethod::Patch => reqwest::Method::PATCH,
    };
    let mut builder = client.request(method, format!("{base}{}", request.path));
    if let Some(limit) = limit {
        // Never longer than the client's own: this only shortens.
        builder = builder.timeout(limit.min(REQUEST_TIMEOUT));
    }
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if let Some(body) = request.body {
        builder = builder.json(&body);
    }
    // The blocking client's errors name the address first asked, never where a redirect led. A
    // redirect of another request at the same time only makes this one's answer more careful.
    let before = followed.load(Ordering::SeqCst);
    let response = builder
        .send()
        .map_err(|error| no_answer(&error, followed.load(Ordering::SeqCst) != before))?;
    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let body = match read_capped(response, max_body_bytes) {
        Ok(body) => body,
        Err(why) => {
            return Err(SendError::BodyLost {
                status,
                headers,
                why,
            })
        }
    };
    let mut http = HttpResponse::new(status, body);
    http.headers = headers;
    Ok(http)
}

/// Read `response`'s body into memory, refusing it once it passes `limit` bytes.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn read_capped(response: reqwest::blocking::Response, limit: usize) -> Result<Vec<u8>, BodyLoss> {
    use std::io::Read;
    let mut body = Vec::new();
    // `limit + 1` so "exactly at the cap" and "past it" can be told apart without reading more.
    let read = response
        .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut body);
    if let Err(error) = read {
        // The blocking response surfaces the client's own error inside the `io::Error`.
        let failure = match error
            .into_inner()
            .map(|inner| inner.downcast::<reqwest::Error>())
        {
            Some(Ok(reqwest_error)) => classify(&reqwest_error),
            Some(Err(other)) => TransportFailure::Unreachable(other.to_string()),
            None => TransportFailure::Unreachable("the response body could not be read".into()),
        };
        return Err(BodyLoss::Transport(failure));
    }
    if body.len() > limit {
        return Err(BodyLoss::TooLarge(format!(
            "the server's response is larger than this client accepts ({limit} bytes)"
        )));
    }
    Ok(body)
}

/// Follow a redirect only when [`server_url::is_allowed_redirect`] allows it from the original
/// request, for at most [`server_url::MAX_REDIRECTS`] hops; otherwise stop and return the `3xx`.
/// `followed` counts the ones it follows.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn redirect_policy(followed: Arc<AtomicU64>) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        // `previous()` holds the original request and every hop already followed.
        let allowed = attempt.previous().len() <= server_url::MAX_REDIRECTS
            && attempt.previous().first().is_some_and(|original| {
                server_url::is_allowed_redirect(original.as_str(), attempt.url().as_str())
            });
        if allowed {
            followed.fetch_add(1, Ordering::SeqCst);
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// Tell a refused certificate from everything else. The rustls error is looked for in the cause
/// chain first; the rendered text is the fallback, because hyper sometimes flattens it.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn classify(error: &reqwest::Error) -> TransportFailure {
    let mut rendered = error.to_string();
    let mut certificate = false;
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(cause) = source {
        rendered.push_str(": ");
        rendered.push_str(&cause.to_string());
        let tls = cause.downcast_ref::<TlsError>().or_else(|| {
            cause
                .downcast_ref::<std::io::Error>()
                .and_then(|io| io.get_ref())
                .and_then(|inner| inner.downcast_ref::<TlsError>())
        });
        if let Some(tls) = tls {
            certificate |= is_certificate_error(tls);
        }
        source = cause.source();
    }
    let lowered = rendered.to_lowercase();
    if certificate
        || lowered.contains("server certificate rejected")
        || lowered.contains("invalid peer certificate")
        || lowered.contains("unknownissuer")
    {
        TransportFailure::Certificate(rendered)
    } else {
        TransportFailure::Unreachable(rendered)
    }
}

fn is_certificate_error(error: &TlsError) -> bool {
    match error {
        TlsError::InvalidCertificate(_) => true,
        // `tls_pin`'s verifier reports a refused pin as `General("server certificate rejected…")`.
        TlsError::General(message) => message.starts_with("server certificate rejected"),
        _ => false,
    }
}

// --- certificate review --------------------------------------------------------------------

/// What adding an `https://` server found out about its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateReview {
    /// The normalised `https://` address that was reviewed.
    pub base_url: String,
    /// The public roots already accept this server: no pin is needed and none is offered.
    pub system_trusted: bool,
    /// When the public roots do not accept it: the certificate the server serves at
    /// `GET /v1/tls/certificate.pem`, already checked to be the leaf it presents in its TLS
    /// handshake. Show [`CertificateOffer::sha256_display`] and have the person compare it with
    /// the fingerprint the server logs at startup before pinning it. Never pin automatically.
    pub offer: Option<CertificateOffer>,
}

/// Why a server could not be reviewed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    /// The address is not a usable server address.
    #[error(transparent)]
    Address(ServerUrlError),
    /// A plain-HTTP address has no certificate to review.
    #[error("a certificate is reviewed only for an https:// server address")]
    NotHttps,
    /// The server could not be reached: DNS, connect, timeout, or a broken handshake.
    #[error("{0}")]
    Unreachable(String),
    /// The server answered with something this client will not offer for pinning: an error
    /// status, a body that is not one X.509 leaf, a fingerprint header that disagrees with the
    /// body, a CA certificate, a certificate other than the one its handshake presents, or one
    /// outside its validity window (expired or not yet valid), which every later handshake
    /// would refuse.
    #[error("{0}")]
    Rejected(String),
}

impl ReviewError {
    /// The add-server form's words for a review that failed (#332, every shell's): a plain
    /// sentence saying what happened and what to do, and the socket's or the TLS stack's own words
    /// for a Details disclosure.
    pub fn problem(&self) -> (String, Option<String>) {
        match self {
            ReviewError::Unreachable(message) => (
                "Couldn't reach this server. Check the address and port, then try again."
                    .to_owned(),
                Some(message.clone()),
            ),
            ReviewError::Rejected(message) => (
                "Couldn't set up a secure connection to this server. Check the address and port, \
                 then try again."
                    .to_owned(),
                Some(message.clone()),
            ),
            other => (other.to_string(), None),
        }
    }

    /// The same as one line, for a saved server that could not be reopened ("… could not be
    /// opened: <line>"), where there is no Details disclosure.
    pub fn line(&self) -> String {
        match self {
            ReviewError::Unreachable(message) => format!("Could not reach the server. ({message})"),
            ReviewError::Rejected(message) => {
                format!("The server did not offer a certificate that can be trusted. ({message})")
            }
            other => other.to_string(),
        }
    }
}

/// Review the certificate of the server at `server_url`, which must be (or default to) `https`.
///
/// Two requests, neither carrying a token or a version header:
///
/// 1. `HEAD /health` under the public roots alone. Success means the server needs no pin. A
///    connection failure that is not a certificate refusal is [`ReviewError::Unreachable`].
/// 2. Only when the public roots refuse it: `GET /v1/tls/certificate.pem` over a throwaway client
///    that accepts whatever certificate is presented — that certificate is exactly what is not
///    trusted yet — through the core's offer path ([`fetch_tls_certificate`]). The client is
///    dropped afterwards; it never carries anything but this one request. The offer is refused
///    unless its fingerprint equals the leaf the handshake presented, because a pin of any other
///    certificate could never match.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
pub fn review_certificate(server_url: &str) -> Result<CertificateReview, ReviewError> {
    let system_roots =
        tls_pin::client_config(&TrustPolicy::system_roots_only()).map_err(ReviewError::Rejected)?;
    review_with_system_roots(server_url, system_roots)
}

/// [`review_certificate`] with step 1's TLS configuration given. The public-root store is the
/// only thing a test cannot reproduce locally (no public CA issues for `127.0.0.1`), so tests pass
/// a configuration whose only root is their own CA; everything else is the same code.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn review_with_system_roots(
    server_url: &str,
    system_roots: rustls::ClientConfig,
) -> Result<CertificateReview, ReviewError> {
    let base = server_url::connect_candidates(server_url, false)
        .map_err(|error| match error {
            ServerUrlError::InsecureNotAcknowledged => ReviewError::NotHttps,
            other => ReviewError::Address(other),
        })?
        .into_iter()
        .next()
        .ok_or(ReviewError::Address(ServerUrlError::Invalid))?;
    if !CredentialTransport::from_base_url(&base).permits_credentials() {
        return Err(ReviewError::NotHttps);
    }

    let system = review_client(system_roots)?;
    match system.head(format!("{base}/health")).send() {
        Ok(_) => {
            return Ok(CertificateReview {
                base_url: base,
                system_trusted: true,
                offer: None,
            })
        }
        Err(error) => match classify(&error) {
            TransportFailure::Certificate(_) => {}
            TransportFailure::Unreachable(message) => {
                return Err(ReviewError::Unreachable(message))
            }
        },
    }

    let presented = Arc::new(Mutex::new(None));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let reader = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|error| ReviewError::Rejected(error.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(LeafReader {
            provider,
            presented: Arc::clone(&presented),
        }))
        .with_no_client_auth();
    let transport = OfferTransport {
        base: base.clone(),
        client: review_client(reader)?,
    };
    let offer = fetch_tls_certificate(&transport).map_err(|error| match error {
        ApiError::Transport(message) => ReviewError::Unreachable(message),
        other => ReviewError::Rejected(other.to_string()),
    })?;
    let presented = *presented.lock().unwrap_or_else(PoisonError::into_inner);
    if presented != Some(offer.sha256) {
        return Err(ReviewError::Rejected(
            "the certificate this server serves for pinning is not the one it presents when \
             connecting, so pinning it would not work; check the server's TLS configuration"
                .into(),
        ));
    }
    refuse_outside_validity(&offer.der, unix_now())?;
    Ok(CertificateReview {
        base_url: base,
        system_trusted: false,
        offer: Some(offer),
    })
}

/// Refuse a certificate the wall clock is outside of. A pin is honoured only inside the pinned
/// leaf's own validity window (`tls_pin`, path 2), so pinning an expired certificate would make
/// every later connection fail, with nothing on the review screen to say why.
fn refuse_outside_validity(der: &[u8], now_unix: i64) -> Result<(), ReviewError> {
    let (_, certificate) = x509_parser::parse_x509_certificate(der)
        .map_err(|error| ReviewError::Rejected(format!("unreadable certificate: {error}")))?;
    let validity = certificate.validity();
    let (not_before, not_after) = (
        validity.not_before.timestamp(),
        validity.not_after.timestamp(),
    );
    if now_unix > not_after {
        return Err(ReviewError::Rejected(format!(
            "the server's certificate expired on {}. Renew it on the server, then add the server \
             again; an expired certificate cannot be trusted",
            utc(not_after)
        )));
    }
    if now_unix < not_before {
        return Err(ReviewError::Rejected(format!(
            "the server's certificate is not valid until {}. Check the clock on the server and on \
             this computer, then add the server again",
            utc(not_before)
        )));
    }
    Ok(())
}

fn utc(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|at| at.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| unix.to_string())
}

fn unix_now() -> i64 {
    crate::timing::SystemTime::now()
        .duration_since(crate::timing::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or(i64::MAX)
}

/// A client for one review request: no redirects at all, short timeouts, and no proxy.
///
/// The review must see the certificate the server itself presents, from a direct connection, as
/// the code it was ported from did (`shells/linux/src/tls.rs` handshook a raw `TcpStream`). Through
/// an `HTTPS_PROXY` the review would fail with the proxy's error and blame the server, or, through
/// an intercepting proxy, offer the proxy's certificate for pinning.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
fn review_client(tls: rustls::ClientConfig) -> Result<reqwest::blocking::Client, ReviewError> {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .use_preconfigured_tls(tls)
        .timeout(REVIEW_TIMEOUT)
        .connect_timeout(REVIEW_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| ReviewError::Rejected(error.to_string()))
}

/// The throwaway transport for the offer request. Never handed to a control client.
#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
struct OfferTransport {
    base: String,
    client: reqwest::blocking::Client,
}

#[cfg(not(target_family = "wasm"))] // blocking reqwest has no browser backend (#23)
impl HttpTransport for OfferTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        send(
            &self.client,
            &self.base,
            request,
            MAX_REVIEW_RESPONSE_BYTES,
            None,
            &AtomicU64::new(0), // this client follows none
        )
        .map_err(|error| {
            match error {
                SendError::NoAnswer { failure, .. }
                | SendError::BodyLost {
                    why: BodyLoss::Transport(failure),
                    ..
                } => ApiError::Transport(failure.message().to_owned()),
                // Reported as a refusal, not as an unreachable server: it answered.
                SendError::BodyLost {
                    why: BodyLoss::TooLarge(message),
                    ..
                } => ApiError::Decode(message),
            }
        })
    }
}

/// Accepts any certificate and records the leaf's fingerprint. Used by [`review_certificate`]'s
/// offer request and nothing else: it reads what a server presents so a person can decide; it is
/// not a trust decision. Handshake signatures are still verified, so the peer must hold the key of
/// the certificate it presents.
#[derive(Debug)]
struct LeafReader {
    provider: Arc<CryptoProvider>,
    presented: Arc<Mutex<Option<[u8; 32]>>>,
}

impl ServerCertVerifier for LeafReader {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        *self
            .presented
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(tls_pin::fingerprint(end_entity.as_ref()));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
#[path = "control_http_tests.rs"]
mod tests;
