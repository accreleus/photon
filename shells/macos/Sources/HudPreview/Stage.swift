import SwiftUI

/// Stands in for the video surface `SessionShelf` normally floats over (`PlayView`'s
/// `MetalLayerView`, driven by a real decode pipeline this harness deliberately has none of). Only
/// exists so the HUD's glass/blur reads against something dark and non-flat, matching the
/// reference mock's own `.stage { background: radial-gradient(...) }` rule the gap report quotes
/// — not a stand-in for any real stream content.
struct PreviewStage: View {
    var body: some View {
        ZStack {
            LinearGradient(colors: [Color(red: 0.08, green: 0.22, blue: 0.38),
                                    Color(red: 0.3, green: 0.12, blue: 0.16)],
                           startPoint: .leading, endPoint: .trailing)
            HStack(spacing: 64) {
                ForEach(0..<12) { _ in
                    Rectangle().fill(.white.opacity(0.14)).frame(width: 18)
                }
            }.rotationEffect(.degrees(20))
        }
        .ignoresSafeArea()
    }
}
