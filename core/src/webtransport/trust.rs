//! Who the WebTransport media connection trusts (`docs/spec/photon-pyrowave-webtransport.md` §3).
//!
//! The URL is the agent's or an edge's, never the control plane's (`control-api.md`
//! §WebTransport endpoint), so the rule follows the launch response:
//!
//! 1. **`cert_hashes` non-empty (direct mode).** Only a leaf whose DER SHA-256 is one of them is
//!    trusted, as the browser's `serverCertificateHashes` does, and only under the browser's
//!    rules for those certificates (`transport-webtransport.md` §Certificates): inside its own
//!    validity window, a window of at most 14 days, an ECDSA P-256 key. Hostname and chain are
//!    not checked, as on `tls_pin`'s leaf path; public roots are not consulted.
//! 2. **`cert_hashes` empty (edge mode).** The control plane's own policy, [`TrustPolicy`]:
//!    public roots first, then the player's stored pin for this server (a self-hosted edge that
//!    reuses the control plane's certificate). A server with no pin gets public roots only.
//!
//! Either way the connection is TLS 1.3 with ALPN `h3`, and signature checks stay with the
//! crypto provider.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme};

use crate::media_candidate::TrustPolicy;
use crate::tls_pin::{fingerprint, hex_lower};

/// §Certificates: a validity period of at most 14 days.
pub const MAX_VALIDITY_SECS: i64 = 14 * 24 * 3600;

const OID_EC_PUBLIC_KEY: &str = "1.2.840.10045.2.1";
const OID_P256: &str = "1.2.840.10045.3.1.7";

#[derive(Debug)]
struct CertHashVerifier {
    hashes: Vec<[u8; 32]>,
    provider: Arc<CryptoProvider>,
}

/// Whether `der` is acceptable under `serverCertificateHashes` rules at `now` (Unix seconds).
pub fn check_hashed_leaf(der: &[u8], hashes: &[[u8; 32]], now: i64) -> Result<(), String> {
    let presented = fingerprint(der);
    if !hashes.contains(&presented) {
        return Err(format!(
            "presented leaf {} is none of the {} hash(es) the launch named",
            hex_lower(&presented),
            hashes.len()
        ));
    }
    let (_, cert) = x509_parser::parse_x509_certificate(der)
        .map_err(|e| format!("the hashed certificate could not be parsed: {e}"))?;
    let validity = cert.validity();
    let (from, to) = (
        validity.not_before.timestamp(),
        validity.not_after.timestamp(),
    );
    if now < from {
        return Err("the hashed certificate is not valid yet".into());
    }
    if now > to {
        return Err("the hashed certificate has expired".into());
    }
    if to - from > MAX_VALIDITY_SECS {
        return Err("the hashed certificate is valid for more than 14 days".into());
    }
    let spki = cert.public_key();
    let curve = spki
        .algorithm
        .parameters
        .as_ref()
        .and_then(|p| p.as_oid().ok())
        .map(|o| o.to_id_string());
    if spki.algorithm.algorithm.to_id_string() != OID_EC_PUBLIC_KEY
        || curve.as_deref() != Some(OID_P256)
    {
        return Err("the hashed certificate's key is not ECDSA P-256".into());
    }
    Ok(())
}

impl ServerCertVerifier for CertHashVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        check_hashed_leaf(end_entity.as_ref(), &self.hashes, now.as_secs() as i64)
            .map(|()| ServerCertVerified::assertion())
            .map_err(|e| TlsError::General(format!("WebTransport certificate rejected: {e}")))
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

/// Decodes `transport_options.webtransport.cert_hashes` (`sha-256`, base64). Any other
/// algorithm, or a value that is not 32 bytes, is an error: the launch would be unverifiable.
pub fn decode_cert_hashes<'a>(
    hashes: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<[u8; 32]>, String> {
    use base64::Engine;
    hashes
        .into_iter()
        .map(|(algorithm, value)| {
            if algorithm != "sha-256" {
                return Err(format!(
                    "unsupported certificate hash algorithm {algorithm}"
                ));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|e| format!("certificate hash is not base64: {e}"))?;
            <[u8; 32]>::try_from(bytes.as_slice())
                .map_err(|_| format!("certificate hash of {} bytes", bytes.len()))
        })
        .collect()
}

