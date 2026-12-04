import SwiftUI
import QuasarPlayerKit
#if canImport(AppKit)
import AppKit
#endif

/// WCAG contrast self-test for the v3 token set (NCR-16/#68 audit finding: color contrast was
/// hand-computed from the hex constants for the audit report; this commits that math as a
/// standing regression check instead of a one-off). Same `assert()`-at-debug-launch pattern as
/// `LibraryDebugChecks`/`AccessibilityAnnouncerDebugChecks` — see `LibraryDebugChecks`'s header
/// for why (no `testTarget` in `Package.swift`).
///
/// Reads contrast from the **live** `Color` values in `QuasarTheme` (resolved to sRGB via
/// `NSColor`), not from hand-copied hex literals — so this tracks the real token values and can't
/// silently drift from them the way a second copy of the hex strings could.
#if DEBUG
enum ContrastDebugChecks {
    /// WCAG AA thresholds: 4.5:1 for body-sized text, 3:1 for large text (18pt+ regular / 14pt+
    /// bold) and for non-text UI components (WCAG 1.4.11).
    private static let bodyThreshold = 4.5
    private static let largeThreshold = 3.0

    static func runOnce() {
        checkBodyTextOnItsSurfaces()
        checkStateTextOnBadgeBackgrounds()
        checkFilledButtonText()
        checkDecorativeOnlyTokensAreDocumentedExceptions()
    }

    // MARK: - sRGB resolution and compositing (AppKit-only; this file ships in the macOS shell only)

    private struct RGBA {
        let r: Double
        let g: Double
        let b: Double
        let a: Double
    }

    private static func resolve(_ color: Color) -> RGBA {
        #if canImport(AppKit)
        let ns = NSColor(color).usingColorSpace(.sRGB) ?? NSColor(color)
        return RGBA(r: Double(ns.redComponent), g: Double(ns.greenComponent), b: Double(ns.blueComponent), a: Double(ns.alphaComponent))
        #else
        return RGBA(r: 0, g: 0, b: 0, a: 1)
        #endif
    }

    /// Alpha-composite `fg` over opaque `bg` (both sRGB, straight alpha) — every v3 glass token
    /// is a translucent fill, so contrast has to be measured against what actually renders, not
    /// the token's own (mostly-transparent) color in isolation. Returns an opaque `RGBA`.
    private static func composite(_ fg: Color, over bg: Color) -> RGBA {
        let f = resolve(fg)
        let b = resolve(bg)
        return RGBA(
            r: f.r * f.a + b.r * (1 - f.a),
            g: f.g * f.a + b.g * (1 - f.a),
            b: f.b * f.a + b.b * (1 - f.a),
            a: 1
        )
    }

    private static func linearize(_ c: Double) -> Double {
        c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
    }

    private static func relativeLuminance(_ c: RGBA) -> Double {
        0.2126 * linearize(c.r) + 0.7152 * linearize(c.g) + 0.0722 * linearize(c.b)
    }

    /// WCAG contrast ratio between two opaque colors.
    private static func contrastRatio(_ a: RGBA, _ b: RGBA) -> Double {
        let la = relativeLuminance(a)
        let lb = relativeLuminance(b)
        let (hi, lo) = la > lb ? (la, lb) : (lb, la)
        return (hi + 0.05) / (lo + 0.05)
    }

    /// `fg` may itself be translucent (a `Glass.*`/`State.*.background` fill); `bg` is always
    /// treated as the opaque surface it renders on.
    private static func assertContrast(
        _ fg: Color, on bg: Color, atLeast threshold: Double,
        _ label: String, file: StaticString = #file, line: UInt = #line
    ) {
        let ratio = contrastRatio(composite(fg, over: bg), resolve(bg))
        assert(ratio >= threshold, "\(label): contrast \(ratio) < required \(threshold)", file: file, line: line)
    }

    /// Same as `assertContrast`, but against an already-composited surface (a glass token that
    /// itself sits over `Ink.bg`, e.g. the topbar) rather than a raw opaque `Color`.
    private static func assertContrast(
        _ fg: Color, onComposited bg: RGBA, atLeast threshold: Double,
        _ label: String, file: StaticString = #file, line: UInt = #line
    ) {
        let ratio = contrastRatio(composite(fg, over: colorOf(bg)), bg)
        assert(ratio >= threshold, "\(label): contrast \(ratio) < required \(threshold)", file: file, line: line)
    }

    private static func colorOf(_ rgba: RGBA) -> Color {
        Color(.sRGB, red: rgba.r, green: rgba.g, blue: rgba.b, opacity: rgba.a)
    }

    // MARK: - Body text on the ink/glass surfaces it actually renders on

