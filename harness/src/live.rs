//! Live adapters: a real Quasar control plane behind the harness's own seams (MED-03).
//!
//! Before this module the harness could only be run against fakes, and `main.rs` refused
//! `--adapter gstreamer` outright — which made the "refuses to emit fake-backed evidence" claim
//! true only because there was no path to real evidence at all. This is that path.
//!
//! What is real here: the control plane (session create / poll / signaling coordinates /
//! effective encoder / delete), the TLS the harness speaks to it over, and the GStreamer
//! candidate itself. What is still not: the measurement probe (there is no external instrument on
//! this host) and the presentation surface (headless — see [`crate::live`] notes on
//! `NullMetalSink` in the run report). Both are recorded as such, and
//! [`crate::runner::HarnessRunner::observe_live`] cannot mark a run certifying.
//!
//! ## Credentials
//!
//! Authentication is a pre-minted bearer from `scripts/dev/rig-dev-login.sh`, read from the
//! environment (`QUASAR_API`, `QUASAR_TOKEN`, `QUASAR_TLS_SHA256`). Nothing here reads a
//! password, a keychain, or a file, and nothing here prints a token: the base URL is the only
//! credential-adjacent value that reaches evidence, and it carries no secret.

use std::env;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quasar_client_core::api::generated::LaunchRequest;
use quasar_client_core::control::exchange::{Exchange, Sent};
use quasar_client_core::control::{
    ApiError, Client, ClientConfig, CredentialTransport, HttpMethod, HttpRequest, HttpResponse,
    HttpTransport, TransportError,
};
use quasar_client_core::failure_cause::TransportCause;
use quasar_client_core::player::{
    IceServerConfig, MediaSession, PlayerCodec, SignalingCoordinates, StreamDescription,
};
use serde::Serialize;
use uuid::Uuid;

use quasar_client_core::advertised_codecs::AdvertisedCodecs;
use quasar_client_core::capability::Capabilities;

use crate::evidence::{DiscoveryRecord, EffectiveEncoder};
use crate::runner::{HarnessFailure, ScenarioControl};
use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};

/// One launch profile and the rungs the host would walk for it.
#[derive(Debug, Clone, Serialize)]
pub struct LadderEntry {
    pub id: String,
    pub display_name: String,
    pub eligibility: String,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub bitrate_kbps: i64,
    pub rungs: Vec<LadderRung>,
}

/// One rung: a codec at a resolution, and whether this device may have it.
#[derive(Debug, Clone, Serialize)]
pub struct LadderRung {
    pub id: String,
    pub codec: String,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub eligibility: String,
}

/// How long a launched session may take to reach `running` with signaling coordinates.
const SESSION_READY_TIMEOUT: Duration = Duration::from_secs(90);
const SESSION_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The app every live run launches unless `QUASAR_APP` says otherwise.
///
/// An **exact name**, not a substring. The old default was `"bench"`, which substring-matched all
/// four apps a rig offers -- Colour Ripple, Snow, Ball, Static -- and first-wins handed every run
/// Colour Ripple, whose launch command needs a `coloreffects` plugin the node-agent image lacks
/// (quasar#97). Four #168 runs and a capture session were spent on an app nobody chose. A default
/// that names one app cannot do that.
pub const DEFAULT_APP: &str = "Quasar Bench: Ball";

/// One catalogue entry, reduced to what picking an app reads.
///
/// Selection is a pure function over this rather than over `AppListItem` so it can be tested
/// against the cases that matter without constructing a fifty-field generated struct -- which is
/// why the first-wins bug had no test in the first place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppChoice {
    pub id: Uuid,
    pub name: String,
}

impl AppChoice {
    pub fn new(id: Uuid, name: impl Into<String>) -> Self {
        AppChoice {
            id,
            name: name.into(),
        }
    }
}

/// Why a query did not resolve to exactly one app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppSelectionError {
    /// Nothing matched. Lists the whole catalogue, because the usual cause is a typo.
    NoMatch { query: String, offered: Vec<String> },
    /// More than one matched. **Never** resolved by taking the first: a run that asked for one app
    /// and measured another produces evidence about the wrong thing, and the substitution is
    /// invisible in the numbers.
    Ambiguous {
        query: String,
        candidates: Vec<String>,
    },
}

impl std::fmt::Display for AppSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppSelectionError::NoMatch { query, offered } => write!(
                f,
                "no app matches QUASAR_APP={query:?}. The server offers [{}]. Pass an app id, an \
                 exact name, or a substring that matches exactly one.",
                offered.join(", "),
            ),
            AppSelectionError::Ambiguous { query, candidates } => write!(
                f,
                "QUASAR_APP={query:?} matches {} apps [{}]. Refusing to guess: pick one by exact \
                 name or by id. A run that launched the wrong app would look like a run that \
                 launched the right one.",
                candidates.len(),
                candidates.join(", "),
            ),
        }
    }
}

/// Pick the app a run should launch.
///
/// In order, because each step is more specific than the next:
///
/// 1. **App id.** Unambiguous by construction, and what `--list-apps` prints for copying.
/// 2. **Exact name**, case-insensitively. `"Quasar Bench: Ball"` means that app and not the one
///    whose name merely contains it.
/// 3. **Substring**, case-insensitively, and only when it matches exactly one. Two or more is an
///    error naming them, never the first.
pub fn select_app(query: &str, catalogue: &[AppChoice]) -> Result<AppChoice, AppSelectionError> {
    let trimmed = query.trim();
    let names = || catalogue.iter().map(|app| app.name.clone()).collect();

    if let Ok(id) = Uuid::parse_str(trimmed) {
        return catalogue
            .iter()
            .find(|app| app.id == id)
            .cloned()
            .ok_or_else(|| AppSelectionError::NoMatch {
                query: query.to_owned(),
                offered: names(),
            });
    }

    let needle = trimmed.to_ascii_lowercase();
    let exact: Vec<&AppChoice> = catalogue
        .iter()
        .filter(|app| app.name.to_ascii_lowercase() == needle)
        .collect();
    // A catalogue with two identically named apps is a server problem, but guessing between them
    // here would hide it behind a run that measured one of them.
    let matches = if exact.is_empty() {
        catalogue
            .iter()
            .filter(|app| app.name.to_ascii_lowercase().contains(&needle))
            .collect::<Vec<_>>()
    } else {
        exact
    };

    match matches.as_slice() {
        [] => Err(AppSelectionError::NoMatch {
            query: query.to_owned(),
            offered: names(),
        }),
        [only] => Ok((*only).clone()),
        several => Err(AppSelectionError::Ambiguous {
            query: query.to_owned(),
            candidates: several.iter().map(|app| app.name.clone()).collect(),
        }),
    }
}

