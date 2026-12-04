import Foundation
import QuasarCore
import QuasarPlayerKit

/// Self-tests for `AccessibilityAnnouncer.announcements(from:to:)` — the diff→announcement
/// mapping, run the same `assert()`-at-debug-launch way `LibraryDebugChecks` does (see that
/// file's header for why this pattern exists instead of an `XCTestCase`: no `testTarget` in
/// `Package.swift`, and this is compiled out entirely in release builds).
#if DEBUG
enum AccessibilityAnnouncerDebugChecks {
    static func runOnce() {
        checkNoChangeAnnouncesNothing()
        checkSessionPhaseTransitionsAnnounce()
        checkFastPhasesAreSilent()
        checkProblemAppearsOnce()
        checkProblemDismissalIsSilent()
        checkLibraryLoadAndFailure()
    }

    // MARK: - Fixtures

    private static func emptyState(
        session: FfiActiveSession? = nil,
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
            session: session,
            problem: problem,
            compatibilityWarning: nil,
            roundTripMs: nil
        )
    }

    private static func session(phase: FfiPlaybackPhase) -> FfiActiveSession {
        FfiActiveSession(
            id: "session-1", appId: "app-1", phase: phase, serverState: nil, stateDetail: nil,
            stream: nil, reconnectAttempt: 0, nextAttemptAtMs: nil, microphone: false, streamHealth: streamHealth(),
            backgroundMediaActive: false, audioOutput: nil, microphoneAvailable: true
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

    private static func problem(kind: FfiProblemKind, message: String) -> FfiPlayerProblem {
        FfiPlayerProblem(
            kind: kind, message: message, retryable: false, sessionId: nil, retryAfterSecs: nil,
            minClientVersion: nil, latestClientVersion: nil, launchFailure: nil
        )
    }

    private static func libraryItem(_ id: String, _ name: String) -> FfiLibraryItem {
        FfiLibraryItem(
            id: id, name: name, description: "", coverUrl: nil, heroUrl: nil, advertisedStream: nil,
            favourite: false, kind: .game
        )
    }

    // MARK: - Checks

    private static func checkNoChangeAnnouncesNothing() {
        // A heartbeat tick that changes nothing meaningful (only `revision` bumps, which isn't
        // diffed) must not spam an announcement — this IS the dedup requirement, exercised
        // directly rather than assumed.
        let state = emptyState(session: session(phase: .playing))
        assert(AccessibilityAnnouncer.announcements(from: state, to: state).isEmpty)
    }

    private static func checkSessionPhaseTransitionsAnnounce() {
        let queued = emptyState(session: session(phase: .queued))
        let playing = emptyState(session: session(phase: .playing))
        let reconnecting = emptyState(session: session(phase: .reconnecting))
        let hostLost = emptyState(session: session(phase: .hostLost))
        let failover = emptyState(session: session(phase: .failover))
        let stopped = emptyState(session: nil)

        assert(AccessibilityAnnouncer.announcements(from: emptyState(), to: queued) == ["Queued for a host."])
        assert(AccessibilityAnnouncer.announcements(from: queued, to: playing) == ["Session started."])
        assert(AccessibilityAnnouncer.announcements(from: playing, to: reconnecting) == ["Reconnecting."])
        assert(AccessibilityAnnouncer.announcements(from: reconnecting, to: playing) == ["Session started."])
        assert(AccessibilityAnnouncer.announcements(from: playing, to: hostLost) == ["Host lost."])
        assert(AccessibilityAnnouncer.announcements(from: hostLost, to: failover) == ["Switching to a new host."])
        // Session ending (active -> none) reads as "Session ended." even though the field
        // literally goes from Some to nil rather than to an explicit `.stopped` case elsewhere.
        assert(AccessibilityAnnouncer.announcements(from: playing, to: stopped).isEmpty)
    }

    private static func checkFastPhasesAreSilent() {
        // Sub-second, uninformative phases (launching/starting/connecting/signaling/
        // waitingForFirstFrame/swapping/stopping) must not interrupt VoiceOver — only the phases
        // with a `phaseMessage` fire.
        for phase: FfiPlaybackPhase in [.launching, .starting, .connecting, .signaling, .waitingForFirstFrame, .swapping, .stopping] {
            let from = emptyState(session: session(phase: .queued))
            let to = emptyState(session: session(phase: phase))
            assert(
                AccessibilityAnnouncer.announcements(from: from, to: to).isEmpty,
                "expected \(phase) to be silent"
            )
        }
    }

    private static func checkProblemAppearsOnce() {
        let noProblem = emptyState()
        let noHost = emptyState(problem: problem(kind: .noHost, message: "No host available."))
        let sameNoHost = emptyState(problem: problem(kind: .noHost, message: "No host available."))
        let quota = emptyState(problem: problem(kind: .quotaExceeded, message: "Session limit reached."))

        assert(AccessibilityAnnouncer.announcements(from: noProblem, to: noHost) == ["Problem: No host available."])
        // Sticky problem republished unchanged on the next heartbeat tick: silent.
        assert(AccessibilityAnnouncer.announcements(from: noHost, to: sameNoHost).isEmpty)
        // A genuinely different problem (even same kind with different text, or a different
        // kind outright) announces again.
        assert(AccessibilityAnnouncer.announcements(from: noHost, to: quota) == ["Problem: Session limit reached."])
    }

    private static func checkProblemDismissalIsSilent() {
        // Clearing a problem (Some -> nil) is not itself announced — `dismissProblem()` is a
        // deliberate user action, not a transition the user needs told to them.
        let withProblem = emptyState(problem: problem(kind: .control, message: "Could not reach the server."))
        let cleared = emptyState()
        assert(AccessibilityAnnouncer.announcements(from: withProblem, to: cleared).isEmpty)
    }

    private static func checkLibraryLoadAndFailure() {
        let unloaded = emptyState(library: .unloaded)
        let loading = emptyState(library: .loading)
        let readyOne = emptyState(library: .ready(items: [libraryItem("1", "Portal")], loadedAtUnixMs: 0))
        let readyMany = emptyState(library: .ready(items: [libraryItem("1", "Portal"), libraryItem("2", "Half-Life")], loadedAtUnixMs: 0))
        let failed = emptyState(library: .failed)

        // Unloaded -> loading is not itself announced (nothing has resolved yet).
        assert(AccessibilityAnnouncer.announcements(from: unloaded, to: loading).isEmpty)
        assert(AccessibilityAnnouncer.announcements(from: loading, to: readyOne) == ["Library loaded. 1 app."])
        assert(AccessibilityAnnouncer.announcements(from: loading, to: readyMany) == ["Library loaded. 2 apps."])
        assert(AccessibilityAnnouncer.announcements(from: loading, to: failed) == ["Library failed to load."])
        // A refresh that starts from an already-ready library and reloads (ready -> loading ->
        // ready again) does not re-announce until it actually resolves again.
        assert(AccessibilityAnnouncer.announcements(from: readyOne, to: loading).isEmpty)
        assert(AccessibilityAnnouncer.announcements(from: loading, to: readyOne) == ["Library loaded. 1 app."])
    }
}
#endif
