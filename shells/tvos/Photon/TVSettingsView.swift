import SwiftUI
import QuasarCore

struct TVSettingsView: View {
    @ObservedObject var model: TVPlayer
    @State private var section: Section = .streaming
    private enum Section: String, CaseIterable { case streaming = "Streaming", controllers = "Controllers", diagnostics = "Diagnostics" }
    private struct StreamChoice: Identifiable {
        let profile: FfiProfileOption
        let codec: FfiCodec
        var id: String { profile.id + "-" + (TVLaunchPolicy.codecValue(codec) ?? "auto") }
    }
    private var streamChoices: [StreamChoice] {
        model.profiles.flatMap { profile in
            [FfiCodec.h264, .h265, .av1].compactMap { codec in
                TVLaunchPolicy.eligible(profile, codec: codec, supported: model.launchCodecs, heights: model.launchMaxHeights)
                    ? StreamChoice(profile: profile, codec: codec) : nil
            }
        }
    }

    var body: some View {
        HStack(alignment: .top, spacing: 55) {
            VStack(alignment: .leading, spacing: 18) {
                Text("Settings").font(.largeTitle.bold()).padding(.bottom, 14)
                ForEach(Section.allCases, id: \.self) { value in
                    Button(value.rawValue) { section = value }
                        .font(.title3.weight(section == value ? .bold : .regular))
                }
                Spacer()
                Button("Back to library") { model.showingSettings = false }
            }.frame(width: 360, alignment: .leading)
            ScrollView { content.frame(maxWidth: .infinity, alignment: .leading).padding(.trailing, 40) }
        }
        .padding(.horizontal, 80).padding(.vertical, 60)
        .task { await model.prepareLaunchSettings() }
        .onExitCommand { model.showingSettings = false }
    }

    @ViewBuilder private var content: some View {
        switch section {
        case .streaming:
            VStack(alignment: .leading, spacing: 22) {
                Text("Default stream quality").font(.title.bold())
                Text("Games use this quality unless you choose a per-game override.").foregroundStyle(.secondary)
                settingOption("Auto · Server default", selected: model.defaultLaunchChoice()?.profileId == nil) {
                    model.rememberDefaultLaunchChoice(profileId: nil, codec: nil)
                }
                ForEach(streamChoices) { choice in
                    let saved = model.defaultLaunchChoice()
                    settingOption(choice.profile.name + " · " + TVLaunchPolicy.codecName(choice.codec),
                                  selected: saved?.profileId == choice.profile.id && TVLaunchPolicy.codec(saved?.codec) == choice.codec) {
                        model.rememberDefaultLaunchChoice(profileId: choice.profile.id, codec: choice.codec)
                    }
                }
            }
        case .controllers:
            VStack(alignment: .leading, spacing: 22) {
                Text("Controller").font(.title.bold())
                ControllerSettingRow(symbol: .letter("A"), title: "Play", detail: "Launch the focused game")
                ControllerSettingRow(symbol: .letter("X"), title: "Game options", detail: "Open details and per-game stream quality")
                ControllerSettingRow(symbol: .system("line.3.horizontal"), title: "Session controls", detail: "Open controls during a stream")
            }
        case .diagnostics:
            VStack(alignment: .leading, spacing: 22) {
                Text("Diagnostics").font(.title.bold())
                diagnostic("Quasar instance", URL(string: model.serverURL)?.host ?? "Not connected")
                diagnostic("Decoders", model.launchCodecs.isEmpty ? "No decoder confirmed" : model.launchCodecs.map(TVLaunchPolicy.codecName).joined(separator: ", "))
                if let display = model.detectedDisplay {
                    diagnostic("TV output", "\(display.width)×\(display.height)" + (display.refreshHz.map { " · \(String(format: "%.2f", $0)) Hz" } ?? ""))
                }
                Button("Refresh diagnostics") { Task { await model.prepareLaunchSettings() } }.disabled(model.loadingLaunchSettings)
            }
        }
    }

    private func diagnostic(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 6) { Text(label).font(.headline); Text(value).foregroundStyle(.secondary) }
    }
    private func settingOption(_ title: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                Text(title)
            }
        }
        .accessibilityValue(selected ? "Selected" : "")
    }
}

private struct ControllerSettingRow: View {
    enum Symbol { case letter(String), system(String) }
    let symbol: Symbol; let title: String; let detail: String
    var body: some View {
        HStack(spacing: 18) {
            Group {
                switch symbol {
                case let .letter(value): Text(value).font(.title3.bold())
                case let .system(name): Image(systemName: name).font(.title3.bold())
                }
            }
            .frame(width: 48, height: 48).background(.white, in: Circle()).foregroundStyle(.black)
            VStack(alignment: .leading) { Text(title).font(.headline); Text(detail).foregroundStyle(.secondary) }
        }
    }
}
