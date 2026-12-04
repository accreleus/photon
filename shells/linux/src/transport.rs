//! The Linux `HttpTransport` — the one seam the core's control client is built over.
//!
//! It does exactly what the seam asks and nothing more: resolve the base URL, execute the
//! request, hand back status, headers and body. No URL building, no header policy, no JSON
//! handling and no retry logic live here — those are the core's, and duplicating any of them in
//! a shell is how two clients start disagreeing about the same protocol.
//!
//! An HTTP *error status* is a normal response, not an `Err`. Only a transport-level failure
//! (DNS, connect, TLS, timeout) is [`ApiError::Transport`].

use std::fmt;
use std::sync::Mutex;

use quasar_client_core::control::{ApiError, HttpMethod, HttpRequest, HttpResponse, HttpTransport};

use crate::tls;

/// Why a transport-level failure happened, in the only distinction the UI needs to make: a
/// certificate this client refused to trust reads completely differently from a server that is
/// simply not answering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportFailure {
    /// The presented certificate did not match the pin, or could not be verified at all. The fix
    /// is a trust decision, not a retry.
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

/// One control plane's transport.
pub struct LinuxTransport {
    /// Base origin with no trailing slash; the core's paths (`/v1/…`) append to it.
    base: String,
    client: reqwest::blocking::Client,
    /// The most recent transport-level failure, for the add-server and sign-in screens. Behind a
    /// mutex because `execute` takes `&self` — the seam is shared, not owned, by the caller.
    last_failure: Mutex<Option<TransportFailure>>,
}

/// Hand-written, not derived.
///
/// A derived `Debug` would recurse into `reqwest::blocking::Client`, which owns the TLS
/// configuration — and therefore the certificate pin — and its default headers, which is exactly
/// where a bearer token would sit if one were ever attached here. Neither belongs in a log line
/// or a panic message. The base URL is the one field that is both useful for diagnosis and not a
/// secret, so it is the only one printed.
impl fmt::Debug for LinuxTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LinuxTransport")
            .field("base", &self.base)
            .field("client", &"<redacted: TLS configuration and headers>")
            .finish()
    }
}

impl LinuxTransport {
    /// Build a transport for `entry`.
    ///
    /// Refuses a plain-HTTP server the player has not explicitly acknowledged. That
    /// acknowledgement is a deliberate, per-server, recorded action (mirroring the macOS shell's
    /// SH-01 flow) — not a global switch, and not something a config file typo can turn on by
    /// accident.
    pub fn new(entry: &crate::config::ServerEntry) -> Result<Self, String> {
        let policy = tls::policy_for(entry)?;
        // The scheme gate is the core's `TrustPolicy::permits_scheme`, not a second copy of the
        // rule here. The engine checks the same policy before opening its signaling socket, and
        // two implementations of "may this be unencrypted" is precisely the drift #102 removed.
        let scheme = if entry.is_https() { "https" } else { "http" };
        policy.permits_scheme(scheme).map_err(|error| {
            format!(
                "This server is reached over plain HTTP. Confirm the connection on the server's \
                 entry before signing in. ({error})"
            )
        })?;
        Ok(LinuxTransport {
            base: entry.url.trim_end_matches('/').to_owned(),
            client: tls::blocking_client(&policy)?,
            last_failure: Mutex::new(None),
        })
    }

    /// The most recent transport-level failure, if any.
    pub fn last_failure(&self) -> Option<TransportFailure> {
        self.last_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record(&self, failure: TransportFailure) -> ApiError {
        let message = failure.message().to_owned();
        *self
            .last_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
        ApiError::Transport(message)
    }
}

/// Classify a `reqwest` failure. The distinction that matters is "this certificate was refused"
/// versus everything else; `reqwest` collapses its causes into a chain, so the whole chain is
/// rendered and matched rather than only the outermost message.
fn classify(error: &reqwest::Error) -> TransportFailure {
    let mut rendered = error.to_string();
    let mut source: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(cause) = source {
        rendered.push_str(": ");
        rendered.push_str(&cause.to_string());
        source = cause.source();
    }
    let lowered = rendered.to_lowercase();
    if lowered.contains("pin mismatch")
        || lowered.contains("certificate")
        || lowered.contains("invalidcertificate")
        || lowered.contains("unknownissuer")
    {
        TransportFailure::Certificate(rendered)
    } else {
        TransportFailure::Unreachable(rendered)
    }
}

impl HttpTransport for LinuxTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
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

        let response = builder
            .send()
            .map_err(|error| self.record(classify(&error)))?;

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
        let body = response
            .bytes()
            .map_err(|error| self.record(classify(&error)))?
            .to_vec();

        // A response arrived, so whatever failed before is no longer the current truth.
        *self
            .last_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let mut http = HttpResponse::new(status, body);
        http.headers = headers;
        Ok(http)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerEntry;

    #[test]
    fn plain_http_without_an_acknowledgement_is_refused() {
        let entry = ServerEntry::new("LAN", "http://10.0.0.2:8080");
        let error = LinuxTransport::new(&entry).expect_err("unacknowledged HTTP must be refused");
        assert!(error.contains("plain HTTP"), "{error}");
    }

    /// The acknowledgement is what lifts the refusal. Asserting on the *reason* rather than on
    /// `is_ok` keeps the test honest on a machine with no system trust store, where building any
    /// unpinned client legitimately fails for an unrelated reason.
    #[test]
    fn plain_http_with_an_acknowledgement_is_no_longer_refused_for_being_http() {
        let mut entry = ServerEntry::new("LAN", "http://10.0.0.2:8080");
        entry.allows_insecure_http = true;
        if let Err(error) = LinuxTransport::new(&entry) {
            assert!(!error.contains("plain HTTP"), "{error}");
        }
    }

    /// A pinned server never consults the trust store, so this one must build anywhere.
    #[test]
    fn a_pinned_server_builds_without_a_system_trust_store() {
        let mut entry = ServerEntry::new("Rig", "https://10.0.0.5:8443");
        entry.pinned_sha256 =
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into());
        assert!(LinuxTransport::new(&entry).is_ok());
    }

    #[test]
    fn an_unusable_saved_pin_fails_loudly_instead_of_being_dropped() {
        let mut entry = ServerEntry::new("Rig", "https://10.0.0.5:8443");
        entry.pinned_sha256 = Some("not-a-fingerprint".into());
        let error = LinuxTransport::new(&entry).expect_err("a corrupt pin must not be ignored");
        assert!(error.contains("certificate fingerprint"), "{error}");
    }
}
