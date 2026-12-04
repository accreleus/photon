//! Transport trust for the Linux shell.
//!
//! The trust *decision* is `quasar_client_core::tls_pin`'s (#102/#110) — this module no longer
//! implements one. That matters beyond deduplication: before #110 the shell pinned the control
//! plane while the engine's signaling socket went to the system store, so a server the player had
//! reviewed and trusted worked for the library and failed at launch. One definition, used by both
//! halves, is the fix, and re-implementing it here would recreate exactly the drift it removed.
//!
//! What is left here is the shell's own business:
//!
//! - building the control-plane HTTP client over that shared configuration, and
//! - the **add-server probe**, which reads back what a server presents so the player can decide.
//!
//! ## What `tls_pin` accepts, and how that differs from what this file used to
//!
//! Two paths: the presented chain verifies against the public roots, **or** the leaf's DER hashes
//! to this server's stored pin and that certificate is inside its own validity window. The earlier
//! local implementation was pin-*only* — a pinned server never consulted a chain. The core's
//! version is strictly more permissive in one narrow way (a pinned server whose certificate is
//! *also* publicly valid now passes on path 1), and that is deliberate: path 1 is the ordinary
//! WebPKI path, not a bypass, and there is still no way to reach a server that satisfies neither.
//!
//! ## The one accept-all verifier, and why it is safe
//!
//! [`probe_leaf`] performs a TLS handshake whose only purpose is to read back the certificate the
//! server presents, so the player can be shown a fingerprint and decide. It cannot verify anything
//! — that is the question being asked — so it accepts the handshake and then **immediately closes
//! the connection**. It never carries an HTTP request, never sees a token, and its result is a
//! fingerprint to display, not a trust decision. The decision is the player's, and it is recorded
//! as a pin.

use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::tls_pin;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

