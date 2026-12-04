import QuasarCore

/// Self-test for `SessionRungPresentation.from` (NCR-11 criterion 2) -- the pure mapping from
/// playback phase + problem to what the play screen shows. No XCTest, same swiftc-compiled-
/// executable + precondition pattern as `SignInOutcomeTests.swift`; needs the `QuasarCore` module
/// for `FfiPlaybackPhase`/`FfiPlayerProblem`/`FfiLaunchFailure`.
@main
enum SessionRungPresentationTests {
    static func main() {
        testQueuedAndLaunchingBothShowTheQueuedRungWithCancel()
        testEachPreFrameRungIsDistinct()
        testConnectingFoldsIntoStarting()
        testPlayingShowsApertureOrHiddenBasedOnFlag()
        testMidSessionRecoveryPhasesAreTransientBanners()
        testSwappingIsHiddenNotAnOverlay()
        testTerminalPhasesAreBlockingCards()
        testSessionInUseProblemProducesTakeoverCard()
        testTakenOverPhaseHasNoAutoReconnectAndOffersReturn()
        testReconnectingCarriesAttemptAndBackoffCountdown()
        testRejectedWithAdmissionProblemUsesAdmissionCase()
        testFailedWithLaunchFailureUsesTypedCard()
        testEachLaunchStageGetsItsDocumentedAction()
        testRejectedWithNoProblemFallsBackToGenericCard()
        testFailedWithNoProblemFallsBackToGenericCard()
        testStaleProblemFromAnEarlierPhaseIsIgnoredOutsideRejectedFailed()
        testQueuedRungCarriesRetryAfterWhenThePolicySetsOne()
        testQueuedRungCarriesNoRetryAfterWhenAbsent()
        testAdmissionCarriesRetryAfterWhenPresent()
        testQuotaExceededAdmissionUsesTheServersReasonAndIsNotRetryable()
        testATypedRefusalNamesItselfOnTheAdmissionCard()
        testAHomeHostUnavailableRefusalOffersNoRetry()
        print("==> SessionRungPresentationTests: all checks passed")
    }

    private static func problem(
        kind: FfiProblemKind = .control,
        message: String = "problem",
        retryable: Bool = false,
        retryAfterSecs: UInt64? = nil,
        launchFailure: FfiLaunchFailure? = nil
    ) -> FfiPlayerProblem {
        FfiPlayerProblem(
            kind: kind, message: message, retryable: retryable,
            sessionId: nil, retryAfterSecs: retryAfterSecs,
            minClientVersion: nil, latestClientVersion: nil,
            launchFailure: launchFailure
        )
    }

    private static func testQueuedAndLaunchingBothShowTheQueuedRungWithCancel() {
        for phase: FfiPlaybackPhase in [.queued, .launching] {
            let rung = SessionRungPresentation.from(phase: phase, problem: nil, apertureVisible: false)
            precondition(rung == .loader(stage: .queued, showCancel: true, retryAfterSecs: nil))
        }
    }

    private static func testEachPreFrameRungIsDistinct() {
        let expectations: [(FfiPlaybackPhase, LaunchLadderStage)] = [
            (.assigned, .assigned),
            (.starting, .starting),
            (.signaling, .signaling),
            (.waitingForFirstFrame, .waitingForFirstFrame),
        ]
        for (phase, stage) in expectations {
            let rung = SessionRungPresentation.from(phase: phase, problem: nil, apertureVisible: false)
            precondition(rung == .loader(stage: stage, showCancel: true))
        }
    }

    private static func testConnectingFoldsIntoStarting() {
        let rung = SessionRungPresentation.from(phase: .connecting, problem: nil, apertureVisible: false)
        precondition(rung == .loader(stage: .starting, showCancel: true))
    }

    private static func testPlayingShowsApertureOrHiddenBasedOnFlag() {
        precondition(
            SessionRungPresentation.from(phase: .playing, problem: nil, apertureVisible: true) == .aperture
        )
        precondition(
            SessionRungPresentation.from(phase: .playing, problem: nil, apertureVisible: false) == .hidden
        )
    }


    // NCR-12 item 2: a launch refused with `SessionInUse` (409 home_in_use) must produce a
    // takeover card carrying the conflicting session's id, distinct from every other
    // rejected/failed classification (admission, launch failure, generic fallback).
    private static func testSessionInUseProblemProducesTakeoverCard() {
        let problem = FfiPlayerProblem(
            kind: .sessionInUse, message: "in use", retryable: false, sessionId: "sess-1",
            retryAfterSecs: nil, minClientVersion: nil, latestClientVersion: nil, launchFailure: nil
        )
        let rung = SessionRungPresentation.from(phase: .rejected, problem: problem, apertureVisible: false)
        precondition(rung == .sessionInUse(sessionId: "sess-1"))
    }

