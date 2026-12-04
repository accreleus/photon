import SwiftUI
import QuasarPlayerKit

/// Tokens the v3 library surfaces need that `QuasarTheme` doesn't define yet. Per
/// `AGENT-BRIEF.md`'s UI-parity-program rule ("do not edit Theme/ files yourself; if you need a
/// token that does not exist, add it in your lane"), these live here rather than in
/// `QuasarPlayerKit/Theme/`, each derived **once** offline with `scripts/dev/oklch-to-srgb.py` from
/// the same source `home.css` these surfaces are ported from.
///
/// Only two survive here after rebasing onto the concurrent token-correction PR
/// (`fix/v3-palette-pass-tokens`, merged as #227): that PR's `QuasarTheme.Teal.base` and
/// `QuasarTheme.accentLavender` already cover this file's original `teal`/`lavender` entries, so
/// this lane now references those instead of keeping a second, slightly different-valued copy
/// (this file's teal was derived from `tokens.css`'s **dark-theme** override; #227's is the
/// **light-theme** `:root` value — Photon is dark-locked chrome-wide, so #227's is the one already
/// wired through every other state-color call site and the one to stay consistent with).
enum LibraryTokens {
    /// `--home-keyline` (`home.css` L39: `oklch(0.1365 0.009 285 / 0.92)`) — the near-black ring
    /// on either side of the teal focus ring, and the drop-shadow tint behind the favourite-heart
    /// marker.
    static let keyline = Color(hex: "#08080C", opacity: 0xEB / 255.0)

    /// `--home-scrim` (`home.css` L38: `oklch(0.12 0.01 285 / 0.35)`) — the tile hover/focus-within
    /// darkening scrim (`.lib-tile::before`).
    static let hoverScrim = Color(hex: "#050509", opacity: 0x59 / 255.0)
}

/// The triple-ring focus treatment web uses on both the featured-rail card and the library tile's
/// full-bleed surface button (`home.css` `.lib-tile-surface:focus-visible` /
/// `.home-feat-surface:focus-visible`): an opaque keyline/teal/keyline ring stack, chosen
/// specifically over a soft accent glow because a violet ring disappears against violet/blue box
/// art. `isFocused` gates visibility; SwiftUI has no native multi-stroke focus ring, so this
/// layers three `strokeBorder`s at increasing inset.
struct TripleRingFocus: ViewModifier {
    let isFocused: Bool
    var cornerRadius: CGFloat = QuasarRadius.panel

    func body(content: Content) -> some View {
        content.overlay {
            if isFocused {
                ZStack {
                    RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(LibraryTokens.keyline, lineWidth: 2)
                    RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(QuasarTheme.Teal.base, lineWidth: 3).padding(2)
                    RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(LibraryTokens.keyline, lineWidth: 2).padding(5)
                }
            }
        }
    }
}

extension View {
    func tripleRingFocus(_ isFocused: Bool, cornerRadius: CGFloat = QuasarRadius.panel) -> some View {
        modifier(TripleRingFocus(isFocused: isFocused, cornerRadius: cornerRadius))
    }
}
