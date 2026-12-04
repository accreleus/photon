/// Self-test for `LoaderPhase.derive` and `AccretionKeyframes` (UI-parity: session loader lane).
/// No XCTest; same `swiftc`-compiled-executable + `precondition` pattern as `TierListLayoutTests
/// .swift` -- these three files (`LaunchLadderStage`, `LoaderPhase`, `AccretionKeyframes`) are all
/// dependency-free on purpose, so `scripts/check/swift-tests.sh macos-loader-phase` needs no FFI bindings and
/// no cargo build, unlike `SessionRungPresentationTests.swift`.
@main
enum LoaderPhaseTests {
    static func main() {
        testEachPreSignalingStageMapsToStepZero()
        testSignalingStageMapsToStepOneInFlight()
        testWaitingForFirstFrameMapsToStepTwoInFlight()
        testPlayingUncapturedMapsToStepThreeInFlight()
        testPlayingCapturedMapsToHandoffStep()
        testStepsBecomeDoneMonotonically()
        testWordAndVerbMatchTheDerivedStep()
        testInterpolateClampsBeforeFirstAndAfterLastStop()
        testInterpolateLerpsBetweenStops()
        testCorePulseScaleMatchesDocumentedKeyframes()
        testJetPulseMatchesDocumentedKeyframes()
        testPhaseWrapsAndAppliesDelayAndReverse()
        testLoaderTimingApertureSegmentsSumToTheWhole()
        print("==> LoaderPhaseTests: all checks passed")
    }

    // MARK: - LoaderPhase.derive

    private static func testEachPreSignalingStageMapsToStepZero() {
        for stage: LaunchLadderStage in [.queued, .assigned, .starting] {
            let derived = LoaderPhase.derive(stage: stage, isPlaying: false, isCaptured: false)
            precondition(derived.step == 0, "\(stage) should map to rail step 0")
            precondition(derived.word == "connection")
            precondition(derived.statuses[0] == .active)
            precondition(derived.statuses[1] == .pending)
        }
    }

    private static func testSignalingStageMapsToStepOneInFlight() {
        let derived = LoaderPhase.derive(stage: .signaling, isPlaying: false, isCaptured: false)
        precondition(derived.step == 1)
        precondition(derived.word == "secure path")
        precondition(derived.statuses[0] == .done)
        precondition(derived.statuses[1] == .active)
        precondition(derived.statuses[2] == .pending)
    }

    private static func testWaitingForFirstFrameMapsToStepTwoInFlight() {
        let derived = LoaderPhase.derive(stage: .waitingForFirstFrame, isPlaying: false, isCaptured: false)
        precondition(derived.step == 2)
        precondition(derived.word == "video channel")
        precondition(derived.statuses[0] == .done)
        precondition(derived.statuses[1] == .done)
        precondition(derived.statuses[2] == .active)
    }

    private static func testPlayingUncapturedMapsToStepThreeInFlight() {
        let derived = LoaderPhase.derive(stage: nil, isPlaying: true, isCaptured: false)
        precondition(derived.step == 3)
        precondition(derived.word == "input capture")
        precondition(derived.statuses[2] == .done)
        precondition(derived.statuses[3] == .active)
    }

    private static func testPlayingCapturedMapsToHandoffStep() {
        let derived = LoaderPhase.derive(stage: nil, isPlaying: true, isCaptured: true)
        precondition(derived.step == 4)
        precondition(derived.word == "your stream")
        precondition(derived.verb == "Opening")
        precondition(derived.statuses.allSatisfy { $0 == .done })
    }

    private static func testStepsBecomeDoneMonotonically() {
        // Once playing, an earlier ladder stage passed in by mistake (a stale read) must not
        // un-finish steps that `isPlaying` alone already guarantees -- mirrors web's "a step is
        // done if its own signal OR any later one is true" monotonicity guarantee.
        let derived = LoaderPhase.derive(stage: .queued, isPlaying: true, isCaptured: false)
        precondition(derived.statuses[0] == .done)
        precondition(derived.statuses[1] == .done)
        precondition(derived.statuses[2] == .done)
        precondition(derived.statuses[3] == .active)
    }

    private static func testWordAndVerbMatchTheDerivedStep() {
        for stage: LaunchLadderStage in LaunchLadderStage.allCases {
            let derived = LoaderPhase.derive(stage: stage, isPlaying: false, isCaptured: false)
            precondition(derived.verb == "Establishing", "pre-handoff verb is always Establishing")
        }
    }

    // MARK: - AccretionKeyframes.interpolate

    private static func testInterpolateClampsBeforeFirstAndAfterLastStop() {
        let stops: [(percent: Double, value: Double)] = [(0.2, 10), (0.8, 20)]
        precondition(AccretionKeyframes.interpolate(stops, at: 0) == 10)
        precondition(AccretionKeyframes.interpolate(stops, at: 1) == 20)
    }

    private static func testInterpolateLerpsBetweenStops() {
        let stops: [(percent: Double, value: Double)] = [(0, 0), (1, 10)]
        precondition(AccretionKeyframes.interpolate(stops, at: 0.5) == 5)
    }

    private static func testCorePulseScaleMatchesDocumentedKeyframes() {
        precondition(AccretionKeyframes.corePulseScale(at: 0) == 0.78)
        precondition(AccretionKeyframes.corePulseScale(at: 0.28) == 1.15)
        precondition(AccretionKeyframes.corePulseScale(at: 0.55) == 0.93)
        precondition(AccretionKeyframes.corePulseScale(at: 0.73) == 1.3)
        precondition(AccretionKeyframes.corePulseScale(at: 1) == 0.78)
    }

    private static func testJetPulseMatchesDocumentedKeyframes() {
        precondition(AccretionKeyframes.jetOpacity(at: 0.14) == 0)
        precondition(AccretionKeyframes.jetOpacity(at: 0.76) == 1)
        precondition(AccretionKeyframes.jetWidthFraction(at: 0.76) == 0.82)
    }

    private static func testPhaseWrapsAndAppliesDelayAndReverse() {
        let looped = AccretionKeyframes.phase(elapsedSeconds: AccretionKeyframes.loopSeconds * 2.25)
        precondition(abs(looped - 0.25) < 1e-9, "phase must wrap modulo the loop length")

        let reversed = AccretionKeyframes.phase(elapsedSeconds: 0, reversed: true)
        precondition(abs(reversed - 1) < 1e-9, "reversed phase 0 maps to 1")

        let delayed = AccretionKeyframes.phase(elapsedSeconds: 1, delaySeconds: 1)
        precondition(abs(delayed - 0) < 1e-9, "a delay of exactly the elapsed time yields phase 0")
    }

    private static func testLoaderTimingApertureSegmentsSumToTheWhole() {
        let sum = LoaderTiming.apertureBloomSeconds + LoaderTiming.apertureWhiteoutSeconds
            + LoaderTiming.apertureFadeSeconds
        precondition(abs(sum - LoaderTiming.apertureSeconds) < 1e-9)
    }
}
