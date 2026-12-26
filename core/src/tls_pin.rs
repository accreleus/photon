//! Per-server transport trust for the signaling WebSocket (#102).
//!
//! Quasar is self-hosted. A server the player has explicitly reviewed and trusted must work on
//! *both* halves of the connection to it — the control plane and the signaling socket — or the
//! library lists an app that fails at launch. Before this module the two halves disagreed: the
//! shell's `ServerTrustEvaluator` honoured a per-server pinned certificate (SH-06), while the
//! engine's signaling connect was a plain `connect_async` against the system store.
//!
//! ## The rule
//!
//! Exactly two paths to trust, and nothing else:
//!
//! 1. The presented chain verifies against the public root store. The common case, and the only
//!    one a server with a real CA-issued certificate ever needs.
//! 2. That failed, **and** the presented leaf's DER hashes to the pin the player stored for this
//!    server, **and** the wall clock is inside that leaf's own validity window.
//!
//! Anything else is rejected. There is no "trust once", no per-connection escape hatch, and no
//! global bypass — a policy with no pin can only ever take path 1.
//!
//! ## Why identity rather than a name match
//!
//! Path 2 deliberately skips hostname verification and chain building. A pin is stored against one
//! server entry and already answers "is this the machine I set up"; byte-identity to the exact
//! certificate the player reviewed is a stronger statement than a name match, because there is
//! nothing for an attacker to substitute without that certificate's private key. It exists at all
//! because self-hosting tools mint decade-long self-signed certificates — which is what both
//! Quasar rigs present — and Apple rejects any server certificate over 398 days *before* anchors
//! are consulted, so no ordinary policy evaluation of one can succeed on the shell side either.
//!
//! Expiry is still enforced, here rather than by the chain builder, because path 2 never reaches a
//! chain builder. A pinned certificate that has actually expired is refused.
//!
//! ## The CA pin (#113)
//!
//! Path 2 has two shapes, because self-hosting produces two arrangements. A [`ServerPin::Leaf`] is
//! byte-identity to one reviewed certificate, as described above. A [`ServerPin::Ca`] is a private
//! authority: the presented chain is re-evaluated with that CA installed as the only trust anchor,
//! which is ordinary verification — chain building, validity, and hostname checking — against a
//! root the player chose instead of the public ones.
//!
//! The leaf path skips hostname verification and the CA path does not, and that asymmetry is
//! deliberate. Byte-identity to a specific certificate already answers "is this the machine I set
//! up", and the certificates self-hosting tools mint often carry no name worth matching. An
//! authority, by contrast, exists precisely to vouch for names, so accepting any certificate it
//! issued regardless of name would let one host authenticate as another.
//!
//! This used to be unimplementable here: [`TrustPolicy`] carried only the leaf's SHA-256, and
//! hashing a CA to compare against the presented leaf can only ever fail. The Swift evaluator has
//! had the CA path since SH-06, so a player who pinned a CA got a working control plane and a
//! signaling socket that refused — the same split between the two halves of one connection that
//! this module exists to close.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

use crate::failure_cause::CertificateReason;
use crate::media_candidate::{ServerPin, TrustPolicy};
use sha2::{Digest, Sha256};

/// Parse a pin as 32 hex bytes, tolerating the separators certificate tools print.
///
/// `openssl x509 -fingerprint` emits colon-separated uppercase; a copied fingerprint often picks
/// up spaces. Both mean the same 32 bytes, so both parse.
pub fn parse_pin(pin: &str) -> Result<[u8; 32], String> {
    // A pin reaches this from the network (the `X-Quasar-Certificate-Fingerprint` header) as well
    // as from a person, so it is decoded byte by byte and never sliced as a `str`: slicing at a
    // byte offset inside a multi-byte character would panic instead of returning this error.
    let digits: Vec<u8> = pin
        .bytes()
        .filter(|byte| !matches!(byte, b':' | b' ' | b'-'))
        .collect();
    if digits.len() != 64 {
        return Err(format!(
            "expected 32 hex bytes (64 characters), got {} bytes",
            digits.len()
        ));
    }
    let mut out = [0_u8; 32];
    for (byte, [high, low]) in out.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = (hex_value(*high)? << 4) | hex_value(*low)?;
    }
    Ok(out)
}

/// One ASCII hex digit's value. Anything else, including a byte of a multi-byte character, is the
/// "not hexadecimal" error.
fn hex_value(digit: u8) -> Result<u8, String> {
    match digit {
        b'0'..=b'9' => Ok(digit - b'0'),
        b'a'..=b'f' => Ok(digit - b'a' + 10),
        b'A'..=b'F' => Ok(digit - b'A' + 10),
        _ => Err("value is not hexadecimal".to_owned()),
    }
}

/// Lowercase hex, the form every fingerprint in this codebase is written in.
pub fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// SHA-256 of a certificate's DER encoding — the pin's definition.
pub fn fingerprint(der: &[u8]) -> [u8; 32] {
    Sha256::digest(der).into()
}

/// Decode a PEM document's DER bytes, taking the first `CERTIFICATE` block found.
///
/// Exists for CONNECT-SPEC Step 1: `GET /v1/tls/certificate.pem` returns the leaf as PEM, and a
/// server that has not yet grown the `X-Quasar-Certificate-Fingerprint` header still needs a pin
/// derivable from the body alone. Intentionally minimal — one block, `CERTIFICATE` only, no chain
/// handling — because the endpoint's contract is a single leaf, not a bundle.
pub fn der_from_pem(pem: &str) -> Result<Vec<u8>, String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let start = pem
        .find(BEGIN)
        .ok_or_else(|| "no PEM CERTIFICATE block found".to_owned())?
        + BEGIN.len();
    let end = pem[start..]
        .find(END)
        .ok_or_else(|| "PEM CERTIFICATE block has no END marker".to_owned())?
        + start;
    let body: String = pem[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(|error| format!("PEM body is not valid base64: {error}"))
}