/// How long a control-plane request may take end to end.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the certificate probe waits for a connect and a handshake.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Group a fingerprint into `aa:bb:…` for display. Long unbroken hex is unreadable, and this is a
/// string a player is being asked to compare against one their own machine produced.
pub fn format_fingerprint(hex: &str) -> String {
    hex.as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// The trust policy for a saved server, as the core understands it.
///
/// Built in one place so the control-plane client and the engine's signaling socket are configured
/// from the same value — see this module's docs for why that is the point.
/// Only a leaf pin can come out of here, because `ServerEntry` stores one hex digest and nothing
/// else. `ServerPin::Ca` (#113) — a private authority the player trusts to issue for this server,
/// which survives certificate rotation — is representable in the core and not in this shell's
/// saved-server format. A player on Linux with a private CA therefore still has to re-pin on every
/// rotation; closing that means a config field and an add-server flow, not a change here.
pub fn policy_for(entry: &crate::config::ServerEntry) -> Result<TrustPolicy, String> {
    let pin = match entry.pinned_sha256.as_deref() {
        Some(hex) => ServerPin::Leaf {
            sha256: tls_pin::parse_pin(hex).map_err(|error| {
                format!("The saved certificate fingerprint for this server is unusable: {error}")
            })?,
        },
        None => ServerPin::None,
    };
    Ok(TrustPolicy {
        pin,
        allow_insecure_http: entry.allows_insecure_http,
    })
}

/// Accepts any certificate. Used by [`probe_leaf`] and by nothing else, ever — see the module
/// docs. It is a *reader* of what a server presents, not a trust decision.
#[derive(Debug)]
struct ProbeVerifier {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for ProbeVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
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

/// The blocking HTTP client for one server, over the core's trust configuration.
pub fn blocking_client(policy: &TrustPolicy) -> Result<reqwest::blocking::Client, String> {
    let config = tls_pin::client_config(policy)?;
    reqwest::blocking::Client::builder()
        .use_preconfigured_tls(config)
        .timeout(REQUEST_TIMEOUT)
        .redirect(same_origin_https_redirects())
        .build()
        .map_err(|error| error.to_string())
}

/// reqwest follows up to ten redirects by default, and a `307`/`308` replays the request body,
/// so a sign-in could resend the password to `http://` or to another host after the core's
/// amendment 50 guard approved the original address. Follow a redirect only when
/// [`quasar_client_core::server_url::is_allowed_redirect`] allows it (same origin, `https` only,
/// as the Apple shells' `TransportSecurity.isAllowedRedirect` decides); otherwise stop and hand
/// the `3xx` back as the response.
fn same_origin_https_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let allowed = attempt.previous().len() <= quasar_client_core::server_url::MAX_REDIRECTS
            && attempt.previous().first().is_some_and(|original| {
                quasar_client_core::server_url::is_allowed_redirect(
                    original.as_str(),
                    attempt.url().as_str(),
                )
            });
        if allowed {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

/// What a server presented, for the player to decide about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedLeaf {
    /// Lowercase hex SHA-256 of the DER leaf certificate.
    pub sha256: String,
    /// How many certificates the server sent, so a chain that is obviously a real CA chain can be
    /// described differently from a bare self-signed leaf.
    pub chain_length: usize,
}

/// What an add-server probe learned about a candidate control plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProbe {
    /// `false` for an `http://` address, which has no certificate and no encryption.
    pub encrypted: bool,
    /// The leaf the server presented, when there was one.
    pub leaf: Option<PresentedLeaf>,
    /// Whether the ordinary public-root path accepts this server. `false` for a self-signed or
    /// privately-issued certificate — the case that *requires* a pin.
    pub system_trusted: bool,
}

/// Everything the add-server screen needs to put a trust decision in front of the player: what the
/// server presents, and whether the ordinary path already accepts it.
///
/// Two throwaway handshakes, neither carrying a request: one that reads the leaf, and one that
/// asks the ordinary verifier whether it would accept the server. Asking is how the screen can
/// tell "this is a normal certificate" from "this is a private one you must pin", instead of
/// making the player guess.
pub fn probe(base_url: &str) -> Result<ServerProbe, String> {
    let parsed = url::Url::parse(base_url).map_err(|error| error.to_string())?;
    if parsed.scheme() != "https" {
        return Ok(ServerProbe {
            encrypted: false,
            leaf: None,
            system_trusted: false,
        });
    }
    let leaf = probe_leaf(base_url)?;
    Ok(ServerProbe {
        encrypted: true,
        leaf,
        system_trusted: system_roots_accept(base_url).is_ok(),
    })
}

/// Would the ordinary trust path accept this server?
///
/// Asked with an **unpinned** policy on purpose: the question is whether the public roots alone
/// suffice, so supplying a pin would defeat the point of asking.
fn system_roots_accept(base_url: &str) -> Result<(), String> {
    let config = tls_pin::client_config(&TrustPolicy::system_roots_only())?;
    handshake_only(base_url, config).map(|_| ())
}

/// Read back the leaf certificate `base_url`'s host presents, without trusting it.
///
/// Returns `Ok(None)` for an `http://` URL, which has no certificate at all.
pub fn probe_leaf(base_url: &str) -> Result<Option<PresentedLeaf>, String> {
    let parsed = url::Url::parse(base_url).map_err(|error| error.to_string())?;
    if parsed.scheme() != "https" {
        return Ok(None);
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ProbeVerifier { provider }))
        .with_no_client_auth();
    handshake_only(base_url, config)
}

