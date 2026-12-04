//! `control_http` with proxy variables set (`http-client` feature).
//!
//! Its own test binary, with one test, because proxy settings come from process-wide environment
//! variables: setting them here cannot leak into another test running in parallel.
//!
//! - The certificate review never goes through a proxy: it must see the server's own certificate
//!   on a direct connection (`shells/linux/src/tls.rs`, which it was ported from, handshook a raw
//!   `TcpStream`).
//! - The control client honours the proxy variables, as `shells/linux`'s reqwest client and the
//!   Apple shells' `URLSession` did.

#![cfg(feature = "http-client")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quasar_client_core::control::{HttpMethod, HttpRequest, HttpTransport, TLS_CERTIFICATE_PATH};
use quasar_client_core::control_http::{review_certificate, ControlTransport};
use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::tls_pin;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// Accepts connections, counts them, and drops them: any client that goes through it fails.
fn dead_proxy() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (port, connections)
}

/// An HTTPS server on a self-signed certificate that serves its own PEM at the certificate route
/// and `200 {}` everywhere else. Returns the port and the certificate's SHA-256.
fn self_signed_server() -> (u16, [u8; 32]) {
    let mut params = rcgen::CertificateParams::new(vec!["photon.test".into()]).unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "photon.test");
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&key).unwrap();
    let (der, pem) = (cert.der().to_vec(), cert.pem());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let (config, pem) = (Arc::clone(&config), pem.clone());
            std::thread::spawn(move || {
                let connection = rustls::ServerConnection::new(config).unwrap();
                let mut tls = rustls::StreamOwned::new(connection, stream);
                let mut head = Vec::new();
                let mut chunk = [0_u8; 4096];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => head.extend_from_slice(&chunk[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&head);
                let body = if head.contains(TLS_CERTIFICATE_PATH) {
                    pem
                } else {
                    "{}".to_owned()
                };
                let _ = write!(
                    tls,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                tls.conn.send_close_notify();
                let _ = tls.flush();
            });
        }
    });
    (port, tls_pin::fingerprint(&der))
}

#[test]
fn the_review_bypasses_proxies_and_the_control_client_honours_them() {
    let (proxy_port, proxy_connections) = dead_proxy();
    let proxy = format!("http://127.0.0.1:{proxy_port}");
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        std::env::set_var(name, &proxy);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        std::env::remove_var(name);
    }
    let (port, sha256) = self_signed_server();
    let base = format!("https://127.0.0.1:{port}");

    let review = review_certificate(&base).expect("the review connects directly");
    assert_eq!(review.offer.expect("an offer").sha256, sha256);
    assert_eq!(
        proxy_connections.load(Ordering::SeqCst),
        0,
        "no review request may go through the proxy"
    );

    let pinned = TrustPolicy {
        pin: ServerPin::Leaf { sha256 },
        allow_insecure_http: false,
    };
    let transport = ControlTransport::new(&base, &pinned).unwrap();
    let outcome = transport.execute(HttpRequest {
        method: HttpMethod::Get,
        path: "/health".into(),
        headers: Vec::new(),
        body: None,
    });
    assert!(outcome.is_err(), "the dead proxy refuses: {outcome:?}");
    assert!(
        proxy_connections.load(Ordering::SeqCst) >= 1,
        "the control client goes through the configured proxy"
    );
}
