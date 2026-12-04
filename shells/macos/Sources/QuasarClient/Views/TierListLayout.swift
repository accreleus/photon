import CoreGraphics

/// Pure sizing for `AppDetailView`'s tier list (#198): the sheet has no height cap of its own, so
/// on a small window (1512x889 reported, but the bug reproduces down to this app's own
/// `minHeight: 480` window) the tier list can grow past the bottom of the sheet with nothing to
/// scroll it -- the recommended tier can render below the visible area and never be reachable via
/// mouse, keyboard, or gamepad.
///
/// Kept dependency-free (no SwiftUI, no `AppDetailView` types) so
/// `scripts/check/swift-tests.sh macos-tier-list-layout` can `swiftc` it standalone against its test file, the same pattern
/// `GamepadRovingFocus.swift` already uses -- see that file's test for precedent.
enum TierListLayout {
    /// Never shrink the visible list below this many rows' worth of height, even on the smallest
    /// supported window -- a list capped so small it shows nothing defeats the point of capping it.
    static let minHeight: CGFloat = 140
    /// Never grow the list past this height even in a very tall window -- an unbounded list still
    /// pushes the microphone toggle and Launch button off-sheet on a merely "small", not
    /// `minHeight`-tiny, window.
    static let maxHeight: CGFloat = 420
    /// The list gets this fraction of the parent window's height; the rest is left for the header,
    /// description, microphone toggle, error text, and Launch button that share the sheet with it.
    static let windowHeightFraction: CGFloat = 0.45
    /// A `tierRow`'s rendered height varies (recommendation badge, ineligibility reasons wrap), but
    /// this is a reasonable single-line estimate used only to size the self-test's synthetic list
    /// below -- the view itself never needs a fixed row height, since `ScrollView` sizes real rows
    /// from their own content.
    static let estimatedRowHeight: CGFloat = 56

    /// The max height to cap the tier list's `ScrollView` at, given the parent window's current
    /// height. Window-relative (not a fixed constant) so the list uses more of a tall window and
    /// backs off on a short one, clamped to `[minHeight, maxHeight]` either way.
    static func maxListHeight(forWindowHeight windowHeight: CGFloat) -> CGFloat {
        guard windowHeight.isFinite, windowHeight > 0 else { return minHeight }
        return min(maxHeight, max(minHeight, windowHeight * windowHeightFraction))
    }

    /// Whether `rowCount` rows of `estimatedRowHeight` each fit inside `maxListHeight` without
    /// scrolling -- used by the self-test to prove the *capped* list is smaller than its
    /// *uncapped* content at the smallest supported window size, i.e. that scrolling is actually
    /// necessary there and the cap isn't accidentally tall enough to never engage.
    static func uncappedContentHeight(rowCount: Int) -> CGFloat {
        CGFloat(max(0, rowCount)) * estimatedRowHeight
    }
}
