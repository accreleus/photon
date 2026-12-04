import Foundation
import QuasarCore

/// Pure diff-logic checks for `AccessibilityAnnouncer.announcements(from:to:)` — the part that
/// decides *whether* and *what* to announce, kept free of AppKit/UIKit specifically so it is
/// exercisable here without a running app or a screen reader. `announce`/`post`, the thin posting
/// wrapper, are not exercised (nothing to assert against outside a live accessibility client).
///
/// No XCTest, same swiftc-compiled-executable + precondition pattern as every other self-test in
/// this repo; run via `scripts/check/swift-tests.sh apple-shared-accessibility-announcer`.
@main
enum AccessibilityAnnouncerTests {
    static func main() {
        testNoAnnouncementWhenNothingChanged()
        testPhaseChangeAnnouncesTheNewPhase()
        testFastPreFrameRungsDoNotAnnounceAtThePhaseLevel()
        testRejectedPhaseAloneDoesNotAnnounce()
        testNewProblemAnnounces()
        testSameProblemRepublishedDoesNotReannounce()
        testProblemClearingDoesNotAnnounce()
        testASessionEndedNoticeIsNotAnnouncedAsAProblem()
        testLibraryReadyAfterLoadingAnnouncesCount()
        testLibraryFailedAfterLoadingAnnounces()
        testLibraryReadyThatWasAlreadyReadyDoesNotReannounce()
        print("AccessibilityAnnouncerTests: all checks passed")
    }

    // MARK: - No-op baseline

    private static func testNoAnnouncementWhenNothingChanged() {
        let state = playerState(phase: .playing)
        precondition(AccessibilityAnnouncer.announcements(from: state, to: state).isEmpty)
    }

    // MARK: - Session phase

    private static func testPhaseChangeAnnouncesTheNewPhase() {
        let old = playerState(phase: .starting)
        let new = playerState(phase: .playing)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new) == ["Session started."])
    }

    private static func testFastPreFrameRungsDoNotAnnounceAtThePhaseLevel() {
        let old = playerState(phase: .queued)
        let new = playerState(phase: .waitingForFirstFrame)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new).isEmpty)
    }

    private static func testRejectedPhaseAloneDoesNotAnnounce() {
        // `.rejected` always arrives with a `problem` in practice; the phase-level diff stays
        // silent for it on purpose so the problem announcement is the only one that fires.
        let old = playerState(phase: .starting)
        let new = playerState(phase: .rejected)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new).isEmpty)
    }

    // MARK: - Problem appearance

    private static func testNewProblemAnnounces() {
        let old = playerState(phase: .playing, problem: nil)
        let new = playerState(phase: .playing, problem: problem(message: "Host lost."))
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new) == ["Problem: Host lost."])
    }

    private static func testSameProblemRepublishedDoesNotReannounce() {
        let same = problem(message: "Host lost.")
        let old = playerState(phase: .playing, problem: same)
        let new = playerState(phase: .playing, problem: same)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new).isEmpty)
    }

    /// ACC-129: a revoked entitlement is a notice, so VoiceOver does not call it a problem.
    private static func testASessionEndedNoticeIsNotAnnouncedAsAProblem() {
        var notice = problem(message: "Your access to this app was removed.")
        notice.kind = .sessionEnded
        let old = playerState(phase: .stopped, problem: nil)
        let new = playerState(phase: .stopped, problem: notice)
        precondition(
            AccessibilityAnnouncer.announcements(from: old, to: new)
                == ["Notice: Your access to this app was removed."]
        )
    }

    private static func testProblemClearingDoesNotAnnounce() {
        let old = playerState(phase: .playing, problem: problem(message: "Host lost."))
        let new = playerState(phase: .playing, problem: nil)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new).isEmpty)
    }

    // MARK: - Library load / failure

    private static func testLibraryReadyAfterLoadingAnnouncesCount() {
        let old = playerState(phase: .playing, library: .loading)
        let new = playerState(
            phase: .playing,
            library: .ready(items: [libraryItem(), libraryItem()], loadedAtUnixMs: 0)
        )
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new) == ["Library loaded. 2 apps."])
    }

    private static func testLibraryFailedAfterLoadingAnnounces() {
        let old = playerState(phase: .playing, library: .loading)
        let new = playerState(phase: .playing, library: .failed)
        precondition(AccessibilityAnnouncer.announcements(from: old, to: new) == ["Library failed to load."])
    }

    private static func testLibraryReadyThatWasAlreadyReadyDoesNotReannounce() {
        let old = playerState(phase: .playing, library: .ready(items: [libraryItem()], loadedAtUnixMs: 0))
        let new = playerState(
            phase: .playing,
            library: .ready(items: [libraryItem(), libraryItem()], loadedAtUnixMs: 1)
        )
        precondition(
            AccessibilityAnnouncer.announcements(from: old, to: new).isEmpty,
            "a heartbeat republish of an already-ready library must not reannounce"
        )
    }

    // MARK: - Fixtures

    private static func playerState(
        phase: FfiPlaybackPhase,
        problem: FfiPlayerProblem? = nil,
        library: FfiLibraryState = .unloaded
    ) -> FfiPlayerState {
        FfiPlayerState(
            revision: 0,
            authentication: .signedOut,
            library: library,
            profiles: .unloaded,
            highlights: .unloaded,
            resumableSessions: [],
            session: session(phase: phase),
            problem: problem,
            compatibilityWarning: nil,
            roundTripMs: nil
        )
    }

    private static func session(phase: FfiPlaybackPhase) -> FfiActiveSession {
        FfiActiveSession(
            id: "session-1", appId: "app-1", phase: phase, serverState: nil, stateDetail: nil,
            stream: nil, reconnectAttempt: 0, nextAttemptAtMs: nil, microphone: false,
            streamHealth: streamHealth(), backgroundMediaActive: false, audioOutput: nil, microphoneAvailable: true
        )
    }

    private static func streamHealth() -> FfiStreamHealth {
        FfiStreamHealth(
            glassToGlassMs: nil, jitterTargetMs: nil, jitterHeldMs: nil, packetsLost: nil,
            nackCount: nil, decodeMs: nil, firstFrameMs: nil, firstFrameSource: nil,
            presentIntervalMs: nil, presentSigmaMs: nil, presentSource: nil, frameAgeP95Ms: nil,
            presentFps: nil, bitrateKbps: nil,
            staleDrops: 0, freezeCount: nil, cpuCopiesPerFrame: nil, audioQueueDepthP50Ms: nil,
            audioUnderruns: nil, audioStalledMs: nil, inputRttP50Ms: nil, inputRttSource: nil,
            health: nil,
            healthReason: nil, measured: false
        )
    }

    private static func problem(message: String) -> FfiPlayerProblem {
        FfiPlayerProblem(
            kind: .noHost, message: message, retryable: true, sessionId: nil,
            retryAfterSecs: nil, minClientVersion: nil, latestClientVersion: nil, launchFailure: nil
        )
    }

    private static func libraryItem() -> FfiLibraryItem {
        FfiLibraryItem(
            id: "app-1", name: "Test App", description: "", coverUrl: nil, heroUrl: nil,
            advertisedStream: nil, favourite: false, kind: .game
        )
    }
}
