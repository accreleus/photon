@main
enum HudDockLayoutTests {
    static func main() {
        testAxis()
        testShelfDepthPerAxis()
        testBarCrossAxisExtent()
        testRenderOrder()
        testRestCornerRadiiOnlyInwardCornersRounded()
        testOpenCornerRadiiAreAlwaysZero()
        testChevronPointsAtWhatItWouldDoNext()
        testFillsCrossContainerMatchesOpenState()
        print("==> HudDockLayoutTests: all checks passed")
    }

    private static func testAxis() {
        precondition(HudDockLayout.axis(for: .top) == .horizontal)
        precondition(HudDockLayout.axis(for: .bottom) == .horizontal)
        precondition(HudDockLayout.axis(for: .leading) == .vertical)
        precondition(HudDockLayout.axis(for: .trailing) == .vertical)
    }

    private static func testShelfDepthPerAxis() {
        precondition(HudDockLayout.shelfDepth(for: .top) == 196)
        precondition(HudDockLayout.shelfDepth(for: .bottom) == 196)
        precondition(HudDockLayout.shelfDepth(for: .leading) == 200)
        precondition(HudDockLayout.shelfDepth(for: .trailing) == 200)
    }

    private static func testBarCrossAxisExtent() {
        precondition(HudDockLayout.barCrossAxisExtent(for: .bottom) == 48)
        precondition(HudDockLayout.barCrossAxisExtent(for: .leading) == 48)
    }

    private static func testRenderOrder() {
        // top/bottom/leading: bar first, matching DOM order and `row`/`column` direction.
        precondition(HudDockLayout.renderOrder(for: .top) == [.bar, .shelf])
        precondition(HudDockLayout.renderOrder(for: .bottom) == [.shelf, .bar])
        precondition(HudDockLayout.renderOrder(for: .leading) == [.bar, .shelf])
        // trailing: `row-reverse` renders the bar last visually, so it stays flush against the
        // right edge instead of the shelf.
        precondition(HudDockLayout.renderOrder(for: .trailing) == [.shelf, .bar])
    }

    private static func testRestCornerRadiiOnlyInwardCornersRounded() {
        let bottom = HudDockLayout.cornerRadii(for: .bottom, open: false)
        precondition(bottom == HudCornerRadii(topLeft: 12, topRight: 12, bottomRight: 0, bottomLeft: 0))

        let top = HudDockLayout.cornerRadii(for: .top, open: false)
        precondition(top == HudCornerRadii(topLeft: 0, topRight: 0, bottomRight: 12, bottomLeft: 12))

        let leading = HudDockLayout.cornerRadii(for: .leading, open: false)
        precondition(leading == HudCornerRadii(topLeft: 0, topRight: 12, bottomRight: 12, bottomLeft: 0))

        let trailing = HudDockLayout.cornerRadii(for: .trailing, open: false)
        precondition(trailing == HudCornerRadii(topLeft: 12, topRight: 0, bottomRight: 0, bottomLeft: 12))
    }

    private static func testOpenCornerRadiiAreAlwaysZero() {
        for dock in HudDock.allCases {
            precondition(HudDockLayout.cornerRadii(for: dock, open: true) == .zero)
        }
    }

    private static func testChevronPointsAtWhatItWouldDoNext() {
        precondition(HudDockLayout.chevronDegrees(for: .bottom, open: false) == 0)
        precondition(HudDockLayout.chevronDegrees(for: .bottom, open: true) == 180)
        // `top` has no dedicated override in the mock's CSS -- it shares `bottom`'s rest=0/open=180
        // (only `left`/`right` are overridden there).
        precondition(HudDockLayout.chevronDegrees(for: .top, open: false) == 180)
        precondition(HudDockLayout.chevronDegrees(for: .top, open: true) == 0)
        precondition(HudDockLayout.chevronDegrees(for: .leading, open: false) == 90)
        precondition(HudDockLayout.chevronDegrees(for: .leading, open: true) == 270)
        precondition(HudDockLayout.chevronDegrees(for: .trailing, open: false) == -90)
        precondition(HudDockLayout.chevronDegrees(for: .trailing, open: true) == 90)
    }

    private static func testFillsCrossContainerMatchesOpenState() {
        precondition(HudDockLayout.fillsCrossContainer(open: true) == true)
        precondition(HudDockLayout.fillsCrossContainer(open: false) == false)
    }
}
