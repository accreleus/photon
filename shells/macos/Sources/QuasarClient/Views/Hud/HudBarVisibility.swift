/// Pure "what shows in the bar, in the rest state vs. the open state" rules, ported from
/// `hud.css`'s `.open-only` family (`.m.open-only`, `.ib.open-only`, `.div.open-only`,
/// `.codec-chip.open-only`, `.summon.open-only`) and the title-centering rule
/// (`.hud-root[data-axis="h"][data-open="true"] .title`).
///
/// Dependency-free, same convention as `HudDockLayout.swift` — see
/// `scripts/check/swift-tests.sh macos-hud-bar-visibility`.
enum HudBarVisibility {
    /// `fps` always shows; `rtt`/`bitrate` are `.m.open-only` — only once the shelf is open.
    static func showsExtendedMetrics(open: Bool) -> Bool { open }

    /// The 4 tab buttons (`.ib.open-only` inside `.hud-tabs`) — only reachable/visible once the
    /// shelf is open; they are never preference-gated (`hudItems.ts`'s comment: "turning off the
    /// only route into the shelf would strand the session").
    static func showsTabs(open: Bool) -> Bool { open }

    /// The "Menu Ctrl Alt ⇧ Q" hint (`.summon.open-only`).
    static func showsSummonHint(open: Bool) -> Bool { open }

    /// The divider between the tab cluster and the direct-action icons
    /// (`.hud-ctl .div.open-only`) — same gate as the tabs, since it has nothing to divide until
    /// they exist.
    static func showsTabDivider(open: Bool) -> Bool { open }

    /// `.hud-root[data-axis="h"][data-open="true"] .title`: once a horizontal-dock bar spans the
    /// full edge, the title leaves the metrics cluster and centers on the bar; the separator
    /// ahead of it (`.hud-bar .sep`) has nothing left to divide and hides.
    static func titleIsCentered(open: Bool, axis: HudDockAxis) -> Bool {
        open && axis == .horizontal
    }

    /// `.hud-root[data-axis="h"][data-open="true"] .hud-bar .sep { display: none }` — the
    /// separator ahead of the title. On a vertical dock the title is hidden entirely (see
    /// `showsTitle` below) so the separator question does not arise there either.
    static func showsTitleSeparator(open: Bool, axis: HudDockAxis, hasTitle: Bool) -> Bool {
        hasTitle && !titleIsCentered(open: open, axis: axis)
    }

    /// `.hud-root[data-axis="v"] .title { display: none }` — vertical docks have no room for the
    /// app name at all, open or closed.
    static func showsTitle(axis: HudDockAxis) -> Bool { axis == .horizontal }

    /// `.hud-root[data-axis="v"] .codec-chip { display: none }` — same rule as the title.
    static func showsCodecChip(axis: HudDockAxis) -> Bool { axis == .horizontal }
}
