//! `control_http` against real handshakes: an in-process HTTP/1.1 server on 127.0.0.1, over a
//! self-signed `rcgen` certificate for TLS, so every trust decision is asserted on a real
//! connection rather than a mocked verifier.

use crate::sync::Mutex;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use super::*;
use crate::control::CERTIFICATE_FINGERPRINT_HEADER;
use crate::media_candidate::{NoMediaEngine, ServerPin};
use crate::player::{PlayerAction, ProblemKind};
use crate::server_player::{build_player, PlayerSetup};

/// One canned answer.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    framing: Framing,
}

/// How the body's end is signalled.
enum Framing {
    /// `Content-Length` and exactly that many bytes.
    Length,
    /// No `Content-Length`: the body runs until the server closes the connection.
    Close,
    /// No `Content-Length`, and `body` is written again and again until a write fails (the
    /// client went away) or `limit` bytes are out, whichever comes first. `written` counts the
    /// bytes whose `write_all` succeeded, so a test can assert on how much the client pulled.
    Endless {
        limit: usize,
        written: Arc<AtomicUsize>,
    },
    /// `Content-Length` claims more than `body`, which is written and then the connection
    /// closes: the status arrived, the body did not.
    Truncated { claimed: usize },
}

impl Reply {
    fn ok(body: &str) -> Self {
        Reply {
            status: 200,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
            framing: Framing::Length,
        }
    }

    fn redirect(location: String) -> Self {
        Reply {
            status: 307,
            headers: vec![("Location".into(), location)],
            body: Vec::new(),
            framing: Framing::Length,
        }
    }
}

type Handler = Arc<dyn Fn(&str, &str) -> Reply + Send + Sync>;

/// A self-signed certificate and its key.
struct Identity {
    der: Vec<u8>,
    pem: String,
    key: Vec<u8>,
}

impl Identity {
    fn new(name: &str) -> Self {
        Self::valid_between(name, -1, 365)
    }

    /// A certificate valid from `from_days` to `to_days` from now (negative is the past).
    fn valid_between(name: &str, from_days: i64, to_days: i64) -> Self {
        let mut params = rcgen::CertificateParams::new(vec![name.into()]).unwrap();
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now + time::Duration::days(from_days);
        params.not_after = now + time::Duration::days(to_days);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        Identity {
            der: cert.der().to_vec(),
            pem: cert.pem(),
            key: key.serialize_der(),
        }
    }

    fn sha256(&self) -> [u8; 32] {
        tls_pin::fingerprint(&self.der)
    }

    fn server_config(&self) -> Arc<rustls::ServerConfig> {
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(self.der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
        )
        .unwrap();
        Arc::new(config)
    }
}

