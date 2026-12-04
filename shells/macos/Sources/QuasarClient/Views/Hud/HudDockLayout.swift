/// Pure dock geometry for the session HUD, ported directly from the web client's
/// `hud/hudDock.ts` (`dockLayout`, `AXIS`, `DIRECTION`, `REST_RADIUS`, `CHEVRON_REST`/
/// `CHEVRON_OPEN`) — this is the file that replaces PR #228's floating, inset, centered panel
/// (rejected: "doesn't match the web client at all") with the web's actual rule: **one object,
/// flush to a screen edge, with zero margin.**
///
/// Dependency-free (no `SwiftUI`/`CoreGraphics`) so it is unit-testable with a bare `swiftc`
/// compile, same convention as `SignalQuality.swift`/`HudMetrics.swift` — see
/// `scripts/check/swift-tests.sh macos-hud-dock-layout`.
enum HudDock: String, CaseIterable {
    case top, bottom, leading, trailing
}

enum HudDockAxis: Equatable {
    case horizontal
    case vertical
}

/// Stack order keeps the control bar at the selected edge while the shelf expands inward.
enum HudPart { case bar, shelf }

/// A CSS 4-corner radius spec (top-left, top-right, bottom-right, bottom-left — CSS shorthand
/// order), all zero unless overridden.
struct HudCornerRadii: Equatable {
    let topLeft: Double
    let topRight: Double
    let bottomRight: Double
    let bottomLeft: Double

    static let zero = HudCornerRadii(topLeft: 0, topRight: 0, bottomRight: 0, bottomLeft: 0)
}

enum HudDockLayout {
    /// `REST_RADIUS`'s shared corner value: `12px` on both inward corners.
    static let restRadius: Double = 12

    static func axis(for dock: HudDock) -> HudDockAxis {
        switch dock {
        case .top, .bottom: return .horizontal
        case .leading, .trailing: return .vertical
        }
    }

    /// `hud.css`'s `--shelf-h`/`--shelf-w`: the shelf's own fixed depth along the dock's cross
    /// axis, distinct per orientation. This is what makes tab switching never resize the bar or
    /// the shelf frame — UI-parity item 2.
    ///
    /// 196 for top/bottom docks: the tallest pane (Performance: requested + negotiated lines, the
    /// view picker row and the 88pt metric cards, with padding) needs about 186pt. At 144 it was
    /// cropped at both ends on every Mac. Panes still scroll if their content grows beyond it.
    static func shelfDepth(for dock: HudDock) -> Double {
        axis(for: dock) == .horizontal ? 196 : 200
    }

    /// Native control dimensions: bar height for horizontal docks, width for vertical docks.
    static func barCrossAxisExtent(for dock: HudDock) -> Double {
        48
    }

    /// `DIRECTION` + DOM order, worked out into a simple render order (see `HudPart`'s doc
    /// comment for the full derivation).
    static func renderOrder(for dock: HudDock) -> [HudPart] {
        switch dock {
        case .top, .leading: return [.bar, .shelf]
        case .bottom: return [.shelf, .bar]
        case .trailing: return [.shelf, .bar]
        }
    }

    /// `REST_RADIUS`: only the two inward-facing corners are rounded at rest; the corners
    /// touching the screen edge stay square. Fully square (`.zero`) once the shelf opens
    /// (`radius: open ? "0" : REST_RADIUS[pos]`).
    static func cornerRadii(for dock: HudDock, open: Bool) -> HudCornerRadii {
        guard !open else { return .zero }
        switch dock {
        case .bottom:
            return HudCornerRadii(topLeft: restRadius, topRight: restRadius, bottomRight: 0, bottomLeft: 0)
        case .top:
            return HudCornerRadii(topLeft: 0, topRight: 0, bottomRight: restRadius, bottomLeft: restRadius)
        case .leading:
            return HudCornerRadii(topLeft: 0, topRight: restRadius, bottomRight: restRadius, bottomLeft: 0)
        case .trailing:
            return HudCornerRadii(topLeft: restRadius, topRight: 0, bottomRight: 0, bottomLeft: restRadius)
        }
    }

    /// `CHEVRON_REST`/`CHEVRON_OPEN`, checked directly against the canonical reference
    /// (`docs/design/hud-v3-reference.html`): the base rule is `body.hud-open .ib.chev svg
    /// { transform: rotate(180deg) }`, applying to EVERY dock unless overridden — and only
    /// `left`/`right` get an override, in the "VERTICAL DOCKS" block. `top` has no such override,
    /// so it shares `bottom`'s rest=0/open=180, not a mirrored 180/0 (an earlier draft here had
    /// top reversed, which does not match the mock).
    static func chevronDegrees(for dock: HudDock, open: Bool) -> Double {
        switch (dock, open) {
        case (.bottom, false): return 0
        case (.bottom, true): return 180
        case (.top, false): return 180
        case (.top, true): return 0
        case (.leading, false): return 90
        case (.leading, true): return 270
        case (.trailing, false): return -90
        case (.trailing, true): return 90
        }
    }

    /// Whether the docked axis should fill its container edge-to-edge (open, web's `100vw`/
    /// `100vh`) or stay content-sized (closed, web's `var(--hud-w/h, auto)`).
    static func fillsCrossContainer(open: Bool) -> Bool { open }
}