/// The catalogue, one app per line, id first so it can be pasted straight into `QUASAR_APP`.
pub fn format_app_catalogue(catalogue: &[AppChoice]) -> String {
    if catalogue.is_empty() {
        return "(the server offers no apps)".to_owned();
    }
    catalogue
        .iter()
        .map(|app| format!("{}  {}", app.id, app.name))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Environment the live adapters are configured from.
#[derive(Debug, Clone)]
pub struct LiveConfig {
    /// Control-plane base URL, e.g. `https://192.0.2.4:18443`.
    pub api_base: String,
    /// Pre-minted bearer token. Never logged, never written to evidence.
    token: String,
    /// SHA-256 of the leaf certificate the control plane and signaling socket must present.
    pub tls_pin: Option<[u8; 32]>,
    /// Which app to launch: an app id, an exact name, or a substring that matches exactly one.
    /// See [`select_app`]. Defaults to [`DEFAULT_APP`].
    pub app_query: String,
}

impl LiveConfig {
    /// Read the configuration `scripts/dev/rig-dev-login.sh` exports.
    pub fn from_env() -> Result<Self, HarnessFailure> {
        let api_base = required("QUASAR_API")?.trim_end_matches('/').to_owned();
        let token = required("QUASAR_TOKEN")?;
        let tls_pin = match env::var("QUASAR_TLS_SHA256") {
            Ok(pin) if !pin.trim().is_empty() => Some(
                quasar_client_core::tls_pin::parse_pin(pin.trim()).map_err(|error| {
                    HarnessFailure::Control(format!("QUASAR_TLS_SHA256: {error}"))
                })?,
            ),
            _ => None,
        };
        let app_query = env::var("QUASAR_APP").unwrap_or_else(|_| DEFAULT_APP.into());
        Ok(Self {
            api_base,
            token,
            tls_pin,
            app_query,
        })
    }
}

fn required(key: &str) -> Result<String, HarnessFailure> {
    env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            HarnessFailure::Control(format!(
                "{key} is not set; run `eval \"$(scripts/dev/rig-dev-login.sh <rig> --ttl 2h)\"` first"
            ))
        })
}

/// A `HttpTransport` that trusts exactly one certificate.
///
/// Built on `rustls-tls-manual-roots`, so the client has **no** root store at all: without the
/// pin there is nothing to trust and the connection fails closed. That is the point — a rig
/// certificate the system store rejects must be reached by naming it, not by disabling
/// verification.
pub struct PinnedTransport {
    base: String,
    client: reqwest::blocking::Client,
    /// The redirects this client has followed: a request during which it moved was read by a
    /// server, whatever its last connection did.
    followed: Arc<AtomicU64>,
}

impl PinnedTransport {
    pub fn new(config: &LiveConfig) -> Result<Self, HarnessFailure> {
        Self::with_pin(&config.api_base, config.tls_pin)
    }

    /// Build a transport from a bare base URL and pin, without a [`LiveConfig`].
    ///
    /// [`LiveConfig`] assumes a pre-minted `QUASAR_TOKEN` (`scripts/dev/rig-dev-login.sh`); the
    /// CONNECT-SPEC tracer (`trace::TraceConfig`) authenticates with `email`/`password` instead
    /// and has no reason to carry a token field it will never populate. This is the seam that
    /// lets both configs build the same pinned transport without one pretending to be the other.
    ///
    /// Requires a pin: a rig serves a self-signed certificate by definition, so without one
    /// there is nothing to trust. A caller that may be talking to a publicly-certified server —
    /// the tracer, which tries [`verifies_against_public_roots`] first — wants
    /// [`PinnedTransport::with_trust`] instead.
    pub fn with_pin(api_base: &str, tls_pin: Option<[u8; 32]>) -> Result<Self, HarnessFailure> {
        // The same decision the engine's signaling socket makes, from the same module: a rig
        // whose certificate the control-plane client accepts must be one the media path accepts
        // too, and one verifier is how that stays true (#102).
        let followed = Arc::default();
        let client = pinned_blocking_client(tls_pin, &followed)
            .map_err(|error| HarnessFailure::Control(format!("TLS setup failed: {error}")))?;
        Ok(Self {
            base: api_base.trim_end_matches('/').to_owned(),
            client,
            followed,
        })
    }

    /// Build a transport under an arbitrary [`TrustPolicy`] — in particular `ServerPin::None`,
    /// which verifies against the public root store rather than requiring a pin.
    ///
    /// Unlike [`PinnedTransport::with_pin`], a missing pin is not an error here: it is what a
    /// caller that already confirmed public-root trust ([`verifies_against_public_roots`]) wants
    /// to build, deliberately.
    pub fn with_trust(api_base: &str, trust: TrustPolicy) -> Result<Self, HarnessFailure> {
        let followed = Arc::default();
        let client = blocking_client_for_trust(&trust, &followed)
            .map_err(|error| HarnessFailure::Control(format!("TLS setup failed: {error}")))?;
        Ok(Self {
            base: api_base.trim_end_matches('/').to_owned(),
            client,
            followed,
        })
    }
}

/// A blocking client under exactly the [`TrustPolicy`] given — the one seam
/// [`pinned_blocking_client`] and [`PinnedTransport::with_trust`] both build on, so "trusted"
/// means the same thing everywhere in this module (#102).
fn blocking_client_for_trust(
    trust: &TrustPolicy,
    followed: &Arc<AtomicU64>,
) -> Result<reqwest::blocking::Client, String> {
    let config = quasar_client_core::tls_pin::client_config(trust)?;
    reqwest::blocking::Client::builder()
        .use_preconfigured_tls(config)
        .timeout(std::time::Duration::from_secs(30))
        .redirect(same_origin_https_redirects(Arc::clone(followed)))
        .build()
        .map_err(|error| error.to_string())
}