    // NCR-12 item 2: a client that has itself been displaced shows the terminal `.takenOver` card
    // with no spinner (no auto-reconnect) and a return affordance -- not the takeover card above,
    // which is for a *new* launch being refused, not an existing session being lost.
    private static func testTakenOverPhaseHasNoAutoReconnectAndOffersReturn() {
        guard case let .blocking(_, _, _, showSpinner, showReturn, _, _) = SessionRungPresentation.from(
            phase: .takenOver, problem: nil, apertureVisible: false
        ) else {
            preconditionFailure("expected .blocking for .takenOver")
        }
        precondition(showSpinner == false, "taken-over must not imply an in-progress retry")
        precondition(showReturn, "taken-over must offer a way back to the library")
    }

    // NCR-12 item 3: a mid-session reconnect carries the live attempt count and a countdown
    // computed from the policy's published next-attempt deadline.
    private static func testReconnectingCarriesAttemptAndBackoffCountdown() {
        let rung = SessionRungPresentation.from(
            phase: .reconnecting, problem: nil, apertureVisible: false,
            reconnectAttempt: 3, nextAttemptAtMs: 5_000, nowMonotonicMs: 2_000
        )
        guard case let .transient(_, _, _, attempt, retryAfterSecs) = rung else {
            preconditionFailure("expected .transient for .reconnecting")
        }
        precondition(attempt == 3)
        precondition(retryAfterSecs == 3, "3000ms remaining rounds down to 3s")

        // Once the deadline has passed, there is nothing meaningful left to count down.
        let firing = SessionRungPresentation.from(
            phase: .reconnecting, problem: nil, apertureVisible: false,
            reconnectAttempt: 3, nextAttemptAtMs: 1_000, nowMonotonicMs: 2_000
        )
        guard case let .transient(_, _, _, _, firingRetryAfterSecs) = firing else {
            preconditionFailure("expected .transient for .reconnecting")
        }
        precondition(firingRetryAfterSecs == nil, "a passed deadline must not show a stale countdown")
    }

    private static func testMidSessionRecoveryPhasesAreTransientBanners() {
        for phase: FfiPlaybackPhase in [.reconnecting, .reattaching, .failover] {
            guard case .transient = SessionRungPresentation.from(phase: phase, problem: nil, apertureVisible: false)
            else {
                preconditionFailure("expected .transient for \(phase)")
            }
        }
    }

    // NCR-12 item 4: swapping renders inline in the SessionShelf's Games tab, not as an overlay --
    // the old stream keeps rendering underneath, so the rung must not claim the screen.
    private static func testSwappingIsHiddenNotAnOverlay() {
        precondition(
            SessionRungPresentation.from(phase: .swapping, problem: nil, apertureVisible: false) == .hidden
        )
    }

    private static func testTerminalPhasesAreBlockingCards() {
        for phase: FfiPlaybackPhase in [.hostLost, .takenOver, .stopping, .stopped] {
            guard case .blocking = SessionRungPresentation.from(phase: phase, problem: nil, apertureVisible: false)
            else {
                preconditionFailure("expected .blocking for \(phase)")
            }
        }
    }

    private static func testRejectedWithAdmissionProblemUsesAdmissionCase() {
        let p = problem(kind: .noHost, retryable: true)
        let rung = SessionRungPresentation.from(phase: .rejected, problem: p, apertureVisible: false)
        precondition(rung == .admission(.noHost(retryAfterSecs: nil)))
    }

    private static func testFailedWithLaunchFailureUsesTypedCard() {
        let failure = FfiLaunchFailure(
            stage: .decode,
            detail: "unsupported codec",
            failureKind: .decodeUnsupported(codec: "av1")
        )
        let p = problem(kind: .media, launchFailure: failure)
        let rung = SessionRungPresentation.from(phase: .failed, problem: p, apertureVisible: false)
        precondition(rung == .launchFailure(stage: .decode, detail: "unsupported codec", action: .chooseAnotherProfile))
    }

    private static func testEachLaunchStageGetsItsDocumentedAction() {
        let expectations: [(FfiLaunchStage, SessionRungPresentation.LaunchFailureAction)] = [
            (.admission, .retry),
            (.signaling, .retry),
            (.decode, .chooseAnotherProfile),
            (.presentation, .retry),
            (.engine, .report),
        ]
        for (stage, expectedAction) in expectations {
            let failure = FfiLaunchFailure(stage: stage, detail: "detail", failureKind: nil)
            let p = problem(launchFailure: failure)
            let rung = SessionRungPresentation.from(phase: .failed, problem: p, apertureVisible: false)
            precondition(rung == .launchFailure(stage: stage, detail: "detail", action: expectedAction))
        }
    }

    private static func testRejectedWithNoProblemFallsBackToGenericCard() {
        let rung = SessionRungPresentation.from(phase: .rejected, problem: nil, apertureVisible: false)
        guard case let .blocking(_, title, _, _, showReturn, _, _) = rung else {
            preconditionFailure("expected .blocking fallback")
        }
        precondition(title == "Session refused")
        precondition(showReturn)
    }