/// A running test server. Its threads are detached; they end with the test process.
struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(tls: Option<Arc<rustls::ServerConfig>>, handler: Handler) -> Self {
        Self::start_dropping(tls, handler, 0)
    }

    /// Like [`Self::start`], but the first `drop_first` connections are closed as soon as they
    /// are accepted, before any TLS: a connection failure that is not a certificate refusal.
    fn start_dropping(
        tls: Option<Arc<rustls::ServerConfig>>,
        handler: Handler,
        drop_first: usize,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let Ok(stream) = stream else { continue };
                if index < drop_first {
                    drop(stream);
                    continue;
                }
                let (tls, handler, log) = (tls.clone(), Arc::clone(&handler), Arc::clone(&log));
                std::thread::spawn(move || match tls {
                    Some(config) => {
                        let connection = rustls::ServerConnection::new(config).unwrap();
                        let mut stream = rustls::StreamOwned::new(connection, stream);
                        if serve_one(&mut stream, &handler, &log) {
                            stream.conn.send_close_notify();
                            let _ = stream.flush();
                        }
                    }
                    None => {
                        let mut stream = stream;
                        serve_one(&mut stream, &handler, &log);
                    }
                });
            }
        });
        Server { port, seen }
    }

    fn https(identity: &Identity, handler: Handler) -> Self {
        Self::start(Some(identity.server_config()), handler)
    }

    fn http(handler: Handler) -> Self {
        Self::start(None, handler)
    }

    fn https_url(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// Read one request, record `METHOD PATH`, answer, close. `false` when no request arrived (the
/// client refused the handshake, which is the point of several tests).
fn serve_one(stream: &mut impl ReadWrite, handler: &Handler, log: &Mutex<Vec<String>>) -> bool {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return false,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buffer.len() < head_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let mut request_line = head.lines().next().unwrap_or_default().split(' ');
    let method = request_line.next().unwrap_or_default().to_owned();
    let path = request_line.next().unwrap_or_default().to_owned();
    log.lock().unwrap().push(format!("{method} {path}"));

    let reply = handler(&method, &path);
    let mut response = format!("HTTP/1.1 {} Test\r\nConnection: close\r\n", reply.status);
    match reply.framing {
        Framing::Length => {
            response.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
        }
        Framing::Truncated { claimed } => {
            response.push_str(&format!("Content-Length: {claimed}\r\n"));
        }
        Framing::Close | Framing::Endless { .. } => {}
    }
    for (name, value) in &reply.headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    if method != "HEAD" {
        match &reply.framing {
            Framing::Length | Framing::Close | Framing::Truncated { .. } => {
                let _ = stream.write_all(&reply.body);
            }
            Framing::Endless { limit, written } => {
                // `limit` only keeps a client that never stops reading from filling memory.
                while written.load(Ordering::SeqCst) < *limit {
                    if stream.write_all(&reply.body).is_err() {
                        break;
                    }
                    written.fetch_add(reply.body.len(), Ordering::SeqCst);
                }
            }
        }
    }
    let _ = stream.flush();
    true
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

fn get(path: &str) -> HttpRequest {
    HttpRequest {
        method: HttpMethod::Get,
        path: path.into(),
        headers: Vec::new(),
        body: None,
    }
}

fn pinned(identity: &Identity) -> TrustPolicy {
    TrustPolicy {
        pin: ServerPin::Leaf {
            sha256: identity.sha256(),
        },
        allow_insecure_http: false,
    }
}

fn answer_ok() -> Handler {
    Arc::new(|_, _| Reply::ok("{}"))
}

// --- trust -------------------------------------------------------------------------------

#[test]
fn an_untrusted_certificate_is_refused_before_any_request() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, answer_ok());
    let transport =
        ControlTransport::new(&server.https_url(), &TrustPolicy::system_roots_only()).unwrap();
    let error = transport
        .execute(get("/v1/me"))
        .expect_err("must be refused");
    assert!(matches!(error, ApiError::Transport(_)), "{error:?}");
    let failure = transport.last_failure().expect("a failure is recorded");
    assert!(failure.is_certificate(), "{failure:?}");
    assert!(
        server.seen().is_empty(),
        "no request may reach an untrusted server"
    );
}

#[test]
fn the_pinned_leaf_is_accepted() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, answer_ok());
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let response = transport.execute(get("/health")).expect("pinned leaf");
    assert_eq!(response.status, 200);
    assert_eq!(server.seen(), ["GET /health"]);
    assert_eq!(transport.last_failure(), None);
}

#[test]
fn a_wrong_pin_is_refused() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, answer_ok());
    let wrong = TrustPolicy {
        pin: ServerPin::Leaf {
            sha256: Identity::new("other.test").sha256(),
        },
        allow_insecure_http: false,
    };
    let transport = ControlTransport::new(&server.https_url(), &wrong).unwrap();
    transport.execute(get("/health")).expect_err("wrong pin");
    assert!(transport.last_failure().unwrap().is_certificate());
    assert!(server.seen().is_empty());
}

#[test]
fn an_unreachable_server_is_not_a_certificate_problem() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let transport = ControlTransport::new(
        &format!("https://127.0.0.1:{port}"),
        &TrustPolicy::system_roots_only(),
    )
    .unwrap();
    transport
        .execute(get("/health"))
        .expect_err("nothing listens");
    let failure = transport.last_failure().unwrap();
    assert!(!failure.is_certificate(), "{failure:?}");
}

// --- redirects ---------------------------------------------------------------------------

