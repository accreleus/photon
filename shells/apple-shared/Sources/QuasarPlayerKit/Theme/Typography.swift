import SwiftUI
#if canImport(AppKit)
import AppKit
import CoreText
#elseif canImport(UIKit)
import UIKit
#endif

/// Type roles per the Quasar v3 design handoff (`console-v3.css` `--font-*`): display/ui = IBM
/// Plex Sans (400/500/600/700), mono = IBM Plex Mono (400/500/600), brand wordmark = Michroma.
/// The faces are bundled (SIL OFL 1.1, `Resources/Fonts/`, PR #90) and registered via
/// `ATSApplicationFontsPath=Fonts` (macOS) / `UIAppFonts` (iOS) in each shell's Info.plist.
///
/// **Registration ordering (NCR-16 finding #1 follow-up; mirrors the macOS-shell copy at
/// `shells/macos/Sources/QuasarClient/Theme/Typography.swift` — the two are kept in sync by hand
/// until they're de-duplicated, see that file's header).** On AppKit, `ATSApplicationFontsPath`
/// registers the bundle's fonts declaratively, but *when* that finishes relative to the first
/// availability read is not a documented, synchronous guarantee, so `registerBundledFontsIfNeeded()`
/// below registers every face in the bundle's `Fonts` resource directory explicitly and
/// synchronously via Core Text before any check runs. iOS's `UIAppFonts` Info.plist key is
/// already synchronous by the time `UIApplicationMain` hands control to app code, so no
/// equivalent explicit-registration step exists on the `#elseif canImport(UIKit)` side here —
/// only the scaling-fallback fix (below) applies to iOS.
extension Font {
    private static let displayFamily = "IBM Plex Sans"
    private static let monoFamily = "IBM Plex Mono"
    private static let brandFamily = "Michroma"

    /// Runs exactly once, before the first family-availability check (every `quasar*` factory
    /// below touches this first) — `static let` initialization in Swift is lazy and
    /// thread-safe-once, which is what makes "touch it first" a reliable ordering guarantee.
    /// No-op on `#elseif canImport(UIKit)` — see the type doc comment.
    private static let fontsRegistered: Void = registerBundledFontsIfNeeded()

    private static let displayAvailable: Bool = { _ = fontsRegistered; return isFontAvailable(familyName: displayFamily) }()
    private static let monoAvailable: Bool = { _ = fontsRegistered; return isFontAvailable(familyName: monoFamily) }()
    private static let brandAvailable: Bool = { _ = fontsRegistered; return isFontAvailable(familyName: brandFamily) }()

