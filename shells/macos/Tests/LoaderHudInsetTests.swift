// ACC-137: the launch loader's Cancel button must not sit under the session HUD bar.
// `LoaderHudInset` is the pure rule: reserve the collapsed HUD bar's extent (plus a gap) on the
// docked edge, keep the block centred for side docks, and reserve nothing when no HUD is mounted.
// Expected values are written out literally (bar 48pt + 8pt gap = 56pt) so a change to either
// constant has to be made here too, on purpose.
@main
enum LoaderHudInsetTests {
    static func main() {
        testConcreteInsetsPerDock()
        testSideDocksAreSymmetricSoTheBlockStaysCentred()
        testReservationCoversTheRenderedBarForEveryDock()
        testNothingReservedWhenShelfNotShown()
        testStoredRawValueFallsBackToBottom()
        testBottomPaddingClamp()
        print("==> LoaderHudInsetTests: all checks passed")
    }

    private static func testConcreteInsetsPerDock() {
        precondition(LoaderHudInset.insets(for: .bottom) == LoaderHudInsets(top: 0, leading: 0, bottom: 56, trailing: 0))
        precondition(LoaderHudInset.insets(for: .top) == LoaderHudInsets(top: 56, leading: 0, bottom: 0, trailing: 0))
        precondition(LoaderHudInset.insets(for: .leading) == LoaderHudInsets(top: 0, leading: 56, bottom: 0, trailing: 56))
        precondition(LoaderHudInset.insets(for: .trailing) == LoaderHudInsets(top: 0, leading: 56, bottom: 0, trailing: 56))
    }

    /// A leading/trailing dock must not shift the block off the orb's axis: equal padding both sides.
    private static func testSideDocksAreSymmetricSoTheBlockStaysCentred() {
        for dock in [HudDock.leading, .trailing] {
            let i = LoaderHudInset.insets(for: dock)
            precondition(i.leading == i.trailing, "\(dock): horizontal reservation must be symmetric")
        }
    }

    /// Tied to the shelf's own geometry: the reservation on the docked edge must be at least the
    /// bar's rendered cross-axis extent plus the gap, whatever either constant becomes.
    private static func testReservationCoversTheRenderedBarForEveryDock() {
        for dock in HudDock.allCases {
            let i = LoaderHudInset.insets(for: dock)
            let docked: Double
            switch dock {
            case .top: docked = i.top
            case .bottom: docked = i.bottom
            case .leading: docked = i.leading
            case .trailing: docked = i.trailing
            }
            precondition(
                docked >= HudDockLayout.barCrossAxisExtent(for: dock) + LoaderHudInset.gap,
                "\(dock): must clear the bar plus the gap"
            )
        }
    }

    /// `PlayView` mounts the shelf only while the session exists and is not terminal; with no bar,
    /// the loader keeps its normal layout.
    private static func testNothingReservedWhenShelfNotShown() {
        for dock in HudDock.allCases {
            precondition(LoaderHudInset.insets(for: dock, shelfShown: false) == .zero)
            precondition(LoaderHudInset.insets(dockRaw: dock.rawValue, shelfShown: false) == .zero)
        }
    }

    private static func testStoredRawValueFallsBackToBottom() {
        precondition(LoaderHudInset.insets(dockRaw: "leading") == LoaderHudInset.insets(for: .leading))
        precondition(LoaderHudInset.insets(dockRaw: "garbage") == LoaderHudInset.insets(for: .bottom))
        precondition(LoaderHudInset.insets(dockRaw: "") == LoaderHudInset.insets(for: .bottom))
    }

    /// The status block's usual bottom margin is 40 (`QuasarSpacing.s8`): the 56pt reservation
    /// replaces it (not 96), and a dock that reserves nothing at the bottom keeps the 40.
    private static func testBottomPaddingClamp() {
        let base = 40.0
        precondition(LoaderHudInset.bottomPadding(base: base, insets: LoaderHudInset.insets(for: .bottom)) == 56)
        precondition(LoaderHudInset.bottomPadding(base: base, insets: LoaderHudInset.insets(for: .top)) == 40)
        precondition(LoaderHudInset.bottomPadding(base: base, insets: LoaderHudInset.insets(for: .leading)) == 40)
        precondition(LoaderHudInset.bottomPadding(base: base, insets: .zero) == 40)
        precondition(LoaderHudInset.bottomPadding(base: 40, insets: LoaderHudInsets(top: 0, leading: 0, bottom: 20, trailing: 0)) == 40)
    }
}