#[test]
fn a_same_origin_https_redirect_is_followed() {
    let identity = Identity::new("photon.test");
    let server = Server::https(
        &identity,
        Arc::new(|_, path| match path {
            "/a" => Reply::redirect("/b".into()),
            _ => Reply::ok("{}"),
        }),
    );
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    assert_eq!(transport.execute(get("/a")).unwrap().status, 200);
    assert_eq!(server.seen(), ["GET /a", "GET /b"]);
}

#[test]
fn a_cross_origin_redirect_is_handed_back_not_followed() {
    let identity = Identity::new("photon.test");
    let other = Server::https(&identity, answer_ok());
    let other_port = other.port;
    let server = Server::https(
        &identity,
        Arc::new(move |_, path| match path {
            // Another host name for the same machine (the port does not rescue it).
            "/host" => Reply::redirect(format!("https://localhost:{other_port}/x")),
            // Same host, another port.
            "/port" => Reply::redirect(format!("https://127.0.0.1:{other_port}/x")),
            _ => Reply::ok("{}"),
        }),
    );
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    for path in ["/host", "/port"] {
        let response = transport.execute(get(path)).unwrap();
        assert_eq!(response.status, 307, "{path}");
    }
    assert_eq!(server.seen(), ["GET /host", "GET /port"]);
    assert!(
        other.seen().is_empty(),
        "the other origin must never be asked"
    );
}

#[test]
fn an_https_to_http_redirect_is_handed_back_not_followed() {
    let identity = Identity::new("photon.test");
    let plain = Server::http(answer_ok());
    let target = format!("{}/v1/auth/login", plain.http_url());
    let server = Server::https(
        &identity,
        Arc::new(move |_, _| Reply::redirect(target.clone())),
    );
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    assert_eq!(
        transport.execute(get("/v1/auth/login")).unwrap().status,
        307
    );
    assert!(plain.seen().is_empty(), "nothing may be replayed over http");
}

#[test]
fn redirects_stop_at_the_hop_cap() {
    let identity = Identity::new("photon.test");
    let server = Server::https(
        &identity,
        // Finite, so a client without the cap ends on the `200` (and fails the assertions)
        // instead of redirecting for ever.
        Arc::new(|_, path| {
            let hop: usize = path.trim_start_matches("/hop/").parse().unwrap_or(0);
            if hop > server_url::MAX_REDIRECTS + 3 {
                Reply::ok("{}")
            } else {
                Reply::redirect(format!("/hop/{}", hop + 1))
            }
        }),
    );
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let response = transport.execute(get("/hop/0")).unwrap();
    assert_eq!(response.status, 307);
    assert_eq!(
        server.seen().len(),
        1 + server_url::MAX_REDIRECTS,
        "the original request plus MAX_REDIRECTS followed hops: {:?}",
        server.seen()
    );
}

// --- addresses and credentials ------------------------------------------------------------

#[test]
fn only_a_base_address_builds_a_transport() {
    let trust = TrustPolicy::system_roots_only();
    assert_eq!(
        ControlTransport::new("http://10.0.0.2:8080", &trust).unwrap_err(),
        TransportSetupError::Address(ServerUrlError::InsecureNotAcknowledged)
    );
    for bad in [
        "https://h/v1",
        "https://u:p@h",
        "https://h?x=1",
        "https://h#f",
    ] {
        assert_eq!(
            ControlTransport::new(bad, &trust).unwrap_err(),
            TransportSetupError::Address(ServerUrlError::NotABaseAddress),
            "{bad}"
        );
    }
    let scheme_less = ControlTransport::new("nas.lan:8443", &trust).unwrap();
    assert_eq!(scheme_less.base_url(), "https://nas.lan:8443");
}

fn player_over(transport: ControlTransport) -> crate::player::Player {
    let base = transport.base_url().to_owned();
    build_player(
        transport,
        PlayerSetup {
            server_url: base,
            device_key: Some("device-1".into()),
            trust: TrustPolicy::system_roots_only(),
            expect_shell_surface: false,
        },
        Box::new(NoMediaEngine),
    )
}

