import SwiftUI

/// A portable shadow spec — SwiftUI's `.shadow()` view modifier takes loose parameters rather
/// than a value type, so this bundles them for token call sites (`.shadow(theme: QuasarElevation.md)`).
public struct QuasarShadow {
    public let color: Color
    public let radius: CGFloat
    public let x: CGFloat
    public let y: CGFloat
}

/// Elevation / shadow tokens, ported from v3 `console-v3.css` `--shadow-*` / `--glow-accent`.
///
/// v3's shadows are **compound**: an inset top-edge highlight (the glass rim-light) layered with
/// a soft drop shadow — `--shadow-md: inset 0 1px 0 var(--glass-highlight), 0 14px 36px -32px
/// oklch(0.05 0.01 267/.68)`. SwiftUI's `.shadow()` can only add outer shadow layers, not an
/// inset one, so the inset half is applied separately as a 1px top-edge stroke via
/// `View.quasarElevation(_:cornerRadius:)` below — mirroring how `quasarGlow()` already
/// composites two shadow layers for the v1 accent glow.
public enum QuasarElevation {
    public static let sm = QuasarShadow(color: Color(hex: "#000001", opacity: 0x61 / 255.0), radius: 2, x: 0, y: 1)
    /// `--shadow-md` drop layer: `0 14px 36px -32px oklch(0.05 0.01 267/.68)`.
    public static let md = QuasarShadow(color: Color(hex: "#000001", opacity: 0xAD / 255.0), radius: 18, x: 0, y: 7)
    /// `--shadow-lg` drop layer: `0 22px 58px -32px oklch(0.05 0.01 267/.82)`.
    public static let lg = QuasarShadow(color: Color(hex: "#000001", opacity: 0xD1 / 255.0), radius: 26, x: 0, y: 11)

    /// The accent glow spread layer used on primary CTAs and the signature loader (single-hue,
    /// v3 `--accent`; replaces the v1 violet-hardcoded spread).
    public static let glowSpread = QuasarShadow(color: QuasarTheme.Accent.base.opacity(0.5), radius: 16, x: 0, y: 10)
}

extension View {
    /// Apply a `QuasarShadow` token (outer drop shadow only).
    public func shadow(theme: QuasarShadow) -> some View {
        shadow(color: theme.color, radius: theme.radius, x: theme.x, y: theme.y)
    }

    /// v3 compound elevation: an inset top-highlight rim-light plus the drop-shadow token,
    /// clipped to `cornerRadius`. Use on glass panels/cards/controls in place of a bare
    /// `.shadow()` call to match `--shadow-md`/`--shadow-lg`.
    public func quasarElevation(_ shadow: QuasarShadow, cornerRadius: CGFloat) -> some View {
        self
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius)
                    .strokeBorder(
                        LinearGradient(
                            colors: [QuasarTheme.Glass.highlight, .clear],
                            startPoint: .top, endPoint: .center
                        ),
                        lineWidth: 1
                    )
                    .blendMode(.plusLighter)
            )
            .shadow(theme: shadow)
    }

    /// The accent glow (`--glow-accent`): a thin accent-tinted ring plus a soft spread shadow,
    /// single-hue (v3). Reserve for the signature loader and primary CTAs — not general chrome.
    public func quasarGlow() -> some View {
        self
            .shadow(color: QuasarTheme.Accent.base.opacity(0.55), radius: 0.5, x: 0, y: 0)
            .shadow(theme: QuasarElevation.glowSpread)
    }
}
