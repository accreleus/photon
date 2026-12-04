import SwiftUI
import QuasarCore
import QuasarPlayerKit

struct TVLaunchSettingsView: View {
    @ObservedObject var model: TVPlayer
    let appId: String
    let appName: String
    @State private var profileId: String?
    @State private var codec: FfiCodec?
    @State private var restored = false
    @State private var notice: String?
    @FocusState private var focused: String?
    private var profiles: [FfiProfileOption] { model.profiles }
    private var selected: FfiProfileOption? { profiles.first { $0.id == profileId } }
    private var selectedRung: FfiProfileRung? { selected.flatMap { TVLaunchPolicy.rung($0, codec: codec) } }
    private func eligible(_ profile: FfiProfileOption) -> Bool {
        TVLaunchPolicy.eligible(profile, codec: codec, supported: model.launchCodecs, heights: model.launchMaxHeights)
    }
    private func candidate(fps: UInt32?, height: UInt32?) -> FfiProfileOption? {
        TVLaunchPolicy.match(profiles, codec: codec, fps: fps, height: height, supported: model.launchCodecs, heights: model.launchMaxHeights)
    }
    private var rates: [UInt32] { Array(Set(profiles.compactMap { TVLaunchPolicy.rung($0, codec: codec)?.fps })).sorted() }
    private var heights: [UInt32] { Array(Set(profiles.compactMap { TVLaunchPolicy.rung($0, codec: codec)?.height })).sorted(by: >) }
    private var hasConfirmedDecoder: Bool { !model.launchCodecs.isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            HStack(spacing: 28) {
                if let app = model.apps.first(where: { $0.id == appId }) {
                    TVArtwork(url: app.coverUrl, title: app.name, serverURL: model.serverURL, policy: model.artworkPolicy)
                        .frame(width: 105, height: 158).clipShape(RoundedRectangle(cornerRadius: 12))
                }
                VStack(alignment: .leading, spacing: 8) {
                    Text(model.previewLaunchSettings ? "Game options · Preview" : "Game options").font(.largeTitle.bold())
                    Text(appName).font(.title2).foregroundStyle(.secondary)
                }
            }
            Text("Requested: " + TVLaunchPolicy.summary(profileId: profileId, codec: codec, profiles: profiles)).font(.headline)
            Text("Manual choices override automatic recommendations. Performance warnings remain visible.")
                .font(.callout).foregroundStyle(.secondary)
            if !model.loadingLaunchSettings && !hasConfirmedDecoder {
                Text("No compatible decoder is currently confirmed. Refresh Diagnostics before trying again.")
                    .font(.callout.weight(.semibold)).foregroundStyle(.orange)
            }
            if let display = model.detectedDisplay, let refresh = display.refreshHz {
                Text("TV output: \(display.width)×\(display.height) · \(refresh, specifier: "%.2f") Hz").font(.callout).foregroundStyle(.secondary)
            }
            ScrollView {
                HStack(alignment: .top, spacing: 34) {
                    VStack(alignment: .leading, spacing: 18) {
                        Text("Codec").font(.title3.bold())
                        option("Auto", detail: hasConfirmedDecoder ? "Server negotiated" : "Decoder unavailable", selected: codec == nil,
                               enabled: hasConfirmedDecoder, id: "codec-auto") { chooseCodec(nil) }
                        ForEach([FfiCodec.h264, .h265, .av1], id: \.self) { value in
                            let capable = model.launchCodecs.contains(value)
                            let match = profiles.first { TVLaunchPolicy.eligible($0, codec: value, supported: model.launchCodecs, heights: model.launchMaxHeights) }
                            option(TVLaunchPolicy.codecName(value), detail: !capable ? "Decoder unavailable" : match == nil ? "No supported server profile" : "Use this codec",
                                   selected: codec == value, enabled: capable && match != nil, id: "codec-\(TVLaunchPolicy.codecValue(value) ?? "auto")") { chooseCodec(value) }
                        }
                    }.frame(maxWidth: .infinity, alignment: .topLeading)
                    VStack(alignment: .leading, spacing: 18) {
                        Text("Frame rate").font(.title3.bold())
                        if profileId == nil { Text("Auto · Server default").font(.callout).foregroundStyle(.secondary) }
                        ForEach(rates, id: \.self) { fps in
                            let match = candidate(fps: fps, height: selectedRung?.height)
                            option("\(fps) fps", detail: caption(match), selected: selectedRung?.fps == fps,
                                   enabled: match.map(eligible) == true, id: "fps-\(fps)") { if let match { choose(match.id, codec: codec) } }
                        }
                    }.frame(maxWidth: .infinity, alignment: .topLeading)
                    VStack(alignment: .leading, spacing: 18) {
                        Text("Resolution").font(.title3.bold())
                        if profileId == nil { Text("Auto · Server default").font(.callout).foregroundStyle(.secondary) }
                        ForEach(heights, id: \.self) { height in
                            let match = candidate(fps: selectedRung?.fps, height: height)
                            option(height == 2160 ? "4K" : "\(height)p", detail: caption(match), selected: selectedRung?.height == height,
                                   enabled: match.map(eligible) == true, id: "height-\(height)") { if let match { choose(match.id, codec: codec) } }
                        }
                    }.frame(maxWidth: .infinity, alignment: .topLeading)
                }.padding(25)
            }
            if model.loadingLaunchSettings { ProgressView("Checking available stream qualities…") }
            if let selected, let warning = TVLaunchPolicy.warning(selected, codec: codec) { Text("Warning: " + warning).font(.callout).foregroundStyle(.orange) }
            if let notice { Text(notice).font(.callout).foregroundStyle(.orange) }
            // A session-ended notice (a revoked entitlement) is not an error (ACC-129).
            if let problem = model.state.problem {
                Text(problem.message).font(.callout)
                    .foregroundStyle(ProblemTone(problem: problem) == .notice ? Color.secondary : Color.orange)
            }
            HStack(spacing: 35) {
                Button("Back") { model.showingLaunchSettings = false }.focused($focused, equals: "back")
                Button("Use server default") { choose(nil, codec: nil) }.focused($focused, equals: "reset")
                Spacer()
                Button("Play") { Task { await model.launch(appId) } }.focused($focused, equals: "play")
                    .disabled(model.previewLaunchSettings || model.busy || model.loadingLaunchSettings || !hasConfirmedDecoder || (profileId != nil && selected.map(eligible) != true))
            }
        }.padding(.horizontal, 80).padding(.vertical, 45)
        .task(id: appId) {
            await model.prepareLaunchSettings()
            restore()
            focused = "codec-auto"
        }
        .onChange(of: profiles) { _, _ in if restored { restore() } }
        .onExitCommand { model.showingLaunchSettings = false }
    }
    private func option(_ title: String, detail: String, selected: Bool, enabled: Bool, id: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 14) {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                VStack(alignment: .leading, spacing: 7) {
                    Text(title).font(.headline)
                    Text(detail).font(.system(size: 20)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }.padding(12).frame(maxWidth: .infinity, minHeight: 78, alignment: .leading)
        }.buttonStyle(.card).focused($focused, equals: id)
            .disabled(!enabled || model.loadingLaunchSettings || model.busy)
            .opacity(enabled ? 1 : 0.5)
            .accessibilityLabel(title).accessibilityValue(selected ? "Selected. \(detail)" : detail)
    }
    private func caption(_ profile: FfiProfileOption?) -> String {
        guard let profile, let rung = TVLaunchPolicy.rung(profile, codec: codec) else { return "Unavailable combination" }
        if !eligible(profile) { return "Exceeds confirmed decoder support" }
        return "\(rung.width)×\(rung.height) · \(rung.fps) fps" + (TVLaunchPolicy.warning(profile, codec: codec) != nil ? " · Warning" : profile.recommended ? " · Recommended" : "")
    }
    private func choose(_ id: String?, codec: FfiCodec?) {
        profileId = id; self.codec = id == nil ? nil : codec; notice = nil
        model.rememberLaunchChoice(appId: appId, profileId: profileId, codec: self.codec)
    }
    private func chooseCodec(_ value: FfiCodec?) {
        if value == nil && profileId == nil { choose(nil, codec: nil); return }
        let previous = selectedRung
        let match = launchCodecSwitch(profiles: profiles, codec: value, previousFps: previous?.fps, previousHeight: previous?.height,
                                      limits: TVLaunchPolicy.limits(supported: model.launchCodecs, heights: model.launchMaxHeights))
        choose(match, codec: value)
    }
    private func restore() {
        let saved = model.storedLaunchChoice(appId: appId)
        let desiredCodec = TVLaunchPolicy.codec(saved?.codec)
        profileId = saved?.profileId; codec = desiredCodec
        if let id = saved?.profileId {
            guard let profile = profiles.first(where: { $0.id == id }), TVLaunchPolicy.eligible(profile, codec: desiredCodec, supported: model.launchCodecs, heights: model.launchMaxHeights) else {
                // Do not discard a choice on a temporary failed profile read; Auto remains available.
                if case .ready = model.state.profiles {
                    choose(nil, codec: nil)
                    notice = "Your previous stream quality is unavailable. Using server default."
                } else { notice = "Stream qualities could not be loaded. Server default remains available." }
                restored = true; return
            }
            profileId = id; codec = desiredCodec
        } else { profileId = nil; codec = nil }
        restored = true
    }
}