fn sign_in() -> PlayerAction {
    PlayerAction::SignIn {
        email: "player@example.test".into(),
        password: "not-sent".into(),
    }
}

#[test]
fn the_credentials_route_is_refused_over_acknowledged_http() {
    let server = Server::http(answer_ok());
    let lan = TrustPolicy {
        pin: ServerPin::None,
        allow_insecure_http: true,
    };
    let transport = ControlTransport::new(&server.http_url(), &lan).expect("acknowledged LAN");
    let mut player = player_over(transport);
    let state = player.dispatch(sign_in());
    assert_eq!(
        state.problem.map(|problem| problem.kind),
        Some(ProblemKind::HttpsRequired)
    );
    assert!(
        server.seen().is_empty(),
        "the password must not leave over http: {:?}",
        server.seen()
    );
}

#[test]
fn the_credentials_route_goes_out_over_pinned_https() {
    let identity = Identity::new("photon.test");
    let server = Server::https(
        &identity,
        Arc::new(|_, _| Reply {
            status: 401,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: br#"{"error":"invalid_credentials","message":"no"}"#.to_vec(),
            framing: Framing::Length,
        }),
    );
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let mut player = player_over(transport);
    player.dispatch(sign_in());
    assert_eq!(server.seen(), ["POST /v1/auth/login"]);
}

// --- certificate review -------------------------------------------------------------------

fn certificate_route(pem: String, header: Option<String>) -> Handler {
    Arc::new(move |_, path| match path {
        crate::control::TLS_CERTIFICATE_PATH => Reply {
            status: 200,
            headers: header
                .iter()
                .map(|value| (CERTIFICATE_FINGERPRINT_HEADER.to_owned(), value.clone()))
                .collect(),
            body: pem.as_bytes().to_vec(),
            framing: Framing::Length,
        },
        _ => Reply::ok("{}"),
    })
}

#[test]
fn a_self_signed_server_is_offered_for_review_with_the_server_log_fingerprint() {
    let identity = Identity::new("photon.test");
    let display = crate::control::fingerprint_display(&identity.sha256());
    let server = Server::https(
        &identity,
        certificate_route(identity.pem.clone(), Some(display.clone())),
    );
    let review = review_certificate(&server.https_url()).expect("review");
    assert!(!review.system_trusted);
    assert_eq!(review.base_url, server.https_url());
    let offer = review.offer.expect("an offer");
    assert_eq!(offer.sha256, identity.sha256());
    assert_eq!(offer.sha256_display, display);
    assert!(offer
        .sha256_display
        .chars()
        .all(|c| !c.is_ascii_lowercase()));
    assert_eq!(
        server.seen(),
        [format!("GET {}", crate::control::TLS_CERTIFICATE_PATH)],
        "the unverified client asks for the certificate and nothing else"
    );

    // The offer, once pinned, is exactly what the transport accepts.
    let transport = ControlTransport::new(
        &review.base_url,
        &TrustPolicy {
            pin: ServerPin::Leaf {
                sha256: offer.sha256,
            },
            allow_insecure_http: false,
        },
    )
    .unwrap();
    assert_eq!(transport.execute(get("/health")).unwrap().status, 200);
}

#[test]
fn a_served_certificate_that_is_not_the_presented_leaf_is_not_offered() {
    let identity = Identity::new("photon.test");
    let impostor = Identity::new("photon.test");
    let server = Server::https(&identity, certificate_route(impostor.pem.clone(), None));
    match review_certificate(&server.https_url()) {
        Err(ReviewError::Rejected(message)) => {
            assert!(message.contains("not the one it presents"), "{message}")
        }
        other => panic!("expected a rejection, got {other:?}"),
    }
}

#[test]
fn review_needs_https_and_a_reachable_server() {
    assert_eq!(
        review_certificate("http://10.0.0.2:8080"),
        Err(ReviewError::NotHttps)
    );
    // A first connection that fails for a reason other than the certificate ends the review as
    // unreachable. The server would serve a perfectly good offer on the next connection, so a
    // review that went on to the unverified offer request anyway would return `Ok` here.
    let identity = Identity::new("photon.test");
    let server = Server::start_dropping(
        Some(identity.server_config()),
        certificate_route(identity.pem.clone(), None),
        1,
    );
    match review_certificate(&server.https_url()) {
        Err(ReviewError::Unreachable(_)) => {}
        other => panic!("expected unreachable, got {other:?}"),
    }
    assert!(server.seen().is_empty(), "{:?}", server.seen());
}