/// Why the second path to trust, the pin, refused a certificate the public roots refused too.
#[derive(Debug)]
enum PinRefusal {
    NotPinned,
    Mismatch {
        presented: [u8; 32],
        expected: [u8; 32],
    },
    Unparseable(String),
    NotYetValid,
    Expired,
    /// The pinned authority's own verification of the chain.
    Authority(TlsError),
}

/// The start of every refusal here, up to the public roots' own reason. [`reason_in`] looks for
/// these words, so they are written once.
const REFUSED: &str = "server certificate rejected: not trusted by the public roots (";
/// What stands between the public roots' reason and the pinned authority's.
const NOT_BY_AUTHORITY: &str = "), and not issued by the pinned CA (";
/// How rustls begins each reason it has for refusing a certificate.
const PEER: &str = "invalid peer certificate: ";
const NOT_PINNED: &str = "no certificate is pinned for this server";
const PIN_MISMATCH: &str = " is not the pinned certificate ";
const PIN_NOT_YET_VALID: &str = "the pinned certificate is not valid yet";
const PIN_EXPIRED: &str = "the pinned certificate has expired";

impl PinRefusal {
    /// The handshake's error. rustls carries it to the caller as text, so the reason is read back
    /// from that text ([`read_failure`]).
    fn into_error(self, system: &TlsError) -> TlsError {
        TlsError::General(match self {
            PinRefusal::Authority(error) => format!("{REFUSED}{system}{NOT_BY_AUTHORITY}{error})"),
            other => format!("{REFUSED}{system}), and {other}"),
        })
    }
}

impl std::fmt::Display for PinRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PinRefusal::NotPinned => f.write_str(NOT_PINNED),
            PinRefusal::Mismatch {
                presented,
                expected,
            } => write!(
                f,
                "presented leaf {}{PIN_MISMATCH}{}",
                hex_lower(presented),
                hex_lower(expected),
            ),
            PinRefusal::Unparseable(error) => {
                write!(f, "pinned certificate could not be parsed: {error}")
            }
            PinRefusal::NotYetValid => f.write_str(PIN_NOT_YET_VALID),
            PinRefusal::Expired => f.write_str(PIN_EXPIRED),
            PinRefusal::Authority(error) => write!(f, "not issued by the pinned CA ({error})"),
        }
    }
}

#[derive(Debug)]
struct PinnedServerVerifier {
    /// Path 1. The ordinary public-root verifier, tried first and unmodified.
    system: Arc<WebPkiServerVerifier>,
    /// Path 2a. The SHA-256 of the exact certificate the player reviewed, when they pinned a leaf.
    pinned_leaf_sha256: Option<[u8; 32]>,
    /// Path 2b. A chain builder whose only trust anchor is the pinned CA, when they pinned one
    /// (#113).
    ///
    /// Built once, at configuration time, so a malformed CA is a configuration error the caller
    /// sees rather than a handshake that fails mysteriously later.
    pinned_ca: Option<Arc<WebPkiServerVerifier>>,
    provider: Arc<CryptoProvider>,
}

impl PinnedServerVerifier {
    /// Whether `end_entity` is the pinned certificate and is currently within its own validity
    /// window.
    ///
    /// An unreadable certificate, or one whose validity cannot be parsed, is not valid — never
    /// "valid forever". The DER is only parsed after the fingerprint matches, so an attacker's
    /// certificate is never fed to the parser at all.
    fn matches_pin(
        &self,
        end_entity: &CertificateDer<'_>,
        now: UnixTime,
    ) -> Result<(), PinRefusal> {
        let Some(expected) = self.pinned_leaf_sha256 else {
            return Err(PinRefusal::NotPinned);
        };
        let presented = fingerprint(end_entity.as_ref());
        if presented != expected {
            return Err(PinRefusal::Mismatch {
                presented,
                expected,
            });
        }
        let (_, parsed) = x509_parser::parse_x509_certificate(end_entity.as_ref())
            .map_err(|error| PinRefusal::Unparseable(error.to_string()))?;
        let now = now.as_secs() as i64;
        let validity = parsed.validity();
        if now < validity.not_before.timestamp() {
            return Err(PinRefusal::NotYetValid);
        }
        if now > validity.not_after.timestamp() {
            return Err(PinRefusal::Expired);
        }
        Ok(())
    }
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        // Path 1, always first. A chain the public roots already vouch for is trusted on ordinary
        // terms — full chain building, validity and hostname verification — and the pin is never
        // consulted, so pinning can only ever narrow trust, never widen it for a normal server.
        let system = match self.system.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => return Ok(verified),
            Err(error) => error,
        };

        // Path 2b: a pinned private CA. Ordinary verification with that CA as the only root —
        // chain building, validity, **and** hostname verification, none of it skipped. That is the
        // difference from the leaf path below and the reason it can be the more permissive of the
        // two without being weaker: a CA pin says "this authority may vouch for this server", and
        // vouching for a name is precisely what an authority does. Skipping the name check here
        // would let a certificate the pinned CA issued for one host authenticate another.
        if let Some(ca) = &self.pinned_ca {
            match ca.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            {
                Ok(verified) => return Ok(verified),
                Err(refused) => return Err(PinRefusal::Authority(refused).into_error(&system)),
            }
        }

        // Path 2a: a pinned leaf.
        match self.matches_pin(end_entity, now) {
            Ok(()) => Ok(ServerCertVerified::assertion()),
            Err(refused) => Err(refused.into_error(&system)),
        }
    }

    /// Signature checking stays with the crypto provider on every path. Pinning changes *who* is
    /// trusted, not *whether* the handshake is sound: a pinned peer that cannot prove possession
    /// of the certificate's private key is still rejected.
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

/// The public root store every path-1 evaluation is made against.
fn public_roots() -> RootCertStore {
    RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    }
}

