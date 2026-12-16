//! Development-only sign-in for unattended runs against a test server, compiled only into debug
//! builds (`#[cfg(debug_assertions)]` at the `mod` declaration). The Rust twin of
//! `shells/macos/Sources/QuasarClient/Models/DevTokenLogin.swift`.
//!
//! Active when `PHOTON_DEV_API` and `PHOTON_DEV_TOKEN` are set. There is no trust on first
//! contact: the server's certificate is reviewed through core (`control_http::review_certificate`,
//! the same path the add-server screen uses) and the outcome is decided by [`decide_pin`]:
//!
//! - The public roots do not trust the server: `PHOTON_DEV_TLS_SHA256` is required, and the
//!   certificate is pinned only when its SHA-256 equals it exactly. That value must come from a
//!   handshake the operator ran themselves (`openssl s_client`), never from the server.
//! - The public roots trust the server: no pin is needed, and `PHOTON_DEV_TLS_SHA256` must be
//!   unset. A pin is consulted only when the public roots refuse a certificate, so a set value
//!   could not be enforced, and proceeding would ignore it silently.
//!
//! Anything else aborts with a `photon-dev-login:` line on stderr and leaves the normal add-server
//! screen.
//!
//! The token is restored with `PlayerAction::RestoreSession` and never printed. Optional
//! `PHOTON_DEV_APP_ID` launches that app once the library has loaded.

#[cfg(not(target_family = "wasm"))]
use quasar_client_core::control_http::review_certificate;
use quasar_client_core::control_http::CertificateReview;
#[cfg(target_family = "wasm")]
use quasar_client_core::control_http::ReviewError;

/// A browser has no certificate review: its own trust decides (#23).
#[cfg(target_family = "wasm")]
fn review_certificate(_api: &str) -> Result<CertificateReview, ReviewError> {
    Err(ReviewError::Unreachable(
        "a browser cannot review a server certificate".into(),
    ))
}
use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::server_url;
use quasar_client_core::tls_pin;
use uuid::Uuid;

/// A verified plan, ready to build the runtime from.
pub struct DevLogin {
    pub base_url: String,
    pub trust: TrustPolicy,
    /// The bearer token. Not `Debug`, so it cannot end up in a log line by accident.
    pub token: String,
    pub app_id: Option<Uuid>,
}

pub fn log(message: &str) {
    crate::log_line!("photon-dev-login: {message}");
}

/// `PHOTON_DEV_API` and `PHOTON_DEV_TOKEN` when both are set, with `PHOTON_DEV_TLS_SHA256` if it
/// is. Read on the main thread; cheap.
pub fn configured() -> Option<(String, String, Option<String>)> {
    let api = std::env::var("PHOTON_DEV_API").ok()?;
    let token = std::env::var("PHOTON_DEV_TOKEN").ok()?;
    let sha = std::env::var("PHOTON_DEV_TLS_SHA256").ok();
    Some((api, token, sha))
}

/// Review the server and decide the pin. Blocking (two requests at most); run off the UI thread.
pub fn prepare(
    api: String,
    token: String,
    expected_sha256: Option<String>,
) -> Result<DevLogin, String> {
    let expected = expected_sha256
        .map(|value| {
            tls_pin::parse_pin(&value).map_err(|error| {
                format!("PHOTON_DEV_TLS_SHA256 is not a SHA-256 fingerprint ({error})")
            })
        })
        .transpose()?;
    let review = review_certificate(&api).map_err(|error| {
        format!(
            "could not review {}'s certificate ({error})",
            server_url::without_userinfo(&api)
        )
    })?;
    let pin = decide_pin(&review, expected)?;
    let app_id = match std::env::var("PHOTON_DEV_APP_ID") {
        Ok(raw) => match Uuid::parse_str(raw.trim()) {
            Ok(id) => Some(id),
            Err(error) => {
                log(&format!(
                    "ignoring PHOTON_DEV_APP_ID ({error}); no app will be launched"
                ));
                None
            }
        },
        Err(_) => None,
    };
    Ok(DevLogin {
        base_url: review.base_url.clone(),
        trust: TrustPolicy {
            pin,
            allow_insecure_http: false,
        },
        token,
        app_id,
    })
}

/// The pin for a reviewed server, given the fingerprint the operator expects (if any). Never
/// trusts on first contact, and never accepts an expectation it cannot enforce.
pub fn decide_pin(
    review: &CertificateReview,
    expected: Option<[u8; 32]>,
) -> Result<ServerPin, String> {
    match (&review.offer, expected) {
        (None, None) if review.system_trusted => Ok(ServerPin::None),
        (None, Some(_)) if review.system_trusted => Err(format!(
            "the public roots already trust {}, so PHOTON_DEV_TLS_SHA256 cannot be enforced (a pin \
             is consulted only when they refuse a certificate); unset it to sign in to this server",
            review.base_url
        )),
        (Some(offer), Some(expected)) if offer.sha256 == expected => Ok(ServerPin::Leaf {
            sha256: offer.sha256,
        }),
        (Some(offer), Some(expected)) => Err(format!(
            "{} presented {}, not PHOTON_DEV_TLS_SHA256 ({}); refusing to trust it",
            review.base_url,
            offer.sha256_display,
            quasar_client_core::control::fingerprint_display(&expected)
        )),
        (Some(_), None) => Err(format!(
            "the public roots do not trust {}; set PHOTON_DEV_TLS_SHA256 to the SHA-256 of its \
             certificate, from your own openssl s_client",
            review.base_url
        )),
        (None, _) => Err("the review returned no certificate to compare".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::control::CertificateOffer;

    fn review(system_trusted: bool, offered: Option<[u8; 32]>) -> CertificateReview {
        CertificateReview {
            base_url: "https://nas.example:8443".into(),
            system_trusted,
            offer: offered.map(|sha256| CertificateOffer {
                sha256_display: quasar_client_core::control::fingerprint_display(&sha256),
                sha256_hex: tls_pin::hex_lower(&sha256),
                sha256,
                der: Vec::new(),
                pem: String::new(),
                subject: String::new(),
                subject_alt_names: Vec::new(),
                not_after_unix: 0,
            }),
        }
    }

    /// A set `PHOTON_DEV_TLS_SHA256` that the public roots make unenforceable aborts the dev
    /// sign-in rather than proceeding as if it had been checked.
    #[test]
    fn an_expected_fingerprint_that_cannot_be_enforced_aborts() {
        let error = decide_pin(&review(true, None), Some([7; 32])).unwrap_err();
        assert!(error.contains("cannot be enforced"), "{error}");
    }

    #[test]
    fn a_publicly_trusted_server_needs_no_fingerprint() {
        assert_eq!(decide_pin(&review(true, None), None), Ok(ServerPin::None));
    }

    #[test]
    fn a_self_signed_server_is_pinned_only_on_an_exact_match() {
        assert_eq!(
            decide_pin(&review(false, Some([7; 32])), Some([7; 32])),
            Ok(ServerPin::Leaf { sha256: [7; 32] })
        );
        assert!(decide_pin(&review(false, Some([7; 32])), Some([8; 32])).is_err());
        let error = decide_pin(&review(false, Some([7; 32])), None).unwrap_err();
        assert!(error.contains("set PHOTON_DEV_TLS_SHA256"), "{error}");
    }
}