#[test]
fn the_offer_request_never_follows_a_redirect() {
    let identity = Identity::new("photon.test");
    let server = Server::https(
        &identity,
        Arc::new(|_, _| Reply::redirect("/elsewhere".into())),
    );
    assert!(matches!(
        review_certificate(&server.https_url()),
        Err(ReviewError::Rejected(_))
    ));
    assert_eq!(server.seen().len(), 1, "{:?}", server.seen());
}

// --- response size -----------------------------------------------------------------------

/// A body of `chunk`-sized writes that goes on until the client stops reading or `limit` bytes
/// are out. Returns the handler's reply and the counter of bytes the server managed to write.
fn endless(chunk: usize, limit: usize) -> (Handler, Arc<AtomicUsize>) {
    let written = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&written);
    let handler: Handler = Arc::new(move |_, _| Reply {
        status: 200,
        headers: Vec::new(),
        body: vec![b'a'; chunk],
        framing: Framing::Endless {
            limit,
            written: Arc::clone(&counter),
        },
    });
    (handler, written)
}

/// A server nobody trusts yet may not make the review read more than 64 KiB, whether it stops
/// (no `Content-Length`, closed after 64 KiB + 1) or never stops. The endless server writes until
/// a write fails (up to 32 MiB, so a broken client cannot fill memory); with the cap applied
/// only after buffering, the client would drain all 32 MiB, so the bytes it managed to write
/// are what the test bounds, not elapsed time.
#[test]
fn the_review_reads_at_most_64_kib_of_an_untrusted_server() {
    let identity = Identity::new("photon.test");
    let over = Server::https(
        &identity,
        Arc::new(|_, _| Reply {
            status: 200,
            headers: Vec::new(),
            body: vec![b'a'; MAX_REVIEW_RESPONSE_BYTES + 1],
            framing: Framing::Close,
        }),
    );
    match review_certificate(&over.https_url()) {
        Err(ReviewError::Rejected(message)) => assert!(message.contains("larger"), "{message}"),
        other => panic!("expected a size refusal, got {other:?}"),
    }

    let (handler, written) = endless(16 * 1024, 32 * 1024 * 1024);
    let forever = Server::https(&identity, handler);
    match review_certificate(&forever.https_url()) {
        Err(ReviewError::Rejected(message)) => assert!(message.contains("larger"), "{message}"),
        other => panic!("expected a size refusal, got {other:?}"),
    }
    let written = written.load(Ordering::SeqCst);
    assert!(
        // Socket buffers hold a little over 1 MiB on loopback; the uncapped read drains 32 MiB.
        written < 4 * 1024 * 1024,
        "the cap must stop the read: the server wrote {written} bytes into a 64 KiB budget"
    );
}

/// A body exactly at the review cap is still read (the certificate check refuses it afterwards
/// for not being PEM, which is a different message).
#[test]
fn a_review_response_at_the_cap_is_read() {
    let identity = Identity::new("photon.test");
    let server = Server::https(
        &identity,
        Arc::new(|_, _| Reply {
            status: 200,
            headers: Vec::new(),
            body: vec![b'a'; MAX_REVIEW_RESPONSE_BYTES],
            framing: Framing::Close,
        }),
    );
    match review_certificate(&server.https_url()) {
        Err(ReviewError::Rejected(message)) => assert!(!message.contains("larger"), "{message}"),
        other => panic!("expected a PEM refusal, got {other:?}"),
    }
}

