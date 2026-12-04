import QuasarCore

/// Self-test for `WindowCloseDecision.decide` (#194) -- the pure mapping from "is there a live
/// session, and what phase is it in" to whether closing the main window should dispatch Stop for
/// it first, or close with nothing else to do. No XCTest, same swiftc-compiled-executable +
/// precondition pattern as `SessionRungPresentationTests.swift`; needs the `QuasarCore` module for
/// `FfiPlaybackPhase`.
@main
enum WindowCloseDecisionTests {
    /// Every phase `FfiPlaybackPhase` has today, split into terminal (mirrors
    /// `FfiPlaybackPhase.isTerminal`) and everything else -- kept as two explicit lists (rather
    /// than one loop that infers "the rest") so a phase added to the enum without updating either
    /// list here shows up as a compiler error at the switch below, not a silently-skipped case.
    static let terminalPhases: [FfiPlaybackPhase] = [.stopped, .failed, .rejected, .takenOver]
    static let liveNonTerminalPhases: [FfiPlaybackPhase] = [
        .launching, .queued, .assigned, .starting, .connecting, .signaling, .waitingForFirstFrame,
        .playing, .reconnecting, .reattaching, .failover, .swapping, .hostLost, .stopping,
    ]

    static func main() {
        testNoSessionAllowsTheWindowToClose()
        testTerminalPhasesAllowTheWindowToClose()
        testEveryLiveNonTerminalPhaseDispatchesStopThenCloses()
        testEveryFfiPlaybackPhaseCaseIsCoveredByExactlyOneList()
        print("==> WindowCloseDecisionTests: all checks passed")
    }

    private static func testNoSessionAllowsTheWindowToClose() {
        precondition(WindowCloseDecision.decide(phase: nil) == .allowClose)
    }

    private static func testTerminalPhasesAllowTheWindowToClose() {
        for phase in terminalPhases {
            precondition(
                WindowCloseDecision.decide(phase: phase) == .allowClose,
                "expected \(phase) to allow close"
            )
        }
    }

    private static func testEveryLiveNonTerminalPhaseDispatchesStopThenCloses() {
        for phase in liveNonTerminalPhases {
            precondition(
                WindowCloseDecision.decide(phase: phase) == .stopSessionThenClose,
                "expected \(phase) to stop then close"
            )
        }
    }

    /// Guards the two lists above against drifting apart from `FfiPlaybackPhase` itself: an
    /// exhaustive switch over every case, each arm asserting membership in exactly one list. Adding
    /// a case to `FfiPlaybackPhase` without adding it to one of the lists fails this test's *build*
    /// (the switch stops being exhaustive), not just a run -- the same guarantee
    /// `SessionRungPresentation.from`'s own exhaustive switch gives its mapping.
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
