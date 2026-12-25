//! Offering the control plane's certificate for pinning (`GET /v1/tls/certificate.pem`).
//!
//! This is deliberately **not** a [`super::Client`] method. On a self-signed install the fetch can
//! only succeed over a connection that did not verify the server, and a `Client` holds (or will
//! hold) a bearer token. Hanging the fetch on it would leave a token-bearing client one call away
//! from an unverified channel. So [`fetch_tls_certificate`] takes only an [`HttpTransport`]: the
//! caller builds a **throwaway** transport for this one request, discards it afterwards, and
//! nothing here can attach a token or a version header.
//!
//! The result is an *offer*. Nothing in this module pins anything, and no caller may pin it
//! automatically: the person must be shown [`CertificateOffer::sha256_display`] and compare it
//! with the fingerprint the operator has (the server's startup log, or a browser) before a
//! [`crate::media_candidate::ServerPin::Leaf`] is stored. A fetch over an unverified channel proves
//! nothing by itself; the comparison is the whole security of the step.

use super::{ApiError, HttpMethod, HttpRequest, HttpTransport};
use crate::tls_pin;

/// The public route serving the control plane's leaf certificate (`control-api.md`).
pub const TLS_CERTIFICATE_PATH: &str = "/v1/tls/certificate.pem";

/// Response header carrying the same fingerprint, when the server sends it.
pub const CERTIFICATE_FINGERPRINT_HEADER: &str = "X-Quasar-Certificate-Fingerprint";

/// A certificate the control plane presented for pinning. See [`fetch_tls_certificate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateOffer {
    /// SHA-256 of [`Self::der`] as upper-case, colon-separated hex (`AB:CD:...`): the form the
    /// server logs, the `X-Quasar-Certificate-Fingerprint` header carries and browsers show, so
    /// the comparison is literal. **Shells must show this, not [`Self::sha256_hex`], and have the
    /// operator compare it.**
    pub sha256_display: String,
    /// The same digest as lower-case hex with no separators, for storage (`FfiServerPin::Leaf`).
    pub sha256_hex: String,
    /// The same digest as bytes, ready for `ServerPin::Leaf`.
    pub sha256: [u8; 32],
    /// The certificate's DER.
    pub der: Vec<u8>,
    /// The PEM body as served.
    pub pem: String,
    /// The certificate's subject, rendered as text.
    pub subject: String,
    /// DNS names and IP addresses in the subject alternative names.
    pub subject_alt_names: Vec<String>,
    /// `notAfter`, seconds since the Unix epoch.
    pub not_after_unix: i64,
}