/// An ordinary control response is capped the same way, at [`MAX_CONTROL_RESPONSE_BYTES`]: an
/// endless body ends in a decode error after about that many bytes, and is not mistaken for an
/// unreachable server. The server stops at 4x the cap on its own; a client that buffered before
/// checking would drain all of it and fail the byte count (and the "larger" message) instead.
#[test]
fn a_control_response_past_the_cap_is_refused_while_reading() {
    let identity = Identity::new("photon.test");
    let (handler, written) = endless(256 * 1024, 4 * MAX_CONTROL_RESPONSE_BYTES);
    let server = Server::https(&identity, handler);
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    match transport.execute(get("/v1/apps")) {
        Err(ApiError::Decode(message)) => assert!(message.contains("larger"), "{message}"),
        other => panic!("expected a size refusal, got {other:?}"),
    }
    let written = written.load(Ordering::SeqCst);
    assert!(
        written < MAX_CONTROL_RESPONSE_BYTES + MAX_CONTROL_RESPONSE_BYTES / 2,
        "the cap must stop the read: the server wrote {written} bytes into a {MAX_CONTROL_RESPONSE_BYTES} byte budget"
    );
    assert_eq!(transport.last_failure(), None, "the server did answer");
}

// --- validity ----------------------------------------------------------------------------

/// An expired certificate is refused at review with a message that says so: offered and pinned,
/// it would make every later handshake fail (the pin is honoured only inside its window).
#[test]
fn an_expired_certificate_is_refused_at_review() {
    let identity = Identity::valid_between("photon.test", -30, -1);
    let server = Server::https(&identity, certificate_route(identity.pem.clone(), None));
    match review_certificate(&server.https_url()) {
        Err(ReviewError::Rejected(message)) => assert!(message.contains("expired"), "{message}"),
        other => panic!("expected an expiry refusal, got {other:?}"),
    }
}

#[test]
fn a_certificate_that_is_not_yet_valid_is_refused_at_review() {
    let identity = Identity::valid_between("photon.test", 2, 30);
    let server = Server::https(&identity, certificate_route(identity.pem.clone(), None));
    match review_certificate(&server.https_url()) {
        Err(ReviewError::Rejected(message)) => {
            assert!(message.contains("not valid until"), "{message}")
        }
        other => panic!("expected a not-yet-valid refusal, got {other:?}"),
    }
}

// --- warm RTT ----------------------------------------------------------------------------

/// One untimed warm-up and three timed `HEAD /health`, the minimum reported in whole
/// milliseconds and never below 1.
#[test]
fn warm_rtt_is_the_best_of_three_after_one_warm_up() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, answer_ok());
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let rtt = transport.measure_warm_rtt_ms().expect("measured");
    assert!((1..1_000).contains(&rtt), "{rtt}");
    assert_eq!(server.seen(), vec!["HEAD /health".to_owned(); 4]);
}

/// Unmeasured is `None`, never a made-up number: a `5xx`, or nothing answering.
#[test]
fn warm_rtt_is_unmeasured_on_a_server_error_or_no_server() {
    let identity = Identity::new("photon.test");
    let failing = Server::https(
        &identity,
        Arc::new(|_, _| Reply {
            status: 503,
            headers: Vec::new(),
            body: Vec::new(),
            framing: Framing::Length,
        }),
    );
    let transport = ControlTransport::new(&failing.https_url(), &pinned(&identity)).unwrap();
    assert_eq!(transport.measure_warm_rtt_ms(), None);

    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let nobody =
        ControlTransport::new(&format!("https://127.0.0.1:{port}"), &pinned(&identity)).unwrap();
    assert_eq!(nobody.measure_warm_rtt_ms(), None);
}

// --- a server the public roots already trust -------------------------------------------

/// A CA and a leaf for `127.0.0.1` it issued, as (CA DER, leaf identity).
fn ca_issued_identity() -> (Vec<u8>, Identity) {
    let mut ca_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Photon Test Root");
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf_params = rcgen::CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
    (
        ca.der().to_vec(),
        Identity {
            der: leaf.der().to_vec(),
            pem: leaf.pem(),
            key: leaf_key.serialize_der(),
        },
    )
}

