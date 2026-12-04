import SwiftUI
import QuasarPlayerKit

/// ⌘K quick launcher (plan Track C1): a type-ahead palette over the full library. Enter launches
/// the top match with the default/recommended profile (`profileId: nil` — same "server default"
/// AppDetailView offers); Esc closes without launching. Registered app-wide via the `.commands`
/// menu group in `QuasarClientApp`.
struct QuickLauncherView: View {
    @EnvironmentObject var app: AppState
    @State private var query = ""
    @FocusState private var fieldFocused: Bool

    private var results: [LibraryApp] {
        LibrarySearch.fuzzyPrefixMatch(query: query, in: app.apps)
    }

    var body: some View {
        ZStack {
            Color.black.opacity(0.45)
                .ignoresSafeArea()
                .onTapGesture { close() }

            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: QuasarSpacing.s2) {
                    Image(systemName: "magnifyingglass").foregroundStyle(QuasarTheme.textTertiary)
                    TextField("Search the library…", text: $query)
                        .textFieldStyle(.plain)
                        .font(.quasarUI(size: QuasarTypeScale.lg, relativeTo: .title3))
                        .foregroundStyle(QuasarTheme.textPrimary)
                        .focused($fieldFocused)
                        .onSubmit { launchTop() }
                        .accessibilityLabel("Search the library")
                        .accessibilityHint("Press Return to launch the top match.")
                }
                .padding(QuasarSpacing.s4)

                Divider().overlay(QuasarTheme.Line.hairline)

                if results.isEmpty {
                    Text(app.apps.isEmpty ? "Library is empty." : "No matches.")
                        .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                        .foregroundStyle(QuasarTheme.textTertiary)
                        .padding(QuasarSpacing.s4)
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(results) { item in
                                QuickLauncherRow(app: item, isTop: item.id == results.first?.id) {
                                    launch(item)
                                }
                            }
                        }
                    }
                    .frame(maxHeight: 360)
                }
            }
            .quasarGlass(.strong, cornerRadius: QuasarRadius.feature, elevation: QuasarElevation.lg)
            .frame(width: 480)
            .accessibilityAddTraits(.isModal)
        }
        .onAppear { fieldFocused = true }
        .onExitCommand { close() } // Esc
    }

    private func launchTop() {
        guard let top = results.first else { return }
        launch(top)
    }

    private func launch(_ item: LibraryApp) {
        app.launch(app: item, profileId: nil)
        close()
    }

    private func close() {
        app.showQuickLauncher = false
    }
}

private struct QuickLauncherRow: View {
    let app: LibraryApp
    let isTop: Bool
    let onLaunch: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: onLaunch) {
            HStack(spacing: QuasarSpacing.s3) {
                Text(app.name)
                    .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .body))
                    .foregroundStyle(QuasarTheme.textPrimary)
                    .lineLimit(1)
                Spacer()
                if let pill = app.specPillText {
                    Text(pill)
                        .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textTertiary)
                }
                if isTop {
                    Image(systemName: "return")
                        .font(.system(size: 11))
                        .foregroundStyle(QuasarTheme.textTertiary)
                }
            }
            .padding(.horizontal, QuasarSpacing.s4)
            .padding(.vertical, QuasarSpacing.s3)
            .background(hovering ? QuasarTheme.Accent.soft : Color.clear)
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityLabel(app.name)
        .accessibilityValue(app.specPillText ?? "")
        .accessibilityHint(isTop ? "Top match. Launches this app." : "Launches this app.")
    }
}
