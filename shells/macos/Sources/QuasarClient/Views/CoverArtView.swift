import SwiftUI
import QuasarPlayerKit

/// Library tile cover art (web-parity gap #2: `LibraryTile.tsx`'s `.cover`). A 2:3 portrait poster
/// — matching `.lib-tile { aspect-ratio: 2/3 }`, not the previous 16:10 landscape crop — with a
/// gradient-fallback layer (glyph + name label) **always** rendered underneath; the real art, when
/// it loads, layers on top and covers it. `loading=lazy` on every tile including row 1 mirrors the
/// web comment at `LibraryTile.tsx` L84-89 (bandwidth over a slow/VPN link matters more than an
/// eager first paint here) — `AsyncImage` is inherently lazy/demand-loaded on appear, so no extra
/// wiring is needed to get that behavior natively.
struct CoverArtView: View {
    let app: LibraryApp

    var body: some View {
        ZStack {
            CoverFallback(name: app.name)
            if let urlString = app.coverUrl, let url = URL(string: urlString) {
                AsyncImage(url: url) { phase in
                    if case let .success(image) = phase {
                        image.resizable().scaledToFill()
                    }
                    // .failure/.empty/@unknown: no overlay, so the fallback underneath keeps
                    // showing through — matching the web tile's `onError={() => setArtFailed(true)}`
                    // (a 404 falls back to the design, not a broken-image glyph).
                }
            }
        }
        .aspectRatio(2.0 / 3.0, contentMode: .fill)
        .clipped()
        .accessibilityHidden(true) // decorative; the enclosing tile carries the accessible label
    }
}

/// The always-rendered fallback layer: a single-hue accent gradient wash, a large glyph (the
/// app's first letter — v3 retires the rainbow gradient this replaced), and
/// the app's full name at the bottom (`.fnm`) — visible on the product's default, artwork-less
/// catalogue, and covered by real box art when there is any.
struct CoverFallback: View {
    let name: String

    var body: some View {
        ZStack(alignment: .bottom) {
            LinearGradient(
                colors: [QuasarTheme.Accent.base.opacity(0.85), QuasarTheme.Ink.surfaceRaised],
                startPoint: .topLeading, endPoint: .bottomTrailing
            )
            Text(glyph)
                .font(.quasarDisplay(size: QuasarTypeScale.display, weight: .semibold, relativeTo: .largeTitle))
                .foregroundStyle(.white.opacity(0.9))
                .frame(maxHeight: .infinity)
            Text(name)
                .font(.quasarDisplay(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .footnote))
                .foregroundStyle(.white)
                .multilineTextAlignment(.center)
                .lineLimit(2)
                .padding(.horizontal, QuasarSpacing.s2)
                .padding(.bottom, QuasarSpacing.s3)
        }
    }

    private var glyph: String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let first = trimmed.first else { return "?" }
        return String(first).uppercased()
    }
}
