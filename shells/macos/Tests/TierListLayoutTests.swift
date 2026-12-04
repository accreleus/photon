import CoreGraphics

/// Self-test for `TierListLayout` (#198). No XCTest, same swiftc-compiled-executable +
/// `precondition` pattern as `GamepadRovingFocusTests.swift`.
///
/// This is a layout-math test, not a rendered-layout test: this repo's CI/dev environment has no
/// Xcode.app/XCTest and no WindowServer to actually lay out and measure a live `ScrollView`, so
/// there is no way to assert on real on-screen row frames here. What this *can* and does prove:
/// at the smallest supported window size (`QuasarClientApp.swift`'s `minHeight: 480`), a
/// realistic tier list's estimated content height exceeds the computed cap -- i.e. the view's
/// `ScrollView(maxHeight:)` is actually load-bearing there, not a cap so generous it never
/// engages -- and that the cap never collapses below a usable floor or past a runaway ceiling at
/// any window height.
@main
enum TierListLayoutTests {
    /// `QuasarClientApp.swift`: `.frame(minWidth: 720, minHeight: 480)`.
    static let smallestSupportedWindowHeight: CGFloat = 480

    static func main() {
        testCapIsWithinFloorAndCeiling()
        testCapGrowsWithWindowHeightWithinBounds()
        testCapNeverExceedsMaxEvenForAHugeWindow()
        testCapNeverGoesBelowMinEvenForATinyWindow()
        testNonFiniteOrNonPositiveWindowHeightFallsBackToMinHeight()
        testSmallestSupportedWindowStillNeedsToScrollARealisticTierList()
        print("==> TierListLayoutTests: all checks passed")
    }

    private static func testCapIsWithinFloorAndCeiling() {
        let cap = TierListLayout.maxListHeight(forWindowHeight: smallestSupportedWindowHeight)
        precondition(cap >= TierListLayout.minHeight)
        precondition(cap <= TierListLayout.maxHeight)
    }

    private static func testCapGrowsWithWindowHeightWithinBounds() {
        let short = TierListLayout.maxListHeight(forWindowHeight: 480)
        let tall = TierListLayout.maxListHeight(forWindowHeight: 900)
        precondition(tall >= short)
    }

    private static func testCapNeverExceedsMaxEvenForAHugeWindow() {
        let cap = TierListLayout.maxListHeight(forWindowHeight: 4000)
        precondition(cap == TierListLayout.maxHeight)
    }

    private static func testCapNeverGoesBelowMinEvenForATinyWindow() {
        let cap = TierListLayout.maxListHeight(forWindowHeight: 1)
        precondition(cap == TierListLayout.minHeight)
    }

    private static func testNonFiniteOrNonPositiveWindowHeightFallsBackToMinHeight() {
        precondition(TierListLayout.maxListHeight(forWindowHeight: 0) == TierListLayout.minHeight)
        precondition(TierListLayout.maxListHeight(forWindowHeight: -100) == TierListLayout.minHeight)
        precondition(TierListLayout.maxListHeight(forWindowHeight: .nan) == TierListLayout.minHeight)
        precondition(TierListLayout.maxListHeight(forWindowHeight: .infinity) == TierListLayout.minHeight)
    }

    /// The actual bug (#198): a 1512x889 window still clipped the recommended 720p60 tier because
    /// nothing capped/scrolled the list at all. This proves the fix's cap is actually smaller than
    /// a realistic tier list's content at the *smallest supported* window -- i.e. scrolling is
    /// necessary, not merely present-but-inert -- covering "Server default" plus every fallback
    /// tier (the degraded, no-eligibility-data list `tierList` falls back to), which is the
    /// minimum row count any server, old or new, can produce.
    private static func testSmallestSupportedWindowStillNeedsToScrollARealisticTierList() {
        let rowCount = 1 + 3 // "Server default" + AppDetailView.fallbackTiers.count
        let cap = TierListLayout.maxListHeight(forWindowHeight: smallestSupportedWindowHeight)
        let uncapped = TierListLayout.uncappedContentHeight(rowCount: rowCount)
        precondition(uncapped > cap, "expected uncapped content (\(uncapped)) to exceed the cap (\(cap)) at the smallest supported window height")
    }
}
