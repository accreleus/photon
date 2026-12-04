import QuasarPlayerKit
import SwiftUI

/// A library tile's cover art, with a deterministic placeholder for the (common) case of an app
/// the server has no artwork for.
///
/// The placeholder's hue is derived from the app id, so the same app always draws the same tile —
/// a library of grey rectangles is much harder to navigate than a library of stable colours, and
/// a random hue per render would defeat that.
struct CoverArtView: View {
    let url: String?
    let title: String
    let identity: String

    var body: some View {
        ZStack {
            placeholder
            if let url, let parsed = URL(string: url) {
                AsyncImage(url: parsed) { phase in
                    if let image = phase.image {
                        image.resizable().scaledToFill()
                    }
                    // A failure or an in-flight load both fall through to the placeholder rather
                    // than flashing an error glyph at tile size.
                }
            }
        }
        .clipped()
        .accessibilityHidden(true)
    }

    private var placeholder: some View {
        let hue = Double(abs(identity.hashValue) % 360) / 360.0
        return LinearGradient(
            colors: [
                Color(hue: hue, saturation: 0.34, brightness: 0.30),
                QuasarTheme.Ink.surface,
            ],
            startPoint: .topLeading,
            endPoint: .bottomTrailing
        )
        .overlay {
            Text(String(title.prefix(1)).uppercased())
                .font(.quasarDisplay(size: QuasarTypeScale.h1, weight: .bold, relativeTo: .title))
                .foregroundStyle(QuasarTheme.textSecondary)
        }
    }
}
