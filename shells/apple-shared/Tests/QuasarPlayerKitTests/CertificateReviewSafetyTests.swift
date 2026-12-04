import Foundation
import QuasarCore

/// PR #305 review self-tests, run via `scripts/check/swift-tests.sh apple-shared-certificate-review-safety`.
///
/// - CA gating: `CertificateReview.allowsPin` offers nothing without a matched leaf, and never a CA
///   from the HTTPS switch.
/// - No replay after a host change: `HTTPSSwitch.perform` deletes the stored token and the saved
///   password before the address changes, so the restore that follows finds nothing to send to
///   the new host; any failure leaves the address alone.
/// - `CertificateOfferTransport`: refusals before any connection, the request it would send, and
///   its HTTP reader, including that a redirect is handed to the core (which refuses it) rather
///   than followed.
///
/// No XCTest; swiftc-compiled executable + preconditions, like the other self-tests. Contacts no
/// server: nothing here opens a connection.
@main
enum CertificateReviewSafetyTests {
    static func main() async {
        testAllowsPin()
        testChangesOrigin()
        await testOriginChangeClearsEverythingBeforeMoving()
        await testHTTPSSwitchStartsWithOnlyTheComparedLeaf()
        await testSameOriginOnlyMoves()
        await testOriginChangeFailuresLeaveTheAddressAlone()
        testPresentationStaleness()
        testRequestTargetAndHost()
        testOfferTransportRefusesBeforeConnecting()
        testOfferRequestCarriesNoCredentials()
        testOfferResponseReader()
        testRedirectIsRefusedByTheCore()
        print("CertificateReviewSafetyTests: all checks passed")
    }

    // --- CA gating ----------------------------------------------------------------------------

    private static func testAllowsPin() {
        let matched = CertificateReview(chain: [], leaf: .offered(sha256Display: "AB"))
        let unmatched = CertificateReview(chain: [], leaf: .unavailable(reason: "no offer"))

        precondition(matched.allowsPin(.leaf, in: .currentAddress))
        precondition(matched.allowsPin(.ca, in: .currentAddress))
        precondition(matched.allowsPin(.leaf, in: .switchToHTTPS))
        precondition(!matched.allowsPin(.ca, in: .switchToHTTPS), "a CA from the HTTPS switch")

        for kind in [PinnedCertificate.Kind.leaf, .ca] {
            for context in [CertificateReview.PinContext.currentAddress, .switchToHTTPS] {
                precondition(!unmatched.allowsPin(kind, in: context), "pin without a matched leaf")
            }
        }

        precondition(
            CertificateReviewPresentation(review: matched, serverID: nil, reviewedAddress: "x").context
                == .currentAddress
        )
        precondition(
            CertificateReviewPresentation(
                review: matched, httpsSwitchTarget: "https://b.test:8443", serverID: nil, reviewedAddress: "x"
            ).context == .switchToHTTPS
        )
    }

    // --- no replay after an origin change ------------------------------------------------------

    /// A stand-in for one server's Keychain items, recording the order things happen in.
    @MainActor
    private final class FakeServer {
        var token: String? = "bearer-for-http://a.test:8080"
        var password: String? = "password-for-a"
        var policy = Keychain.SecurityPolicy(
            allowsInsecureHTTP: true,
            insecureHTTPAcknowledgedAt: Date(),
            pinnedCertificate: PinnedCertificate(derData: Data([9]), subject: "a", issuer: "a", notAfter: nil)
        )
        var address = "http://a.test:8080"
        var log: [String] = []
        /// What the restore on the new address (`updateServer` -> `connectToActiveServer`) found.
        var sentToNewAddress: [String] = []

        var failTokenDelete = false
        var failPolicySave = false
        /// Simulates a sign-in on the old player storing a token after the cleanup.
        var tokenReappears = false

        func steps() -> ServerAddressChange.Steps {
            ServerAddressChange.Steps(
                deleteStoredToken: { @MainActor in
                    self.log.append("deleteToken")
                    if self.failTokenDelete { return false }
                    self.token = nil
                    return true
                },
                deleteSavedCredentials: { @MainActor in
                    self.log.append("deleteCredentials")
                    self.password = nil
                    return true
                },
                saveSecurityPolicy: { @MainActor policy in
                    self.log.append("savePolicy")
                    if self.failPolicySave { return false }
                    self.policy = policy
                    if self.tokenReappears { self.token = "late-token-for-a" }
                    return true
                },
                hasStoredSignIn: { @MainActor in
                    self.log.append("recheck")
                    return self.token != nil || self.password != nil
                },
                applyAddress: { address in
                    self.log.append("applyAddress")
                    self.address = address
                    self.sentToNewAddress = [self.token, self.password].compactMap { $0 }
                }
            )
        }
    }

