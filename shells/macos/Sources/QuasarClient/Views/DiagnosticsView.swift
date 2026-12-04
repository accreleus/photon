import AppKit
import QuasarCore
import SwiftUI
import QuasarPlayerKit

/// The diagnostics inspector (NCR-15): builds the bundle off the main actor, shows every section
/// with its item/redaction counts, lets the player expand one to read its actual JSON, and only
/// then offers Export (`NSSavePanel`) or Copy to clipboard.
///
/// Nothing here writes anywhere on its own. `DiagnosticsExportGate` exists specifically so that
/// claim is a type-level fact and not just a description of what this file currently does --
/// `requestExport` is the only thing that ever moves it, and building/expanding sections never
/// calls it (see `DiagnosticsPresentationTests`).
struct DiagnosticsView: View {
    @EnvironmentObject var app: AppState
    @Environment(\.dismiss) private var dismiss

    @State private var presentation: DiagnosticsPresentation?
    /// The bundle's own JSON, held so Export/Copy write exactly what `build_diagnostics()`
    /// produced, byte for byte -- not a re-assembly from the per-section pretty-prints
    /// `presentation` carries for display.
    @State private var lastBundleJSON: String?
    @State private var expandedSections: Set<String> = []
    @State private var exportGate = DiagnosticsExportGate()
    @State private var exportError: String?
    @State private var didCopy = false

    // `@ScaledMetric` grows the floor with Dynamic Type rather than fixing a size that clips at
    // the largest accessibility text sizes, same pattern as LoginView/LibraryView (NCR-16).
    @ScaledMetric(relativeTo: .body) private var rowMinHeight: CGFloat = 32
    @ScaledMetric(relativeTo: .caption2) private var chipMinHeight: CGFloat = 20

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s4) {
            header
            if let presentation {
                summary(presentation)
                sectionList(presentation)
                footer(presentation)
            } else {
                ProgressView("Building diagnostic bundle…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(24)
        .frame(width: 620, height: 560)
        .background(QuasarTheme.background)
        .task {
            let bundle = await app.buildDiagnostics()
            let built = DiagnosticsPresentation.from(bundle)
            lastBundleJSON = bundle.json
            presentation = built
            AccessibilityAnnouncer.post("Diagnostics ready. \(built.summaryLine)")
        }
    }

    private var header: some View {
        HStack {
            VStack(alignment: .leading, spacing: 4) {
                Text("Diagnostics")
                    .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold, relativeTo: .title2))
                    .foregroundStyle(QuasarTheme.textPrimary)
                    .accessibilityAddTraits(.isHeader)
                // The one sentence this whole view exists to make credible.
                Text("Nothing is sent anywhere unless you export or copy it below.")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.textSecondary)
            }
            Spacer()
            Button("Done") { dismiss() }
                .buttonStyle(.bordered)
        }
    }

    private func summary(_ presentation: DiagnosticsPresentation) -> some View {
        Text(presentation.summaryLine)
            .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .callout))
            .foregroundStyle(QuasarTheme.textPrimary)
            .accessibilityLabel(presentation.summaryLine)
    }

    private func sectionList(_ presentation: DiagnosticsPresentation) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
                ForEach(presentation.sections) { section in
                    sectionRow(section)
                }
            }
        }
    }

    private func sectionRow(_ section: DiagnosticsSectionRow) -> some View {
        let isExpanded = expandedSections.contains(section.name)
        return VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Button {
                if isExpanded {
                    expandedSections.remove(section.name)
                } else {
                    expandedSections.insert(section.name)
                }
            } label: {
                HStack(spacing: QuasarSpacing.s2) {
                    Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                        .foregroundStyle(QuasarTheme.textTertiary)
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                    Text(section.title)
                        .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .body))
                        .foregroundStyle(QuasarTheme.textPrimary)
                    Spacer()
                    countChip(text: "\(section.itemCount) item\(section.itemCount == 1 ? "" : "s")")
                    if section.redactions > 0 {
                        countChip(
                            text: "\(section.redactions) redacted",
                            tint: QuasarTheme.State.warning.text
                        )
                    }
                }
                .frame(minHeight: rowMinHeight)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(
                "\(section.title), \(section.itemCount) item\(section.itemCount == 1 ? "" : "s")"
                    + (section.redactions > 0 ? ", \(section.redactions) values redacted" : "")
            )
            .accessibilityHint(isExpanded ? "Collapses this section." : "Expands this section to read its JSON.")
            .accessibilityAddTraits(.isButton)

            if isExpanded {
                ScrollView {
                    Text(section.prettyJSON ?? "(could not parse this section)")
                        .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textPrimary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(QuasarSpacing.s2)
                }
                .frame(maxHeight: 220)
                .background(QuasarTheme.Ink.ink0.opacity(0.4))
                .clipShape(RoundedRectangle(cornerRadius: QuasarRadius.control))
            }
        }
        .padding(QuasarSpacing.s3)
        .quasarGlass(.control, cornerRadius: QuasarRadius.control, elevation: QuasarElevation.sm)
    }

    private func countChip(text: String, tint: Color = QuasarTheme.textSecondary) -> some View {
        Text(text)
            .font(.quasarMono(size: QuasarTypeScale.xs, weight: .medium, relativeTo: .caption2))
            .foregroundStyle(tint)
            .padding(.horizontal, QuasarSpacing.s2)
            .frame(minHeight: chipMinHeight)
            .background(RoundedRectangle(cornerRadius: QuasarRadius.pill).fill(QuasarTheme.controlFill))
    }

    private func footer(_ presentation: DiagnosticsPresentation) -> some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            if let exportError {
                Text(exportError)
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                    .foregroundStyle(QuasarTheme.State.danger.text)
            }
            HStack(spacing: QuasarSpacing.s2) {
                Button("Copy to Clipboard") { copy() }
                    .buttonStyle(.bordered)
                    .accessibilityHint("Copies the full diagnostic bundle as JSON to the clipboard.")
                if didCopy {
                    Text("Copied").font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                        .foregroundStyle(QuasarTheme.State.success.text)
                }
                Spacer()
                Button("Export…") { export() }
                    .buttonStyle(.borderedProminent)
                    .tint(QuasarTheme.Accent.action)
                    .accessibilityHint("Saves the full diagnostic bundle as a JSON file you choose the location for.")
            }
        }
    }

    // MARK: - Actions (the only two things that ever move `exportGate`)

    private func copy() {
        guard let json = lastBundleJSON else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(json, forType: .string)
        exportGate.requestExport(kind: .clipboard)
        didCopy = true
        AccessibilityAnnouncer.post("Diagnostics copied to clipboard.")
    }

    private func export() {
        guard let json = lastBundleJSON else { return }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = Self.exportFileName()
        panel.allowedContentTypes = [.json]
        panel.canCreateDirectories = true
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            try json.write(to: url, atomically: true, encoding: .utf8)
            exportGate.requestExport(kind: .file)
            exportError = nil
            AccessibilityAnnouncer.post("Diagnostics exported.")
        } catch {
            exportError = "Could not write the diagnostics file: \(error.localizedDescription)"
        }
    }

    private static func exportFileName() -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd'T'HHmmss'Z'"
        formatter.timeZone = TimeZone(identifier: "UTC")
        return "photon-diagnostics-\(formatter.string(from: Date())).json"
    }
}
