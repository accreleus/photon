@main
enum HudMetricsTests {
    static func main() {
        testDerivedFpsFromP50()
        testDerivedFpsNilWhenMissing()
        testDerivedFpsNilWhenZeroOrNegative()
        testRingBufferKeepsCapacity()
        testRingBufferPreservesGaps()
        testRingBufferUnderCapacityKeepsEverything()
        testFormattedDash()
        testFormattedDecimals()
        testPrettifiedControllerKindKnownCasings()
        testPrettifiedControllerKindFallsBackToTitleCase()
        print("==> HudMetricsTests: all checks passed")
    }

    private static func testDerivedFpsFromP50() {
        let fps = HudMetrics.derivedFps(presentIntervalP50Ms: 16.666)
        precondition(fps != nil && abs(fps! - 60.0012) < 0.01)
    }

    private static func testDerivedFpsNilWhenMissing() {
        precondition(HudMetrics.derivedFps(presentIntervalP50Ms: nil) == nil)
    }

    private static func testDerivedFpsNilWhenZeroOrNegative() {
        precondition(HudMetrics.derivedFps(presentIntervalP50Ms: 0) == nil)
        precondition(HudMetrics.derivedFps(presentIntervalP50Ms: -5) == nil)
    }

    private static func testRingBufferKeepsCapacity() {
        var buffer = HudMetrics.RingBuffer(capacity: 3)
        buffer.append(1)
        buffer.append(2)
        buffer.append(3)
        buffer.append(4)
        precondition(buffer.samples == [2, 3, 4])
    }

    private static func testRingBufferPreservesGaps() {
        var buffer = HudMetrics.RingBuffer(capacity: 44)
        buffer.append(nil)
        buffer.append(5)
        precondition(buffer.samples == [nil, 5])
        precondition(buffer.presentValues == [5])
    }

    private static func testRingBufferUnderCapacityKeepsEverything() {
        var buffer = HudMetrics.RingBuffer(capacity: 44)
        buffer.append(1)
        precondition(buffer.samples.count == 1)
    }

    private static func testFormattedDash() {
        precondition(HudMetrics.formatted(nil, decimals: 1) == "—")
    }

    private static func testFormattedDecimals() {
        precondition(HudMetrics.formatted(12.345, decimals: 1) == "12.3")
        precondition(HudMetrics.formatted(12.0, decimals: 0) == "12")
    }

    private static func testPrettifiedControllerKindKnownCasings() {
        precondition(HudMetrics.prettifiedControllerKind("dualsense") == "DualSense")
        precondition(HudMetrics.prettifiedControllerKind("xbox_one") == "Xbox One")
    }

    private static func testPrettifiedControllerKindFallsBackToTitleCase() {
        precondition(HudMetrics.prettifiedControllerKind("some_new_pad") == "Some New Pad")
    }
}
