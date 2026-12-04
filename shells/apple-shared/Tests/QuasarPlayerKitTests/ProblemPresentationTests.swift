import QuasarCore

/// ACC-129: a revoked entitlement is a notice, not an error card; a server-ended session returns
/// to the library once, when its reason first appears; a typed refusal has its own words.
/// Same swiftc-compiled-executable + precondition pattern as every other self-test here; run via
/// `scripts/check/swift-tests.sh apple-shared-problem-presentation`.
@main
enum ProblemPresentationTests {
    static func main() {
        testASessionEndedProblemIsANotice()
        testEveryOtherKindIsAnError()
        testTheEndReasonArrivingReturnsToTheLibrary()
        testAReasonThatWasAlreadyThereDoesNotReturnAgain()
        testNoReasonNeverReturns()
        testTypedRefusalsHaveTheirOwnWords()
        print("ProblemPresentationTests: all checks passed")
    }

    private static func testASessionEndedProblemIsANotice() {
        precondition(ProblemTone(problem: problem(kind: .sessionEnded)) == .notice)
    }

    private static func testEveryOtherKindIsAnError() {
        let kinds: [FfiProblemKind] = [
            .invalidAction, .authentication, .compatibility, .noHost, .quotaExceeded,
            .sessionInUse, .control, .media, .hostLost, .internal, .httpsRequired,
            .unsupportedTransport, .takenOver, .takeoverRateLimited, .takeoverAbandoned,
        ]
        for kind in kinds {
            precondition(ProblemTone(problem: problem(kind: kind)) == .error, "\(kind)")
        }
    }

    private static func testTheEndReasonArrivingReturnsToTheLibrary() {
        for reason: FfiSessionEndReason in [.gameExited, .entitlementRevoked] {
            precondition(
                SessionEndPresentation.returnsToLibrary(from: state(nil), to: state(reason)),
                "\(reason)"
            )
        }
    }

    /// The core keeps the reason until the next launch. A heartbeat republishing it must not send
    /// the shell back to the library again, or a later launch would be routed away from its own
    /// play screen.
    private static func testAReasonThatWasAlreadyThereDoesNotReturnAgain() {
        precondition(
            !SessionEndPresentation.returnsToLibrary(from: state(.gameExited), to: state(.gameExited))
        )
        precondition(!SessionEndPresentation.returnsToLibrary(from: state(.gameExited), to: state(nil)))
    }

    private static func testNoReasonNeverReturns() {
        precondition(!SessionEndPresentation.returnsToLibrary(from: state(nil), to: state(nil)))
    }

    private static func testTypedRefusalsHaveTheirOwnWords() {
        precondition(FfiLaunchRefusalKind.steamRestarting.title == "Steam is restarting")
        precondition(FfiLaunchRefusalKind.noHostAvailable.title == "No host available")
        let kinds: [FfiLaunchRefusalKind] = [
            .sessionQuotaExceeded, .noHostAvailable, .capacityExhausted, .steamRestarting,
            .hostNotReady, .compatToolMissing, .homeHostUnavailable, .homeInUse,
            .previousSessionClosing,
        ]
        precondition(Set(kinds.map(\.title)).count == kinds.count, "each refusal has its own title")
        for kind in kinds {
            precondition(!kind.detail.isEmpty, "\(kind)")
        }
    }

    // MARK: - Fixtures

    private static func problem(kind: FfiProblemKind) -> FfiPlayerProblem {
        FfiPlayerProblem(
            kind: kind, message: "message", retryable: false, sessionId: nil,
            retryAfterSecs: nil, minClientVersion: nil, latestClientVersion: nil, launchFailure: nil
        )
    }

    private static func state(_ reason: FfiSessionEndReason?) -> FfiPlayerState {
        FfiPlayerState(
            revision: 0,
            authentication: .signedOut,
            library: .unloaded,
            profiles: .unloaded,
            highlights: .unloaded,
            resumableSessions: [],
            session: nil,
            problem: nil,
            compatibilityWarning: nil,
            roundTripMs: nil,
            sessionEndReason: reason
        )
    }
}
