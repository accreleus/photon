@main
enum HudBarVisibilityTests {
    static func main() {
        testExtendedMetricsOnlyWhenOpen()
        testTabsOnlyWhenOpen()
        testSummonHintOnlyWhenOpen()
        testTabDividerOnlyWhenOpen()
        testTitleCentersOnlyOnHorizontalOpen()
        testTitleSeparatorHidesWhenTitleCenters()
        testVerticalAxisHidesTitleAndCodecChip()
        print("==> HudBarVisibilityTests: all checks passed")
    }

    private static func testExtendedMetricsOnlyWhenOpen() {
        precondition(HudBarVisibility.showsExtendedMetrics(open: false) == false)
        precondition(HudBarVisibility.showsExtendedMetrics(open: true) == true)
    }

    private static func testTabsOnlyWhenOpen() {
        precondition(HudBarVisibility.showsTabs(open: false) == false)
        precondition(HudBarVisibility.showsTabs(open: true) == true)
    }

    private static func testSummonHintOnlyWhenOpen() {
        precondition(HudBarVisibility.showsSummonHint(open: false) == false)
        precondition(HudBarVisibility.showsSummonHint(open: true) == true)
    }

    private static func testTabDividerOnlyWhenOpen() {
        precondition(HudBarVisibility.showsTabDivider(open: false) == false)
        precondition(HudBarVisibility.showsTabDivider(open: true) == true)
    }

    private static func testTitleCentersOnlyOnHorizontalOpen() {
        precondition(HudBarVisibility.titleIsCentered(open: true, axis: .horizontal) == true)
        precondition(HudBarVisibility.titleIsCentered(open: false, axis: .horizontal) == false)
        precondition(HudBarVisibility.titleIsCentered(open: true, axis: .vertical) == false)
    }

    private static func testTitleSeparatorHidesWhenTitleCenters() {
        precondition(HudBarVisibility.showsTitleSeparator(open: true, axis: .horizontal, hasTitle: true) == false)
        precondition(HudBarVisibility.showsTitleSeparator(open: false, axis: .horizontal, hasTitle: true) == true)
        precondition(HudBarVisibility.showsTitleSeparator(open: false, axis: .horizontal, hasTitle: false) == false)
    }

    private static func testVerticalAxisHidesTitleAndCodecChip() {
        precondition(HudBarVisibility.showsTitle(axis: .vertical) == false)
        precondition(HudBarVisibility.showsTitle(axis: .horizontal) == true)
        precondition(HudBarVisibility.showsCodecChip(axis: .vertical) == false)
        precondition(HudBarVisibility.showsCodecChip(axis: .horizontal) == true)
    }
}
