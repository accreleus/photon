import SwiftUI
import CoreImage
import CoreImage.CIFilterBuiltins
import QuasarPlayerKit

/// The detail band's per-app sampled scrim color (web-parity gap #3: `useHeroPalette.ts`). Web
/// samples the loaded `<img>` client-side with a small canvas-average routine and stores the
/// result as a CSS custom property (`--scrim-rgb`) the band's dark scrim gradient is tinted by,
/// rather than a flat black, so the band's shadow reads as *this app's* art rather than generic
/// chrome.
///
/// This is a pure client-side image-sampling feature with no server/contract involvement (the gap
/// report is explicit that implementers should not mistake it for a NEEDS CORE/API item) —
/// `CIAreaAverage` is Core Image's equivalent of the canvas-average trick web uses, run once per
/// hero image and cached by URL for the process lifetime (an app's hero art doesn't change during
/// a session, so there is nothing to invalidate).
actor HeroPaletteCache {
    static let shared = HeroPaletteCache()

    private var cache: [String: Color] = [:]
    private let context = CIContext(options: [.useSoftwareRenderer: false])

    /// The average color of the image at `url`, or `nil` if it can't be fetched/decoded — callers
    /// fall back to a flat scrim in that case, matching web's `DEFAULT_HERO_PALETTE`.
    func averageColor(for url: URL) async -> Color? {
        if let cached = cache[url.absoluteString] { return cached }
        guard let (data, _) = try? await URLSession.shared.data(from: url),
              let ciImage = CIImage(data: data)
        else { return nil }
        guard let color = averageColor(of: ciImage) else { return nil }
        cache[url.absoluteString] = color
        return color
    }

    private func averageColor(of image: CIImage) -> Color? {
        let filter = CIFilter.areaAverage()
        filter.inputImage = image
        filter.extent = image.extent
        guard let output = filter.outputImage else { return nil }
        var pixel = [UInt8](repeating: 0, count: 4)
        context.render(
            output, toBitmap: &pixel, rowBytes: 4, bounds: CGRect(x: 0, y: 0, width: 1, height: 1),
            format: .RGBA8, colorSpace: CGColorSpaceCreateDeviceRGB()
        )
        return Color(
            .sRGB,
            red: Double(pixel[0]) / 255, green: Double(pixel[1]) / 255, blue: Double(pixel[2]) / 255,
            opacity: 1
        )
    }
}

/// A left-to-right dark scrim gradient tinted by `tint` (the sampled palette color, or a neutral
/// fallback while it loads/if sampling failed) — mirrors `.hero-art::after`'s stops
/// (30% / 55% / 100%, alphas .999 / .922 / .278).
struct HeroScrimGradient: View {
    var tint: Color = QuasarTheme.Ink.core

    var body: some View {
        LinearGradient(
            stops: [
                .init(color: tint.opacity(0.999), location: 0.30),
                .init(color: tint.opacity(0.922), location: 0.55),
                .init(color: tint.opacity(0.278), location: 1.0),
            ],
            startPoint: .leading, endPoint: .trailing
        )
    }
}
