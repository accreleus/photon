import SwiftUI

// MARK: - Hex color helper

extension Color {
    /// Construct a `Color` from a hex string ("#RRGGBB" / "#RRGGBBAA", `#` optional). Pure
    /// SwiftUI — no platform color types — so this stays portable to a future shared
    /// `QuasarKit` package (plan Track E3).
    public init(hex: String, opacity: Double = 1) {
        var s = hex.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.hasPrefix("#") { s.removeFirst() }
        var value: UInt64 = 0
        Scanner(string: s).scanHexInt64(&value)
        let r, g, b, a: Double
        switch s.count {
        case 8:
            r = Double((value >> 24) & 0xFF) / 255
            g = Double((value >> 16) & 0xFF) / 255
            b = Double((value >> 8) & 0xFF) / 255
            a = Double(value & 0xFF) / 255
        default: // 6 (or malformed — falls back to opaque black-ish via zeroed `value`)
            r = Double((value >> 16) & 0xFF) / 255
            g = Double((value >> 8) & 0xFF) / 255
            b = Double(value & 0xFF) / 255
            a = opacity
        }
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

/// Design tokens ported from the Quasar **v3** design handoff, "palette pass" surface ramp —
/// source of truth is `quasar/web/src/styles/tokens.css` dark `:root` (the values that actually
/// ship), not the earlier `console-v3.css` first `:root` block this file previously mirrored.
/// This supersedes the v1 port (`design_handoff_quasar/screens/assets/quasar.css`) per NCR-23
/// (issue #81): oklch tokens, a single-hue violet accent (the six-stop brand spectrum is
/// retired), squarer radii, glass chrome.
///
/// SwiftUI/AppKit have no oklch color-space initializer, so every hex constant below was derived
/// **once**, offline, with `scripts/dev/oklch-to-srgb.py` (oklch → OKLab → linear sRGB → gamma sRGB,
/// gamut-clipped) and is documented beside its source oklch value. Re-run that script against
/// `console-v3.css` if the upstream tokens change; do not hand-edit the hex values.
///
/// Dark-first: only the dark ink scale is ported. v3 also defines a light theme for the
/// admin-console surfaces, but login/loaders/session-overlay are dark-locked regardless of theme
/// and the native client's player-facing surfaces mirror that — light mode stays deferred, not
/// dropped (see the v3 README's "Dark-locked surfaces" note).
///
/// No AppKit/UIKit dependency here by design, so this type can lift as-is into a shared
/// `QuasarKit` package when Track E3 splits the Apple shells.
public enum QuasarTheme {

    // MARK: Ink scale (palette pass: `--core`/`--surf-canvas`/`--surf-chrome`/`--surf-panel`/
    // `--surf-raised`/`--surf-control`/`--surf-inset`, named ramp ~0.045 lightness per step,
    // one hue family 265-268)

    public enum Ink {
        /// `--core` / `--ink-0` oklch(0.105 0.01 267) — deepest, inset wells. Unchanged by the
        /// palette pass.
        public static let core = Color(hex: "#030406")
        /// `--bg` / `--surf-canvas` / `--ink-1` oklch(0.115 0.012 267) — body background.
        public static let bg = Color(hex: "#040509")
        /// `--surface` / `--surf-chrome` / `--ink-2` oklch(0.163 0.018 268) — topbar, rail.
        public static let surface = Color(hex: "#0B0E16")
        /// `--surface-raised` / `--surf-panel` / `--ink-3` oklch(0.208 0.020 268) — cards, drawer.
        public static let surfaceRaised = Color(hex: "#141821")
        /// `--surface-active` / `--surf-raised` / `--ink-4` oklch(0.252 0.022 267) — menus,
        /// palette, thead.
        public static let surfaceActive = Color(hex: "#1D222D")
        /// `--ink-5` / `--surf-control` oklch(0.292 0.022 265) — buttons.
        public static let ink5 = Color(hex: "#262C37")
        /// `--surf-inset` oklch(0.088 0.012 267) — inputs, notes, wells. New in the palette
        /// pass; darker than `core` was under the first `:root` block.
        public static let inset = Color(hex: "#020205")

        // v1-named aliases retained for the handful of call sites outside the restyle scope
        // (`PlayView.swift`, `LatencyHUD.swift`) that address the ink scale by its old `ink0`
        // spelling — same token, v3 value.
        public static let ink0 = core
    }

    // MARK: Lines (v3 `--line`/`--line-2`/`--line-3`: text-on-dark at low alpha)

    public enum Line {
        /// `--line` oklch(0.9618 0.0086 247.91 / .09) — hairline separators.
        public static let hairline = Color(hex: "#EEF3F8", opacity: 0.09)
        /// `--line-2` oklch(0.9618 0.0086 247.91 / .12) — stronger border (hover).
        public static let strong = Color(hex: "#EEF3F8", opacity: 0.12)
        /// `--line-3` oklch(0.6605 0.0265 259.81 / .46) — focus-adjacent edge.
        public static let focus = Color(hex: "#8993A3", opacity: 0.46)
    }

    // MARK: Text (v3 `--text`/`--text-2`/`--text-3`/`--text-4`)

    public enum TextTone {
        /// `--text` oklch(0.9618 0.0086 247.91).
        public static let primary = Color(hex: "#EEF3F8")
        /// `--text-2` oklch(0.76 0.022 258).
        public static let secondary = Color(hex: "#A9B2BF")
        /// `--text-3` oklch(0.6605 0.0265 259.81).
        public static let tertiary = Color(hex: "#8993A3")
        /// `--text-4` oklch(0.56 0.024 259).
        ///
        /// NCR-16 audit finding: fails 4.5:1 body-text contrast against every Ink/Glass surface
        /// (3.4-4.4:1 measured against the palette-pass surfaces — re-measured for this port;
        /// was 3.2-4.4:1 against the pre-palette-pass surfaces); passes the 3:1 non-text/large-text
        /// minimum everywhere. Non-text or large-text use only -- not a label/body color. See
        /// `Increased` below for the system Increase Contrast alternative when a call site does
        /// need this tone as text.
        public static let quaternary = Color(hex: "#6C7583")
    }

    // MARK: Accent (v3 single-hue violet system — `--accent` family; the v1 six-stop brand
    // spectrum and `brandGradient` are retired, per NCR-23 / UI-gap-analysis §3)

    public enum Accent {
        /// `--accent` oklch(0.5998 0.2179 273.21).
        ///
        /// NCR-16 audit finding: white text on this fill measures 4.21:1, below the 4.5:1 AA
        /// body-text threshold (it clears the 3:1 large-text/non-text minimum). Do not use as a
        /// solid background behind body text -- `Accent.action` (6.34:1) is what filled buttons
        /// use for exactly this reason.
        public static let base = Color(hex: "#5B6BFF")
        /// `--action` oklch(0.5 0.19 273.21) — filled-button fill (slightly deeper than `--accent`).
        public static let action = Color(hex: "#4551CD")
        /// `--accent-hover` oklch(0.54 0.19 273.21).
        public static let hover = Color(hex: "#4F5DDB")
        /// `--accent-press` oklch(0.46 0.19 273.21).
        public static let press = Color(hex: "#3B44BF")
        /// `--accent-text` oklch(0.78 0.13 273.21) — links/accent text on dark.
        public static let text = Color(hex: "#9CB1FF")
        /// `--accent-soft` accent @ .16 alpha — selected-row / badge fills.
        public static let soft = Color(hex: "#5B6BFF", opacity: 0x29 / 255.0)
        /// `--accent-soft-2` accent @ .26 alpha.
        public static let soft2 = Color(hex: "#5B6BFF", opacity: 0x42 / 255.0)
        /// `--lavender` oklch(0.74 0.14 285) — the second hue that survived the v1 six-stop
        /// spectrum's collapse onto `--accent`. Chart second-series use only (SessionCharts /
        /// DiagnosticsDisclosure equivalents); not a general accent alternative.
        public static let lavender = Color(hex: "#A29DFF")
    }

    /// Single-hue accent glow (`--glow-accent: 0 0 0 3px var(--accent-soft)`), replacing the v1
    /// rainbow `brandGradient`. Reserve for the loader core, primary CTAs, and focus rings — not
    /// general chrome (same "spend it deliberately" rule the v1 gradient carried).
    public static let accentGlow = RadialGradient(
        colors: [Accent.base.opacity(0.9), Accent.base.opacity(0.25), .clear],
        center: .center, startRadius: 0, endRadius: 90
    )

    // MARK: State colors (v3 success/warning/danger — each with text/bg/line variants)

    public struct StateColor {
        public let base: Color
        public let text: Color
        public let background: Color
        public let line: Color
    }

    public enum State {
        /// `--success` oklch(0.76 0.15 164) family.
        public static let success = StateColor(
            base: Color(hex: "#31CE97"),
            text: Color(hex: "#67DFAD"),
            background: Color(hex: "#31CE97", opacity: 0x1F / 255.0),
            line: Color(hex: "#31CE97", opacity: 0x57 / 255.0)
        )
        /// `--warning` oklch(0.82 0.14 85) family.
        public static let warning = StateColor(
            base: Color(hex: "#EEBC4A"),
            text: Color(hex: "#F8CE73"),
            background: Color(hex: "#EEBC4A", opacity: 0x1F / 255.0),
            line: Color(hex: "#EEBC4A", opacity: 0x57 / 255.0)
        )
        /// `--danger` oklch(0.69 0.19 27) family.
        public static let danger = StateColor(
            base: Color(hex: "#FB6157"),
            text: Color(hex: "#FFA59A"),
            background: Color(hex: "#FB6157", opacity: 0x21 / 255.0),
            line: Color(hex: "#FB6157", opacity: 0x66 / 255.0)
        )
        /// `--info` — the palette pass gives info its own teal family (`--teal`/`--teal-soft`),
        /// replacing the earlier `--accent` alias.
        public static let info = StateColor(
            base: Teal.base, text: Color(hex: "#7FDDDE"), background: Teal.soft,
            line: Color(hex: "#4FCDCE", opacity: 0x52 / 255.0)
        )
    }

    /// `--teal`/`--teal-soft` — info-state hue, independent of the violet accent family.
    public enum Teal {
        /// `--teal` oklch(0.78 0.11 196).
        public static let base = Color(hex: "#4FCDCE")
        /// `--teal-soft` teal @ .16 alpha.
        public static let soft = Color(hex: "#4FCDCE", opacity: 0x29 / 255.0)
    }

    // MARK: Glass (v3 `--glass-panel`/`-strong`/`-control`/`-border`/`-highlight`)
    //
    // These are the *fill* colors for glass chrome; pair with `.background(.ultraThinMaterial)`
    // (or a tuned `NSVisualEffectView` bridge — see `GlassPanel` below) for the actual blur, since
    // SwiftUI materials aren't parameterizable to the CSS's exact blur/saturate values.

    public enum Glass {
        /// `--glass-panel` surface @ .46 alpha.
        public static let panel = Color(hex: "#10131A", opacity: 0x75 / 255.0)
        /// `--glass-strong` surface-raised @ .62 alpha.
        public static let strong = Color(hex: "#171C24", opacity: 0x9E / 255.0)
        /// `--glass-control` surface-active @ .66 alpha.
        public static let control = Color(hex: "#212732", opacity: 0xA8 / 255.0)
        /// `--glass-border` text @ .12 alpha.
        public static let border = Color(hex: "#EEF3F8", opacity: 0x1F / 255.0)
        /// `--glass-highlight` text @ .14 alpha — the inset top-edge highlight line.
        public static let highlight = Color(hex: "#EEF3F8", opacity: 0.14)
        /// `--glass` oklch(0.1449 0.0115 266.85 / .72) — full-bleed scrim behind modal/session
        /// overlays (distinct from the panel/strong/control chrome fills above).
        public static let scrim = Color(hex: "#080A0F", opacity: 0xB8 / 255.0)
    }

    // MARK: Semantic aliases — prefer these at call sites over the raw scales above.

    public static let background = Ink.bg
    public static let surface = Ink.surface
    public static let raisedCard = Ink.surfaceRaised
    public static let elevated = Ink.surfaceActive
    /// `--surf-inset` — inputs, notes, wells. Was `Ink.ink5` before the palette pass split
    /// "input fill" from "button fill" into two distinct surfaces.
    public static let inputFill = Ink.inset
    /// `--surf-control` — buttons. New alias; `inputFill` no longer covers this surface.
    public static let controlFill = Ink.ink5

    public static let accent = Accent.base
    public static let accentAction = Accent.action
    public static let accentHover = Accent.hover
    public static let accentPress = Accent.press
    public static let accentText = Accent.text
    public static let accentLavender = Accent.lavender

    /// `--pop-bg` (`var(--surf-raised)`) — menu/palette/tooltip popover background.
    public static let popBackground = Ink.surfaceActive

    public static let textPrimary = TextTone.primary
    public static let textSecondary = TextTone.secondary
    public static let textTertiary = TextTone.tertiary
    public static let textQuaternary = TextTone.quaternary
    // v1-named aliases — still used verbatim by call sites throughout the restyled views.
    public static let textMuted = TextTone.tertiary
    public static let textDisabled = TextTone.quaternary

    public static let success = State.success.base
    public static let warning = State.warning.base
    public static let danger = State.danger.base
    public static let info = State.info.base

    /// `oklch(0.13 0.012 267)` — the 58%-stop midpoint of the auth-scene background gradient
    /// (`login.css` `.auth-scene`: `linear-gradient(150deg, var(--bg), oklch(0.13 0.012 267) 58%,
    /// var(--core))`). Named rather than inlined so `LoginView` doesn't carry a bare hex literal.
    public static let loginFieldMidpoint = Color(hex: "#06070C")

    /// `--brand-grad` `linear-gradient(118deg, var(--accent), var(--action))` — used where the
    /// web client paints a two-stop accent gradient (e.g. progress fills); not the accretion
    /// mark, which intentionally keeps its own v1 violet-to-cyan sweep (see `AccretionMark` in
    /// `LoginView.swift`).
    public static let brandGradient = LinearGradient(
        colors: [Accent.base, Accent.action], startPoint: .topLeading, endPoint: .bottomTrailing
    )
}