    /// AppKit only: explicit, synchronous font registration from the app bundle's `Fonts`
    /// resource directory. Safe to call more than once (a "duplicate" registration error is
    /// ignorable — either way the face ends up available, which is all this cares about), though
    /// the `fontsRegistered` gate above only ever calls it the one time.
    private static func registerBundledFontsIfNeeded() {
        #if canImport(AppKit)
        guard let fontsDir = Bundle.main.resourceURL?.appendingPathComponent("Fonts", isDirectory: true),
              let entries = try? FileManager.default.contentsOfDirectory(
                  at: fontsDir, includingPropertiesForKeys: nil
              )
        else { return }
        for url in entries where ["ttf", "otf", "ttc"].contains(url.pathExtension.lowercased()) {
            var registerError: Unmanaged<CFError>?
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, &registerError)
        }
        #endif
    }

    private static func isFontAvailable(familyName: String) -> Bool {
        #if canImport(AppKit)
        // Core Text directly, not `NSFontManager.shared.availableFontFamilies`: NSFontManager's
        // list is a cached font-panel data source with its own refresh timing, an extra layer of
        // uncertainty this doesn't need now that registration above is already synchronous.
        let families = CTFontManagerCopyAvailableFontFamilyNames() as? [String] ?? []
        return families.contains(familyName)
        #elseif canImport(UIKit)
        // `UIAppFonts` registration is synchronous by app-launch time (see the type doc comment),
        // so a direct `UIFont.familyNames` read is reliable here without an explicit pre-register
        // step the way AppKit needs one.
        return UIFont.familyNames.contains(familyName)
        #else
        return false
        #endif
    }

    /// Display role: headings, stat values. IBM Plex Sans if registered; otherwise a
    /// Dynamic-Type-scaling system fallback (see `quasarSystemFallback` below — never the
    /// non-scaling `Font.system(size:weight:design:)`).
    public static func quasarDisplay(size: CGFloat, weight: Font.Weight = .semibold, relativeTo textStyle: Font.TextStyle = .body) -> Font {
        if displayAvailable {
            return .custom(displayFamily, size: size, relativeTo: textStyle).weight(weight)
        }
        return quasarSystemFallback(size: size, weight: weight, relativeTo: textStyle)
    }

    /// UI role: body text and controls. Same family as display in v3 (`--font-ui` also resolves
    /// to IBM Plex Sans) — kept as a distinct entry point since the two roles diverge in weight
    /// defaults and may diverge further later.
    public static func quasarUI(size: CGFloat, weight: Font.Weight = .regular, relativeTo textStyle: Font.TextStyle = .body) -> Font {
        if displayAvailable {
            return .custom(displayFamily, size: size, relativeTo: textStyle).weight(weight)
        }
        return quasarSystemFallback(size: size, weight: weight, relativeTo: textStyle)
    }

    /// Mono role: IDs, metrics, code, tier labels. IBM Plex Mono if registered; otherwise the
    /// scaling system monospaced fallback.
    public static func quasarMono(size: CGFloat, weight: Font.Weight = .regular, relativeTo textStyle: Font.TextStyle = .body) -> Font {
        if monoAvailable {
            return .custom(monoFamily, size: size, relativeTo: textStyle).weight(weight)
        }
        return quasarSystemFallback(size: size, weight: weight, relativeTo: textStyle, design: .monospaced)
    }

    /// Brand wordmark role only — Michroma if registered, otherwise a heavier system fallback
    /// with wide tracking applied by the caller (`Text.quasarWordmark()` below). Never use for
    /// body text (v3 README: "wordmark ONLY").
    public static func quasarBrand(size: CGFloat, relativeTo textStyle: Font.TextStyle = .body) -> Font {
        if brandAvailable {
            return .custom(brandFamily, size: size, relativeTo: textStyle)
        }
        return quasarSystemFallback(size: size, weight: .semibold, relativeTo: textStyle)
    }

    /// A **scaling** fixed-size system font (NCR-16 finding #1: the old fallback used
    /// `Font.system(size:weight:design:)`, which does not participate in Dynamic Type at all).
    ///
    /// AppKit: the standard trick for a scaling *fixed*-size system font on macOS — address the
    /// system font by its PostScript name through `Font.custom(_:size:relativeTo:)`, which —
    /// unlike `Font.system(size:)` — does apply `relativeTo`'s Dynamic Type multiplier.
    ///
    /// UIKit: no equivalent private-name trick is needed — `UIFontMetrics(forTextStyle:)` is the
    /// documented, public API for scaling an arbitrary fixed-size `UIFont` the same way Dynamic
    /// Type would scale a text-style font, so the iOS fallback builds a plain system `UIFont` at
    /// `size` and scales it through that instead.
    private static func quasarSystemFallback(
        size: CGFloat, weight: Font.Weight, relativeTo textStyle: Font.TextStyle, design: Font.Design = .default
    ) -> Font {
        #if canImport(AppKit)
        // "SFMono-Regular" is SF Mono's real, public PostScript name (ships with macOS/Xcode) —
        // unlike the private ".AppleSystemUIFont" trick, no invented name is needed for the
        // monospaced case.
        let postScriptName = design == .monospaced ? "SFMono-Regular" : ".AppleSystemUIFont"
        return .custom(postScriptName, size: size, relativeTo: textStyle).weight(weight)
        #elseif canImport(UIKit)
        let uiWeight = uiFontWeight(from: weight)
        let base: UIFont = design == .monospaced
            ? .monospacedSystemFont(ofSize: size, weight: uiWeight)
            : .systemFont(ofSize: size, weight: uiWeight)
        let scaled = UIFontMetrics(forTextStyle: uiTextStyle(from: textStyle)).scaledFont(for: base)
        return Font(scaled)
        #else
        return .system(size: size, weight: weight, design: design)
        #endif
    }

    #if canImport(UIKit)
    private static func uiFontWeight(from weight: Font.Weight) -> UIFont.Weight {
        switch weight {
        case .ultraLight: return .ultraLight
        case .thin: return .thin
        case .light: return .light
        case .regular: return .regular
        case .medium: return .medium
        case .semibold: return .semibold
        case .bold: return .bold
        case .heavy: return .heavy
        case .black: return .black
        default: return .regular
        }
    }

    /// SwiftUI's `Font.TextStyle` and UIKit's `UIFont.TextStyle` are almost, but not exactly,
    /// the same enum — this maps the ones `Font.TextStyle` actually offers to their
    /// `UIFontMetrics`-compatible counterpart, defaulting to `.body` for anything unmapped rather
    /// than crashing on a future SwiftUI case this file doesn't know about yet.
    private static func uiTextStyle(from textStyle: Font.TextStyle) -> UIFont.TextStyle {
        switch textStyle {
        #if os(tvOS)
        case .largeTitle: return .title1
        #else
        case .largeTitle: return .largeTitle
        #endif
        case .title: return .title1
        case .title2: return .title2
        case .title3: return .title3
        case .headline: return .headline
        case .subheadline: return .subheadline
        case .body: return .body
        case .callout: return .callout
        case .footnote: return .footnote
        case .caption: return .caption1
        case .caption2: return .caption2
        default: return .body
        }
    }
    #endif
}

extension Text {
    /// The wordmark treatment shared by login and the loaders: uppercase, `.2em` letter-spacing,
    /// Michroma (or its system fallback). `.2em` at a given point size `s` is `0.2 * s` points of
    /// tracking.
    public func quasarWordmark(size: CGFloat) -> some View {
        self
            .font(.quasarBrand(size: size, relativeTo: .headline))
            .textCase(.uppercase)
            .tracking(size * 0.2)
    }
}

/// Type scale in points, ported from `console-v3.css` `--t-*` (1rem = 16px reference). Numerically
/// unchanged from the v1 port — v3 reuses the same rem scale — only the font *families* above
/// changed.
public enum QuasarTypeScale {
    public static let display: CGFloat = 42 // 2.6rem (native-only role; no v3 CSS equivalent above h1)
    public static let h1: CGFloat = 30      // 1.9rem
    public static let h2: CGFloat = 23      // 1.45rem
    public static let h3: CGFloat = 18      // 1.15rem
    public static let lg: CGFloat = 17      // 1.0625rem
    public static let base: CGFloat = 15    // .9375rem (body default)
    public static let sm: CGFloat = 13      // .8125rem
    public static let xs: CGFloat = 11      // .6875rem
}