/// reqwest follows up to ten redirects by default, and a `307`/`308` replays the request body,
/// so `POST /v1/auth/login` could resend the password to `http://` or to another host. Follow a
/// redirect only when [`quasar_client_core::server_url::is_allowed_redirect`] allows it (same
/// origin, `https` only); otherwise stop and hand the `3xx` back as the response. `followed` counts
/// the ones it follows.
pub(crate) fn same_origin_https_redirects(followed: Arc<AtomicU64>) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        let allowed = attempt.previous().len() <= quasar_client_core::server_url::MAX_REDIRECTS
            && attempt.previous().first().is_some_and(|original| {
                quasar_client_core::server_url::is_allowed_redirect(
                    original.as_str(),
                    attempt.url().as_str(),
                )
            });
        if allowed {
            followed.fetch_add(1, Ordering::SeqCst);
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

impl PinnedTransport {
    /// The status and the headers, or the error of a request that got none, and with it whether
    /// a redirect was followed on the way.
    fn send(
        &self,
        request: HttpRequest,
    ) -> Result<reqwest::blocking::Response, (reqwest::Error, bool)> {
        let url = format!("{}{}", self.base, request.path);
        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Delete => reqwest::Method::DELETE,
            HttpMethod::Patch => reqwest::Method::PATCH,
        };
        let mut builder = self.client.request(method, &url);
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(body) = request.body {
            builder = builder.json(&body);
        }
        let before = self.followed.load(Ordering::SeqCst);
        builder
            .send()
            .map_err(|error| (error, self.followed.load(Ordering::SeqCst) != before))
    }
}

fn headers_of(response: &reqwest::blocking::Response) -> Vec<(String, String)> {
    response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect()
}

/// What a request that got no status line says about itself, as core's own transport reads it
/// (`control_http`), and the whole line of its causes.
fn no_answer(error: &reqwest::Error, redirected: bool) -> (Sent, TransportCause, String) {
    let (message, certificate) = quasar_client_core::tls_pin::read_failure(error);
    let cause = match certificate {
        Some(reason) => TransportCause::Certificate(reason),
        None if error.is_timeout() => TransportCause::Timeout,
        None => TransportCause::Unreachable,
    };
    let never_left = (error.is_connect() || error.is_builder()) && !redirected;
    let sent = if never_left { Sent::No } else { Sent::Maybe };
    (sent, cause, message)
}

impl HttpTransport for PinnedTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let response = self.send(request).map_err(|(error, redirected)| {
            let (sent, cause, _) = no_answer(&error, redirected);
            ApiError::Transport(TransportError::no_answer(sent, cause, error.to_string()))
        })?;
        let status = response.status().as_u16();
        let headers = headers_of(&response);
        let body = response
            .bytes()
            .map_err(|error| {
                ApiError::Transport(TransportError::body_lost(status, error.to_string()))
            })?
            .to_vec();
        let mut http = HttpResponse::new(status, body);
        http.headers = headers;
        Ok(http)
    }

    /// As core's own transport tells them apart (`control_http`).
    fn exchange(&self, request: HttpRequest) -> Exchange {
        let response = match self.send(request) {
            Ok(response) => response,
            Err((error, redirected)) => {
                let (sent, cause, message) = no_answer(&error, redirected);
                return Exchange::silent(sent, cause, message);
            }
        };
        let status = response.status().as_u16();
        let headers = headers_of(&response);
        match response.bytes() {
            Ok(body) => Exchange::read(HttpResponse {
                status,
                headers,
                body: body.to_vec(),
            }),
            Err(error) => Exchange::body_lost(status, headers, error.to_string()),
        }
    }
}

/// A blocking HTTP client under the same trust policy the engine uses.
///
/// Fails closed without a pin, unlike the engine: a rig's control plane is reached over a
/// self-signed certificate by definition, so a harness run with no pin configured is a
/// misconfiguration to report, not a run to attempt against the public roots.
pub(crate) fn pinned_blocking_client(
    pin: Option<[u8; 32]>,
    followed: &Arc<AtomicU64>,
) -> Result<reqwest::blocking::Client, String> {
    let Some(pinned_leaf_sha256) = pin else {
        return Err(
            "QUASAR_TLS_SHA256 is required: a rig serves a self-signed certificate, so \
                    without a pin there is nothing to trust"
                .into(),
        );
    };
    blocking_client_for_trust(
        &TrustPolicy {
            pin: ServerPin::Leaf {
                sha256: pinned_leaf_sha256,
            },
            // The control plane is HTTPS; this client never speaks plaintext.
            allow_insecure_http: false,
        },
        followed,
    )
}

/// Fetch `GET /v1/tls/certificate.pem` and derive the pin the rest of the run should trust
/// (CONNECT-SPEC Step 1), when the operator did not already supply `QUASAR_TLS_SHA256`.
///
/// This is the one deliberate exception to "no unpinned connection": deriving a *first* pin for a
/// self-signed server is unavoidably trust-on-first-use — there is nothing to pin against yet, so
/// the fetch itself cannot be certificate-verified. It is scoped as tightly as that admission
/// allows: one unauthenticated GET, over a client built with certificate verification disabled
/// for this call only, whose result is never reused as a transport — only the derived 32-byte pin
/// is, and everything after this function runs the ordinary fail-closed [`PinnedTransport`].
///
/// Prefers the server's own `X-Quasar-Certificate-Fingerprint` header; falls back to hashing the
/// PEM body itself when the header is absent, so a server that has not implemented the header yet
/// still gets a working run.
pub fn bootstrap_tls_pin(api_base: &str) -> Result<[u8; 32], HarnessFailure> {
    let bootstrap = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(30))
        // Never follow a redirect on an unverified channel: the pin must come from the address
        // the operator named, not from wherever a response points.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| {
            HarnessFailure::Control(format!("TLS bootstrap client setup failed: {error}"))
        })?;
    let url = format!("{}/v1/tls/certificate.pem", api_base.trim_end_matches('/'));
    let response = bootstrap.get(&url).send().map_err(|error| {
        HarnessFailure::Control(format!("GET /v1/tls/certificate.pem: {error}"))
    })?;
    let status = response.status();
    let header_fingerprint = response
        .headers()
        .get("X-Quasar-Certificate-Fingerprint")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = response.text().map_err(|error| {
        HarnessFailure::Control(format!(
            "GET /v1/tls/certificate.pem: reading body: {error}"
        ))
    })?;
    if !status.is_success() {
        return Err(HarnessFailure::Control(format!(
            "GET /v1/tls/certificate.pem: HTTP {status}"
        )));
    }
    if let Some(header) = header_fingerprint {
        return quasar_client_core::tls_pin::parse_pin(&header).map_err(|error| {
            HarnessFailure::Control(format!(
                "X-Quasar-Certificate-Fingerprint header did not parse: {error}"
            ))
        });
    }
    let der = quasar_client_core::tls_pin::der_from_pem(&body).map_err(|error| {
        HarnessFailure::Control(format!(
            "GET /v1/tls/certificate.pem: response body did not parse as PEM: {error}"
        ))
    })?;
    Ok(quasar_client_core::tls_pin::fingerprint(&der))
}