/// Whether `der` parses as a certificate carrying `basicConstraints: CA=true` -- the one thing
/// webpki does not itself verify about a caller-supplied trust anchor (PR #158 review). A pin
/// installed as a CA anchor must actually be one: without this, a plain leaf certificate pinned
/// as `.ca` would still chain-build (webpki trusts whatever root it is handed), granting it
/// authority to vouch for any name rather than the byte-identity-only trust a leaf pin is meant
/// to carry.
fn require_ca_certificate(der: &[u8]) -> Result<(), String> {
    let (_, parsed) = x509_parser::parse_x509_certificate(der)
        .map_err(|error| format!("the pinned CA certificate could not be parsed: {error}"))?;
    let is_ca = parsed
        .basic_constraints()
        .map_err(|error| {
            format!("the pinned CA certificate's basicConstraints could not be read: {error}")
        })?
        .is_some_and(|extension| extension.value.ca);
    if !is_ca {
        return Err(
            "the pinned certificate does not carry basicConstraints CA=true -- pin the issuing \
             authority's own certificate, not a leaf, to trust it as a CA"
                .to_owned(),
        );
    }
    Ok(())
}

/// A rustls client configuration implementing [`TrustPolicy`].
///
/// One entry point for every TLS client in the workspace — the engine's signaling socket and the
/// harness's control-plane transport — so the two can never drift into disagreeing about what
/// "trusted" means, which is the whole complaint in #102.
pub fn client_config(policy: &TrustPolicy) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = server_verifier(policy, provider.clone())?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("protocol versions: {error}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// The verifier behind [`client_config`], for a client that builds its own configuration around
/// it: the WebTransport media connection needs TLS 1.3 only and its own ALPN, under the same trust
/// (OF2-P, `webtransport::trust`).
pub(crate) fn server_verifier(
    policy: &TrustPolicy,
    provider: Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, String> {
    let system =
        WebPkiServerVerifier::builder_with_provider(Arc::new(public_roots()), provider.clone())
            .build()
            .map_err(|error| format!("public root verifier: {error}"))?;
    // A CA pin becomes its own single-root chain builder. Built here rather than per handshake:
    // a CA that will not parse is a configuration mistake, and the caller should learn about it
    // when they set the policy, not on a connection attempt hours later.
    let pinned_ca = match &policy.pin {
        ServerPin::Ca { der } => {
            // PR #158 review: webpki does not check `basicConstraints` on a caller-supplied
            // anchor -- it will happily chain-build under a leaf certificate installed as a root,
            // which is not what "pin this authority" was meant to grant, and disagreed with the
            // Swift evaluator's `evaluateAgainstPin`, which also anchors without this check. A
            // pin that is not actually a CA is rejected here, at configuration time, rather than
            // silently accepted as an unusually permissive leaf pin.
            require_ca_certificate(der)?;
            let mut roots = RootCertStore::empty();
            roots
                .add(CertificateDer::from(der.clone()))
                .map_err(|error| format!("the pinned CA certificate is not usable: {error}"))?;
            Some(
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                    .build()
                    .map_err(|error| format!("pinned-CA verifier: {error}"))?,
            )
        }
        _ => None,
    };
    Ok(Arc::new(PinnedServerVerifier {
        system,
        pinned_leaf_sha256: policy.pin.leaf_sha256(),
        pinned_ca,
        provider,
    }))
}

/// A failed connection as one line, its causes included, and why the server's certificate was
/// refused when that is among them: the fix for that is a trust decision, for everything else a
/// retry. The line can name the server and what its certificate says; the reason cannot.
///
/// The rustls error is looked for in the cause chain first; the text is the fallback, because
/// hyper sometimes flattens it. Shared by every HTTP client built on [`client_config`].
pub fn read_failure(
    error: &(dyn std::error::Error + 'static),
) -> (String, Option<CertificateReason>) {
    let mut rendered = error.to_string();
    let mut certificate = None;
    let mut source = error.source();
    while let Some(cause) = source {
        rendered.push_str(": ");
        rendered.push_str(&cause.to_string());
        let tls = cause.downcast_ref::<rustls::Error>().or_else(|| {
            cause
                .downcast_ref::<std::io::Error>()
                .and_then(|io| io.get_ref())
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        });
        certificate = certificate.or_else(|| tls.and_then(certificate_reason));
        source = cause.source();
    }
    let lowered = rendered.to_lowercase();
    let named = lowered.contains("server certificate rejected")
        || lowered.contains("invalid peer certificate")
        || lowered.contains("unknownissuer");
    if certificate.is_none() && named {
        certificate = Some(reason_in(&rendered));
    }
    (rendered, certificate)
}

/// Why `error` refuses the server's certificate, or `None` when it is another error.
fn certificate_reason(error: &rustls::Error) -> Option<CertificateReason> {
    match error {
        rustls::Error::InvalidCertificate(refused) => Some(reason_of(refused)),
        // This module's verifier reports a refused pin as
        // `General("server certificate rejected…")`.
        rustls::Error::General(message) if message.starts_with("server certificate rejected") => {
            Some(reason_in(message))
        }
        _ => None,
    }
}

/// rustls's reasons, as the few a person can act on.
fn reason_of(refused: &CertificateError) -> CertificateReason {
    match refused {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            CertificateReason::Expired
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            CertificateReason::NotYetValid
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            CertificateReason::WrongName
        }
        CertificateError::UnknownIssuer => CertificateReason::UnknownIssuer,
        _ => CertificateReason::Other,
    }
}

/// The reason in a text this module's verifier wrote ([`PinRefusal::into_error`]), or that holds
/// one of rustls's.
///
/// The pin's reason counts before the public roots': with a pin, theirs is the expected refusal
/// of a private certificate. A text can also hold names the server chose for its certificate.
/// Read wrongly because of one, it gives another reason, and never a piece of the text.
fn reason_in(text: &str) -> CertificateReason {
    let Some((_, refused)) = text.split_once(REFUSED) else {
        return rustls_reason_in(text);
    };
    if let Some((_, by_authority)) = refused.rsplit_once(NOT_BY_AUTHORITY) {
        // An authority is found by its name. Another one of the same name (the pinned authority
        // made anew, say) is then refused for the signature, or for the kind of its key.
        return match rustls_word_in(by_authority) {
            Some(
                "UnknownIssuer"
                | "BadSignature"
                | "UnsupportedSignatureAlgorithmForPublicKeyContext",
            ) => CertificateReason::NotFromPinnedAuthority,
            _ => rustls_reason_in(by_authority),
        };
    }
    if refused.ends_with(NOT_PINNED) {
        rustls_reason_in(refused)
    } else if refused.ends_with(PIN_EXPIRED) {
        CertificateReason::Expired
    } else if refused.ends_with(PIN_NOT_YET_VALID) {
        CertificateReason::NotYetValid
    } else if refused.contains(PIN_MISMATCH) {
        CertificateReason::PinMismatch
    } else {
        CertificateReason::Other
    }
}

/// The first word of rustls's own for refusing a certificate: the name of its error, except for the
/// ones it has a sentence for.
fn rustls_word_in(text: &str) -> Option<&str> {
    let (_, words) = text.split_once(PEER)?;
    words.split(|c: char| !c.is_ascii_alphanumeric()).next()
}

/// [`reason_of`], from rustls's own words for the same error.
fn rustls_reason_in(text: &str) -> CertificateReason {
    let Some((_, words)) = text.split_once(PEER) else {
        return CertificateReason::Other;
    };
    for (start, reason) in [
        ("certificate expired:", CertificateReason::Expired),
        ("certificate not valid yet:", CertificateReason::NotYetValid),
        (
            "certificate not valid for name ",
            CertificateReason::WrongName,
        ),
    ] {
        if words.starts_with(start) {
            return reason;
        }
    }
    match rustls_word_in(text) {
        Some("Expired") => CertificateReason::Expired,
        Some("NotValidYet") => CertificateReason::NotYetValid,
        Some("NotValidForName") => CertificateReason::WrongName,
        Some("UnknownIssuer") => CertificateReason::UnknownIssuer,
        _ => CertificateReason::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verifier(pin: Option<[u8; 32]>) -> PinnedServerVerifier {
        verifier_with(pin, None)
    }

    fn verifier_with(
        pin: Option<[u8; 32]>,
        pinned_ca: Option<Arc<WebPkiServerVerifier>>,
    ) -> PinnedServerVerifier {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        PinnedServerVerifier {
            system: WebPkiServerVerifier::builder_with_provider(
                Arc::new(public_roots()),
                provider.clone(),
            )
            .build()
            .unwrap(),
            pinned_leaf_sha256: pin,
            pinned_ca,
            provider,
        }
    }

    /// A self-signed certificate with a caller-chosen validity window, so expiry is asserted
    /// against a real certificate rather than a hand-written DER blob.
    fn self_signed(not_before_days: i64, not_after_days: i64) -> CertificateDer<'static> {
        let mut params = rcgen::CertificateParams::new(vec!["photon.test".into()]).unwrap();
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now + time::Duration::days(not_before_days);
        params.not_after = now + time::Duration::days(not_after_days);
        let key = rcgen::KeyPair::generate().unwrap();
        CertificateDer::from(params.self_signed(&key).unwrap().der().to_vec())
    }

    /// A private CA and a leaf it issued for `name`, as a self-hosting operator would have.
    ///
    /// Generated rather than checked in: a fixture CA would expire, and the point of these tests
    /// is the chain-building, which needs a real signature over a real subject.
    fn issued_pair(name: &str) -> (CertificateDer<'static>, CertificateDer<'static>) {
        let mut ca_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Photon Test CA");
        let now = time::OffsetDateTime::now_utc();
        ca_params.not_before = now - time::Duration::days(1);
        ca_params.not_after = now + time::Duration::days(365);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);

        let mut leaf_params = rcgen::CertificateParams::new(vec![name.into()]).unwrap();
        leaf_params.not_before = now - time::Duration::days(1);
        leaf_params.not_after = now + time::Duration::days(30);
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

        (
            CertificateDer::from(ca.der().to_vec()),
            CertificateDer::from(leaf.der().to_vec()),
        )
    }

    /// A root, an intermediate it signed, and a leaf the intermediate signed.
    ///
    /// The realistic shape for anyone who set up a private PKI properly rather than issuing
    /// straight off the root: the chain has to be *built*, not merely compared, and the
    /// intermediate arrives on the wire rather than from the pin.
    fn issued_chain(
        name: &str,
    ) -> (
        CertificateDer<'static>,
        CertificateDer<'static>,
        CertificateDer<'static>,
    ) {
        let now = time::OffsetDateTime::now_utc();

        let mut root_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        root_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        root_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Photon Test Root");
        root_params.not_before = now - time::Duration::days(1);
        root_params.not_after = now + time::Duration::days(365);
        let root_key = rcgen::KeyPair::generate().unwrap();
        let root = root_params.self_signed(&root_key).unwrap();
        let root_issuer = rcgen::Issuer::new(root_params, root_key);

        let mut mid_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        mid_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        mid_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Photon Test Intermediate");
        mid_params.not_before = now - time::Duration::days(1);
        mid_params.not_after = now + time::Duration::days(180);
        let mid_key = rcgen::KeyPair::generate().unwrap();
        let mid = mid_params.signed_by(&mid_key, &root_issuer).unwrap();
        let mid_issuer = rcgen::Issuer::new(mid_params, mid_key);

        let mut leaf_params = rcgen::CertificateParams::new(vec![name.into()]).unwrap();
        leaf_params.not_before = now - time::Duration::days(1);
        leaf_params.not_after = now + time::Duration::days(30);
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &mid_issuer).unwrap();

        (
            CertificateDer::from(root.der().to_vec()),
            CertificateDer::from(mid.der().to_vec()),
            CertificateDer::from(leaf.der().to_vec()),
        )
    }

    /// The verifier `client_config` would build for this policy, so the tests exercise the wiring
    /// rather than a hand-assembled struct.
    fn ca_verifier(ca: &CertificateDer<'static>) -> PinnedServerVerifier {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(ca.clone()).unwrap();
        verifier_with(
            None,
            Some(
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
                    .build()
                    .unwrap(),
            ),
        )
    }

    fn server_name(name: &'static str) -> ServerName<'static> {
        ServerName::try_from(name).unwrap()
    }

    fn now() -> UnixTime {
        UnixTime::since_unix_epoch(
            crate::timing::SystemTime::now()
                .duration_since(crate::timing::UNIX_EPOCH)
                .unwrap(),
        )
    }

    #[test]
    fn pins_parse_in_the_shapes_certificate_tools_actually_print() {
        let plain = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected = parse_pin(plain).unwrap();
        assert_eq!(hex_lower(&expected), plain);
        // `openssl x509 -fingerprint` prints colon-separated uppercase.
        let colonised = plain
            .to_uppercase()
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(parse_pin(&colonised).unwrap(), expected);
    }

    #[test]
    fn malformed_pins_are_rejected_rather_than_padded() {
        assert!(parse_pin("").is_err());
        assert!(parse_pin("abcd").is_err());
        assert!(parse_pin(&"z".repeat(64)).is_err());
    }

    /// A pin can arrive from the server (`X-Quasar-Certificate-Fingerprint`). 64 bytes that are
    /// not 64 ASCII characters must be the parse error, not a panic on a `str` slice that lands
    /// inside a character.
    #[test]
    fn multi_byte_characters_are_an_error_not_a_panic() {
        let header = format!("a\u{e9}{}", "a".repeat(61));
        assert_eq!(header.len(), 64, "the length check alone must not catch it");
        assert_eq!(
            parse_pin(&header),
            Err("value is not hexadecimal".to_owned())
        );
        for hostile in [
            "\u{e9}".repeat(32),
            format!("{}\u{1F600}", "a".repeat(60)),
            format!("{}\u{0}", "a".repeat(63)),
        ] {
            assert!(parse_pin(&hostile).is_err(), "{hostile:?}");
        }
    }

    /// Path 2: the certificate the player pinned is accepted, whatever the public roots think of
    /// it. This is the self-hosted case the whole module exists for.
    #[test]
    fn the_pinned_leaf_is_accepted_although_no_public_root_vouches_for_it() {
        // A decade — exactly the shape self-hosting tools generate, and what no ordinary policy
        // evaluation would accept.
        let cert = self_signed(-1, 3650);
        let verifier = verifier(Some(fingerprint(cert.as_ref())));
        verifier
            .matches_pin(&cert, now())
            .expect("the pinned certificate must be trusted");
    }

    /// The direction that matters. A verifier that accepted everything would look identical in a
    /// passing live run, so each way of not being the pinned certificate is asserted separately.
    #[test]
    fn nothing_but_the_pinned_leaf_is_accepted() {
        let cert = self_signed(-1, 3650);
        let pin = fingerprint(cert.as_ref());

        // A different certificate against the same pin.
        let other = self_signed(-1, 3650);
        let error = verifier(Some(pin))
            .matches_pin(&other, now())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not the pinned certificate"), "{error}");

        // One flipped byte is a different certificate.
        let mut nearly = cert.as_ref().to_vec();
        nearly[20] ^= 0x01;
        assert!(verifier(Some(pin))
            .matches_pin(&CertificateDer::from(nearly), now())
            .is_err());

        // The right certificate against the wrong pin.
        let mut wrong = pin;
        wrong[31] ^= 0xff;
        assert!(verifier(Some(wrong)).matches_pin(&cert, now()).is_err());

        // And no pin at all can never reach path 2.
        let error = verifier(None)
            .matches_pin(&cert, now())
            .unwrap_err()
            .to_string();
        assert!(error.contains("no certificate is pinned"), "{error}");
    }

    /// Expiry is enforced on the pin path, which never reaches a chain builder that would do it.
    #[test]
    fn an_expired_or_not_yet_valid_pinned_certificate_is_refused() {
        let expired = self_signed(-30, -1);
        let error = verifier(Some(fingerprint(expired.as_ref())))
            .matches_pin(&expired, now())
            .unwrap_err()
            .to_string();
        assert!(error.contains("expired"), "{error}");

        let future = self_signed(10, 3650);
        let error = verifier(Some(fingerprint(future.as_ref())))
            .matches_pin(&future, now())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not valid yet"), "{error}");
    }

    /// What rustls can say of a certificate, with a name in it where it has one, and the reason.
    fn refusals() -> Vec<(CertificateError, CertificateReason)> {
        let at = |secs| UnixTime::since_unix_epoch(std::time::Duration::from_secs(secs));
        vec![
            (CertificateError::Expired, CertificateReason::Expired),
            (
                CertificateError::ExpiredContext {
                    time: at(20),
                    not_after: at(10),
                },
                CertificateReason::Expired,
            ),
            (
                CertificateError::NotValidYet,
                CertificateReason::NotYetValid,
            ),
            (
                CertificateError::NotValidYetContext {
                    time: at(10),
                    not_before: at(20),
                },
                CertificateReason::NotYetValid,
            ),
            (
                CertificateError::NotValidForName,
                CertificateReason::WrongName,
            ),
            (
                CertificateError::NotValidForNameContext {
                    expected: ServerName::try_from("asked.example").unwrap(),
                    presented: vec!["DnsName(\"named.example\")".into()],
                },
                CertificateReason::WrongName,
            ),
            (
                CertificateError::UnknownIssuer,
                CertificateReason::UnknownIssuer,
            ),
            // Begins like another one.
            (
                CertificateError::ExpiredRevocationList,
                CertificateReason::Other,
            ),
            (CertificateError::Revoked, CertificateReason::Other),
            (CertificateError::BadSignature, CertificateReason::Other),
        ]
    }

    /// An authority is found by its name and known by its key. One of the same name with another
    /// key, of the same kind or not, is not the pinned one, and the reason says so.
    #[test]
    fn a_namesake_of_the_pinned_authority_is_not_the_pinned_authority() {
        let (ca, leaf) = issued_pair("photon.test");
        let refusal = |pinned: &CertificateDer<'static>| {
            ca_verifier(pinned)
                .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], now())
                .map(|_| ())
        };
        refusal(&ca).expect("its own authority");

        let of_another_kind = {
            let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
            params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            params
                .distinguished_name
                .push(rcgen::DnType::CommonName, "Photon Test CA");
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
            CertificateDer::from(params.self_signed(&key).unwrap().der().to_vec())
        };
        for (namesake, theirs) in [
            (issued_pair("photon.test").0, "BadSignature"),
            (
                of_another_kind,
                "UnsupportedSignatureAlgorithmForPublicKeyContext",
            ),
        ] {
            let error = refusal(&namesake).unwrap_err();
            assert!(error.to_string().contains(theirs), "{error}");
            assert_eq!(
                certificate_reason(&error),
                Some(CertificateReason::NotFromPinnedAuthority),
                "{error}"
            );
        }
    }

    /// The reason read from the text is the one the error had. rustls carries the verifier's error
    /// to the caller as text, so a new wording there, or here, must fail this test.
    #[test]
    fn a_refusal_read_back_from_its_text_has_the_same_reason() {
        for (refused, reason) in refusals() {
            assert_eq!(reason_of(&refused), reason, "{refused:?}");
            let system = TlsError::InvalidCertificate(refused.clone());
            assert_eq!(rustls_reason_in(&system.to_string()), reason, "{system}");
            // As it stands in a line of causes.
            assert_eq!(reason_in(&format!("connect: {system}")), reason, "{system}");

            let read = |refusal: PinRefusal| certificate_reason(&refusal.into_error(&system));
            assert_eq!(read(PinRefusal::NotPinned), Some(reason), "{system}");
            // With a pin, the public roots' reason is not the one that counts.
            assert_eq!(
                read(PinRefusal::Mismatch {
                    presented: [1; 32],
                    expected: [2; 32],
                }),
                Some(CertificateReason::PinMismatch)
            );
            assert_eq!(read(PinRefusal::Expired), Some(CertificateReason::Expired));
            assert_eq!(
                read(PinRefusal::NotYetValid),
                Some(CertificateReason::NotYetValid)
            );
            assert_eq!(
                read(PinRefusal::Unparseable("der".into())),
                Some(CertificateReason::Other)
            );
            for (by_authority, theirs) in refusals() {
                let expected = match by_authority {
                    CertificateError::UnknownIssuer | CertificateError::BadSignature => {
                        CertificateReason::NotFromPinnedAuthority
                    }
                    _ => theirs,
                };
                let error = TlsError::InvalidCertificate(by_authority);
                assert_eq!(
                    read(PinRefusal::Authority(error.clone())),
                    Some(expected),
                    "{error}"
                );
            }
        }
        assert_eq!(
            certificate_reason(&TlsError::General("something else".into())),
            None
        );
    }

    /// The words of a refusal are those the add-server form shows under Details.
    #[test]
    fn a_refusal_says_what_it_always_said() {
        let system = TlsError::InvalidCertificate(CertificateError::UnknownIssuer);
        let says = |refusal: PinRefusal| match refusal.into_error(&system) {
            TlsError::General(message) => message,
            other => panic!("{other:?}"),
        };
        let roots = "server certificate rejected: not trusted by the public roots (invalid peer \
                     certificate: UnknownIssuer), and ";
        for (refusal, rest) in [
            (
                PinRefusal::NotPinned,
                "no certificate is pinned for this server".to_owned(),
            ),
            (
                PinRefusal::Mismatch {
                    presented: [0xab; 32],
                    expected: [0x01; 32],
                },
                format!(
                    "presented leaf {} is not the pinned certificate {}",
                    "ab".repeat(32),
                    "01".repeat(32)
                ),
            ),
            (
                PinRefusal::Unparseable("der".into()),
                "pinned certificate could not be parsed: der".to_owned(),
            ),
            (
                PinRefusal::NotYetValid,
                "the pinned certificate is not valid yet".to_owned(),
            ),
            (
                PinRefusal::Expired,
                "the pinned certificate has expired".to_owned(),
            ),
            (
                PinRefusal::Authority(TlsError::InvalidCertificate(CertificateError::Expired)),
                "not issued by the pinned CA (invalid peer certificate: Expired)".to_owned(),
            ),
        ] {
            assert_eq!(says(refusal), format!("{roots}{rest}"));
        }
    }

    /// `ws://` is a per-server acknowledgement, not a global switch.
    #[test]
    fn unencrypted_signaling_needs_the_per_server_acknowledgement() {
        let strict = TrustPolicy::system_roots_only();
        assert!(strict.permits_scheme("wss").is_ok());
        let error = strict.permits_scheme("ws").unwrap_err();
        assert!(error.contains("LAN acknowledgement"), "{error}");

        let acknowledged = TrustPolicy {
            allow_insecure_http: true,
            ..TrustPolicy::default()
        };
        assert!(acknowledged.permits_scheme("ws").is_ok());
        assert!(acknowledged.permits_scheme("wss").is_ok());

        // Neither policy invents support for a scheme that is not a WebSocket.
        assert!(acknowledged.permits_scheme("file").is_err());
    }

    fn verify(
        verifier: &PinnedServerVerifier,
        cert: &CertificateDer<'_>,
        host: &'static str,
    ) -> Result<(), TlsError> {
        verifier
            .verify_server_cert(cert, &[], &ServerName::try_from(host).unwrap(), &[], now())
            .map(|_| ())
    }

    /// Path 1 is tried first and, when it succeeds, the pin is never consulted — so pinning can
    /// only ever narrow trust for a normal server, never widen it.
    ///
    /// Asserted from the failure text: a rejection that reached the pin says so, and one that
    /// never did cannot. A publicly trusted certificate is not available to a unit test, so this
    /// asserts the ordering on the failing side, which is where a wrong order would do harm — a
    /// verifier that consulted the pin *first* would accept a pinned certificate for a hostname
    /// it was never issued for.
    #[test]
    fn the_public_roots_are_consulted_before_the_pin() {
        let cert = self_signed(-1, 3650);
        let error = verify(
            &verifier(Some(fingerprint(cert.as_ref()))),
            &cert,
            "photon.test",
        )
        .err()
        .map(|error| error.to_string());
        // The pinned certificate is accepted, so there is no error at all — and the message that
        // would appear if it were rejected names both paths in order.
        assert!(error.is_none(), "the pinned leaf must verify: {error:?}");

        let other = self_signed(-1, 3650);
        let error = verify(
            &verifier(Some(fingerprint(cert.as_ref()))),
            &other,
            "photon.test",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("not trusted by the public roots"),
            "the public-root verdict must be reported first: {error}"
        );
        assert!(
            error.contains("not the pinned certificate"),
            "and the pin verdict second: {error}"
        );
    }

    /// The pin path deliberately ignores the hostname — a pin is stored per server entry and
    /// already answers "is this the machine I set up", and rig certificates are issued for names
    /// and addresses that do not always match the URL the player typed.
    ///
    /// This is the deliberate difference from path 1, which does check the name, so it is
    /// asserted rather than left to be discovered: the same certificate is accepted under a
    /// hostname it was never issued for **because** it is the pinned one.
    #[test]
    fn the_pin_path_accepts_a_hostname_the_certificate_was_not_issued_for() {
        let cert = self_signed(-1, 3650); // issued for `photon.test`
        let pinned = verifier(Some(fingerprint(cert.as_ref())));
        verify(&pinned, &cert, "10.0.0.5")
            .expect("a pinned certificate is trusted by identity, not by name");

        // And an unpinned verifier rejects it whatever the name, so the acceptance above is the
        // pin doing the work rather than the hostname check being absent everywhere.
        let error = verify(&verifier(None), &cert, "photon.test")
            .unwrap_err()
            .to_string();
        assert!(error.contains("no certificate is pinned"), "{error}");
    }

    /// The default is the strict one. A policy nobody configured must not be the permissive case.
    #[test]
    fn the_default_policy_trusts_only_the_public_roots() {
        let policy = TrustPolicy::default();
        assert_eq!(policy.pin, ServerPin::None);
        assert!(!policy.allow_insecure_http);
        assert!(client_config(&policy).is_ok());
    }

    // --- #113: the CA pin ---------------------------------------------------------------

    /// A leaf the pinned CA issued is trusted, though no public root has ever heard of it.
    #[test]
    fn a_certificate_issued_by_the_pinned_ca_is_accepted() {
        let (ca, leaf) = issued_pair("photon.test");
        let verifier = ca_verifier(&ca);

        verifier
            .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], now())
            .expect("a leaf the pinned CA issued must be trusted");
    }

    /// And one it did not issue is not, even though it is a perfectly well-formed certificate.
    ///
    /// This is the direction that matters: a CA pin must narrow trust to that authority, not
    /// widen it to anything self-signed.
    #[test]
    fn a_certificate_the_pinned_ca_did_not_issue_is_refused() {
        let (ca, _) = issued_pair("photon.test");
        let (_, stranger) = issued_pair("photon.test");
        let verifier = ca_verifier(&ca);

        let error = verifier
            .verify_server_cert(&stranger, &[], &server_name("photon.test"), &[], now())
            .expect_err("a leaf from another CA must be refused");
        assert!(
            error.to_string().contains("pinned CA"),
            "the refusal should say which path rejected it: {error}"
        );
    }

    /// The CA path verifies the **name**, unlike the leaf path.
    ///
    /// An authority exists to vouch for names; accepting any certificate it issued regardless of
    /// name would let one host it serves authenticate as another.
    #[test]
    fn the_ca_path_still_checks_the_hostname() {
        let (ca, leaf) = issued_pair("photon.test");
        let verifier = ca_verifier(&ca);

        verifier
            .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], now())
            .expect("the name it was issued for is accepted");
        verifier
            .verify_server_cert(&leaf, &[], &server_name("other.test"), &[], now())
            .expect_err("a different hostname must be refused even under a pinned CA");
    }

    /// An expired leaf is refused by the CA path, which does its own validity checking.
    #[test]
    fn the_ca_path_refuses_a_leaf_outside_its_validity_window() {
        let (ca, leaf) = issued_pair("photon.test");
        let verifier = ca_verifier(&ca);
        // Two years on: the CA is still within its window, the leaf's thirty days are long gone.
        let later = UnixTime::since_unix_epoch(crate::timing::Duration::from_secs(
            now().as_secs() + 60 * 60 * 24 * 730,
        ));

        verifier
            .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], later)
            .expect_err("an expired leaf must be refused under a pinned CA");
    }

    /// `client_config` builds the CA path from a policy, and rejects a CA it cannot use.
    #[test]
    fn a_ca_policy_builds_a_config_and_a_malformed_one_is_a_configuration_error() {
        let (ca, _) = issued_pair("photon.test");
        client_config(&TrustPolicy {
            pin: ServerPin::Ca {
                der: ca.as_ref().to_vec(),
            },
            allow_insecure_http: false,
        })
        .expect("a CA pin must produce a usable client config");

        let error = client_config(&TrustPolicy {
            pin: ServerPin::Ca {
                der: b"not a certificate".to_vec(),
            },
            allow_insecure_http: false,
        })
        .expect_err("an unusable CA must be reported when the policy is set");
        assert!(
            error.contains("pinned CA"),
            "the error should name the CA: {error}"
        );
    }

    /// PR #158 review: webpki does not itself check `basicConstraints` on a caller-supplied
    /// anchor, so a plain leaf certificate installed as a `.ca` pin would otherwise still
    /// chain-build — granting it authority to vouch for arbitrary names, which is not what
    /// pinning "this authority" is meant to mean, and disagreed with the Swift evaluator. Uses a
    /// genuine leaf DER (`issued_pair`'s issued leaf, not a hand-written blob), so this proves the
    /// rejection is a real `basicConstraints` check, not merely "this parses as a certificate".
    #[test]
    fn a_leaf_certificate_pinned_as_a_ca_is_rejected() {
        let (_, leaf) = issued_pair("photon.test");
        let error = client_config(&TrustPolicy {
            pin: ServerPin::Ca {
                der: leaf.as_ref().to_vec(),
            },
            allow_insecure_http: false,
        })
        .expect_err("a leaf certificate pinned as a CA must be rejected at configuration time");
        assert!(
            error.contains("CA=true") || error.contains("basicConstraints"),
            "the error should name the actual problem (missing CA basicConstraints): {error}"
        );

        // The genuine CA from the same fixture pair must still be accepted — this is a
        // basicConstraints check, not a blanket rejection of anything from `issued_pair`.
        let (ca, _) = issued_pair("photon.test");
        client_config(&TrustPolicy {
            pin: ServerPin::Ca {
                der: ca.as_ref().to_vec(),
            },
            allow_insecure_http: false,
        })
        .expect("a genuine CA certificate must still be accepted");
    }

    /// The two pin kinds stay distinct: a CA pin is not a leaf pin, and the leaf path is not
    /// consulted for it.
    #[test]
    fn a_ca_pin_does_not_masquerade_as_a_leaf_pin() {
        let (ca, leaf) = issued_pair("photon.test");
        let ca_pin = ServerPin::Ca {
            der: ca.as_ref().to_vec(),
        };
        assert_eq!(ca_pin.leaf_sha256(), None);
        assert_eq!(ca_pin.kind(), "ca");
        assert!(ca_pin.is_pinned());

        // Hashing the CA and pinning *that* as a leaf is the mistake this change exists to make
        // impossible: it can never match, because what is presented is the leaf.
        let mistaken = verifier(Some(fingerprint(ca.as_ref())));
        mistaken
            .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], now())
            .expect_err("a CA hashed as a leaf pin can never match the presented leaf");
    }

    /// A chain the pinned root signed *through an intermediate* verifies.
    ///
    /// The pin is the root; the intermediate arrives on the wire. Anyone who set up a private PKI
    /// properly issues this way, and a verifier that only compared the leaf to the pin — or only
    /// handled a one-hop chain — would reject every one of them.
    #[test]
    fn a_chain_through_an_intermediate_verifies_against_the_pinned_root() {
        let (root, intermediate, leaf) = issued_chain("photon.test");
        let verifier = ca_verifier(&root);

        verifier
            .verify_server_cert(
                &leaf,
                std::slice::from_ref(&intermediate),
                &server_name("photon.test"),
                &[],
                now(),
            )
            .expect("a chain the pinned root signed through an intermediate must verify");

        // And without the intermediate there is no chain to build, so it must not verify.
        verifier
            .verify_server_cert(&leaf, &[], &server_name("photon.test"), &[], now())
            .expect_err("an incomplete chain must not verify against the pinned root");
    }

    /// A rig reached by IP address, which is how a LAN server is usually addressed.
    ///
    /// `ServerName::IpAddress` takes a different path through webpki than a DNS name, and the CA
    /// pin has to hold up on it: a private CA issuing for `192.168.x.x` is exactly the
    /// self-hosting case this feature exists for.
    #[test]
    fn the_ca_path_handles_an_ip_server_name() {
        let (ca, leaf) = issued_pair("192.168.1.10");
        let verifier = ca_verifier(&ca);
        let ip = ServerName::try_from("192.168.1.10").expect("an IP server name");
        assert!(
            matches!(ip, ServerName::IpAddress(_)),
            "the test must exercise the IP path, not the DNS one"
        );

        verifier
            .verify_server_cert(&leaf, &[], &ip, &[], now())
            .expect("a CA-issued certificate for this address must verify");

        // A different address on the same CA is still a different server.
        let other = ServerName::try_from("192.168.1.11").expect("an IP server name");
        verifier
            .verify_server_cert(&leaf, &[], &other, &[], now())
            .expect_err("a certificate issued for another address must be refused");
    }

    #[test]
    fn der_from_pem_round_trips_a_certificate_block() {
        let (_, leaf) = issued_pair("photon.test");
        let der = leaf.to_vec();
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&der);
        // Wrapped at 64 columns, the way every real PEM emitter does it, so the parser is proven
        // against line-wrapped input rather than one convenient long line.
        let mut wrapped = String::new();
        for chunk in encoded.as_bytes().chunks(64) {
            wrapped.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
            wrapped.push('\n');
        }
        let pem = format!("-----BEGIN CERTIFICATE-----\n{wrapped}-----END CERTIFICATE-----\n");

        let decoded = der_from_pem(&pem).expect("a well-formed PEM block must decode");
        assert_eq!(decoded, der);
        assert_eq!(fingerprint(&decoded), fingerprint(&der));
    }

    #[test]
    fn der_from_pem_rejects_a_body_with_no_certificate_block() {
        assert!(der_from_pem("not a certificate").is_err());
    }
}
