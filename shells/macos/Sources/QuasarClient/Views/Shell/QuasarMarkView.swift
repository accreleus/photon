import SwiftUI
import QuasarPlayerKit

/// The v3 brand mark for shell chrome (topbar), reproducing `QuasarMark.tsx`'s geometry: a tilted
/// elliptical ring + filled core disc + white highlight dot, using the same violet→blue→cyan
/// wordmark gradient as the login screen's `AccretionMark`.
///
/// A separate type from `LoginView.swift`'s `AccretionMark` rather than an import of it: that type
/// lives in a file another lane owns for gradient work in this same UI-parity pass (see
/// `AGENT-BRIEF.md`'s file-ownership table), so this duplicates the small, stable shape rather than
/// risk a cross-lane edit. Web-parity gap #15 flags this as the thing to de-duplicate once both
/// lanes land — a future pass should hoist one shared `QuasarMark` into `QuasarPlayerKit` and have
/// both `LoginView` and this shell import it.
struct QuasarMarkView: View {
    var size: CGFloat = 24

    private var markGradient: LinearGradient {
        LinearGradient(
            colors: [Color(hex: "#6A45F5"), Color(hex: "#5B6BFF"), Color(hex: "#00C0FF")],
            startPoint: .topLeading, endPoint: .bottomTrailing
        )
    }

    var body: some View {
        ZStack {
            Ellipse()
                .stroke(markGradient, lineWidth: size * 0.05)
                .frame(width: size * 0.89, height: size * 0.34)
                .rotationEffect(.degrees(-30))
                .opacity(0.75)
            Circle()
                .fill(markGradient)
                .frame(width: size * 0.39, height: size * 0.39)
            Circle()
                .fill(.white)
                .frame(width: size * 0.13, height: size * 0.13)
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// The wordmark that always accompanies `QuasarMarkView` in shell chrome — Michroma (or its
/// scaling system fallback), uppercase, `.2em` tracking, matching `login.css`'s lockup and
/// `home.css`'s topbar brand.
struct QuasarWordmarkText: View {
    var size: CGFloat = 12

    var body: some View {
        Text("Quasar")
            .quasarWordmark(size: size)
    }
}