/// Whether `api_base` already presents a certificate the public root store trusts, checked with
/// one ordinary (certificate-verified) `GET /v1/tls/certificate.pem`.
///
/// Called before [`bootstrap_tls_pin`], which is the insecure TOFU fallback: a server deployed
/// behind a publicly-trusted certificate (Let's Encrypt or similar, not the default self-signed
/// deployment) needs no pin at all, and reaching for the unverified GET anyway would be strictly
/// worse than the ordinary TLS verification already available. Any failure here — connect error,
/// TLS handshake rejection, non-2xx — is treated as "not publicly trusted" and the caller falls
/// back to derivation; this function deliberately has no `Err` case of its own; the derivation
/// path is what reports a real failure if the server is unreachable altogether.
pub fn verifies_against_public_roots(api_base: &str) -> bool {
    let Ok(client) = blocking_client_for_trust(
        &TrustPolicy {
            pin: ServerPin::None,
            allow_insecure_http: false,
        },
        &Arc::default(),
    ) else {
        return false;
    };
    let url = format!("{}/v1/tls/certificate.pem", api_base.trim_end_matches('/'));
    matches!(client.get(&url).send(), Ok(response) if response.status().is_success())
}

/// The real control plane behind [`ScenarioControl`].
pub struct LiveControl {
    client: Client<PinnedTransport>,
    config: LiveConfig,
    /// The launch response's signaling coordinates. `POST /v1/sessions` is the only call that
    /// returns them for a fresh session — `GET /v1/sessions/{id}` deliberately does not, because
    /// the token is single-use and short-TTL. `prepare_session` therefore hands back what launch
    /// produced, and re-minting (the reattach path) goes through `mint_reattach`.
    launch_signaling: Option<SignalingCoordinates>,
    /// Resolved at `create_session`, reported in the evidence identity.
    pub launched_app: Option<(Uuid, String)>,
    /// The video codecs the capability report this run posted claims.
    advertised_codecs: AdvertisedCodecs,
    pub server_name: String,
    /// Set by the signal handler. Polled inside the session-ready wait, which is the longest
    /// blocking stretch of a run and the one an operator is most likely to abandon.
    interrupt: Option<Arc<AtomicBool>>,
}

impl LiveControl {
    pub fn connect(config: LiveConfig) -> Result<Self, HarnessFailure> {
        let transport = PinnedTransport::new(&config)?;
        let mut client = Client::new(
            transport,
            ClientConfig {
                // The dev-minted identity never logged in, so there was no P9-01 handshake to
                // negotiate; the version header still rides every bearer request.
                send_version_handshake: true,
                device_key: Some("photon-harness-live".into()),
            },
            CredentialTransport::from_base_url(&config.api_base),
        );
        client.adopt_access_token(config.token.clone(), None);
        let user = client
            .me()
            .map_err(|error| control_failure("GET /v1/me", error))?;

        // Post the device capability report before anything is launched.
        //
        // Native profile lift requires `client_type: "native"` **and** a stored device probe. A
        // client that never posts one resolves against a missing probe and is floored — which is
        // why every live run so far negotiated H.264 constrained-baseline whatever profile it
        // asked for, and why ADR-0002 still lists H.265 and AV1 as unexercised. The shipped shell
        // posts this on sign-in; a harness that did not was measuring a differently tiered client
        // than the product.
        // Headless: there is no display to describe, and inventing one would tier the run against a
        // screen it does not have.
        let report = Capabilities::headless(
            "quasar-harness-live",
            env::var("QUASAR_HARNESS_OS_VERSION").unwrap_or_else(|_| "26.6".into()),
        );
        // What this run offered to decode: the engine holds the session's offers to it.
        let advertised_codecs = AdvertisedCodecs::from_report(Some(report.codecs()));
        match client.post_device_capabilities(&report.into_device_report("photon-harness-live")) {
            Ok(()) => eprintln!("harness-live: device capability report posted"),
            Err(error) => eprintln!(
                "harness-live: WARNING capability report rejected ({error}); this run is tiered \
                 against a missing probe and floored to the base codec"
            ),
        }
        Ok(Self {
            client,
            config,
            launch_signaling: None,
            launched_app: None,
            advertised_codecs,
            server_name: format!("{} (live rig)", user.username),
            interrupt: None,
        })
    }

    /// Share the run's interrupt flag, so a Ctrl-C during the session-ready wait unwinds through
    /// `SessionLease` (which deletes the session) instead of waiting out the 90 s timeout.
    pub fn watch_interrupt(&mut self, interrupt: Arc<AtomicBool>) {
        self.interrupt = Some(interrupt);
    }

