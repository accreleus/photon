/// Self-test for `DetailSpecFormatting` (web-parity gap #3: the detail band's spec strip +
/// recommendation line). No XCTest; same swiftc-compiled-executable + `precondition` pattern as
/// `TierListLayoutTests.swift`.
@main
enum DetailSpecFormattingTests {
    static func main() {
        testResolutionTextFormatsOrBlanks()
        testFpsTextFormatsOrBlanks()
        testBitrateTextFormatsOrBlanks()
        testCodecTextMapsKnownCasesAndBlanksUnknown()
        testRecommendationLoading()
        testRecommendationNoProfiles()
        testRecommendationServerDefault()
        testRecommendationIneligible()
        testRecommendationRecommended()
        testRecommendationEligibleNotRecommended()
        print("==> DetailSpecFormattingTests: all checks passed")
    }

    private static func testResolutionTextFormatsOrBlanks() {
        precondition(DetailSpecFormatting.resolutionText(width: 1920, height: 1080) == "1920×1080")
        precondition(DetailSpecFormatting.resolutionText(width: 0, height: 1080) == "—")
        precondition(DetailSpecFormatting.resolutionText(width: 1920, height: 0) == "—")
    }

    private static func testFpsTextFormatsOrBlanks() {
        precondition(DetailSpecFormatting.fpsText(fps: 60) == "60 fps")
        precondition(DetailSpecFormatting.fpsText(fps: 0) == "—")
    }

    private static func testBitrateTextFormatsOrBlanks() {
        precondition(DetailSpecFormatting.bitrateText(bitrateKbps: 12000) == "12 Mbps")
        precondition(DetailSpecFormatting.bitrateText(bitrateKbps: 6500) == "6.5 Mbps")
        precondition(DetailSpecFormatting.bitrateText(bitrateKbps: 0) == "—")
    }

    private static func testCodecTextMapsKnownCasesAndBlanksUnknown() {
        precondition(DetailSpecFormatting.codecText(codecCase: "h264") == "H.264")
        precondition(DetailSpecFormatting.codecText(codecCase: "h265") == "H.265")
        precondition(DetailSpecFormatting.codecText(codecCase: "av1") == "AV1")
        precondition(DetailSpecFormatting.codecText(codecCase: nil) == "—")
        precondition(DetailSpecFormatting.codecText(codecCase: "vp9") == "—")
    }

    private static func testRecommendationLoading() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: true, hasProfiles: false, isServerDefault: false,
            tierEligible: nil, tierRecommended: false, ineligibleReason: nil
        )
        precondition(tone == .off)
        precondition(!text.isEmpty)
    }

    private static func testRecommendationNoProfiles() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: false, hasProfiles: false, isServerDefault: false,
            tierEligible: nil, tierRecommended: false, ineligibleReason: nil
        )
        precondition(tone == .off)
        precondition(text.contains("standard tiers"))
    }

    private static func testRecommendationServerDefault() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: false, hasProfiles: true, isServerDefault: true,
            tierEligible: nil, tierRecommended: false, ineligibleReason: nil
        )
        precondition(tone == .off)
        precondition(text.contains("server's recommended profile"))
    }

    private static func testRecommendationIneligible() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: false, hasProfiles: true, isServerDefault: false,
            tierEligible: false, tierRecommended: false, ineligibleReason: "Needs a faster connection."
        )
        precondition(tone == .risky)
        precondition(text == "Needs a faster connection.")
    }

    private static func testRecommendationRecommended() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: false, hasProfiles: true, isServerDefault: false,
            tierEligible: true, tierRecommended: true, ineligibleReason: nil
        )
        precondition(tone == .ok)
        precondition(text.contains("Recommended"))
    }

    private static func testRecommendationEligibleNotRecommended() {
        let (tone, text) = DetailSpecFormatting.recommendation(
            isLoading: false, hasProfiles: true, isServerDefault: false,
            tierEligible: true, tierRecommended: false, ineligibleReason: nil
        )
        precondition(tone == .off)
        precondition(text.contains("Eligible"))
    }
}
