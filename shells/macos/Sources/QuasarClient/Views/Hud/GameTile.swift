import SwiftUI
import QuasarPlayerKit

/// Selecting artwork previews the switch action; only the explicit button changes the session.
struct GameTile: View {
    let app: LibraryApp
    let isPlaying: Bool
    let isBusy: Bool
    let isSelected: Bool
    let onSelect: () -> Void
    let onSwitch: () -> Void

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Button(action: onSelect) {
                ZStack(alignment: .bottomLeading) {
                    Color.primary.opacity(0.08)
                    if let source = app.coverUrl, let url = URL(string: source) {
                        AsyncImage(url: url) { phase in
                            if case let .success(image) = phase { image.resizable().scaledToFill().frame(width: 172, height: 96).clipped() }
                        }
                    }
                    LinearGradient(colors: [.clear, .black.opacity(0.85)], startPoint: .top, endPoint: .bottom)
                    Text(app.name).font(.system(size: 12, weight: .semibold)).foregroundStyle(.white)
                        .lineLimit(2).padding(8)
                    if isPlaying {
                        VStack { HStack {
                            Text("Playing").font(.system(size: 10, weight: .semibold))
                                .padding(.horizontal, 6).padding(.vertical, 3)
                                .background(.regularMaterial, in: Capsule())
                            Spacer()
                        }; Spacer() }.padding(6)
                    }
                }.frame(width: 172, height: 96).clipped()
                    .clipShape(RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).stroke(isSelected ? Color.accentColor : .clear, lineWidth: 2))
            }.buttonStyle(.plain).disabled(isBusy)
                .accessibilityLabel("Select \(app.name)")
                .accessibilityValue(isPlaying ? "Now playing" : "")
            if isSelected && !isPlaying {
                Button("Switch to", action: onSwitch).buttonStyle(.bordered).tint(.primary)
                    .disabled(isBusy).accessibilityLabel("Switch to \(app.name)").padding(6)
            }
        }.accessibilityElement(children: .contain)
    }

}
