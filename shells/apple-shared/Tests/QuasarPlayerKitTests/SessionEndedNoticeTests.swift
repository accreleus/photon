import Foundation
import QuasarCore

/// ACC-138: the "should the library tell the player their session ended, and in what words"
/// decision, pure so it is checked here without a window. Same swiftc-compiled-executable +
/// precondition pattern as every other self-test; run via
/// `scripts/check/swift-tests.sh apple-shared-session-ended-notice`.
@main
enum SessionEndedNoticeTests {
    static func main() {
        testGameExitedNamesTheGame()
        testGameExitedWithoutAKnownNameStillSaysSessionEnded()
        testBlankNameIsTreatedAsUnknown()
        testUserInitiatedEndShowsNothing()
        testRevokedEntitlementShowsNothingBecauseTheCoreRaisesItsOwnNotice()
        testNoReasonShowsNothing()
        testHostExitEdgeShowsNoticeNamingTheGame()
        testUserEndedBeforeTheReasonArrivedShowsNothing()
        testReasonPersistingAcrossLaterUpdatesDoesNotRefire()
        testRevokedEntitlementEdgeShowsNothing()
        testUnknownAppOnTheEdgeSaysSessionEnded()
        print("SessionEndedNoticeTests: all checks passed")
    }

    private static func testGameExitedNamesTheGame() {
        let text = SessionEndedNotice.text(
            reason: .gameExited, userLeftSession: false, appName: "Redout: Enhanced Edition")
        precondition(text == "Redout: Enhanced Edition \u{2014} session ended", "got \(String(describing: text))")
    }

    private static func testGameExitedWithoutAKnownNameStillSaysSessionEnded() {
        precondition(
            SessionEndedNotice.text(reason: .gameExited, userLeftSession: false, appName: nil)
                == "Session ended")
    }

    private static func testBlankNameIsTreatedAsUnknown() {
        precondition(
            SessionEndedNotice.text(reason: .gameExited, userLeftSession: false, appName: "  ")
                == "Session ended")
    }

    private static func testUserInitiatedEndShowsNothing() {
        // The user already chose to leave (End Session / Cancel / Return to library): telling them
        // what they just did is noise.
        precondition(
            SessionEndedNotice.text(reason: .gameExited, userLeftSession: true, appName: "Redout") == nil)
    }

    private static func testRevokedEntitlementShowsNothingBecauseTheCoreRaisesItsOwnNotice() {
        precondition(
            SessionEndedNotice.text(reason: .entitlementRevoked, userLeftSession: false, appName: "Redout")
                == nil)
    }

    private static func testNoReasonShowsNothing() {
        precondition(SessionEndedNotice.text(reason: nil, userLeftSession: false, appName: "Redout") == nil)
    }

    // MARK: - The state-change edge (what `AppState`'s `state` observer calls)

    private static let names = ["redout": "Redout: Enhanced Edition"]
    private static func lookup(_ id: String) -> String? { names[id] }

    private static func testHostExitEdgeShowsNoticeNamingTheGame() {
        let text = SessionEndedNotice.text(
            from: state(session: session("redout"), reason: nil),
            to: state(session: session("redout"), reason: .gameExited),
            userLeftSession: false, appName: lookup)
        precondition(text == "Redout: Enhanced Edition \u{2014} session ended", "got \(String(describing: text))")
    }

    private static func testUserEndedBeforeTheReasonArrivedShowsNothing() {
        // `endSession()` sets `sessionDismissed` first; the core's reason then lands on the edge.
        precondition(
            SessionEndedNotice.text(
                from: state(session: session("redout"), reason: nil),
                to: state(session: session("redout"), reason: .gameExited),
                userLeftSession: true, appName: lookup) == nil)
    }

    private static func testReasonPersistingAcrossLaterUpdatesDoesNotRefire() {
        // The core keeps the reason until the next launch clears it; later snapshots carrying the
        // same reason are not a new end.
        precondition(
            SessionEndedNotice.text(
                from: state(session: nil, reason: .gameExited),
                to: state(session: nil, reason: .gameExited),
                userLeftSession: false, appName: lookup) == nil)
    }

    private static func testRevokedEntitlementEdgeShowsNothing() {
        precondition(
            SessionEndedNotice.text(
                from: state(session: session("redout"), reason: nil),
                to: state(session: session("redout"), reason: .entitlementRevoked),
                userLeftSession: false, appName: lookup) == nil)
    }

    private static func testUnknownAppOnTheEdgeSaysSessionEnded() {
        precondition(
            SessionEndedNotice.text(
                from: state(session: session("not-in-library"), reason: nil),
                to: state(session: nil, reason: .gameExited),
                userLeftSession: false, appName: lookup) == "Session ended")
    }

    // MARK: - Fixtures

    private static func session(_ appId: String) -> FfiActiveSession {
        FfiActiveSession(
            id: "s", appId: appId, phase: .playing, serverState: nil, stateDetail: nil, stream: nil,
            reconnectAttempt: 0, nextAttemptAtMs: nil, microphone: false,
            streamHealth: FfiStreamHealth(
                glassToGlassMs: nil, jitterTargetMs: nil, jitterHeldMs: nil, packetsLost: 0,
                nackCount: 0, decodeMs: nil, firstFrameMs: nil, firstFrameSource: nil,
                presentIntervalMs: nil, presentSigmaMs: nil, presentSource: nil, frameAgeP95Ms: nil,
                presentFps: nil, bitrateKbps: nil, staleDrops: 0, freezeCount: 0,
                cpuCopiesPerFrame: 0, audioQueueDepthP50Ms: nil, audioUnderruns: 0,
                audioStalledMs: nil, inputRttP50Ms: nil, inputRttSource: nil, health: .smooth,
                healthReason: nil, measured: false),
            backgroundMediaActive: false, audioOutput: nil, microphoneAvailable: true)
    }

    private static func state(session: FfiActiveSession?, reason: FfiSessionEndReason?) -> FfiPlayerState {
        FfiPlayerState(
            revision: 0, authentication: .signedOut, library: .unloaded, profiles: .unloaded,
            highlights: .unloaded, resumableSessions: [], session: session, problem: nil,
            compatibilityWarning: nil, roundTripMs: nil, sessionEndReason: reason)
    }
}