/// Handshake, read the peer's leaf, close. No application data is ever written, so nothing is
/// exposed to a server whose identity has not been established.
fn handshake_only(
    base_url: &str,
    config: rustls::ClientConfig,
) -> Result<Option<PresentedLeaf>, String> {
    let parsed = url::Url::parse(base_url).map_err(|error| error.to_string())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "the address is missing a host name".to_owned())?
        .to_owned();
    let port = parsed.port().unwrap_or(443);

    let server_name =
        ServerName::try_from(host.clone()).map_err(|_| format!("'{host}' is not a valid host"))?;
    let mut connection = rustls::ClientConnection::new(Arc::new(config), server_name)
        .map_err(|error| error.to_string())?;

    let address = resolve_one(&host, port)?;
    let mut socket = TcpStream::connect_timeout(&address, PROBE_TIMEOUT)
        .map_err(|error| format!("could not connect to {host}:{port} ({error})"))?;
    socket
        .set_read_timeout(Some(PROBE_TIMEOUT))
        .and_then(|()| socket.set_write_timeout(Some(PROBE_TIMEOUT)))
        .map_err(|error| error.to_string())?;

    while connection.is_handshaking() {
        connection
            .complete_io(&mut socket)
            .map_err(|error| format!("TLS handshake with {host}:{port} failed ({error})"))?;
    }

    let leaf = connection
        .peer_certificates()
        .and_then(|chain| chain.first().map(|leaf| (leaf.clone(), chain.len())))
        .map(|(leaf, length)| PresentedLeaf {
            // The pin's definition lives in the core, so the fingerprint the player is shown and
            // the one the verifier later compares are produced by the same function.
            sha256: tls_pin::hex_lower(&tls_pin::fingerprint(leaf.as_ref())),
            chain_length: length,
        });

    // Close politely and drop the socket; nothing was sent and nothing more will be.
    connection.send_close_notify();
    let _ = connection.complete_io(&mut socket);
    let _ = socket.flush();

    leaf.map(Some)
        .ok_or_else(|| format!("{host}:{port} completed a handshake but presented no certificate"))
}

fn resolve_one(host: &str, port: u16) -> Result<std::net::SocketAddr, String> {
    use std::net::ToSocketAddrs;
    (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("could not resolve {host} ({error})"))?
        .next()
        .ok_or_else(|| format!("{host} resolved to no addresses"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerEntry;

    /// Display grouping is the shell's, and it must round-trip through the core's parser — the
    /// player is being asked to compare this string against one `openssl` printed.
    #[test]
    fn a_grouped_fingerprint_round_trips_through_the_core_parser() {
        let plain = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let grouped = format_fingerprint(plain);
        assert!(grouped.contains(':'));
        let parsed = tls_pin::parse_pin(&grouped).expect("a grouped fingerprint parses");
        assert_eq!(tls_pin::hex_lower(&parsed), plain);
    }

    #[test]
    fn a_corrupt_saved_pin_is_refused_rather_than_ignored() {
        let mut entry = ServerEntry::new("Rig", "https://10.0.0.5:8443");
        entry.pinned_sha256 = Some("not-a-fingerprint".into());
        let error = policy_for(&entry).expect_err("a corrupt pin must not be silently dropped");
        assert!(error.contains("certificate fingerprint"), "{error}");
    }

    /// The policy the shell hands the core has to carry both halves of the player's decision:
    /// silently dropping either is how the engine and the transport start disagreeing again.
    #[test]
    fn the_policy_carries_the_pin_and_the_lan_acknowledgement() {
        let plain = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let mut entry = ServerEntry::new("Rig", "https://10.0.0.5:8443");
        entry.pinned_sha256 = Some(plain.to_owned());
        let policy = policy_for(&entry).expect("a valid pin");
        assert_eq!(
            policy.pin.leaf_sha256().map(|pin| tls_pin::hex_lower(&pin)),
            Some(plain.to_owned())
        );
        assert!(!policy.allow_insecure_http);

        let mut lan = ServerEntry::new("LAN", "http://10.0.0.2:8080");
        lan.allows_insecure_http = true;
        assert!(policy_for(&lan).expect("no pin needed").allow_insecure_http);
    }

    /// A pinned server must build a client anywhere, without a system trust store being present.
    #[test]
    fn a_pinned_client_builds() {
        let policy = TrustPolicy {
            pin: ServerPin::Leaf { sha256: [7_u8; 32] },
            allow_insecure_http: false,
        };
        assert!(blocking_client(&policy).is_ok());
    }
}
