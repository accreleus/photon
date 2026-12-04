import SwiftUI
import QuasarPlayerKit

/// A portrait cover with separate Play and launch-settings actions. Pointer, keyboard and
/// gamepad focus reveal the same controls; VoiceOver can also invoke either named action.
struct LibraryTile: View {
    let app: LibraryApp
    let fixedWidth: CGFloat?
    var focusedAppId: FocusState<String?>.Binding
    let isGamepadActive: Bool
    let isOpen: Bool
    let isRunning: Bool
    let onSelect: () -> Void
    let onSettings: () -> Void
    let onPlay: () -> Void
    let onSetSection: (AppSection?) -> Void
    let onMove: (MoveCommandDirection) -> Void
    let onMouseActivity: () -> Void

    @State private var hovering = false
    @FocusState private var focusedControl: Control?
    private enum Control: Hashable { case play, settings }
    private var isFocused: Bool { focusedAppId.wrappedValue == app.id || focusedControl != nil }
    private var showControls: Bool { hovering || isFocused || isOpen }

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            ZStack {
                CoverArtView(app: app)
                    .contentShape(Rectangle())
                    .onTapGesture(perform: onSelect)
                if showControls {
                    Color.black.opacity(0.45).allowsHitTesting(false)
                    VStack(spacing: 10) {
                        Button(action: onPlay) {
                            Label(isRunning ? "Resume" : "Play", systemImage: "play.fill")
                                .font(.system(size: 12, weight: .semibold))
                                .padding(.horizontal, 10).padding(.vertical, 7)
                                .background(QuasarTheme.accent, in: Capsule())
                        }
                        .buttonStyle(.plain)
                        .focused($focusedControl, equals: .play)
                        .accessibilityLabel("\(isRunning ? "Resume" : "Play") \(app.name)")
                        Button(action: onSettings) {
                            Image(systemName: "gearshape.fill")
                                .font(.system(size: 15))
                                .frame(width: 32, height: 32)
                                .background(.regularMaterial, in: Circle())
                        }
                        .buttonStyle(.plain)
                        .focused($focusedControl, equals: .settings)
                        .help("Launch settings")
                        .accessibilityLabel("Launch settings for \(app.name)")
                    }
                    .foregroundStyle(.white)
                }
            }
            .aspectRatio(2.0 / 3.0, contentMode: .fit)
            .frame(width: fixedWidth, height: fixedWidth.map { $0 * 1.5 })
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay {
                RoundedRectangle(cornerRadius: 8)
                    .strokeBorder(isOpen ? QuasarTheme.accent : (hovering ? QuasarTheme.textSecondary : QuasarTheme.Line.hairline), lineWidth: isOpen ? 3 : 1)
            }
            .tripleRingFocus(isFocused, cornerRadius: 8)
            Text(app.name)
                .font(.system(size: 12, weight: .medium))
                .lineLimit(2)
                .frame(height: 32, alignment: .topLeading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .help(app.name)
                .onTapGesture(perform: onSelect)
        }
        .frame(width: fixedWidth)
        .contentShape(Rectangle())
        .onHover { hovering = $0; onMouseActivity() }
        .focusable()
        .focused(focusedAppId, equals: app.id)
        .onMoveCommand(perform: onMove)
        .contextMenu {
            Button(isRunning ? "Resume" : "Play", action: onPlay)
            Button("Launch settings…", action: onSettings)
            Menu("Move to section") {
                ForEach(AppSection.allCases) { section in
                    Button(section.rawValue) { onSetSection(section) }
                }
                Button("Reset to automatic") { onSetSection(nil) }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(app.name)
        .accessibilityAction { onSelect() }
        .accessibilityValue(isRunning ? "Running" : "")
        .accessibilityAction(named: "Launch settings", onSettings)
        .accessibilityAction(named: isRunning ? "Resume" : "Play", onPlay)
    }
}
