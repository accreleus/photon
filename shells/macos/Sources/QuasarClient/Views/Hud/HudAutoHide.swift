/// A direct port of `hud/hudAutoHide.ts`'s `hudVisible(...)`: five inputs, one boolean answer,
/// no timers of its own — the view owns the idle clock (`Date`-based, same as web's own
/// `idleMs`) and asks this function. Kept as a pure decision so "it hid while I was reading the
/// shelf" is a unit test here, not a bug report against `SessionShelf`.
///
/// Dependency-free, same convention as `HudDockLayout.swift`/`HudBarVisibility.swift` — see
/// `scripts/check/swift-tests.sh macos-hud-auto-hide`.
enum HudAutoHideMode: String, CaseIterable {
    case neverVisible = "never_visible"
    case alwaysVisible = "always_visible"
    case onCapture = "on_capture"
}

enum HudAutoHide {
    /// `HUD_IDLE_HIDE_MS` — idle grace before the HUD hides while input is captured.
    static let idleHideMs: Double = 4000

    /// Ordering is the whole rule (web's own comment): an open shelf or an in-progress swap pins
    /// the HUD under every preference — including "never show" — because the player just asked
    /// for it, or a swap has nowhere else to report itself.
    static func isVisible(
        mode: HudAutoHideMode,
        captured: Bool,
        open: Bool,
        swapping: Bool,
        idleMs: Double
    ) -> Bool {
        if open || swapping { return true }
        switch mode {
        case .neverVisible:
            return false
        case .alwaysVisible:
            return true
        case .onCapture:
            return !(captured && idleMs > idleHideMs)
        }
    }
}