/// The TLS configuration for one WebTransport connection.
pub fn client_tls(cert_hashes: &[[u8; 32]], policy: &TrustPolicy) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier: Arc<dyn ServerCertVerifier> = if cert_hashes.is_empty() {
        crate::tls_pin::server_verifier(policy, provider.clone())?
    } else {
        Arc::new(CertHashVerifier {
            hashes: cert_hashes.to_vec(),
            provider: provider.clone(),
        })
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("protocol versions: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h3".to_vec()];
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, KeyPair};

    fn cert(alg: &'static rcgen::SignatureAlgorithm, days: i64, start_offset_days: i64) -> Vec<u8> {
        let key = KeyPair::generate_for(alg).unwrap();
        let mut params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        let start = time::OffsetDateTime::now_utc() + time::Duration::days(start_offset_days);
        params.not_before = start;
        params.not_after = start + time::Duration::days(days);
        params.self_signed(&key).unwrap().der().to_vec()
    }

    fn now() -> i64 {
        time::OffsetDateTime::now_utc().unix_timestamp()
    }

    #[test]
    fn a_hashed_p256_leaf_inside_its_window_is_trusted() {
        let der = cert(&rcgen::PKCS_ECDSA_P256_SHA256, 13, 0);
        assert_eq!(
            check_hashed_leaf(&der, &[[0; 32], fingerprint(&der)], now() + 60),
            Ok(())
        );
    }

    #[test]
    fn everything_else_is_refused() {
        let good = cert(&rcgen::PKCS_ECDSA_P256_SHA256, 13, 0);
        assert!(check_hashed_leaf(&good, &[[0; 32]], now() + 60)
            .unwrap_err()
            .contains("none of"));
        let long = cert(&rcgen::PKCS_ECDSA_P256_SHA256, 30, 0);
        assert!(check_hashed_leaf(&long, &[fingerprint(&long)], now() + 60)
            .unwrap_err()
            .contains("14 days"));
        let expired = cert(&rcgen::PKCS_ECDSA_P256_SHA256, 5, -10);
        assert!(check_hashed_leaf(&expired, &[fingerprint(&expired)], now())
            .unwrap_err()
            .contains("expired"));
        let early = cert(&rcgen::PKCS_ECDSA_P256_SHA256, 5, 2);
        assert!(check_hashed_leaf(&early, &[fingerprint(&early)], now())
            .unwrap_err()
            .contains("not valid yet"));
        let p384 = cert(&rcgen::PKCS_ECDSA_P384_SHA384, 13, 0);
        assert!(check_hashed_leaf(&p384, &[fingerprint(&p384)], now() + 60)
            .unwrap_err()
            .contains("P-256"));
    }

    #[test]
    fn cert_hashes_decode_from_the_launch_response() {
        use base64::Engine;
        let v = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        assert_eq!(
            decode_cert_hashes([("sha-256", v.as_str())]).unwrap(),
            vec![[7u8; 32]]
        );
        assert!(decode_cert_hashes([("sha-1", v.as_str())]).is_err());
        assert!(decode_cert_hashes([("sha-256", "AAAA")]).is_err());
    }

    #[test]
    fn both_modes_build_a_tls13_h3_configuration() {
        let c = client_tls(&[[1; 32]], &TrustPolicy::default()).unwrap();
        assert_eq!(c.alpn_protocols, vec![b"h3".to_vec()]);
        let c = client_tls(&[], &TrustPolicy::default()).unwrap();
        assert_eq!(c.alpn_protocols, vec![b"h3".to_vec()]);
    }
}