/// The "public roots already trust it" branch: no pin is offered, and the unverified offer
/// request is never made. Real public roots cannot vouch for a local test server, so step 1 runs
/// with a root store holding only the test CA; the rest is `review_certificate`'s own code.
#[test]
fn a_server_the_roots_trust_is_added_without_an_offer_or_the_offer_request() {
    let (ca, identity) = ca_issued_identity();
    let server = Server::https(&identity, certificate_route(identity.pem.clone(), None));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca)).unwrap();
    let trusting = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();

    let review = review_with_system_roots(&server.https_url(), trusting).expect("review");
    assert!(review.system_trusted);
    assert_eq!(review.offer, None);
    assert_eq!(review.base_url, server.https_url());
    assert_eq!(server.seen(), ["HEAD /health"]);
}

// --- a bound on each request ------------------------------------------------------------

/// A server that accepts and never answers: a request given a limit returns at about the limit,
/// not at the transport's 30 s timeout, and lifting the limit puts the default back.
#[test]
fn a_request_limit_shortens_the_timeout_of_the_requests_made_under_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let held = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&held);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            keep.lock().unwrap().push(stream); // never read, never answer
        }
    });
    let transport = ControlTransport::new(
        &format!("http://127.0.0.1:{port}"),
        &TrustPolicy {
            pin: ServerPin::None,
            allow_insecure_http: true,
        },
    )
    .unwrap();
    transport.set_request_limit(Some(Duration::from_millis(300)));
    let started = Instant::now();
    transport
        .execute(HttpRequest {
            method: HttpMethod::Delete,
            path: "/v1/sessions/x".into(),
            headers: Vec::new(),
            body: None,
        })
        .expect_err("nobody answers");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the limit did not apply: {:?}",
        started.elapsed()
    );
    assert!(transport.last_failure().is_some());
    transport.set_request_limit(None);
    assert_eq!(*transport.request_limit.lock().unwrap(), None);
}

/// #332: the review's words are core's, so every shell says the same: a plain sentence and the
/// socket's or TLS stack's words for Details, or one line for a saved server's notice.
#[test]
fn a_failed_review_is_described_the_same_in_every_shell() {
    let unreachable = ReviewError::Unreachable("connection refused".into());
    assert_eq!(
        unreachable.problem(),
        (
            "Couldn't reach this server. Check the address and port, then try again.".to_owned(),
            Some("connection refused".to_owned())
        )
    );
    assert_eq!(
        unreachable.line(),
        "Could not reach the server. (connection refused)"
    );
    let rejected = ReviewError::Rejected("expired".into());
    assert!(rejected
        .problem()
        .0
        .starts_with("Couldn't set up a secure connection"));
    assert_eq!(rejected.problem().1.as_deref(), Some("expired"));
    assert_eq!(
        rejected.line(),
        "The server did not offer a certificate that can be trusted. (expired)"
    );
    assert_eq!(ReviewError::NotHttps.problem().1, None);
    assert_eq!(
        ReviewError::NotHttps.line(),
        ReviewError::NotHttps.to_string()
    );
}

// --- a status without its body -------------------------------------------------------------

fn truncated(status: u16) -> Handler {
    Arc::new(move |_, _| Reply {
        status,
        headers: Vec::new(),
        body: b"{\"error\":".to_vec(),
        framing: Framing::Truncated { claimed: 4096 },
    })
}

/// A `503` whose body was cut off is the server answering, not an unreachable server: the
/// server-held launch wait counts it as contact (Photon #101).
#[test]
fn an_error_status_whose_body_is_lost_is_still_the_server_answering() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, truncated(503));
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let response = transport
        .execute(get("/v1/sessions/x"))
        .expect("the status is the answer");
    assert_eq!(response.status, 503);
    assert!(transport.last_failure().is_none());
}

/// A success status whose body was cut off is a response that could not be read, not an
/// unreachable server.
#[test]
fn a_success_status_whose_body_is_lost_is_not_an_unreachable_server() {
    let identity = Identity::new("photon.test");
    let server = Server::https(&identity, truncated(200));
    let transport = ControlTransport::new(&server.https_url(), &pinned(&identity)).unwrap();
    let error = transport
        .execute(get("/v1/sessions/x"))
        .expect_err("the body is incomplete");
    assert!(matches!(error, ApiError::Decode(_)), "{error:?}");
    assert!(transport.last_failure().is_none());
}