/// Upper-case, colon-separated hex (`AB:CD:...`) of a SHA-256 digest.
pub fn fingerprint_display(sha256: &[u8; 32]) -> String {
    sha256
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// `GET /v1/tls/certificate.pem` (public) over `transport`, which must be a one-shot transport
/// built for this request alone (see the module docs). Sends no `Authorization` and no version
/// header.
///
/// The body must be a PEM certificate that parses as X.509. When the server also sent
/// `X-Quasar-Certificate-Fingerprint`, it must equal the hash of that body; a mismatch is
/// rejected as [`ApiError::Decode`].
///
/// Never auto-pin the result.
pub fn fetch_tls_certificate<T: HttpTransport>(
    transport: &T,
) -> Result<CertificateOffer, ApiError> {
    let response = transport.execute(HttpRequest {
        method: HttpMethod::Get,
        path: TLS_CERTIFICATE_PATH.to_string(),
        headers: Vec::new(),
        body: None,
    })?;
    if response.status != 200 {
        return Err(ApiError::from_status(
            response.status,
            super::ErrorDetails::from_body(response.json().ok().flatten().as_ref())
                .with_retry_after(response.retry_after_secs()),
        ));
    }
    let header = response
        .header(CERTIFICATE_FINGERPRINT_HEADER)
        .map(str::to_string);
    let pem = String::from_utf8(response.body)
        .map_err(|e| ApiError::Decode(format!("certificate is not UTF-8: {e}")))?;
    offer_from_pem(pem, header.as_deref())
}

fn offer_from_pem(pem: String, header: Option<&str>) -> Result<CertificateOffer, ApiError> {
    let der = tls_pin::der_from_pem(&pem).map_err(ApiError::Decode)?;
    let (rest, parsed) = x509_parser::parse_x509_certificate(&der)
        .map_err(|e| ApiError::Decode(format!("body is not an X.509 certificate: {e}")))?;
    // The fingerprint must be of exactly the certificate a TLS handshake would present: bytes
    // after it inside the PEM block would change the hash without changing the certificate, so
    // the offer could never match the handshake's leaf. Hash only the parsed certificate's own
    // DER, and refuse a body that carries anything more.
    if !rest.is_empty() {
        return Err(ApiError::Decode(format!(
            "certificate body carries {} trailing bytes after the certificate",
            rest.len()
        )));
    }
    let sha256 = tls_pin::fingerprint(&der);
    if let Some(claimed) = header {
        let claimed = tls_pin::parse_pin(claimed).map_err(|e| {
            ApiError::Decode(format!("certificate fingerprint header is malformed: {e}"))
        })?;
        if claimed != sha256 {
            return Err(ApiError::Decode(
                "certificate fingerprint header does not match the certificate body".into(),
            ));
        }
    }
    // The route serves the server's leaf. A CA certificate in its place is never offered: a leaf
    // pin of it would be harmless byte-for-byte, but a person shown "trust this certificate"
    // for an issuer is being asked the wrong question, and the control plane itself refuses to
    // serve one (`IsCA=false` when self-signed; a CA upload is rejected). An unreadable
    // basicConstraints extension fails closed the same way.
    let is_ca = parsed
        .basic_constraints()
        .map_err(|e| ApiError::Decode(format!("certificate basicConstraints is unreadable: {e}")))?
        .is_some_and(|extension| extension.value.ca);
    if is_ca {
        return Err(ApiError::Decode(
            "the server presented a CA certificate (basicConstraints CA=true) where its own \
             leaf certificate belongs; it is not offered for pinning"
                .into(),
        ));
    }
    let subject_alt_names = parsed
        .subject_alternative_name()
        .ok()
        .flatten()
        .map(|san| {
            san.value
                .general_names
                .iter()
                .map(|name| name.to_string())
                .collect()
        })
        .unwrap_or_default();
    Ok(CertificateOffer {
        sha256_display: fingerprint_display(&sha256),
        sha256_hex: tls_pin::hex_lower(&sha256),
        sha256,
        subject: parsed.subject().to_string(),
        subject_alt_names,
        not_after_unix: parsed.validity().not_after.timestamp(),
        der,
        pem,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::HttpResponse;
    use std::cell::RefCell;

    struct Once {
        response: RefCell<Option<HttpResponse>>,
        seen: RefCell<Vec<HttpRequest>>,
    }

    impl Once {
        fn new(response: HttpResponse) -> Self {
            Once {
                response: RefCell::new(Some(response)),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl HttpTransport for Once {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            self.seen.borrow_mut().push(request);
            Ok(self.response.borrow_mut().take().expect("one request only"))
        }
        fn exchange(
            &self,
            request: crate::control::HttpRequest,
        ) -> crate::control::exchange::Exchange {
            crate::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    fn real_cert() -> (Vec<u8>, String) {
        let mut params = rcgen::CertificateParams::new(vec!["photon.test".into()]).unwrap();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "photon.test");
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (cert.der().to_vec(), cert.pem())
    }

    #[test]
    fn fingerprint_display_matches_the_documented_shape_for_a_known_vector() {
        let mut digest = [0u8; 32];
        digest[0] = 0xAB;
        digest[1] = 0x0C;
        digest[31] = 0xFF;
        let shown = fingerprint_display(&digest);
        assert!(shown.starts_with("AB:0C:00:"));
        assert!(shown.ends_with(":00:FF"));
        assert_eq!(shown.len(), 32 * 3 - 1);
        assert_eq!(shown, shown.to_uppercase());
    }

    #[test]
    fn the_offer_carries_the_leaf_its_fingerprint_and_its_identity() {
        let (der, pem) = real_cert();
        let transport = Once::new(HttpResponse::new(200, pem.clone().into_bytes()));
        let offer = fetch_tls_certificate(&transport).unwrap();
        assert_eq!(offer.der, der);
        assert_eq!(offer.pem, pem);
        assert_eq!(offer.sha256, tls_pin::fingerprint(&der));
        assert_eq!(offer.sha256_hex, tls_pin::hex_lower(&offer.sha256));
        assert_eq!(offer.sha256_display, fingerprint_display(&offer.sha256));
        assert!(offer.subject.contains("photon.test"));
        assert!(offer
            .subject_alt_names
            .iter()
            .any(|n| n.contains("photon.test")));
        assert!(offer.not_after_unix > 0);
    }

    #[test]
    fn it_sends_no_authorization_or_version_header() {
        let (_, pem) = real_cert();
        let transport = Once::new(HttpResponse::new(200, pem.into_bytes()));
        fetch_tls_certificate(&transport).unwrap();
        let seen = transport.seen.borrow();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].path, TLS_CERTIFICATE_PATH);
        assert_eq!(seen[0].method, HttpMethod::Get);
        assert!(seen[0].headers.is_empty(), "{:?}", seen[0].headers);
    }

    #[test]
    fn a_matching_fingerprint_header_is_accepted_in_the_server_format() {
        let (_, pem) = real_cert();
        let der = tls_pin::der_from_pem(&pem).unwrap();
        let shown = fingerprint_display(&tls_pin::fingerprint(&der));
        let mut response = HttpResponse::new(200, pem.into_bytes());
        response
            .headers
            .push((CERTIFICATE_FINGERPRINT_HEADER.into(), shown));
        assert!(fetch_tls_certificate(&Once::new(response)).is_ok());
    }

    #[test]
    fn a_mismatched_fingerprint_header_is_rejected() {
        let (_, pem) = real_cert();
        let mut response = HttpResponse::new(200, pem.into_bytes());
        response
            .headers
            .push((CERTIFICATE_FINGERPRINT_HEADER.into(), "AB".repeat(32)));
        assert!(matches!(
            fetch_tls_certificate(&Once::new(response)),
            Err(ApiError::Decode(m)) if m.contains("does not match")
        ));
    }

    /// The header is server-supplied. A value that is 64 bytes but not 64 ASCII characters is a
    /// malformed header, never a panic in the client.
    #[test]
    fn a_fingerprint_header_with_multi_byte_characters_is_rejected_not_a_panic() {
        let (_, pem) = real_cert();
        let mut response = HttpResponse::new(200, pem.into_bytes());
        response.headers.push((
            CERTIFICATE_FINGERPRINT_HEADER.into(),
            format!("a\u{e9}{}", "a".repeat(61)),
        ));
        assert!(matches!(
            fetch_tls_certificate(&Once::new(response)),
            Err(ApiError::Decode(m)) if m.contains("header is malformed")
        ));
    }

    #[test]
    fn a_non_certificate_is_rejected() {
        // Valid PEM framing and base64, but not X.509.
        let pem = "-----BEGIN CERTIFICATE-----\nbm90LWEtY2VydA==\n-----END CERTIFICATE-----\n";
        let transport = Once::new(HttpResponse::new(200, pem.as_bytes().to_vec()));
        assert!(matches!(
            fetch_tls_certificate(&transport),
            Err(ApiError::Decode(m)) if m.contains("X.509")
        ));
        let html = Once::new(HttpResponse::new(200, b"<html>login</html>".to_vec()));
        assert!(matches!(
            fetch_tls_certificate(&html),
            Err(ApiError::Decode(_))
        ));
    }

    /// The route serves the leaf. A certificate with `basicConstraints: CA=true` in its place is
    /// not what a Quasar control plane serves (it generates `IsCA=false` and refuses a CA
    /// upload), and offering it for a leaf pin would invite the person to trust an issuer.
    #[test]
    fn a_ca_certificate_is_rejected_and_never_offered() {
        let mut params = rcgen::CertificateParams::new(vec!["photon.test".into()]).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem();
        let transport = Once::new(HttpResponse::new(200, pem.into_bytes()));
        assert!(matches!(
            fetch_tls_certificate(&transport),
            Err(ApiError::Decode(m)) if m.contains("CA certificate")
        ));
    }

    /// Junk after the certificate inside the PEM block would change a hash of the block without
    /// changing the certificate, so the offer could never match the handshake's leaf.
    #[test]
    fn trailing_bytes_after_the_certificate_are_rejected() {
        let (mut der, _) = real_cert();
        let honest = tls_pin::fingerprint(&der);
        der.extend_from_slice(b"trailing junk");
        let pem = pem_block(&der);
        // Even with a header naming the honest certificate's own fingerprint.
        let mut response = HttpResponse::new(200, pem.into_bytes());
        response.headers.push((
            CERTIFICATE_FINGERPRINT_HEADER.into(),
            fingerprint_display(&honest),
        ));
        assert!(matches!(
            fetch_tls_certificate(&Once::new(response)),
            Err(ApiError::Decode(m)) if m.contains("trailing bytes")
        ));
    }

    /// PEM-armour `der`, 64 base64 characters a line.
    fn pem_block(der: &[u8]) -> String {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(der);
        let body: Vec<&str> = b64
            .as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).unwrap())
            .collect();
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            body.join("\n")
        )
    }

    #[test]
    fn the_test_pem_armour_round_trips_a_real_certificate() {
        let (der, _) = real_cert();
        assert_eq!(tls_pin::der_from_pem(&pem_block(&der)).unwrap(), der);
    }

    #[test]
    fn a_leaf_that_explicitly_says_ca_false_is_offered() {
        let mut params = rcgen::CertificateParams::new(vec!["photon.test".into()]).unwrap();
        params.is_ca = rcgen::IsCa::ExplicitNoCa;
        let key = rcgen::KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem();
        let transport = Once::new(HttpResponse::new(200, pem.into_bytes()));
        assert!(fetch_tls_certificate(&transport).is_ok());
    }

    #[test]
    fn a_non_200_maps_through_the_ordinary_error_mapping() {
        let transport = Once::new(HttpResponse::new(404, Vec::new()));
        assert!(matches!(
            fetch_tls_certificate(&transport),
            Err(ApiError::NotFound)
        ));
    }
}
