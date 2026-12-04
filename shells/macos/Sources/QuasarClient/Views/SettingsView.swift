import SwiftUI
import QuasarPlayerKit

/// Settings replaces library content in the main window. Each category has one scroll view;
/// ordinary navigation back to Home/Library remains available in the native sidebar.
struct SettingsView: View {
    @EnvironmentObject var settings: Settings
    @EnvironmentObject var app: AppState
    @EnvironmentObject var servers: ServerStore
    var gamepadNav: GamepadUINavigator?
    var onGamepadRelinquish: (() -> Void)?
    @Binding var configuring: ServerEntry?
    var onBack: () -> Void

    private enum Category: String, CaseIterable, Identifiable {
        case general = "General", audio = "Audio", streaming = "Streaming"
        case advanced = "Advanced", servers = "Servers"
        var id: String { rawValue }
    }
    private enum FocusRow: Hashable { case highProfile, inputTrace, signal, frameRate, diagnostics }
    @FocusState private var focusedRow: FocusRow?
    @State private var category: Category = .general
    @State private var showDiagnostics = false
    var onAddServer: () -> Void = {}

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Picker("Settings category", selection: $category) {
                ForEach(Category.allCases) { Text($0.rawValue).tag($0) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .accessibilityLabel("Settings category")
            .padding(20)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    switch category {
                    case .general:
                        heading("General")
                        AboutContent().environmentObject(app).environmentObject(servers)
                    case .audio:
                        AudioSettingsSection().environmentObject(app)
                    case .streaming:
                        heading("Streaming")
                        GroupBox("Session HUD") {
                            VStack(alignment: .leading, spacing: 14) {
                                Toggle("Show connection signal", isOn: $settings.hudShowSignal)
                                    .focused($focusedRow, equals: .signal)
                                Toggle("Show frame rate", isOn: $settings.hudShowFrameRate)
                                    .focused($focusedRow, equals: .frameRate)
                                description("Choose which indicators appear in the session HUD.")
                            }
                            .padding(12)
                        }
                    case .advanced:
                        heading("Advanced")
                        GroupBox("Debug controls") {
                            VStack(alignment: .leading, spacing: 14) {
                                Toggle("Request H.264 High profile", isOn: $settings.requestHighProfile)
                                    .focused($focusedRow, equals: .highProfile)
                                description("Native-only quality lever. Bypasses the server’s adaptive session envelope for that session; best on a LAN.")
                                Divider()
                                Toggle("Stamp seq/tc on relative-mouse events", isOn: $settings.inputTraceEnabled)
                                    .focused($focusedRow, equals: .inputTrace)
                                description("Opt-in jitter correlation. The server must also enable QUASAR_INPUT_TRACE for these measurements to be recorded.")
                            }
                            .padding(12)
                        }
                        GroupBox("Diagnostics") {
                            VStack(alignment: .leading, spacing: 12) {
                                description("Metrics go only to the Quasar instance you’re signed in to. No vendor telemetry.")
                                Button("Open Diagnostics…") { showDiagnostics = true }
                                    .focused($focusedRow, equals: .diagnostics)
                                    .accessibilityHint("Builds an inspectable, redacted bundle. Nothing is exported unless you choose to export it.")
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(12)
                        }
                    case .servers:
                        if let entry = configuring, servers.servers.contains(where: { $0.id == entry.id }) {
                            Button { configuring = nil } label: { Label("All Servers", systemImage: "chevron.left") }
                            ServerConfigView(entry: entry, onClose: { configuring = nil })
                                .id(entry.id)
                        } else {
                            heading("Servers")
                            ForEach(servers.servers) { entry in
                                Button { configuring = entry } label: {
                                    HStack {
                                        Text(entry.name).font(.headline)
                                        Spacer()
                                        Image(systemName: "chevron.right").foregroundStyle(.secondary)
                                    }
                                    .padding(14)
                                    .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel("Settings for \(entry.name)")
                            }
                            Button("Add Server…") { onAddServer() }
                        }
                    }
                }
                .frame(maxWidth: 680, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(24)
            }
        }
        .foregroundStyle(.primary)
        .tint(.primary)
        .navigationTitle("Settings")
        .onAppear {
            if configuring != nil { category = .servers }
            wireGamepad()
        }
        .onChange(of: category) { _ in focusedRow = nil; wireGamepad() }
        .onChange(of: configuring?.id) { id in if id != nil { category = .servers } }
        .onDisappear { onGamepadRelinquish?() }
        .sheet(isPresented: $showDiagnostics) { DiagnosticsView().environmentObject(app) }
    }

    private func wireGamepad() {
        guard let gamepadNav else { return }
        let rows: [FocusRow]
        switch category {
        case .streaming: rows = [.signal, .frameRate]
        case .advanced: rows = [.highProfile, .inputTrace, .diagnostics]
        default: rows = []
        }
        gamepadNav.onMove = { direction in
            focusedRow = GamepadRovingFocus.step(in: rows, from: focusedRow, direction: direction)
        }
        gamepadNav.onActivate = {
            switch focusedRow {
            case .signal: settings.hudShowSignal.toggle()
            case .frameRate: settings.hudShowFrameRate.toggle()
            case .highProfile: settings.requestHighProfile.toggle()
            case .inputTrace: settings.inputTraceEnabled.toggle()
            case .diagnostics: showDiagnostics = true
            case nil: break
            }
        }
        gamepadNav.onBack = onBack
        gamepadNav.onMenu = {}
        gamepadNav.onShiftRegion = { _ in }
    }

    private func heading(_ title: String) -> some View {
        Text(title).font(.title2.weight(.semibold)).accessibilityAddTraits(.isHeader)
    }
    private func description(_ text: String) -> some View {
        Text(text).font(.callout).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }
}
