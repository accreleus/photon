import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// The diagnostics inspector (NCR-15), mirroring the macOS `DiagnosticsView`: builds the bundle
/// off the main actor, lists every section with its item/redaction counts, lets the player expand
/// one to read its actual JSON, and only then offers Copy to clipboard or a share-sheet export --
/// the iOS equivalent of macOS's `NSSavePanel`, since there is no per-app "save to disk" flow on
/// iOS outside the system share sheet.
///
/// Reads the same `DiagnosticsPresentation`/`DiagnosticsExportGate` pure types macOS uses, from
/// `QuasarPlayerKit` (macOS keeps its own non-shared copy pending the de-duplication follow-up;
/// see `shells/apple-shared/README.md`).
struct DiagnosticsView: View {
    @EnvironmentObject private var app: AppState

    @State private var presentation: DiagnosticsPresentation?
    /// The bundle's own JSON, held so Copy/Export share exactly what `build_diagnostics()`
    /// produced, byte for byte -- not a re-assembly from the per-section pretty-prints
    /// `presentation` carries for display.
    @State private var lastBundleJSON: String?
    @State private var expandedSections: Set<String> = []
    @State private var exportGate = DiagnosticsExportGate()
    @State private var didCopy = false
    /// The share sheet needs a real file on disk (a `String` share item degrades to plain text,
    /// not a `.json` attachment) -- written on demand, the moment the player asks to export, not
    /// eagerly when the bundle is built.
    @State private var exportFileURL: URL?
    @State private var exportError: String?

    var body: some View {
        List {
            Section {
                Text("Nothing is sent anywhere unless you export or copy it below.")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.textSecondary)
                if let presentation {
                    Text(presentation.summaryLine)
                        .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .callout))
                        .accessibilityLabel(presentation.summaryLine)
                }
            }

            if let presentation {
                Section("Sections") {
                    ForEach(presentation.sections) { section in
                        sectionRow(section)
                    }
                }

                Section {
                    Button("Copy to Clipboard") { copy() }
                        .accessibilityHint("Copies the full diagnostic bundle as JSON to the clipboard.")
                    if didCopy {
                        Text("Copied").foregroundStyle(QuasarTheme.State.success.text)
                    }
                    exportRow(presentation)
                    if let exportError {
                        Text(exportError).foregroundStyle(QuasarTheme.State.danger.text)
                    }
                }
            } else {
                Section {
                    HStack {
                        ProgressView()
                        Text("Building diagnostic bundle…")
                    }
                }
            }
        }
        .navigationTitle("Diagnostics")
        .navigationBarTitleDisplayMode(.inline)
        .task {
            let bundle = await app.buildDiagnostics()
            let built = DiagnosticsPresentation.from(bundle)
            lastBundleJSON = bundle.json
            presentation = built
            UIAccessibility.post(
                notification: .announcement,
                argument: "Diagnostics ready. \(built.summaryLine)"
            )
        }
    }

    private func sectionRow(_ section: DiagnosticsSectionRow) -> some View {
        let isExpanded = expandedSections.contains(section.name)
        return VStack(alignment: .leading, spacing: 6) {
            Button {
                if isExpanded {
                    expandedSections.remove(section.name)
                } else {
                    expandedSections.insert(section.name)
                }
            } label: {
                HStack {
                    Text(section.title)
                        .foregroundStyle(QuasarTheme.textPrimary)
                    Spacer()
                    Text("\(section.itemCount) item\(section.itemCount == 1 ? "" : "s")")
                        .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textSecondary)
                    if section.redactions > 0 {
                        Text("\(section.redactions) redacted")
                            .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                            .foregroundStyle(QuasarTheme.State.warning.text)
                    }
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .foregroundStyle(QuasarTheme.textTertiary)
                        .font(.caption2)
                }
            }
            .accessibilityLabel(
                "\(section.title), \(section.itemCount) item\(section.itemCount == 1 ? "" : "s")"
                    + (section.redactions > 0 ? ", \(section.redactions) values redacted" : "")
            )
            .accessibilityHint(isExpanded ? "Collapses this section." : "Expands this section to read its JSON.")

            if isExpanded {
                ScrollView(.horizontal) {
                    Text(section.prettyJSON ?? "(could not parse this section)")
                        .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textPrimary)
                        .textSelection(.enabled)
                }
                .frame(maxHeight: 220)
            }
        }
    }

    @ViewBuilder
    private func exportRow(_ presentation: DiagnosticsPresentation) -> some View {
        if let exportFileURL {
            ShareLink(item: exportFileURL) {
                Text("Export…")
            }
            .accessibilityHint("Shares the full diagnostic bundle as a JSON file.")
            .simultaneousGesture(TapGesture().onEnded {
                exportGate.requestExport(kind: .file)
                UIAccessibility.post(notification: .announcement, argument: "Diagnostics exported.")
            })
        } else {
            Button("Export…") { prepareExportFile() }
                .accessibilityHint("Prepares the full diagnostic bundle as a JSON file to share.")
        }
    }

    // MARK: - Actions (the only two things that ever move `exportGate`)

    private func copy() {
        guard let json = lastBundleJSON else { return }
        UIPasteboard.general.string = json
        exportGate.requestExport(kind: .clipboard)
        didCopy = true
        UIAccessibility.post(notification: .announcement, argument: "Diagnostics copied to clipboard.")
    }

    /// Writing the file is not itself the export -- `exportGate` only moves once the share sheet
    /// actually presents (the `ShareLink` tap above), same as macOS only counts the export once
    /// `NSSavePanel` returns a URL rather than the moment the button is pressed.
    private func prepareExportFile() {
        guard let json = lastBundleJSON else { return }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(Self.exportFileName())
        do {
            try json.write(to: url, atomically: true, encoding: .utf8)
            exportFileURL = url
            exportError = nil
        } catch {
            exportError = "Could not prepare the diagnostics file: \(error.localizedDescription)"
        }
    }

    private static func exportFileName() -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd'T'HHmmss'Z'"
        formatter.timeZone = TimeZone(identifier: "UTC")
        return "photon-diagnostics-\(formatter.string(from: Date())).json"
    }
}
