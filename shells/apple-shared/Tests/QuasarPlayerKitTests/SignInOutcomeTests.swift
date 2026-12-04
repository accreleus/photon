import QuasarCore

/// Same checks as the pre-dedup `shells/macos/Tests/SignInOutcomeTests.swift` (NCR-09 item 5),
/// run against the single `QuasarPlayerKit` copy of `SignInOutcome`/`TransportSecurity`/
/// `ControlTransport` (refactor/apple-shared-dedup: this file moved here from a macOS-only
/// self-test once the macOS shell started linking `QuasarPlayerKit` for these types instead of
/// carrying its own copies). No XCTest, same swiftc-compiled-executable + precondition pattern as
/// every other self-test in this repo; run via `scripts/check/swift-tests.sh apple-shared-signin-outcome`.
@main
enum SignInOutcomeTests {
    static func main() {
        testNoFailureIsNil()
        testCertificateFailureWinsOverNoProblem()
        testInsecureHTTPNotAcknowledged()
        testUnreachableCarriesMessage()
        testInvalidURLCarriesMessage()
        testAuthenticationProblemWithNoTransportFailure()
        testCompatibilityProblemCarriesBothVersions()
        testCompatibilityWinsEvenWithATransportFailureSet()
        testOtherProblemFallsBackToMessageAndRetryable()
        testHTTPSRequiredIsItsOwnOutcome()
        testSuggestedHTTPSAddress()
        print("SignInOutcomeTests: all checks passed")
    }

    private static func problem(
        kind: FfiProblemKind,
        message: String = "problem",
        retryable: Bool = false,
        minClientVersion: String? = nil,
        latestClientVersion: String? = nil
    ) -> FfiPlayerProblem {
        FfiPlayerProblem(
            kind: kind,
            message: message,
            retryable: retryable,
            sessionId: nil,
            retryAfterSecs: nil,
            minClientVersion: minClientVersion,
            latestClientVersion: latestClientVersion,
            launchFailure: nil
        )
    }

    private static func testNoFailureIsNil() {
        precondition(SignInOutcome.from(transportFailure: nil, problem: nil) == nil)
    }

    private static func testCertificateFailureWinsOverNoProblem() {
        let outcome = SignInOutcome.from(transportFailure: .certificate, problem: nil)
        precondition(outcome == .certificateUntrusted)
    }

    private static func testInsecureHTTPNotAcknowledged() {
        let outcome = SignInOutcome.from(transportFailure: .insecureNotAcknowledged, problem: nil)
        precondition(outcome == .insecureHTTPNotAcknowledged)
    }

    private static func testUnreachableCarriesMessage() {
        let outcome = SignInOutcome.from(transportFailure: .unreachable("no route"), problem: nil)
        precondition(outcome == .unreachable(message: "no route"))
    }

    private static func testInvalidURLCarriesMessage() {
        let outcome = SignInOutcome.from(transportFailure: .invalidURL("bad scheme"), problem: nil)
        precondition(outcome == .invalidURL(message: "bad scheme"))
    }

    private static func testAuthenticationProblemWithNoTransportFailure() {
        let p = problem(kind: .authentication, message: "wrong password")
        let outcome = SignInOutcome.from(transportFailure: nil, problem: p)
        precondition(outcome == .authenticationFailed(message: "wrong password"))
    }

    private static func testCompatibilityProblemCarriesBothVersions() {
        let p = problem(
            kind: .compatibility, message: "client too old",
            minClientVersion: "9.9.0", latestClientVersion: "9.9.5"
        )
        let outcome = SignInOutcome.from(transportFailure: nil, problem: p)
        precondition(outcome == .incompatibleVersion(
            minClientVersion: "9.9.0", latestClientVersion: "9.9.5", message: "client too old"
        ))
    }

    private static func testCompatibilityWinsEvenWithATransportFailureSet() {
        let p = problem(kind: .compatibility, message: "old", minClientVersion: "2.0.0", latestClientVersion: nil)
        let outcome = SignInOutcome.from(transportFailure: .certificate, problem: p)
        precondition(outcome == .incompatibleVersion(minClientVersion: "2.0.0", latestClientVersion: nil, message: "old"))
    }

    /// ACC-131: the core's local refusal to send a password over a non-https address is not a
    /// generic failure. The login screen answers it with the HTTPS address and the pin.
    private static func testHTTPSRequiredIsItsOwnOutcome() {
        let p = problem(kind: .httpsRequired, message: "Not sent: use https://")
        let outcome = SignInOutcome.from(transportFailure: nil, problem: p)
        precondition(outcome == .httpsRequired(message: "Not sent: use https://"))
    }

    /// ACC-131: the HTTPS address the login screen pre-fills for a plain-HTTP server.
    private static func testSuggestedHTTPSAddress() {
        let cases: [(String, String?)] = [
            ("http://10.0.0.8:8080", "https://10.0.0.8:8443"),
            ("http://10.0.0.4:18080", "https://10.0.0.4:18443"),
            ("HTTP://nas.lan:9000/", "https://nas.lan:9000"),
            ("http://nas.lan", "https://nas.lan"),
            // Not a plain-HTTP base address: nothing to suggest.
            ("https://nas.lan:8443", nil),
            ("nas.lan:8080", nil),
            ("http://nas.lan:8080/path", nil),
            ("", nil),
        ]
        for (input, expected) in cases {
            let suggested = TransportSecurity.suggestedHTTPSAddress(for: input)
            precondition(suggested == expected, "\(input) -> \(String(describing: suggested))")
        }
    }

    private static func testOtherProblemFallsBackToMessageAndRetryable() {
        let p = problem(kind: .noHost, message: "no host available", retryable: true)
        let outcome = SignInOutcome.from(transportFailure: nil, problem: p)
        precondition(outcome == .other(message: "no host available", retryable: true))
    }
}
