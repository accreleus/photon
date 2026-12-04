import SwiftUI

/// Increase Contrast variants for the v3 oklch token set (NCR-16/#68 audit follow-up).
///
/// System "Increase Contrast" (macOS System Settings -> Accessibility -> Display; iOS Settings ->
/// Accessibility -> Display & Text Size) is read through SwiftUI's `\.colorSchemeContrast`
/// environment key (`.standard` / `.increased`). The v3 palette has two tokens the accessibility
/// audit flagged as contrast traps for text use -- `Accent.base` (4.21:1 with white text, below
/// the 4.5:1 AA body threshold) and `TextTone.quaternary` (3.2-4.4:1 against every surface,
/// below 4.5:1 everywhere) -- both otherwise fine for their actual (non-text/large-text) uses.
/// This gives call sites that DO need one of those tones as body text a real, WCAG-AA-passing
/// alternative to swap in under `.increased`, rather than leaving Increase Contrast a no-op for
/// them.
///
/// Pure hex + WCAG math on purpose (no `AppKit`/`UIKit`), so both shells share one implementation
/// and it is unit-testable without rendering -- see `scripts/check/swift-tests.sh apple-shared-increase-contrast`.
public enum QuasarIncreaseContrast {
    /// `.increased` swap for `QuasarTheme.TextTone.quaternary` (`#6C7583`) — reuses
    /// `TextTone.secondary` (`#A9B2BF`), which already clears 4.5:1 against every Ink/Glass
    /// surface this palette composites text onto (see `ContrastDebugChecks`'s regression
    /// coverage), rather than inventing a third gray the token table would have to track.
    public static let textQuaternaryHex = "#A9B2BF"

    /// `.increased` swap for `QuasarTheme.Accent.base` (`#5B6BFF`) when used as a solid fill
    /// behind white/light text — `Accent.action` (`#4551CD`), the same deeper violet filled
    /// buttons already use, at 6.34:1.
    public static let accentBaseHex = "#4551CD"

    /// `QuasarTheme.TextTone.quaternary`, swapped for its Increase-Contrast-safe alternative when
    /// the system preference is on. Every other `QuasarTheme` token is unaffected — this only
    /// covers the one text-context trap the audit found; `Accent.base` isn't itself a `TextTone`
    /// member (it's an `Accent`), so its swap lives on `resolvedAccentBase` instead.
    public static func resolvedTextQuaternary(for contrast: ColorSchemeContrast) -> Color {
        contrast == .increased ? Color(hex: textQuaternaryHex) : QuasarTheme.TextTone.quaternary
    }

    /// `QuasarTheme.Accent.base`, swapped for its Increase-Contrast-safe alternative — use this at
    /// any call site that puts light/white text directly on an `Accent.base` fill.
    public static func resolvedAccentBase(for contrast: ColorSchemeContrast) -> Color {
        contrast == .increased ? Color(hex: accentBaseHex) : QuasarTheme.Accent.base
    }
}

extension View {
    /// Foreground color for `QuasarTheme.textQuaternary`/`textDisabled` that honors Increase
    /// Contrast automatically, for any call site rendering that tone as actual text (as opposed
    /// to the decorative, non-text uses the token remains fine for as-is).
    public func quasarTextQuaternaryForeground() -> some View {
        modifier(QuasarIncreaseContrastQuaternaryModifier())
    }
}

private struct QuasarIncreaseContrastQuaternaryModifier: ViewModifier {
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        content.foregroundStyle(QuasarIncreaseContrast.resolvedTextQuaternary(for: contrast))
    }
}
