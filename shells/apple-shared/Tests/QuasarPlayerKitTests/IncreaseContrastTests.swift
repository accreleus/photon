import Foundation

/// Pure WCAG contrast math over the `QuasarIncreaseContrast` hex constants -- no `AppKit`/
/// `UIKit` color resolution needed (unlike `ContrastDebugChecks`, which resolves live `Color`
/// values through `NSColor`): a hex string is already the sRGB triple this math needs. Run by
/// `scripts/check/swift-tests.sh apple-shared-increase-contrast`.
@main
enum IncreaseContrastTests {
    private struct RGB { let r: Double; let g: Double; let b: Double }

    private static func rgb(fromHex hex: String) -> RGB {
        var s = hex
        if s.hasPrefix("#") { s.removeFirst() }
        var value: UInt64 = 0
        Scanner(string: s).scanHexInt64(&value)
        return RGB(
            r: Double((value >> 16) & 0xFF) / 255,
            g: Double((value >> 8) & 0xFF) / 255,
            b: Double(value & 0xFF) / 255
        )
    }

    private static func linearize(_ c: Double) -> Double {
        c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
    }

    private static func relativeLuminance(_ c: RGB) -> Double {
        0.2126 * linearize(c.r) + 0.7152 * linearize(c.g) + 0.0722 * linearize(c.b)
    }

    private static func contrastRatio(_ a: String, _ b: String) -> Double {
        let la = relativeLuminance(rgb(fromHex: a))
        let lb = relativeLuminance(rgb(fromHex: b))
        let (hi, lo) = la > lb ? (la, lb) : (lb, la)
        return (hi + 0.05) / (lo + 0.05)
    }

    static func main() {
        let bodyThreshold = 4.5

        // The three Ink surfaces text actually sits on in practice (bg is the app background;
        // surface/surfaceRaised are the panel/card fills text renders over inside chrome).
        // Palette-pass values (`tokens.css` `--surf-canvas`/`--surf-chrome`/`--surf-panel`).
        let inkBg = "#040509"
        let inkSurface = "#0B0E16"
        let inkSurfaceRaised = "#141821"

        for surface in [inkBg, inkSurface, inkSurfaceRaised] {
            let ratio = contrastRatio(QuasarIncreaseContrast.textQuaternaryHex, surface)
            precondition(
                ratio >= bodyThreshold,
                "textQuaternaryHex (\(QuasarIncreaseContrast.textQuaternaryHex)) must clear \(bodyThreshold):1 "
                    + "against \(surface); measured \(ratio)"
            )
        }

        // accentBaseHex is checked against white text, its documented use case (a solid fill
        // behind light/white text).
        let whiteRatio = contrastRatio(QuasarIncreaseContrast.accentBaseHex, "#FFFFFF")
        precondition(
            whiteRatio >= bodyThreshold,
            "accentBaseHex (\(QuasarIncreaseContrast.accentBaseHex)) must clear \(bodyThreshold):1 "
                + "against white text; measured \(whiteRatio)"
        )

        // The whole point: the increased-contrast alternative must actually be *more* contrast
        // than the token it replaces, not just a different color.
        let normalQuaternaryRatio = contrastRatio("#6C7583", inkBg)
        let increasedQuaternaryRatio = contrastRatio(QuasarIncreaseContrast.textQuaternaryHex, inkBg)
        precondition(
            increasedQuaternaryRatio > normalQuaternaryRatio,
            "the Increase Contrast swap must improve on the normal token's ratio against \(inkBg)"
        )

        let normalAccentRatio = contrastRatio("#5B6BFF", "#FFFFFF")
        let increasedAccentRatio = contrastRatio(QuasarIncreaseContrast.accentBaseHex, "#FFFFFF")
        precondition(
            increasedAccentRatio > normalAccentRatio,
            "the Increase Contrast accent swap must improve on Accent.base's ratio against white"
        )

        print("IncreaseContrastTests: all checks passed")
    }
}