    /// The `.rejected` fallback test above covers half of the total mapping; `.failed` with no
    /// problem at all is the other half (PR #124 review) -- both terminal phases share the same
    /// fallback branch in `from`, but only one had a test.
    private static func testFailedWithNoProblemFallsBackToGenericCard() {
        let rung = SessionRungPresentation.from(phase: .failed, problem: nil, apertureVisible: false)
        guard case let .blocking(_, title, detail, _, showReturn, _, _) = rung else {
            preconditionFailure("expected .blocking fallback")
        }
        precondition(title == "Session failed")
        precondition(detail == "Something went wrong with this session.")
        precondition(showReturn)
    }

    /// A problem left over from an earlier phase (e.g. a stale Compatibility problem while now
    /// mid-launch again) must not bleed into a rung that never reads `launchFailure`/admission --
    /// only `.rejected`/`.failed` do. `retryAfterSecs` is a deliberate, narrower exception --
    /// see the two Queued-rung tests below -- so this problem carries none, to isolate the claim
    /// this test actually makes (admission/launchFailure classification stays phase-gated).
    private static func testStaleProblemFromAnEarlierPhaseIsIgnoredOutsideRejectedFailed() {
        let stale = problem(kind: .noHost, retryable: true)
        let rung = SessionRungPresentation.from(phase: .queued, problem: stale, apertureVisible: false)
        precondition(rung == .loader(stage: .queued, showCancel: true, retryAfterSecs: nil))
    }

    /// PR #124 review item 1: "the Queued rung shows the hint when present" -- unlike admission/
    /// launchFailure classification, `retryAfterSecs` on the current problem is surfaced on the
    /// Queued rung itself, since a retry-after arriving while still queued is live information
    /// about the queue, not a stale leftover from a different classification.
    private static func testQueuedRungCarriesRetryAfterWhenThePolicySetsOne() {
        let p = problem(kind: .noHost, retryable: true, retryAfterSecs: 45)
        let rung = SessionRungPresentation.from(phase: .queued, problem: p, apertureVisible: false)
        precondition(rung == .loader(stage: .queued, showCancel: true, retryAfterSecs: 45))
    }

    private static func testQueuedRungCarriesNoRetryAfterWhenAbsent() {
        let p = problem(kind: .noHost, retryable: true, retryAfterSecs: nil)
        let rung = SessionRungPresentation.from(phase: .queued, problem: p, apertureVisible: false)
        precondition(rung == .loader(stage: .queued, showCancel: true, retryAfterSecs: nil))
    }

    private static func testAdmissionCarriesRetryAfterWhenPresent() {
        let p = problem(kind: .noHost, retryable: true, retryAfterSecs: 30)
        let rung = SessionRungPresentation.from(phase: .rejected, problem: p, apertureVisible: false)
        precondition(rung == .admission(.noHost(retryAfterSecs: 30)))
        guard case let .admission(failure) = rung else { preconditionFailure("expected .admission") }
        precondition(failure.retryHint == "Try again in 30s")
    }

    /// ACC-129: the core's typed refusal reaches the card, which says "Steam is restarting"
    /// rather than the generic "No host available".
    private static func testATypedRefusalNamesItselfOnTheAdmissionCard() {
        var p = problem(kind: .noHost, retryable: true, retryAfterSecs: 2)
        p.launchRefusal = .steamRestarting
        let rung = SessionRungPresentation.from(phase: .rejected, problem: p, apertureVisible: false)
        precondition(rung == .admission(.noHost(retryAfterSecs: 2, refusal: .steamRestarting)))
        guard case let .admission(failure) = rung else { preconditionFailure("expected .admission") }
        precondition(failure.title == "Steam is restarting", failure.title)
        precondition(failure.detail != AdmissionFailure.noHost(retryAfterSecs: nil).detail)

        let untyped = AdmissionFailure.noHost(retryAfterSecs: nil)
        precondition(untyped.title == "No host available")
    }

    /// ACC-129: only an administrator can bring the home host back, so the card offers no Retry;
    /// other refusals and an untyped one still do.
    private static func testAHomeHostUnavailableRefusalOffersNoRetry() {
        precondition(!AdmissionFailure.noHost(retryAfterSecs: nil, refusal: .homeHostUnavailable).isRetryable)
        precondition(AdmissionFailure.noHost(retryAfterSecs: nil, refusal: .steamRestarting).isRetryable)
        precondition(AdmissionFailure.noHost(retryAfterSecs: nil).isRetryable)
    }

    private static func testQuotaExceededAdmissionUsesTheServersReasonAndIsNotRetryable() {
        let p = problem(kind: .quotaExceeded, message: "3 of 3 concurrent sessions in use")
        let rung = SessionRungPresentation.from(phase: .failed, problem: p, apertureVisible: false)
        precondition(rung == .admission(.quotaExceeded(retryAfterSecs: nil, reason: "3 of 3 concurrent sessions in use")))
        guard case let .admission(failure) = rung else { preconditionFailure("expected .admission") }
        precondition(failure.detail == "3 of 3 concurrent sessions in use")
        precondition(!failure.isRetryable)
    }
}