    private static func leafPin(kind: PinnedCertificate.Kind = .leaf) -> PinnedCertificate {
        PinnedCertificate(derData: Data([1, 2, 3]), subject: "b.test", issuer: "b.test", notAfter: nil, kind: kind)
    }

    private static func testChangesOrigin() {
        let same: [(String, String)] = [
            ("https://a.test:8443", "https://A.test:8443/"),
            ("https://a.test", "https://a.test:443"),
            ("http://a.test", "http://a.test:80"),
        ]
        for (old, new) in same {
            precondition(!ServerAddressChange.changesOrigin(from: old, to: new), "\(old) -> \(new)")
        }
        let different: [(String, String)] = [
            ("http://a.test:8080", "http://b.test:8080"),     // another host, still in clear
            ("http://a.test:8080", "https://a.test:8443"),    // scheme and port
            ("http://a.test:8080", "https://a.test:8080"),    // scheme only
            ("https://a.test:8443", "https://a.test:9443"),   // port only
            ("https://a.test:8443", "not an address"),
        ]
        for (old, new) in different {
            precondition(ServerAddressChange.changesOrigin(from: old, to: new), "\(old) -> \(new)")
        }
    }

    /// The Settings address edit: http://a to http://b (in clear, another host).
    @MainActor
    private static func testOriginChangeClearsEverythingBeforeMoving() async {
        let server = FakeServer()
        let failure = await ServerAddressChange.perform(
            from: server.address, to: "http://b.test:8080", isBusy: false, steps: server.steps()
        )
        precondition(failure == nil)
        precondition(
            server.log == ["deleteToken", "deleteCredentials", "savePolicy", "recheck", "applyAddress"],
            "\(server.log)"
        )
        precondition(server.address == "http://b.test:8080")
        precondition(server.sentToNewAddress.isEmpty, "server A's secrets reached the new address")
        precondition(server.policy == .none, "the old pin or LAN acknowledgement survived")
    }

    /// The login screen's HTTPS switch: the same path, starting the new origin with the leaf.
    @MainActor
    private static func testHTTPSSwitchStartsWithOnlyTheComparedLeaf() async {
        let server = FakeServer()
        guard let policy = HTTPSSwitch.policy(pinning: leafPin()) else { preconditionFailure("leaf refused") }
        let failure = await ServerAddressChange.perform(
            from: server.address, to: "https://b.test:8443", newPolicy: policy, isBusy: false, steps: server.steps()
        )
        precondition(failure == nil)
        precondition(server.sentToNewAddress.isEmpty)
        precondition(server.policy.pinnedCertificate == leafPin())
        precondition(server.policy.allowsInsecureHTTP == false && server.policy.insecureHTTPAcknowledgedAt == nil)
        precondition(HTTPSSwitch.policy(pinning: leafPin(kind: .ca)) == nil, "a CA pin from the switch")
    }

    @MainActor
    private static func testSameOriginOnlyMoves() async {
        let server = FakeServer()
        let failure = await ServerAddressChange.perform(
            from: server.address, to: "http://A.test:8080/", isBusy: true, steps: server.steps()
        )
        precondition(failure == nil)
        precondition(server.log == ["applyAddress"], "\(server.log)")
        precondition(server.token != nil, "a respelling must not sign the player out")
    }

    @MainActor
    private static func testOriginChangeFailuresLeaveTheAddressAlone() async {
        let target = "https://b.test:8443"

        let busy = FakeServer()
        let busyOutcome = await ServerAddressChange.perform(from: busy.address, to: target, isBusy: true, steps: busy.steps())
        precondition(busyOutcome == .busy && busy.log.isEmpty)

        let tokenStuck = FakeServer()
        tokenStuck.failTokenDelete = true
        let stuckOutcome = await ServerAddressChange.perform(
            from: tokenStuck.address, to: target, isBusy: false, steps: tokenStuck.steps()
        )
        precondition(stuckOutcome == .couldNotClearSignIn)
        precondition(tokenStuck.address == "http://a.test:8080" && !tokenStuck.log.contains("applyAddress"))

        let policyStuck = FakeServer()
        policyStuck.failPolicySave = true
        let policyOutcome = await ServerAddressChange.perform(
            from: policyStuck.address, to: target, isBusy: false, steps: policyStuck.steps()
        )
        precondition(policyOutcome == .couldNotSavePolicy)
        precondition(policyStuck.address == "http://a.test:8080" && !policyStuck.log.contains("applyAddress"))

        // A sign-in on the old player stores a token after the cleanup: the move is refused.
        let late = FakeServer()
        late.tokenReappears = true
        let lateOutcome = await ServerAddressChange.perform(from: late.address, to: target, isBusy: false, steps: late.steps())
        precondition(lateOutcome == .couldNotClearSignIn)
        precondition(late.address == "http://a.test:8080" && late.sentToNewAddress.isEmpty)
    }