    /// Every `Ink` surface a body-text token is used against somewhere in `Views/`
    /// (`textPrimary`/`textSecondary`/`textTertiary` on cards, panels, glass chrome, topbars —
    /// `LibraryView`, `AppDetailView`, `LoginView`, `SessionShelf`, `SettingsView`, etc.), plus
    /// the three `Glass.*` fills composited over `Ink.bg` (the app-background chrome typically
    /// sits on — the topbar, the search pill, the session-shelf pill).
    private static func checkBodyTextOnItsSurfaces() {
        let inkSurfaces: [(String, Color)] = [
            ("Ink.core", QuasarTheme.Ink.core),
            ("Ink.bg", QuasarTheme.Ink.bg),
            ("Ink.surface", QuasarTheme.Ink.surface),
            ("Ink.surfaceRaised", QuasarTheme.Ink.surfaceRaised),
            ("Ink.surfaceActive", QuasarTheme.Ink.surfaceActive),
        ]
        let glassOverBg: [(String, RGBA)] = [
            ("Glass.panel-over-bg", composite(QuasarTheme.Glass.panel, over: QuasarTheme.Ink.bg)),
            ("Glass.strong-over-bg", composite(QuasarTheme.Glass.strong, over: QuasarTheme.Ink.bg)),
            ("Glass.control-over-bg", composite(QuasarTheme.Glass.control, over: QuasarTheme.Ink.bg)),
        ]

        // `textPrimary`/`Secondary`/`Tertiary` are the tokens actually used for body-sized text
        // (`textQuaternary`/`textDisabled` is excluded here — see
        // `checkDecorativeOnlyTokensAreDocumentedExceptions`). `Accent.text` and the three
        // `State.*.text` tones are body-sized too (links, badges, error/status copy).
        let texts: [(String, Color)] = [
            ("textPrimary", QuasarTheme.textPrimary),
            ("textSecondary", QuasarTheme.textSecondary),
            ("textTertiary", QuasarTheme.textTertiary),
            ("Accent.text", QuasarTheme.Accent.text),
            ("State.success.text", QuasarTheme.State.success.text),
            ("State.warning.text", QuasarTheme.State.warning.text),
            ("State.danger.text", QuasarTheme.State.danger.text),
        ]

        for (surfaceName, surfaceColor) in inkSurfaces {
            for (textName, textColor) in texts {
                assertContrast(textColor, on: surfaceColor, atLeast: bodyThreshold, "\(textName) on \(surfaceName)")
            }
        }
        for (surfaceName, surfaceRGBA) in glassOverBg {
            for (textName, textColor) in texts {
                assertContrast(textColor, onComposited: surfaceRGBA, atLeast: bodyThreshold, "\(textName) on \(surfaceName)")
            }
        }
    }

    // MARK: - State badge text on its own tinted background (AppDetailView eligibility badges)

    private static func checkStateTextOnBadgeBackgrounds() {
        for (name, state) in [
            ("success", QuasarTheme.State.success), ("warning", QuasarTheme.State.warning), ("danger", QuasarTheme.State.danger),
        ] {
            // Badges sit on a card (`raisedCard`), and their background is itself translucent —
            // composite both, same as a real badge renders.
            let bg = composite(state.background, over: QuasarTheme.raisedCard)
            assertContrast(state.text, onComposited: bg, atLeast: bodyThreshold, "State.\(name).text on its own badge background")
        }
    }

    // MARK: - Filled primary-button text (Login submit, App Detail launch, Settings Save)

    private static func checkFilledButtonText() {
        // `Accent.action` is what every filled button in the app is actually tinted with
        // (`LoginView`'s submit button, `AppDetailView`'s launch button, `.tint(...)` call sites
        // throughout) — `.white` is the label color those buttons use.
        assertContrast(.white, on: QuasarTheme.Accent.action, atLeast: bodyThreshold, "white on Accent.action (filled buttons)")
    }

    // MARK: - Documented exceptions

    /// `Accent.base` and `textQuaternary`/`textDisabled` both fail the 4.5:1 body-text threshold
    /// against every ink/glass surface (see the NCR-16 audit report,
    /// `docs/reviews/2026-09-03/accessibility-audit.md`) but are real, deliberate v3 tokens for
    /// **non-text** uses: `Accent.base` backs the loader progress-bar fill
    /// (`QuasarOrbLoader.swift`) and the accent glow; `textQuaternary`/`textDisabled` backs the
    /// sign-in-status dot fill (`HomeView.swift`) — both are graphical, not text, so WCAG 1.4.11's
    /// 3:1 non-text threshold is what actually applies to them, and both clear it against every
    /// ink surface. This check pins that: if either token's contrast against `Ink.surfaceActive`
    /// (the tightest surface measured) ever drops below 3:1, something changed the token's value
    /// and this needs re-reviewing before it drifts into a real accessibility regression, and
    /// neither is asserted against the 4.5:1 body threshold precisely *because* they are not text
    /// tokens — do not add them to `checkBodyTextOnItsSurfaces`'s `texts` list without also
    /// confirming no text call site has adopted them.
    private static func checkDecorativeOnlyTokensAreDocumentedExceptions() {
        assertContrast(QuasarTheme.Accent.base, on: QuasarTheme.Ink.surfaceActive, atLeast: largeThreshold, "Accent.base non-text contrast")
        assertContrast(QuasarTheme.textQuaternary, on: QuasarTheme.Ink.surfaceActive, atLeast: largeThreshold, "textQuaternary/textDisabled non-text contrast")
    }
}
#endif
