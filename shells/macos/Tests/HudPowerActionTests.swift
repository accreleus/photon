import QuasarCore

/// Self-test for `HudPowerAction.resolve` (ACC-143): what the session HUD's power button does in
/// each rung, for each kind of attempt. The launch loader no longer has its own Cancel, so during
/// the pre-frame ladder the power button must leave: for a fresh launch it cancels (and releases
/// the server session); for a reattach/takeover it only leaves, and says so, because the session
/// is not ours to delete. In every other rung it keeps ending the session exactly as before.
@main
enum HudPowerActionTests {
    static func main() {
        testEveryPreFrameLoaderRungCancelsAFreshLaunch()
        testEveryPreFrameLoaderRungLeavesAReattachWithoutEndingIt()
        testQueuedLoaderWithRetryHintStillCancels()
        testPlayingAndRecoveryKeepEndingTheSession()
        testTerminalAndFailureCardsKeepEndingTheSession()
        testLabelsReflectTheActualEffect()
        print("==> HudPowerActionTests: all checks passed")
    }

    private static let kinds: [SessionAttemptKind] = [.freshLaunch, .reattach]
    private static let preFrame: [FfiPlaybackPhase] = [
        .launching, .queued, .assigned, .starting, .connecting, .signaling, .waitingForFirstFrame,
    ]

    private static func rung(_ phase: FfiPlaybackPhase, aperture: Bool = false) -> SessionRungPresentation {
        SessionRungPresentation.from(phase: phase, problem: nil, apertureVisible: aperture)
    }

    private static func testEveryPreFrameLoaderRungCancelsAFreshLaunch() {
        for phase in preFrame {
            precondition(
                HudPowerAction.resolve(rung: rung(phase), attempt: .freshLaunch) == .cancelLaunch, "\(phase)")
        }
    }

    private static func testEveryPreFrameLoaderRungLeavesAReattachWithoutEndingIt() {
        for phase in preFrame {
            precondition(
                HudPowerAction.resolve(rung: rung(phase), attempt: .reattach) == .leaveResuming, "\(phase)")
        }
    }

    private static func testQueuedLoaderWithRetryHintStillCancels() {
        let loader = SessionRungPresentation.loader(stage: .queued, showCancel: true, retryAfterSecs: 45)
        precondition(HudPowerAction.resolve(rung: loader, attempt: .freshLaunch) == .cancelLaunch)
    }

    private static func testPlayingAndRecoveryKeepEndingTheSession() {
        for kind in kinds {
            for aperture in [true, false] {
                precondition(
                    HudPowerAction.resolve(rung: rung(.playing, aperture: aperture), attempt: kind) == .endSession)
            }
            for phase: FfiPlaybackPhase in [.reconnecting, .reattaching, .failover, .swapping] {
                precondition(HudPowerAction.resolve(rung: rung(phase), attempt: kind) == .endSession, "\(phase)")
            }
        }
    }

    private static func testTerminalAndFailureCardsKeepEndingTheSession() {
        for kind in kinds {
            for phase: FfiPlaybackPhase in [.hostLost, .takenOver, .stopping, .stopped, .rejected, .failed] {
                precondition(HudPowerAction.resolve(rung: rung(phase), attempt: kind) == .endSession, "\(phase)")
            }
        }
    }

    private static func testLabelsReflectTheActualEffect() {
        precondition(HudPowerAction.cancelLaunch.label == "Cancel launch")
        precondition(HudPowerAction.leaveResuming.label == "Stop resuming")
        precondition(HudPowerAction.endSession.label == "End session")
        // The reattach hint must promise the session survives; the cancel hint must not.
        precondition(HudPowerAction.leaveResuming.hint.contains("keeps running"))
        precondition(!HudPowerAction.cancelLaunch.hint.contains("keeps running"))
        precondition(Set([HudPowerAction.cancelLaunch.hint, HudPowerAction.leaveResuming.hint,
                          HudPowerAction.endSession.hint]).count == 3)
    }
}
