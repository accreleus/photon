import SwiftUI

/// Shared glass-chrome treatment for v3 surfaces (login card, topbar, HUD pill/shelf, command
/// palette). Backs onto SwiftUI's built-in `.ultraThinMaterial` — the closest built-in to the
/// CSS's `backdrop-filter: blur(14–28px) saturate(112–170%)`, which SwiftUI can't parameterize
/// exactly (see the UI gap analysis, §1 Glass row) — tinted with the v3 glass fill color and
/// finished with the `--glass-border` hairline plus `quasarElevation`'s inset top-highlight.
///
/// Not a drop-in for every surface: reserve for canvas/chrome (topbar, cards, HUD, palette, login
/// card) per the gap analysis's HIG guidance — native forms (Settings, Add Server, alerts) should
/// keep plain system backgrounds and controls, not this treatment.
public struct GlassPanel: ViewModifier {
    public enum Tier {
        case panel   // --glass-panel — lightest tint, large surfaces (topbar, rails)
        case strong  // --glass-strong — cards, login card
        case control // --glass-control — small controls (search pill, chips)
        /// `--hud-glass` (closed) — the in-session HUD's own two-state glass, distinct from the
        /// generic tiers above (UI-parity gap report §2.10 / item 16): web tunes the HUD pill's
        /// opacity independently of the console's cards/topbar, stepping darker again once the
        /// shelf opens (`.hudOpen`) so the expanded surface reads as more present than the resting
        /// pill. Source: `oklch(0.13 0.012 267 / .74)`, converted via `scripts/dev/oklch-to-srgb.py`
        /// ("oklch(0.13 0.012 267)" -> `#06070C`).
        case hud
        /// `--hud-glass-open` — the same hue at `.86` alpha, applied while the shelf is expanded.
        case hudOpen

        public var fill: Color {
            switch self {
            case .panel: QuasarTheme.Glass.panel
            case .strong: QuasarTheme.Glass.strong
            case .control: QuasarTheme.Glass.control
            case .hud: Color(hex: "#06070C", opacity: 0.74)
            case .hudOpen: Color(hex: "#06070C", opacity: 0.86)
            }
        }
    }

    public var tier: Tier = .panel
    public var cornerRadius: CGFloat = QuasarRadius.feature
    public var elevation: QuasarShadow = QuasarElevation.md

    public func body(content: Content) -> some View {
        content
            .background(
                RoundedRectangle(cornerRadius: cornerRadius)
                    .fill(.ultraThinMaterial)
                    .overlay(RoundedRectangle(cornerRadius: cornerRadius).fill(tier.fill))
            )
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius)
                    .stroke(QuasarTheme.Glass.border, lineWidth: 1)
            )
            .quasarElevation(elevation, cornerRadius: cornerRadius)
    }
}

extension View {
    /// Apply the v3 glass-chrome background + border + compound elevation in one call.
    public func quasarGlass(
        _ tier: GlassPanel.Tier = .panel,
        cornerRadius: CGFloat = QuasarRadius.feature,
        elevation: QuasarShadow = QuasarElevation.md
    ) -> some View {
        modifier(GlassPanel(tier: tier, cornerRadius: cornerRadius, elevation: elevation))
    }
}