    private static func testPresentationStaleness() {
        let id = UUID()
        let shown = CertificateReviewPresentation(
            review: CertificateReview(chain: [], leaf: .offered(sha256Display: "AB")),
            httpsSwitchTarget: "https://b.test:8443",
            serverID: id,
            reviewedAddress: "http://a.test:8080"
        )
        precondition(shown.isCurrent(serverID: id, address: "http://a.test:8080"))
        precondition(!shown.isCurrent(serverID: UUID(), address: "http://a.test:8080"), "another server")
        precondition(!shown.isCurrent(serverID: id, address: "http://c.test:8080"), "address edited")
        precondition(!shown.isCurrent(serverID: nil, address: nil))
    }

    // --- CertificateOfferTransport ------------------------------------------------------------

    private static func request(method: String = "GET", body: String? = nil) -> FfiHttpRequest {
        FfiHttpRequest(method: method, path: "/v1/tls/certificate.pem", headers: [], bodyJson: body)
    }

    private static func refuses(_ base: String, _ request: FfiHttpRequest) -> Bool {
        (try? CertificateOfferTransport.validatedURL(baseURL: base, request: request)) == nil
    }

    private static func testOfferTransportRefusesBeforeConnecting() {
        let https = "https://b.test:8443"
        precondition(!refuses(https, request()))
        precondition(refuses(https, request(method: "POST")))
        precondition(refuses(https, request(body: "{}")))
        precondition(refuses("http://b.test:8080", request()))
        precondition(refuses("", request()))
        let url = try? CertificateOfferTransport.validatedURL(baseURL: https, request: request())
        precondition(url?.absoluteString == "https://b.test:8443/v1/tls/certificate.pem")
        precondition(CertificateOfferTransport(httpsBaseURL: URL(string: https)!).baseUrl() == https + "")
    }

    private static func testOfferRequestCarriesNoCredentials() {
        let bytes = try! CertificateOfferTransport.requestBytes(
            target: "/v1/tls/certificate.pem",
            hostHeader: "b.test:8443",
            headers: [
                (name: "Authorization", value: "Bearer leaked"),
                (name: "cookie", value: "session=leaked"),
                (name: "X-Injected", value: "a\r\nAuthorization: Bearer leaked"),
                (name: "Accept", value: "application/x-pem-file"),
            ]
        )
        let text = String(decoding: bytes, as: UTF8.self)
        precondition(text.hasPrefix("GET /v1/tls/certificate.pem HTTP/1.1\r\nHost: b.test:8443\r\n"))
        precondition(!text.lowercased().contains("authorization"), text)
        precondition(!text.lowercased().contains("cookie"), text)
        precondition(!text.contains("leaked"), text)
        precondition(text.contains("Accept: application/x-pem-file\r\n"))
        precondition(text.contains("Connection: close\r\n"))
        precondition(text.hasSuffix("\r\n\r\n"))
    }

    private static func testRequestTargetAndHost() {
        let url = URL(string: "https://b.test:8443/v1/tls/certificate%20x.pem?a=1&b=%2F")!
        precondition(CertificateOfferTransport.requestTarget(url) == "/v1/tls/certificate%20x.pem?a=1&b=%2F")
        precondition(CertificateOfferTransport.requestTarget(URL(string: "https://b.test")!) == "/")

        precondition(CertificateOfferTransport.hostHeader(host: "b.test", port: 8443) == "b.test:8443")
        precondition(CertificateOfferTransport.hostHeader(host: "b.test", port: nil) == "b.test")
        precondition(CertificateOfferTransport.hostHeader(host: "fd00::5", port: 8443) == "[fd00::5]:8443")
        precondition(CertificateOfferTransport.hostHeader(host: "::1", port: nil) == "[::1]")
        let v6 = URL(string: "https://[fd00::5]:8443")!
        precondition(CertificateOfferTransport.hostHeader(host: v6.host!, port: v6.port) == "[fd00::5]:8443")

        // The request line and Host get the same scalar check as headers.
        for (target, host) in [
            ("/v1/x\r\nX-Evil: 1", "b.test"),
            ("/v1/x HTTP/1.1", "b.test"),
            ("v1/x", "b.test"),
            ("/v1/x", "b.test\r\nX-Evil: 1"),
        ] {
            precondition(
                (try? CertificateOfferTransport.requestBytes(target: target, hostHeader: host, headers: [])) == nil,
                "unsafe request line accepted: \(target) / \(host)"
            )
        }
    }

