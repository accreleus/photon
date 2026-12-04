import SwiftUI
import QuasarCore
import QuasarPlayerKit

/// Game information and launch settings in the main pane. The library remains mounted behind
/// this page so Back preserves its scroll position and search.
struct AppDetailView: View {
    let app: LibraryApp
    @EnvironmentObject var appState: AppState
    var gamepadNav: GamepadUINavigator?
    var onGamepadRelinquish: (() -> Void)?
    let onClose: () -> Void
    var focusLaunchSettings = false
    @FocusState private var qualityFocused: Bool

    // Empty is the explicit server-default choice; profile IDs are server supplied.
    @State private var profileId = ""
    @State private var codec: FfiCodec?
    @State private var microphone = false
    @State private var restoredChoice = false
    @State private var choiceNotice: String?

    private var profiles: [FfiProfileOption] { appState.profiles }
    private var profilesReady: Bool {
        if case .ready = appState.state.profiles { return true }
        return false
    }
    private var loading: Bool {
        switch appState.state.profiles {
        case .unloaded, .loading: return true
        default: return false
        }
    }
    private var selectedProfile: FfiProfileOption? { profiles.first { $0.id == profileId } }
    private var canPlay: Bool {
        !appState.isBusy && (profileId.isEmpty || (profilesReady && selectedProfile.map(isEligible) == true))
    }
    private var selection: Binding<String> {
        Binding(get: { profileId }, set: { value in
            guard value.isEmpty || profiles.contains(where: { $0.id == value && isEligible($0) }) else { return }
            profileId = value
            if value.isEmpty { codec = nil }
            choiceNotice = nil
            appState.rememberProfile(for: app, profileId: value.isEmpty ? nil : value, codec: codec)
        })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 24) {
                        GeometryReader { bounds in
                        ZStack(alignment: .bottomLeading) {
                            Color.primary.opacity(0.05)
                            if let hero = app.heroUrl, let url = URL(string: hero) {
                                AsyncImage(url: url) { phase in
                                    if case let .success(image) = phase {
                                        image.resizable().scaledToFill()
                                            .frame(width: bounds.size.width, height: 200).clipped()
                                    }
                                }
                            }
                            LinearGradient(colors: [.clear, .black.opacity(0.8)], startPoint: .center, endPoint: .bottom)
                            Text(app.name).font(.largeTitle.weight(.semibold)).foregroundStyle(.white)
                                .fixedSize(horizontal: false, vertical: true).padding(20)
                                .accessibilityAddTraits(.isHeader)
                        }.frame(width: bounds.size.width, height: 200)
                        }
                        .frame(height: 200).clipped()
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                        GroupBox("Launch settings") {
                            VStack(alignment: .leading, spacing: 16) {
                                Text(qualitySummary).font(.callout).foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                                ViewThatFits(in: .horizontal) {
                                    HStack(alignment: .top, spacing: 20) { launchColumns }
                                    VStack(alignment: .leading, spacing: 20) { launchColumns }
                                }
                                Button("Use server default") { selection.wrappedValue = "" }
                                    .disabled(profileId.isEmpty)
                                Text("Manual choices override automatic recommendations. Decoder limits still apply; performance warnings remain visible.")
                                    .font(.caption).foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                                if let choiceNotice {
                                    Text(choiceNotice).font(.caption).foregroundStyle(.secondary)
                                } else if loading {
                                    Text("Checking available stream qualities…").font(.caption).foregroundStyle(.secondary)
                                } else if !profilesReady {
                                    Text("Stream qualities could not be loaded. Server default remains available.")
                                        .font(.caption).foregroundStyle(.secondary)
                                }
                                if let profile = selectedProfile, let reason = ManualLaunchPolicy.warning(profile, codec: codec) {
                                    Text("Warning: " + reason).font(.caption).foregroundStyle(.orange)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                                Toggle("Use my microphone", isOn: $microphone)
                                    .toggleStyle(.switch)
                                    .accessibilityHint("macOS may request microphone permission when play starts.")
                                if let problem = appState.problem {
                                    // A session-ended notice (a revoked entitlement) is not an
                                    // error (ACC-129).
                                    Text(problem.message).font(.caption).foregroundStyle(
                                        ProblemTone(problem: problem) == .notice
                                            ? QuasarTheme.State.info.text : QuasarTheme.State.danger.text
                                    )
                                }
                            }
                            .padding(12)
                        }
                        .id("launch-settings")
                        if !app.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                            Text(app.description).font(.body).foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                        }
                    }
                    .frame(maxWidth: 800, alignment: .leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(24)
                }
                .onAppear {
                    if focusLaunchSettings {
                        proxy.scrollTo("launch-settings", anchor: .top)
                        qualityFocused = true
                    }
                }
            }
            Divider()
            HStack {
                Button("Back", action: onClose).keyboardShortcut(.cancelAction)
                Spacer()
                Button(action: launch) { Label("Play", systemImage: "play.fill").padding(.horizontal, 18) }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canPlay)
                    .accessibilityLabel("Play \(app.name)")
            }
            .padding(20)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            restoreSelection()
            appState.loadProfiles()
            wireGamepad()
        }
        .onChange(of: profilesReady) { ready in if ready { restoreSelection() } }
        .onChange(of: profiles) { _ in restoreSelection() }
        .onChange(of: appState.launchCapabilitiesReady) { _ in restoreSelection() }
        .onDisappear { onGamepadRelinquish?() }
        .onExitCommand(perform: onClose)
    }

    // Manual dimensions are resolved from the selected server rung by shared policy.
    private func rung(_ profile: FfiProfileOption) -> FfiProfileRung? {
        ManualLaunchPolicy.rung(profile, codec: codec)
    }
    private func isEligible(_ profile: FfiProfileOption) -> Bool {
        ManualLaunchPolicy.selectable(profile, codec: codec, supported: appState.supportedLaunchCodecs,
                                      heights: appState.supportedLaunchHeights)
    }
    private var selectedRung: FfiProfileRung? { selectedProfile.flatMap(rung) }
    private var frameRates: [UInt32] { Array(Set(profiles.compactMap { rung($0)?.fps })).sorted() }
    private var heights: [UInt32] { Array(Set(profiles.compactMap { rung($0)?.height })).sorted(by: >) }

    @ViewBuilder private var launchColumns: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Codec").font(.headline)
            option("Auto", caption: "Server negotiated", selected: codec == nil, enabled: true) { chooseCodec(nil) }
                .focused($qualityFocused)
            ForEach([FfiCodec.h264, .h265, .av1], id: \.self) { value in
                let supported = appState.supportedLaunchCodecs.contains(value)
                option(value == .h264 ? "H.264" : value == .h265 ? "HEVC" : "AV1",
                       caption: supported ? "Use this codec" : "Decoder unavailable",
                       selected: codec == value, enabled: supported && profiles.contains { profile in
                           ManualLaunchPolicy.selectable(profile, codec: value, supported: appState.supportedLaunchCodecs, heights: appState.supportedLaunchHeights)
                       }) { chooseCodec(value) }
            }
        }.frame(minWidth: 170, maxWidth: .infinity, alignment: .topLeading)
        VStack(alignment: .leading, spacing: 8) {
            Text("Frame rate").font(.headline)
            ForEach(frameRates, id: \.self) { fps in
                let candidate = profile(fps: fps, height: selectedRung?.height)
                option("\(fps) fps", caption: caption(candidate), selected: selectedRung?.fps == fps,
                       enabled: candidate.map(isEligible) == true) {
                    if let candidate { selection.wrappedValue = candidate.id }
                }
            }
        }.frame(minWidth: 170, maxWidth: .infinity, alignment: .topLeading)
        VStack(alignment: .leading, spacing: 8) {
            Text("Resolution").font(.headline)
            ForEach(heights, id: \.self) { height in
                let candidate = profile(fps: selectedRung?.fps, height: height)
                option(height == 2160 ? "4K" : "\(height)p", caption: caption(candidate),
                       selected: selectedRung?.height == height, enabled: candidate.map(isEligible) == true) {
                    if let candidate { selection.wrappedValue = candidate.id }
                }
            }
        }.frame(minWidth: 170, maxWidth: .infinity, alignment: .topLeading)
    }

    private func chooseCodec(_ value: FfiCodec?) {
        let previous = selectedRung
        codec = value
        if let match = launchCodecSwitch(profiles: profiles, codec: value, previousFps: previous?.fps,
                                         previousHeight: previous?.height, limits: launchLimits) {
            selection.wrappedValue = match
        } else { codec = nil; selection.wrappedValue = "" }
    }

    private func profile(fps: UInt32?, height: UInt32?) -> FfiProfileOption? {
        launchMatch(profiles: profiles, codec: codec, fps: fps, height: height, limits: launchLimits)
    }

    private var launchLimits: [FfiDecoderLimit] {
        ManualLaunchPolicy.limits(supported: appState.supportedLaunchCodecs, heights: appState.supportedLaunchHeights)
    }

    private func caption(_ profile: FfiProfileOption?) -> String {
        guard let profile, let rung = rung(profile) else { return "Unavailable combination" }
        let specs = "\(rung.width) × \(rung.height) · " + DetailSpecFormatting.bitrateText(bitrateKbps: rung.bitrateKbps)
        return specs + (isEligible(profile) ? (ManualLaunchPolicy.warning(profile, codec: codec) != nil ? " · Warning" : profile.recommended ? " · Recommended" : "") : " · Unavailable")
    }

    private func option(_ title: String, caption: String, selected: Bool, enabled: Bool,
                        action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: selected ? "largecircle.fill.circle" : "circle")
                    .foregroundStyle(selected ? Color.accentColor : Color.secondary)
                VStack(alignment: .leading, spacing: 4) {
                    Text(title).font(.body.weight(.medium))
                    Text(caption).font(.caption).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }.padding(8).frame(maxWidth: .infinity, alignment: .leading)
                .background(selected ? Color.accentColor.opacity(0.1) : Color.primary.opacity(0.035),
                            in: RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain).disabled(!enabled)
        .accessibilityValue(selected ? "Selected" : "")
        .help(caption)
    }

    private var qualitySummary: String {
        if profileId.isEmpty { return "Requested: " + launchChoiceSummary(profileId: nil, codec: nil, profiles: profiles) }
        guard let rung = selectedRung else {
            return "Stream details are provided by the server at launch."
        }
        return "Requested: " + [
            DetailSpecFormatting.resolutionText(width: rung.width, height: rung.height),
            DetailSpecFormatting.fpsText(fps: rung.fps),
            DetailSpecFormatting.bitrateText(bitrateKbps: rung.bitrateKbps)
        ].joined(separator: " · ") + " · " + (codec.map { $0 == .h264 ? "H.264" : $0 == .h265 ? "HEVC" : "AV1" } ?? "Auto codec")
    }

    private func restoreSelection() {
        guard profilesReady, appState.launchCapabilitiesReady else { return }
        if !restoredChoice {
            let saved = appState.storedProfile(for: app)
            if saved?.codec != nil && !appState.launchCapabilitiesReady { return }
            codec = AppState.codec(saved?.codec)
            if let codec, !appState.supportedLaunchCodecs.contains(codec) { self.codec = nil }
            let available = Set(profiles.filter(isEligible).map(\.id))
            // No explicit choice means Auto: the server then picks (app pin, the user's own
            // preference, then its recommendation for this device). Preselecting the recommended
            // profile here used to turn it into an explicit pick, which the core sends as a
            // stream override that bypasses all of that, and `launch` saved it as if the user had
            // chosen it, so later recommendations were never followed.
            profileId = LaunchProfileSelection.resolve(saved: saved, available: available, recommended: nil) ?? ""
            if profileId.isEmpty { codec = nil }
            if let savedId = saved?.profileId, !available.contains(savedId) {
                choiceNotice = "Your previous stream quality is unavailable. Using server default."
            }
            restoredChoice = true
        } else if !profileId.isEmpty && selectedProfile.map(isEligible) != true {
            profileId = ""
            codec = nil
            choiceNotice = "That stream quality is no longer available. Using server default."
        }
    }

    private func launch() {
        guard canPlay else { return }
        appState.launch(app: app, profileId: profileId.isEmpty ? nil : profileId, microphone: microphone, codec: codec)
        onClose()
    }

    private func wireGamepad() {
        guard let gamepadNav else { return }
        gamepadNav.onMove = { direction in
            let ids = [""] + profiles.filter(isEligible).map(\.id)
            if let next = GamepadRovingFocus.step(in: ids, from: profileId, direction: direction) {
                selection.wrappedValue = next
            }
        }
        gamepadNav.onActivate = { launch() }
        gamepadNav.onBack = onClose
        gamepadNav.onMenu = {}
        gamepadNav.onShiftRegion = { _ in }
    }
}
