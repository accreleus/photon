@main
enum SignalQualityTests {
    static func main() {
        testUnmeasuredReadsAsFullBars()
        testSmoothWithNoLossOrFreezesIsFullBars()
        testDecodeDegradingCostsOneBar()
        testPresentationDegradingCostsOneBar()
        testBackgroundedOrClientUnsupportedDoNotCostABar()
        testLightPacketLossCostsOneBar()
        testHeavyPacketLossCostsTwoBars()
        testFreezesCostBars()
        testScoreNeverGoesBelowZero()
        testDegradingAndLossAndFreezesStack()
        print("==> SignalQualityTests: all checks passed")
    }

    private static func testUnmeasuredReadsAsFullBars() {
        precondition(SignalQuality.bars(health: nil, packetsLost: nil, freezeCount: nil) == 4)
    }

    private static func testSmoothWithNoLossOrFreezesIsFullBars() {
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 0, freezeCount: 0) == 4)
    }

    private static func testDecodeDegradingCostsOneBar() {
        precondition(SignalQuality.bars(health: .decodeDegrading, packetsLost: 0, freezeCount: 0) == 3)
    }

    private static func testPresentationDegradingCostsOneBar() {
        precondition(SignalQuality.bars(health: .presentationDegrading, packetsLost: 0, freezeCount: 0) == 3)
    }

    private static func testBackgroundedOrClientUnsupportedDoNotCostABar() {
        precondition(SignalQuality.bars(health: .backgroundedOrHidden, packetsLost: 0, freezeCount: 0) == 4)
        precondition(SignalQuality.bars(health: .clientUnsupported, packetsLost: 0, freezeCount: 0) == 4)
    }

    private static func testLightPacketLossCostsOneBar() {
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 1, freezeCount: 0) == 3)
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 19, freezeCount: 0) == 3)
    }

    private static func testHeavyPacketLossCostsTwoBars() {
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 20, freezeCount: 0) == 2)
    }

    private static func testFreezesCostBars() {
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 0, freezeCount: 1) == 3)
        precondition(SignalQuality.bars(health: .smooth, packetsLost: 0, freezeCount: 3) == 2)
    }

    private static func testScoreNeverGoesBelowZero() {
        precondition(SignalQuality.bars(health: .decodeDegrading, packetsLost: 20, freezeCount: 3) == 0)
    }

    private static func testDegradingAndLossAndFreezesStack() {
        precondition(SignalQuality.bars(health: .decodeDegrading, packetsLost: 1, freezeCount: 1) == 1)
    }
}
