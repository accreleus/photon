import QuasarCore

/// Self-test for `StaleSessionCleanup.decide` (relaunch-after-stop) -- the pure mapping from "what
/// phase is the session AppState is about to launch/reattach over" to whether that record should be
/// dropped from the published state first. No XCTest, same swiftc-compiled-executable + precondition
/// pattern as `WindowCloseDecisionTests.swift`; needs the `QuasarCore` module for `FfiPlaybackPhase`.
@main
enum StaleSessionCleanupTests {
    /// Mirrors `FfiPlaybackPhase.isTerminal`
    /// (shells/apple-shared/Sources/QuasarPlayerKit/Models/PlayerRuntime.swift). Kept as two
    /// explicit lists, not one loop that infers "the rest", so a phase added to the enum without
    /// updating either list here is a compiler error at the exhaustive switch below, not a silently
    /// skipped case.
    static let terminalPhases: [FfiPlaybackPhase] = [.stopped, .failed, .rejected, .takenOver]
    static let liveNonTerminalPhases: [FfiPlaybackPhase] = [
        .launching, .queued, .assigned, .starting, .connecting, .signaling, .waitingForFirstFrame,
        .playing, .reconnecting, .reattaching, .failover, .swapping, .hostLost, .stopping,
    ]

    static func main() {
        testNoSessionKeepsNothingToClear()
        testTerminalPhasesClear()
        testEveryLiveNonTerminalPhaseKeeps()
        testEveryFfiPlaybackPhaseCaseIsCoveredByExactlyOneList()
        print("==> StaleSessionCleanupTests: all checks passed")
    }

    private static func testNoSessionKeepsNothingToClear() {
        precondition(StaleSessionCleanup.decide(phase: nil) == .keep)
    }

    private static func testTerminalPhasesClear() {
        for phase in terminalPhases {
            precondition(
                StaleSessionCleanup.decide(phase: phase) == .clear,
                "expected \(phase) to clear the stale record"
            )
        }
    }

    private static func testEveryLiveNonTerminalPhaseKeeps() {
        for phase in liveNonTerminalPhases {
            precondition(
                StaleSessionCleanup.decide(phase: phase) == .keep,
                "expected \(phase) to keep the record in place"
            )
        }
    }

    /// Guards the two lists above against drifting apart from `FfiPlaybackPhase` itself -- the same
    /// exhaustive-switch guarantee `WindowCloseDecisionTests` gives its own two lists.
    private static func testEveryFfiPlaybackPhaseCaseIsCoveredByExactlyOneList() {
        func classify(_ phase: FfiPlaybackPhase) {
            let inTerminal = terminalPhases.contains(phase)
            let inLive = liveNonTerminalPhases.contains(phase)
            precondition(inTerminal != inLive, "\(phase) must be in exactly one list")
        }
        let sample: [FfiPlaybackPhase] = [
            .launching, .queued, .assigned, .starting, .connecting, .signaling,
            .waitingForFirstFrame, .playing, .reconnecting, .reattaching, .failover, .swapping,
            .hostLost, .takenOver, .stopping, .stopped, .rejected, .failed,
        ]
        for phase in sample {
            switch phase {
            case .launching, .queued, .assigned, .starting, .connecting, .signaling,
                .waitingForFirstFrame, .playing, .reconnecting, .reattaching, .failover, .swapping,
                .hostLost, .takenOver, .stopping, .stopped, .rejected, .failed:
                classify(phase)
            }
        }
    }
}