    fn interrupted(&self) -> bool {
        self.interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// Check the requested profile against the server's own eligibility view for this device.
    ///
    /// Sending a profile blindly and letting the server downgrade it would produce evidence
    /// labelled with a profile the run never had, which is worse than not running.
    pub fn resolve_profile(&self, requested: &str) -> Result<String, HarnessFailure> {
        let offered = self.profile_ids();
        if offered.iter().any(|id| id == requested) {
            return Ok(requested.to_owned());
        }
        Err(HarnessFailure::Control(format!(
            "profile {requested:?} is not offered to this device; server offers {offered:?}"
        )))
    }

    /// The full ladder: every launch profile, its eligibility, and the rungs beneath it.
    ///
    /// A client cannot ask for a codec — it asks for a launch profile and the host walks that
    /// profile's rungs, picking the highest one this device claims to decode. Which rungs exist,
    /// and which are eligible, is therefore the whole explanation for what a run negotiates, and
    /// it is per-device: the same call from a different client returns a different answer.
    /// The app catalogue this identity is offered.
    pub fn app_catalogue(&self) -> Result<Vec<AppChoice>, HarnessFailure> {
        Ok(self
            .client
            .list_apps()
            .map_err(|error| control_failure("GET /v1/apps", error))?
            .iter()
            .map(|app| AppChoice::new(app.id, app.name.clone()))
            .collect())
    }

    pub fn profile_ladder(&self) -> Result<Vec<LadderEntry>, HarnessFailure> {
        let profiles = self
            .client
            .profiles()
            .map_err(|error| control_failure("GET /v1/me/profiles", error))?;
        Ok(profiles
            .profiles
            .into_iter()
            .map(|profile| LadderEntry {
                id: profile.id,
                display_name: profile.display_name,
                eligibility: format!("{:?}", profile.eligibility).to_lowercase(),
                width: profile.nominal.width,
                height: profile.nominal.height,
                fps: profile.nominal.fps,
                bitrate_kbps: profile.nominal.bitrate_kbps,
                rungs: profile
                    .rungs
                    .into_iter()
                    .map(|rung| LadderRung {
                        id: rung.id,
                        codec: format!("{:?}", rung.codec).to_lowercase(),
                        width: rung.width,
                        height: rung.height,
                        fps: rung.fps,
                        eligibility: format!("{:?}", rung.eligibility).to_lowercase(),
                    })
                    .collect(),
            })
            .collect())
    }

    /// Every profile id `GET /v1/me/profiles` offers, so a mismatch is diagnosable from the run
    /// that hit it rather than from a second one.
    pub fn profile_ids(&self) -> Vec<String> {
        self.client
            .profiles()
            .map(|profiles| {
                profiles
                    .profiles
                    .into_iter()
                    .map(|profile| profile.id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Server-observed identity for the evidence record — read from the session, not asserted.
    pub fn discovery(&self, session_id: Option<Uuid>) -> DiscoveryRecord {
        let session = session_id.and_then(|id| self.client.get_session(&id.to_string()).ok());
        let stream = session.as_ref().map(|session| &session.stream);
        let codec = stream
            .and_then(|stream| stream.codec.as_ref())
            .map(|codec| codec.to_string());
        DiscoveryRecord {
            server_name: self.server_name.clone(),
            server_url: self.config.api_base.clone(),
            quasar_revision: session
                .as_ref()
                .and_then(|session| session.state_detail.clone())
                .unwrap_or_else(|| "unreported".into()),
            protocol_revision: quasar_client_core::CONTRACT_VERSION.into(),
            // The client cannot see the host's encoder build; the candidate's own identity
            // carries the versions this side actually loaded.
            gstreamer_version: "see candidate.dependency_revision".into(),
            libnice_version: "see candidate.dependency_revision".into(),
            advertised_codecs: codec.clone().into_iter().collect(),
            configured_encoder: codec.unwrap_or_else(|| "unreported".into()),
            enabled_rungs: self.profile_ids(),
            audio_stack: "opus".into(),
            microphone_enabled: stream.and_then(|stream| stream.mic).unwrap_or(false),
            fec_enabled: true,
            input_channel: "reliable-ordered".into(),
            ice_servers_present: self
                .launch_signaling
                .as_ref()
                .map(|signaling| !signaling.ice_servers.is_empty())
                .unwrap_or(false),
        }
    }

    /// The tier's initial receiver playout target, when the server states one (AS-02).
    /// Recorded in evidence beside the observed trajectory so the two can be compared.
    pub fn playout0_ms(&self, session_id: Uuid) -> Option<i64> {
        self.client
            .get_session(&session_id.to_string())
            .ok()
            .and_then(|session| session.stream.playout0_ms)
    }
}

fn control_failure(operation: &str, error: ApiError) -> HarnessFailure {
    HarnessFailure::Control(format!("{operation}: {error}"))
}

pub(crate) fn coordinates(
    signaling: quasar_client_core::api::generated::SignalingCoords,
) -> SignalingCoordinates {
    SignalingCoordinates {
        url: signaling.url,
        token: signaling.token,
        ice_servers: signaling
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

fn stream_description(stream: &quasar_client_core::api::generated::Stream) -> StreamDescription {
    StreamDescription {
        width: stream.width as u32,
        height: stream.height as u32,
        fps: stream.fps as u32,
        bitrate_kbps: stream.bitrate_kbps as u32,
        // An unrecognised codec is left as `None` rather than guessed at: the candidate
        // negotiates from the offer's caps, and a wrong hint here would be a claim the run
        // never verified.
        codec: stream.codec.as_ref().and_then(|codec| {
            match codec.to_string().to_ascii_lowercase().as_str() {
                "h264" => Some(PlayerCodec::H264),
                "h265" | "hevc" => Some(PlayerCodec::H265),
                "av1" => Some(PlayerCodec::Av1),
                _ => None,
            }
        }),
        microphone_granted: stream.mic.unwrap_or(false),
        rungs: stream
            .rungs
            .iter()
            .filter_map(|pair| {
                let [width, height] = *pair;
                Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
            })
            .collect(),
        external_resize_supported: stream.external_resize_supported,
        external_width: stream.external_width.and_then(|w| u32::try_from(w).ok()),
        external_height: stream.external_height.and_then(|h| u32::try_from(h).ok()),
        external_owner: stream.external_owner.clone().map(|owner| match owner {
            quasar_client_core::api::generated::StreamExternalOwner::Auto => {
                quasar_client_core::player::ExternalOwner::Auto
            }
            quasar_client_core::api::generated::StreamExternalOwner::Pinned => {
                quasar_client_core::player::ExternalOwner::Pinned
            }
            quasar_client_core::api::generated::StreamExternalOwner::Unknown(other) => {
                quasar_client_core::player::ExternalOwner::Unknown(other)
            }
        }),
        render_width: stream.render_width.and_then(|w| u32::try_from(w).ok()),
        render_height: stream.render_height.and_then(|h| u32::try_from(h).ok()),
        ui_scale: stream
            .ui_scale
            .and_then(quasar_client_core::player::UiScale::from_f64),
        playout0_ms: stream.playout0_ms.and_then(|ms| u32::try_from(ms).ok()),
    }
}

impl ScenarioControl for LiveControl {
    fn create_session(
        &mut self,
        profile_id: &str,
        microphone: bool,
    ) -> Result<Uuid, HarnessFailure> {
        let apps = self
            .client
            .list_apps()
            .map_err(|error| control_failure("GET /v1/apps", error))?;
        let catalogue: Vec<AppChoice> = apps
            .iter()
            .map(|app| AppChoice::new(app.id, app.name.clone()))
            .collect();
        // Always list what was on offer. Which app a run launched decides what the evidence is
        // evidence *of*, and the first lab-host runs spent themselves on an app that exits with
        // code 1 seconds after start — a fact that stayed invisible until the whole catalogue was
        // in the log next to the choice.
        eprintln!(
            "harness-live: app catalogue ({} offered): {}",
            catalogue.len(),
            catalogue
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        );
        let app = select_app(&self.config.app_query, &catalogue)
            .map_err(|error| HarnessFailure::Control(error.to_string()))?;
        self.launched_app = Some((app.id, app.name.clone()));
        eprintln!(
            "harness-live: launching {:?} ({}) profile={profile_id} mic={microphone}",
            app.name, app.id
        );

        let request = LaunchRequest {
            app_id: app.id,
            client_type: None,
            mic: Some(microphone),
            profile_id: Some(profile_id.to_owned()),
            pyrowave: None,
            stream: None,
            // No transport (ACC-41): the probe never claims WebTransport, so the server plans webrtc.
            transport: None,
        };
        let launched = self
            .client
            .launch(&request)
            .map_err(|error| control_failure("POST /v1/sessions", error))?;
        self.launch_signaling = Some(coordinates(launched.signaling));
        Ok(launched.session.id)
    }

    fn prepare_session(&mut self, session_id: Uuid) -> Result<MediaSession, HarnessFailure> {
        let signaling = self.launch_signaling.clone().ok_or_else(|| {
            HarnessFailure::Control(
                "prepare_session called before a launch produced coordinates".into(),
            )
        })?;
        let deadline = Instant::now() + SESSION_READY_TIMEOUT;
        let mut last_state = String::new();
        loop {
            if self.interrupted() {
                return Err(HarnessFailure::Interrupted("session start".into()));
            }
            let session = self
                .client
                .get_session(&session_id.to_string())
                .map_err(|error| control_failure("GET /v1/sessions/{id}", error))?;
            let state = session.state.to_string();
            if state != last_state {
                eprintln!("harness-live: session {session_id} state={state}");
                last_state = state.clone();
            }
            match state.as_str() {
                "running" => {
                    return Ok(MediaSession {
                        session_id,
                        signaling,
                        stream: stream_description(&session.stream),
                        // The harness's own launch tracer (Step 0): fresh `POST /v1/sessions`
                        // coordinates, never a mint_signaling replacement.
                        reattach: false,
                        webtransport: None,
                        advertised_codecs: self.advertised_codecs,
                        udp_relays_only: false,
                    });
                }
                "failed" | "stopped" | "expired" => {
                    return Err(HarnessFailure::Control(format!(
                        "session reached terminal state {state} before running: {}",
                        session.error_message.unwrap_or_else(|| "no message".into())
                    )))
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                return Err(HarnessFailure::Timeout(format!(
                    "session ready (last state {state})"
                )));
            }
            std::thread::sleep(SESSION_POLL_INTERVAL);
        }
    }

    fn effective_encoder(&mut self, session_id: Uuid) -> Result<EffectiveEncoder, HarnessFailure> {
        let session = self
            .client
            .get_session(&session_id.to_string())
            .map_err(|error| control_failure("GET /v1/sessions/{id}", error))?;
        let codec = session
            .stream
            .codec
            .as_ref()
            .map(|codec| codec.to_string())
            .unwrap_or_else(|| "unreported".into());
        Ok(EffectiveEncoder {
            // The client sees the negotiated codec, not the host's encoder element. Naming the
            // element here would be an assertion; naming what was negotiated is an observation.
            family: codec.clone(),
            factory: format!("host-selected ({codec})"),
            plugin_revision: session
                .stream_profile_id
                .unwrap_or_else(|| "unreported".into()),
        })
    }

    fn mint_reattach(&mut self, session_id: Uuid) -> Result<SignalingCoordinates, HarnessFailure> {
        let minted = self
            .client
            .mint_signaling(&session_id.to_string())
            .map_err(|error| control_failure("POST /v1/sessions/{id}/signaling-token", error))?;
        let coords = coordinates(minted);
        self.launch_signaling = Some(coords.clone());
        Ok(coords)
    }

    fn request_takeover(&mut self, _session_id: Uuid) -> Result<(), HarnessFailure> {
        Err(HarnessFailure::Control(
            "takeover needs a second client to claim the session; the live harness has none".into(),
        ))
    }

    fn swap_source(
        &mut self,
        _session_id: Uuid,
    ) -> Result<(Uuid, StreamDescription), HarnessFailure> {
        Err(HarnessFailure::Control(
            "swap needs a second launchable app chosen by policy; not wired for the live run"
                .into(),
        ))
    }

    fn stop(&mut self, session_id: Uuid) -> Result<(), HarnessFailure> {
        eprintln!("harness-live: DELETE /v1/sessions/{session_id}");
        self.client
            .delete_session(&session_id.to_string())
            .map_err(|error| control_failure("DELETE /v1/sessions/{id}", error))
    }
}

/// The host's own view of a running session, sampled during an observation window.
///
/// Worth its own connection: the run's control client is borrowed by the session lease for the
/// whole hold, and without this the evidence can only say what the *client* saw. When media stops
/// mid-run — which is exactly what the first lab-host run did — the first question is whether the
/// host thought anything was wrong, and answering it afterwards is impossible because the session
/// has been deleted by then.
pub fn session_health(config: &LiveConfig, session_id: Uuid) -> Option<String> {
    let client = bearer_client(config).ok()?;
    let session = client.get_session(&session_id.to_string()).ok()?;
    Some(format!(
        "state={} detail={:?} health={:?} reason={:?} launch={:?} error={:?}",
        session.state,
        session.state_detail,
        session.health_state.map(|state| state.to_string()),
        session.health_reason,
        session.app_launch_state.map(|state| state.to_string()),
        session.error_message,
    ))
}

fn bearer_client(config: &LiveConfig) -> Result<Client<PinnedTransport>, HarnessFailure> {
    let mut client = Client::new(
        PinnedTransport::new(config)?,
        ClientConfig {
            send_version_handshake: true,
            device_key: Some("photon-harness-live".into()),
        },
        CredentialTransport::from_base_url(&config.api_base),
    );
    client.adopt_access_token(config.token.clone(), None);
    Ok(client)
}

/// Read the discovery record from a session that is still running, with a client of this
/// function's own.
///
/// The run's control client is borrowed by the session lease for the whole observation window,
/// and once the run ends the session is deleted — so this is the only way to describe the session
/// rather than the account.
pub fn session_discovery(
    config: &LiveConfig,
    session_id: Uuid,
) -> Result<DiscoveryRecord, HarnessFailure> {
    let control = LiveControl::connect(config.clone())?;
    Ok(control.discovery(Some(session_id)))
}

/// Delete one session with a client of this function's own, for callers that cannot reach the
/// run's control adapter — the signal handler above all, whose `process::exit` runs no
/// destructors and so never reaches `SessionLease`.
pub fn delete_session(config: &LiveConfig, session_id: Uuid) -> Result<(), HarnessFailure> {
    bearer_client(config)?
        .delete_session(&session_id.to_string())
        .map_err(|error| control_failure("DELETE /v1/sessions/{id}", error))
}

/// How long to let a deleted session finish leaving `stopping` before it counts as a leak.
const CLEANUP_SETTLE: Duration = Duration::from_secs(15);
const CLEANUP_SETTLE_POLL: Duration = Duration::from_secs(1);

/// Sessions this account still holds, so a run can prove it left none behind.
///
/// `DELETE /v1/sessions/{id}` is accepted with `202`: teardown is asynchronous and the session
/// passes through `stopping` on its way out. Reading the list once, immediately, therefore reports
/// a perfectly healthy teardown as a leaked session — which is what the first run with a working
/// bench app did. So `stopping` is given a bounded grace period to finish, and only a session that
/// is still not gone after it is reported.
pub fn remaining_sessions(config: &LiveConfig) -> Result<Vec<(Uuid, String)>, HarnessFailure> {
    let deadline = Instant::now() + CLEANUP_SETTLE;
    loop {
        let live = live_sessions(config)?;
        if live.is_empty() || Instant::now() >= deadline {
            return Ok(live);
        }
        if live.iter().all(|(_, state)| state == "stopping") {
            std::thread::sleep(CLEANUP_SETTLE_POLL);
            continue;
        }
        // Something is still running or starting; waiting will not change that.
        return Ok(live);
    }
}

fn live_sessions(config: &LiveConfig) -> Result<Vec<(Uuid, String)>, HarnessFailure> {
    let client = bearer_client(config)?;
    let sessions = client
        .list_sessions(Some(50), None)
        .map_err(|error| control_failure("GET /v1/sessions", error))?;
    Ok(sessions
        .items
        .into_iter()
        .filter(|session| {
            !matches!(
                session.state.to_string().as_str(),
                "stopped" | "failed" | "expired"
            )
        })
        .map(|session| (session.id, session.state.to_string()))
        .collect())
}

/// The probe lane, honestly empty.
///
/// Glass-to-glass and input-to-photon need an instrument outside the media path — a camera on the
/// panel, or an input rig with its own clock. This host has neither, and a headless run has no
/// panel at all, so the lane emits nothing rather than something that would be read as a
/// measurement. `require_metrics` will therefore report both as unmet, which is the correct
/// outcome and the reason a live run is recorded as non-certifying.
#[derive(Debug, Default)]
pub struct AbsentProbe;

impl crate::runner::MeasurementProbe for AbsentProbe {
    fn drain(&mut self) -> Vec<quasar_client_core::media_candidate::MetricSample> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `307` from a login replays its body. The client must hand the `3xx` back instead of
    /// following it anywhere `is_allowed_redirect` refuses — here, a plain-HTTP loopback original,
    /// which is refused whatever the destination.
    #[test]
    fn a_login_redirect_is_not_followed_and_the_body_is_sent_once() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        // Records the request line of every connection that sends one. An empty connection is
        // the test's own signal to stop.
        let server = std::thread::spawn(move || {
            let mut request_lines = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap_or(0);
                if read == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&buf[..read]);
                request_lines.push(text.lines().next().unwrap_or_default().to_owned());
                let reply = format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{port}/elsewhere\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(reply.as_bytes());
            }
            request_lines
        });

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(same_origin_https_redirects(Arc::default()))
            .build()
            .expect("client");
        let response = client
            .post(format!("http://127.0.0.1:{port}/v1/auth/login"))
            .json(&serde_json::json!({ "email": "a@b.c", "password": "hunter2" }))
            .send()
            .expect("response");
        assert_eq!(response.status().as_u16(), 307);
        // `send` returned, so a followed redirect would already have connected. Stop the server.
        drop(std::net::TcpStream::connect(("127.0.0.1", port)).expect("stop"));
        let lines = server.join().expect("server");
        assert_eq!(lines.len(), 1, "the login must not be replayed: {lines:?}");
        assert!(lines[0].starts_with("POST /v1/auth/login "), "{lines:?}");
    }

    /// A server that reads one request and sends `answer`, or closes at once when there is none.
    fn one_answer(answer: Option<&'static [u8]>) -> u16 {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a client");
            let _ = stream.read(&mut [0u8; 8192]);
            if let Some(answer) = answer {
                let _ = stream.write_all(answer);
            }
        });
        port
    }

    /// This transport says what core's own says: a lost body is an answer, a request that was
    /// written may have arrived, and only a connection that never came up was not sent.
    #[test]
    fn the_harness_transport_tells_an_answer_from_a_silence() {
        let ask = |port: u16| {
            PinnedTransport::with_trust(
                &format!("http://127.0.0.1:{port}"),
                TrustPolicy {
                    pin: ServerPin::None,
                    allow_insecure_http: true,
                },
            )
            .expect("a transport")
            .exchange(HttpRequest {
                method: HttpMethod::Post,
                path: "/v1/sessions".into(),
                headers: Vec::new(),
                body: Some(serde_json::json!({ "app_id": "x" })),
            })
        };
        let cut = b"HTTP/1.1 201 Created\r\nRetry-After: 7\r\nContent-Length: 99\r\n\r\n{";
        match ask(one_answer(Some(cut))) {
            Exchange::Answered(answered) => {
                assert_eq!(answered.response.status, 201);
                assert_eq!(answered.response.retry_after_secs(), Some(7));
                assert!(answered.body_lost.is_some());
            }
            other => panic!("{other:?}"),
        }
        let whole = b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(
            ask(one_answer(Some(whole))),
            Exchange::read(HttpResponse {
                status: 404,
                headers: vec![("content-length".into(), "2".into())],
                body: b"{}".to_vec(),
            })
        );
        let nobody = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            listener.local_addr().expect("addr").port()
        };
        for (port, expected) in [(one_answer(None), Sent::Maybe), (nobody, Sent::No)] {
            match ask(port) {
                Exchange::Unanswered(silent) => {
                    assert_eq!(
                        (silent.sent, silent.cause),
                        (expected, TransportCause::Unreachable)
                    );
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// A stable id per name, so a test can name the app it expects without carrying uuids.
    ///
    /// FNV-1a rather than `Uuid::new_v5`, which would mean enabling uuid's `v5` feature for the
    /// production build to satisfy a test fixture. All these ids have to be is distinct and the
    /// same on every run.
    fn id_for(name: &str) -> Uuid {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Uuid::from_u128((u128::from(hash) << 64) | u128::from(!hash))
    }

    fn app(name: &str) -> AppChoice {
        AppChoice::new(id_for(name), name)
    }

    /// What a Quasar rig actually offers, which is what made first-wins dangerous.
    fn tower_catalogue() -> Vec<AppChoice> {
        vec![
            app("Quasar Bench: Colour Ripple"),
            app("Quasar Bench: Snow"),
            app("Quasar Bench: Ball"),
            app("Quasar Bench: Static"),
        ]
    }

    /// An exact name means that app, not the first one containing it.
    #[test]
    fn an_exact_name_selects_that_app() {
        let catalogue = tower_catalogue();
        let chosen = select_app("Quasar Bench: Ball", &catalogue).expect("an exact name resolves");
        assert_eq!(chosen.name, "Quasar Bench: Ball");
        assert_eq!(chosen.id, app("Quasar Bench: Ball").id);
    }

    /// Case is not part of the question. Nobody types a rig's capitalisation from memory.
    #[test]
    fn an_exact_name_ignores_case() {
        let catalogue = tower_catalogue();
        assert_eq!(
            select_app("quasar bench: ball", &catalogue)
                .expect("case-insensitive")
                .name,
            "Quasar Bench: Ball"
        );
    }

    /// The default resolves against a real catalogue. A default that does not is a broken default.
    #[test]
    fn the_default_resolves_to_the_ball_app() {
        let chosen = select_app(DEFAULT_APP, &tower_catalogue()).expect("the default resolves");
        assert_eq!(chosen.name, "Quasar Bench: Ball");
    }

    /// An id is the unambiguous form, and is what `--list-apps` prints first for that reason.
    #[test]
    fn an_app_id_selects_that_app() {
        let catalogue = tower_catalogue();
        let wanted = app("Quasar Bench: Snow");
        let chosen = select_app(&wanted.id.to_string(), &catalogue).expect("an id resolves");
        assert_eq!(chosen, wanted);
    }

    /// An id that is not in the catalogue is a miss, not a fallback to name matching.
    #[test]
    fn an_unknown_id_does_not_fall_back_to_a_name_match() {
        let unknown = id_for("not on this rig");
        match select_app(&unknown.to_string(), &tower_catalogue()) {
            Err(AppSelectionError::NoMatch { offered, .. }) => assert_eq!(offered.len(), 4),
            other => panic!("expected a miss, got {other:?}"),
        }
    }

    /// A substring matching exactly one app is enough. This is the convenient case, and it stays.
    #[test]
    fn a_substring_matching_one_app_selects_it() {
        assert_eq!(
            select_app("snow", &tower_catalogue())
                .expect("a unique substring resolves")
                .name,
            "Quasar Bench: Snow"
        );
    }

    /// The bug. `"bench"` matches all four, and the old code took the first.
    ///
    /// That first is Colour Ripple, whose launch command needs a plugin the node-agent image does
    /// not have (quasar#97), so four #168 runs and a capture session were spent on an app nobody
    /// chose. The failure was invisible in the numbers: the run looked like a run.
    #[test]
    fn an_ambiguous_substring_is_an_error_naming_the_candidates() {
        match select_app("bench", &tower_catalogue()) {
            Err(AppSelectionError::Ambiguous { query, candidates }) => {
                assert_eq!(query, "bench");
                assert_eq!(
                    candidates.len(),
                    4,
                    "all four must be named: {candidates:?}"
                );
                assert!(candidates.contains(&"Quasar Bench: Ball".to_string()));
                let rendered = AppSelectionError::Ambiguous {
                    query,
                    candidates: candidates.clone(),
                }
                .to_string();
                assert!(
                    rendered.contains("Refusing to guess"),
                    "the message must say why there is no answer: {rendered}"
                );
            }
            other => panic!("an ambiguous query must not resolve, got {other:?}"),
        }
    }

    /// The old default, specifically. It must now fail loudly rather than pick.
    #[test]
    fn the_old_bench_default_no_longer_silently_picks_the_first_app() {
        assert!(
            select_app("bench", &tower_catalogue()).is_err(),
            "a bare \"bench\" resolving to anything is the bug this branch exists to fix"
        );
    }

    /// Nothing matched: say so, and list what was on offer, because it is usually a typo.
    #[test]
    fn no_match_lists_the_whole_catalogue() {
        match select_app("minecraft", &tower_catalogue()) {
            Err(error @ AppSelectionError::NoMatch { .. }) => {
                let rendered = error.to_string();
                for entry in tower_catalogue() {
                    assert!(
                        rendered.contains(&entry.name),
                        "{} is missing from {rendered}",
                        entry.name
                    );
                }
            }
            other => panic!("expected no match, got {other:?}"),
        }
    }

    /// An empty catalogue is a miss, not a panic.
    #[test]
    fn an_empty_catalogue_matches_nothing() {
        assert!(matches!(
            select_app(DEFAULT_APP, &[]),
            Err(AppSelectionError::NoMatch { .. })
        ));
    }

    /// Surrounding whitespace comes free with shell quoting and is not part of the name.
    #[test]
    fn the_query_is_trimmed() {
        assert_eq!(
            select_app("  Quasar Bench: Ball\n", &tower_catalogue())
                .expect("trimmed")
                .name,
            "Quasar Bench: Ball"
        );
    }

    /// An exact name wins over a substring, even when the substring would be ambiguous.
    ///
    /// A rig carrying both "Ball" and "Ball (HDR)" must still let `QUASAR_APP="Ball"` mean the
    /// first one. Without the exact-match pass this is unaddressable by name at all.
    #[test]
    fn an_exact_name_beats_a_substring_of_a_longer_one() {
        let catalogue = vec![app("Ball"), app("Ball (HDR)")];
        assert_eq!(
            select_app("Ball", &catalogue).expect("exact wins").name,
            "Ball"
        );
        // And the genuinely ambiguous prefix is still refused.
        assert!(matches!(
            select_app("Bal", &catalogue),
            Err(AppSelectionError::Ambiguous { .. })
        ));
    }

    /// The catalogue prints id first, so it can be pasted into `QUASAR_APP`.
    #[test]
    fn the_catalogue_prints_ids_that_select_their_own_app() {
        let catalogue = tower_catalogue();
        let printed = format_app_catalogue(&catalogue);
        for entry in &catalogue {
            let line = printed
                .lines()
                .find(|line| line.contains(&entry.name))
                .unwrap_or_else(|| panic!("{} is missing from the listing", entry.name));
            assert!(
                line.starts_with(&entry.id.to_string()),
                "the id must come first so it can be copied: {line}"
            );
            assert_eq!(
                select_app(&entry.id.to_string(), &catalogue).expect("round trip"),
                *entry
            );
        }
    }

    #[test]
    fn an_empty_catalogue_says_so_rather_than_printing_nothing() {
        assert!(format_app_catalogue(&[]).contains("no apps"));
    }
}