    private static func parse(_ raw: String) -> CertificateOfferHTTP.Response? {
        try? CertificateOfferHTTP.parse(Data(raw.utf8))
    }

    private static func testOfferResponseReader() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
        let sized = parse("HTTP/1.1 200 OK\r\nContent-Length: \(pem.utf8.count)\r\nX-Quasar-Certificate-Fingerprint: AB\r\n\r\n\(pem)trailing")
        precondition(sized?.status == 200)
        precondition(sized?.body == Data(pem.utf8), "Content-Length framing")
        precondition(sized?.headers.contains(.init(name: "X-Quasar-Certificate-Fingerprint", value: "AB")) == true)

        let chunked = parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n----\r\n3;ext=1\r\nabc\r\n0\r\n\r\n")
        precondition(chunked?.body == Data("----abc".utf8), "chunked framing")

        let closeDelimited = parse("HTTP/1.0 200 OK\r\n\r\nbody")
        precondition(closeDelimited?.body == Data("body".utf8))

        precondition(parse("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort") == nil, "truncated body")
        precondition(parse("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n") == nil, "no end of headers")
        precondition(parse("SSH-2.0-OpenSSH\r\n\r\n") == nil, "not HTTP")
        precondition(parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\nx") == nil, "unknown coding")
        precondition(parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab") == nil, "truncated chunk")

        // A chunk size that would overflow `size + 2` (or just exceeds the cap) is refused, not
        // a crash.
        precondition(parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7FFFFFFFFFFFFFFF\r\nab\r\n0\r\n\r\n") == nil)
        precondition(parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFFFF\r\nab\r\n") == nil)
        precondition(parse("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10001\r\nab\r\n") == nil)
        precondition(parse("HTTP/1.1 200 OK\r\nContent-Length: 9223372036854775807\r\n\r\nab") == nil)

        // Reading stops once a framed response is whole; a close-delimited one waits for close.
        func complete(_ raw: String) -> Bool { CertificateOfferHTTP.isComplete(Data(raw.utf8)) }
        precondition(complete("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nab"))
        precondition(!complete("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nab"))
        precondition(!complete("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"))
        precondition(complete("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n\r\n"))
        precondition(!complete("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n"))
        precondition(!complete("HTTP/1.1 200 OK\r\n\r\nbody"))

        // A redirect is read as a status like any other. The transport has no code that follows
        // it; what happens next is the core's call (see `testRedirectIsRefusedByTheCore`).
        let redirect = parse("HTTP/1.1 302 Found\r\nLocation: https://elsewhere.test/cert.pem\r\nContent-Length: 0\r\n\r\n")
        precondition(redirect?.status == 302)
        precondition(redirect?.body.isEmpty == true)
    }

    /// Answers the offer with a redirect, the way `CertificateOfferTransport` would hand one over.
    private final class RedirectingTransport: FfiHttpTransport, @unchecked Sendable {
        var calls = 0
        func execute(request: FfiHttpRequest) throws -> FfiHttpResponse {
            calls += 1
            return FfiHttpResponse(
                status: 302,
                headers: [FfiHeader(name: "Location", value: "https://elsewhere.test/cert.pem")],
                body: Data()
            )
        }
        func baseUrl() -> String { "https://b.test:8443" }
    }

    private static func testRedirectIsRefusedByTheCore() {
        let transport = RedirectingTransport()
        do {
            _ = try fetchCertificateOffer(transport: transport)
            preconditionFailure("a redirect produced a certificate offer")
        } catch FfiCertificateError.Rejected {
            // expected
        } catch {
            preconditionFailure("unexpected error \(error)")
        }
        precondition(transport.calls == 1, "the redirect was followed")
    }
}
