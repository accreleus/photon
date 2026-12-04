@main
enum HudAutoHideTests {
    static func main() {
        testOpenPinsVisibleUnderEveryMode()
        testSwappingPinsVisibleUnderEveryMode()
        testNeverVisibleHidesWhenClosedAndNotSwapping()
        testAlwaysVisibleShowsRegardlessOfIdle()
        testOnCaptureHidesOnlyAfterGraceWhileCaptured()
        testOnCaptureStaysVisibleWhenNotCaptured()
        print("==> HudAutoHideTests: all checks passed")
    }

    private static func testOpenPinsVisibleUnderEveryMode() {
        for mode in HudAutoHideMode.allCases {
            precondition(HudAutoHide.isVisible(mode: mode, captured: true, open: true, swapping: false, idleMs: 999_999))
        }
    }

    private static func testSwappingPinsVisibleUnderEveryMode() {
        for mode in HudAutoHideMode.allCases {
            precondition(HudAutoHide.isVisible(mode: mode, captured: false, open: false, swapping: true, idleMs: 999_999))
        }
    }

    private static func testNeverVisibleHidesWhenClosedAndNotSwapping() {
        precondition(
            HudAutoHide.isVisible(mode: .neverVisible, captured: false, open: false, swapping: false, idleMs: 0) == false
        )
        precondition(
            HudAutoHide.isVisible(mode: .neverVisible, captured: true, open: false, swapping: false, idleMs: 0) == false
        )
    }

    private static func testAlwaysVisibleShowsRegardlessOfIdle() {
        precondition(
            HudAutoHide.isVisible(mode: .alwaysVisible, captured: true, open: false, swapping: false, idleMs: 999_999)
        )
    }

    private static func testOnCaptureHidesOnlyAfterGraceWhileCaptured() {
        precondition(
            HudAutoHide.isVisible(mode: .onCapture, captured: true, open: false, swapping: false, idleMs: 3999)
        )
        precondition(
            HudAutoHide.isVisible(mode: .onCapture, captured: true, open: false, swapping: false, idleMs: 4001) == false
        )
        precondition(HudAutoHide.idleHideMs == 4000)
    }

    private static func testOnCaptureStaysVisibleWhenNotCaptured() {
        precondition(
            HudAutoHide.isVisible(mode: .onCapture, captured: false, open: false, swapping: false, idleMs: 999_999)
        )
    }
}
