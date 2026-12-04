import SwiftUI
import UIKit
import Metal
import AVFAudio
import GameController
import QuasarCore
import QuasarPlayerKit

@main
struct PhotonApp: App {
    @StateObject private var model = TVPlayer()
    @Environment(\.scenePhase) private var scenePhase
    var body: some Scene {
        WindowGroup {
            TVEventHost(model: model)
                .ignoresSafeArea()
                .task { await model.start() }
                .onChange(of: scenePhase) { _, phase in
                    model.sceneActive = phase == .active
                    if phase != .active { model.send(.focusLost) }
                    if phase == .background { model.send(.stop) }
                }
        }
    }
}

/// tvOS adapter at the existing PlayerRuntime seam; policy remains in Rust.
@MainActor
final class TVPlayer: ObservableObject {
    @Published var runtime: PlayerRuntime
    @Published var state: FfiPlayerState {
        didSet {
            // ACC-129: the server ended the session (the game quit, or access was revoked). Back
            // to the library: silently for a game that exited, with the core's notice under the
            // library for a revoked entitlement.
            if SessionEndPresentation.returnsToLibrary(from: oldValue, to: state) {
                showingSession = false
                hudVisible = false
            }
            syncControllerRouting()
        }
    }
    @Published var serverURL = ""
    @Published var email = ""
    @Published var password = ""
    @Published var message = ""
    @Published var certificates: [PresentedCertificate] = []
    @Published var busy = false
    @Published var loadingLibrary = false
    @Published var showingSession = false { didSet { syncControllerRouting() } }
    @Published var hudVisible = false { didSet { syncControllerRouting() } }
    @Published var confirmingEnd = false
    @Published var selectedApp: LibraryApp? { didSet { if selectedApp == nil { showingLaunchSettings = false }; syncControllerRouting() } }
    @Published var showingLaunchSettings = false
    @Published var showingSettings = false { didSet { syncControllerRouting() } }
    @Published var focusedLibraryApp: LibraryApp?
    @Published var libraryOverlayActive = false { didSet { syncControllerRouting() } }
    @Published var loadingLaunchSettings = false
    @Published var launchMaxHeights: [FfiCodec: UInt32] = [:]
    @Published var launchCodecs: [FfiCodec] = []
    @Published var detectedDisplay: FfiDisplayInfo?
    @Published var requestedStreamSummary = "Auto · Server default"
    @Published var sceneActive = true { didSet { syncControllerRouting() } }
    lazy var controllerRouter = TVControllerRouter(
        send: { [weak self] event in try? self?.runtime.player.sendInput(event: event) },
        onMenu: { [weak self] in
            guard let self, self.showingSession, !self.hudVisible, self.sceneActive else { return }
            self.hudVisible = true
        },
        onGameOptions: { [weak self] in self?.openFocusedGameOptions() }
    )
    var gameplayActive: Bool {
        showingSession && (state.session?.phase == .playing || state.session?.backgroundMediaActive == true) && !hudVisible && sceneActive
    }
    func syncControllerRouting() {
        controllerRouter.setMenuAvailable(showingSession && !hudVisible && sceneActive)
        controllerRouter.setGameplayActive(gameplayActive)
        controllerRouter.setGameOptionsAvailable(signedIn && !showingSession && !showingSettings && !libraryOverlayActive && selectedApp == nil)
    }
    func exitCommand() {
        if showingSession {
            if confirmingEnd { confirmingEnd = false }
            else { hudVisible.toggle() }
        } else if showingSettings { showingSettings = false }
        else if showingLaunchSettings { showingLaunchSettings = false }
        else { selectedApp = nil }
    }
    func resume() { confirmingEnd = false; hudVisible = false }
    private var security = Keychain.SecurityPolicy.none
    private var securityServerURL = ""
    private let servers = ServerStore()
    var artworkPolicy: Keychain.SecurityPolicy { security }
    var hasRememberedServer: Bool { servers.active != nil }
    /// nil until the vault yields a persisted key (locked/prewarm launch); never made up.
    private var deviceKey: String?
    private static let resolveDeviceKey: @Sendable () -> String? = {
        DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.tvOSLegacyDefaultsKey)
    }
    private var started = false
    private var attemptedDevLogin = false

    init() {
        let key = Self.resolveDeviceKey()
        deviceKey = key
        let runtime = PlayerRuntime(baseURL: "", deviceKey: key, deviceKeyResolver: Self.resolveDeviceKey, securityPolicy: .none)
        self.runtime = runtime
        state = runtime.snapshot()
        serverURL = servers.active?.url ?? ""
        if previewLaunchSettings || previewSettings { launchCodecs = [.h264, .h265]; launchMaxHeights = [.h264: 2160, .h265: 2160] }
    }
    var previewLaunchSettings: Bool {
        #if DEBUG
        ProcessInfo.processInfo.environment["PHOTON_TVOS_LAUNCH_PREVIEW"] == "1"
        #else
        false
        #endif
    }
    var previewSettings: Bool {
        #if DEBUG
        ProcessInfo.processInfo.environment["PHOTON_TVOS_SETTINGS_PREVIEW"] == "1"
        #else
        false
        #endif
    }
    var signedIn: Bool { if case .signedIn = state.authentication { return true }; return false }
    var apps: [LibraryApp] { if case let .ready(items, _) = state.library { return items }; return [] }
    func send(_ action: FfiPlayerAction) { Task { await dispatch(action) } }
    @discardableResult
    func dispatch(_ action: FfiPlayerAction) async -> FfiPlayerState {
        let next = await runtime.dispatch(action)
        state = next
        return next
    }
    func start() async {
        guard !previewLaunchSettings, !previewSettings else { return }
        guard !started else { return }
        started = true
        defer { started = false; controllerRouter.stop() }
        controllerRouter.start()
        syncControllerRouting()
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default)
        try? AVAudioSession.sharedInstance().setActive(true)
        if !signedIn { await restoreStoredSignIn() }
        #if DEBUG
        let env = ProcessInfo.processInfo.environment
        if !attemptedDevLogin, let api = env["PHOTON_DEV_API"], let token = env["PHOTON_DEV_TOKEN"], let expected = env["PHOTON_DEV_TLS_SHA256"] {
            attemptedDevLogin = true
            do {
                let url = try TransportSecurity.serverURL(api)
                let chain = try await ServerCertificateFetcher.fetchChain(host: url)
                guard let leaf = chain.first(where: { $0.sha256Fingerprint == expected.lowercased() }) else {
                    message = "Development certificate fingerprint mismatch. Connection refused."
                    throw URLError(.serverCertificateUntrusted)
                }
                serverURL = url.absoluteString
                security.pinnedCertificate = leaf.asPin()
                rebuildRuntime()
                await dispatch(.restoreSession(accessToken: token, expiresAtUnixMs: nil))
                await loadLibrary()
                if let appId = env["PHOTON_DEV_APP_ID"], apps.contains(where: { $0.id == appId }) {
                    await launch(appId)
                }
            } catch { message = "Development connection failed: \(error.localizedDescription)" }
        }
        #endif
        while !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { break }
            if signedIn {
                await dispatch(.synchronize(nowMonotonicMs: UInt64(DispatchTime.now().uptimeNanoseconds / 1_000_000), nowUnixMs: Int64(Date().timeIntervalSince1970 * 1000)))
            }
        }
    }
    private func rebuildRuntime() {
        if deviceKey == nil { deviceKey = Self.resolveDeviceKey() }
        runtime = PlayerRuntime(baseURL: serverURL, deviceKey: deviceKey, deviceKeyResolver: Self.resolveDeviceKey, securityPolicy: security)
        state = runtime.snapshot()
    }
    private func matchesScope(runtime expectedRuntime: PlayerRuntime, accountId expectedAccount: String, origin expectedOrigin: String) -> Bool {
        guard runtime === expectedRuntime,
              ServerEntry.normalize(serverURL) == ServerEntry.normalize(expectedOrigin),
              case let .signedIn(account, _) = state.authentication
        else { return false }
        return account.id == expectedAccount
    }
    func signIn() async {
        busy = true
        defer { busy = false }
        do { serverURL = try TransportSecurity.serverURL(serverURL).absoluteString }
        catch { message = "Enter a valid HTTPS server address."; return }
        let normalized = ServerEntry.normalize(serverURL)
        if securityServerURL != normalized {
            if let entry = servers.servers.first(where: { $0.url == normalized }) {
                security = await servers.securityPolicyAsync(for: entry.id)
            } else { security = .none }
            securityServerURL = normalized
        }
        rebuildRuntime()
        let attemptRuntime = runtime
        let attemptURL = serverURL
        let attemptSecurity = security
        let next = await attemptRuntime.dispatch(.signIn(email: email, password: password))
        guard runtime === attemptRuntime, ServerEntry.normalize(serverURL) == ServerEntry.normalize(attemptURL) else { return }
        state = next
        if case let .signedIn(account, _) = state.authentication {
            password = ""; message = ""
            guard await rememberSignIn(origin: attemptURL, policy: attemptSecurity, token: attemptRuntime.sessionToken(), runtime: attemptRuntime, accountId: account.id) else { return }
            await loadLibrary()
        }
        else { message = state.problem?.message ?? "Sign-in failed. Review the server certificate if it is self-signed." }
    }
    func reviewCertificate() async {
        do {
            let url = try TransportSecurity.serverURL(serverURL)
            certificates = try await ServerCertificateFetcher.fetchChain(host: url)
        } catch { message = error.localizedDescription }
    }
    func trust(_ certificate: PresentedCertificate) {
        security.pinnedCertificate = certificate.asPin()
        securityServerURL = ServerEntry.normalize(serverURL)
        certificates = []
        message = "Certificate trusted for this connection. Sign in to continue."
    }
    func loadLibrary() async {
        guard case let .signedIn(account, _) = state.authentication, !loadingLibrary else { return }
        let attemptRuntime = runtime
        let attemptURL = serverURL
        loadingLibrary = true
        defer { loadingLibrary = false }
        await ensureCapabilities()
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        var next = await attemptRuntime.dispatch(.loadLibrary(nowUnixMs: Int64(Date().timeIntervalSince1970 * 1000)))
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        state = next
        next = await attemptRuntime.dispatch(.loadProfiles)
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        state = next
    }
    private func ensureCapabilities() async {
        guard case let .signedIn(account, _) = state.authentication else { return }
        let attemptRuntime = runtime
        let attemptURL = serverURL
        let attemptSecurity = security
        var display = TVCapabilityProbe.display()
        display?.refreshHz = await TVDisplayCadence.measure()
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        // A replacement binary must re-establish its own decoder evidence at the server.
        let binaryDate = Bundle.main.executableURL.flatMap {
            try? $0.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        }?.timeIntervalSince1970 ?? 0
        let signature = "autodetect-v1|\(binaryDate)|\(attemptURL)|\(account.id)|\(UIDevice.current.systemVersion)|\(display?.width ?? 0)x\(display?.height ?? 0)|\(display?.refreshHz ?? 0)|\(display?.hdr == true)"
        let defaults = UserDefaults.standard
        let cached = defaults.dictionary(forKey: signature)
        let now = Date().timeIntervalSince1970
        let fresh = TVProbePolicy.isFresh(postedAt: cached?["at"] as? Double, now: now)
        var probe: FfiDeviceProbe
        if fresh {
            probe = FfiDeviceProbe(clientName: "photon-tvos", osName: "tvOS", osVersion: UIDevice.current.systemVersion,
                osArch: "arm64", rttMs: (cached?["rtt"] as? NSNumber)?.int64Value,
                downlinkKbps: (cached?["bandwidth"] as? NSNumber)?.int64Value,
                display: display, controllers: controllerRouter.controllerInfo, alreadyPosted: true)
        } else {
            probe = await TVCapabilityProbe.measure(baseURL: attemptURL, policy: attemptSecurity, display: display, controllers: controllerRouter.controllerInfo)
        }
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        let next = await attemptRuntime.reportCapabilities(probe)
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        let codecs = await attemptRuntime.supportedLaunchCodecs()
        var heights: [FfiCodec: UInt32] = [:]
        for codec in [FfiCodec.h264, .h265, .av1] {
            heights[codec] = await attemptRuntime.supportedLaunchHeight(codec: codec)
        }
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        state = next
        detectedDisplay = display
        launchCodecs = codecs
        launchMaxHeights = heights
        // A report that confirmed no video decoder is not worth a day of "already posted": the
        // core retries an empty probe, and the next attempt must reach the server too.
        if !fresh && next.problem == nil && !codecs.isEmpty {
            var value: [String: Any] = ["at": now]
            if let rtt = probe.rttMs { value["rtt"] = rtt }
            if let bandwidth = probe.downlinkKbps { value["bandwidth"] = bandwidth }
            defaults.set(value, forKey: signature)
        }
    }

    var profiles: [FfiProfileOption] { if previewLaunchSettings || previewSettings { return TVLaunchPreview.profiles }; if case let .ready(profiles) = state.profiles { return profiles }; return [] }
    private var accountId: String? { if case let .signedIn(account, _) = state.authentication { return account.id }; return nil }
    func storedLaunchChoice(appId: String) -> TVLastProfileEntry? {
        guard let server = servers.activeServerId, let account = accountId else { return nil }
        return TVLastProfileStore.entry(forApp: appId, server: server, account: account)
    }
    func rememberLaunchChoice(appId: String, profileId: String?, codec: FfiCodec?) {
        guard let server = servers.activeServerId, let account = accountId else { return }
        TVLastProfileStore.record(appId: appId, profileId: profileId, server: server, account: account, codec: TVLaunchPolicy.codecValue(codec))
        objectWillChange.send()
    }
    func defaultLaunchChoice() -> TVLastProfileEntry? {
        guard let server = servers.activeServerId, let account = accountId else { return nil }
        return TVDefaultProfileStore.entry(server: server, account: account)
    }
    func rememberDefaultLaunchChoice(profileId: String?, codec: FfiCodec?) {
        guard let server = servers.activeServerId, let account = accountId else { return }
        TVDefaultProfileStore.record(profileId: profileId, server: server, account: account, codec: TVLaunchPolicy.codecValue(codec))
        objectWillChange.send()
    }
    func requestedSummary(appId: String) -> String {
        let saved = storedLaunchChoice(appId: appId) ?? defaultLaunchChoice()
        return TVLaunchPolicy.summary(profileId: saved?.profileId, codec: TVLaunchPolicy.codec(saved?.codec), profiles: profiles)
    }
    func prepareLaunchSettings() async {
        guard !previewLaunchSettings, case let .signedIn(account, _) = state.authentication, !showingSession, !loadingLaunchSettings else { return }
        loadingLaunchSettings = true
        defer { loadingLaunchSettings = false }
        let attempt = runtime
        let attemptURL = serverURL
        await ensureCapabilities()
        guard matchesScope(runtime: attempt, accountId: account.id, origin: attemptURL) else { return }
        let next = await attempt.dispatch(.loadProfiles)
        guard matchesScope(runtime: attempt, accountId: account.id, origin: attemptURL) else { return }
        state = next
    }

    private func restoreStoredSignIn() async {
        guard let entry = servers.active else { return }
        busy = true
        defer { busy = false }
        serverURL = entry.url
        securityServerURL = entry.url
        security = await servers.securityPolicyAsync(for: entry.id)
        guard servers.activeServerId == entry.id, ServerEntry.normalize(serverURL) == entry.url else { return }
        rebuildRuntime()
        let attemptRuntime = runtime
        guard !UserDefaults.standard.bool(forKey: signOutKey(entry.id)),
              let token = await Keychain.loadTokenAsync(server: entry.id) else { return }
        guard runtime === attemptRuntime, servers.activeServerId == entry.id,
              ServerEntry.normalize(serverURL) == entry.url else { return }
        let next = await attemptRuntime.dispatch(.restoreSession(accessToken: token.accessToken, expiresAtUnixMs: token.expiresAtUnixMs))
        guard runtime === attemptRuntime, servers.activeServerId == entry.id,
              ServerEntry.normalize(serverURL) == entry.url else { return }
        state = next
        if signedIn { await loadLibrary() }
        else { message = "Your saved sign-in has expired. Sign in again to continue." }
    }
    private func rememberSignIn(origin: String, policy: Keychain.SecurityPolicy, token: FfiSessionToken?, runtime attemptRuntime: PlayerRuntime, accountId: String) async -> Bool {
        guard matchesScope(runtime: attemptRuntime, accountId: accountId, origin: origin) else { return false }
        let normalized = ServerEntry.normalize(origin)
        let entry = servers.servers.first(where: { $0.url == normalized })
            ?? ServerEntry(name: URL(string: normalized)?.host ?? "Quasar", url: normalized)
        if !servers.servers.contains(where: { $0.id == entry.id }) { servers.add(entry) }
        servers.setActive(entry.id)
        guard await Keychain.saveSecurityPolicyAsync(policy, server: entry.id) == nil else {
            if matchesScope(runtime: attemptRuntime, accountId: accountId, origin: origin) {
                message = "Connected, but this sign-in could not be remembered on this Apple TV."
            }
            return false
        }
        guard matchesScope(runtime: attemptRuntime, accountId: accountId, origin: origin), let token else { return false }
        guard await Keychain.saveTokenAsync(.init(accessToken: token.accessToken, expiresAtUnixMs: token.expiresAtUnixMs), server: entry.id) == nil else {
            if matchesScope(runtime: attemptRuntime, accountId: accountId, origin: origin) {
                message = "Connected, but this sign-in could not be remembered on this Apple TV."
            }
            return false
        }
        guard matchesScope(runtime: attemptRuntime, accountId: accountId, origin: origin) else { return false }
        UserDefaults.standard.removeObject(forKey: signOutKey(entry.id))
        return true
    }
    private func signOutKey(_ id: UUID) -> String { "photon.tvos.signedOut.\(id.uuidString)" }
    func signOut() async {
        busy = true
        defer { busy = false }
        let serverId = servers.activeServerId
        if let serverId { UserDefaults.standard.set(true, forKey: signOutKey(serverId)) }
        await dispatch(.signOut)
        password = ""
        selectedApp = nil
        if let id = serverId, await Keychain.deleteAsync(server: id) != nil {
            message = "Signed out, but the saved sign-in could not be removed. Try signing out again."
        } else { message = "Signed out." }
    }
    func launch(_ id: String) async {
        guard case let .signedIn(account, _) = state.authentication, !busy, !loadingLibrary, !loadingLaunchSettings, !showingSession else { return }
        let attemptRuntime = runtime
        let attemptURL = serverURL
        busy = true
        defer { busy = false }
        await ensureCapabilities()
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else { return }
        // The library's quick launch has no Play button to grey out, so refuse here rather than
        // start a session whose offer this device already said it cannot decode.
        guard !launchCodecs.isEmpty else {
            message = "No compatible video decoder is confirmed on this Apple TV, so the game was not started. Refresh Diagnostics in Settings and try again."
            return
        }
        hudVisible = false
        confirmingEnd = false
        showingSession = true
        let saved = storedLaunchChoice(appId: id) ?? defaultLaunchChoice()
        let codec = TVLaunchPolicy.codec(saved?.codec)
        requestedStreamSummary = requestedSummary(appId: id)
        showingLaunchSettings = false
        let next: FfiPlayerState
        if let profile = saved?.profileId {
            next = await attemptRuntime.dispatch(.launchManual(appId: id, profileId: profile, microphone: false, codec: codec))
        } else {
            next = await attemptRuntime.dispatch(.launch(appId: id, profileId: saved?.profileId, microphone: false))
        }
        guard matchesScope(runtime: attemptRuntime, accountId: account.id, origin: attemptURL) else {
            showingSession = false
            return
        }
        state = next
        if next.problem != nil {
            switch next.session?.phase {
            case nil, .failed, .rejected, .stopped, .takenOver:
                showingSession = false
            default:
                break
            }
        }

    }
    func openFocusedGameOptions() {
        guard let app = focusedLibraryApp, signedIn, !showingSession, !libraryOverlayActive else { return }
        selectedApp = app
        showingLaunchSettings = true
    }
    func endSession() async {
        await dispatch(.stop)
        showingSession = false
        hudVisible = false
        confirmingEnd = false
        selectedApp = nil
    }
}

struct TVRootView: View {
    @ObservedObject var model: TVPlayer
    var body: some View {
        ZStack {
            Color(red: 0.025, green: 0.035, blue: 0.06).ignoresSafeArea()
            if model.previewLaunchSettings {
                TVLaunchSettingsView(model: model, appId: "preview", appName: "Preview · No server connected")
            } else if model.previewSettings {
                TVSettingsView(model: model)
            } else if model.showingSession {
                TVMetalSurface(runtime: model.runtime).ignoresSafeArea()
                if model.hudVisible {
                    TVSessionHUD(model: model)
                } else if let session = model.state.session, session.phase != .playing && !session.backgroundMediaActive {
                    VStack(spacing: 16) {
                        Text(session.phase.tvTitle).font(.title2)
                        Text(model.state.problem?.message ?? session.stateDetail ?? "Connecting to Quasar")
                        Text("Press Back for session controls").font(.callout)
                    }.padding(30).background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 20))
                }
            } else if model.showingSettings, model.signedIn {
                TVSettingsView(model: model)
            } else if let app = model.selectedApp, model.signedIn, model.showingLaunchSettings {
                TVLaunchSettingsView(model: model, appId: app.id, appName: app.name)
            } else if model.signedIn {
                TVLibraryView(model: model)
            } else {
                VStack(spacing: 22) {
                    Text("Photon").font(.largeTitle.bold())
                    Text("Connect to your Quasar server").font(.title2)
                    TextField("https://server:8443", text: $model.serverURL).textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL).disabled(model.busy)
                    TextField("Email", text: $model.email).textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.emailAddress).textContentType(.username).disabled(model.busy)
                    SecureField("Password", text: $model.password).textInputAutocapitalization(.never).autocorrectionDisabled().textContentType(.password).disabled(model.busy)
                    HStack {
                        Button("Sign in") { Task { await model.signIn() } }.disabled(model.busy)
                        Button("Review certificate") { Task { await model.reviewCertificate() } }.disabled(model.busy)
                    }
                    if model.hasRememberedServer {
                        Button("Forget saved sign-in") { Task { await model.signOut() } }.disabled(model.busy)
                    }
                    Text(model.message).font(.callout)
                    ForEach(Array(model.certificates.enumerated()), id: \.offset) { _, certificate in
                        VStack {
                            Text(certificate.sha256Fingerprint).font(.system(size: 16, design: .monospaced))
                            Button("Trust this certificate for this connection") { model.trust(certificate) }.disabled(model.busy)
                        }
                    }
                }.frame(maxWidth: 1000).padding(50)
            }
        }.preferredColorScheme(.dark)
            .onExitCommand { model.exitCommand() }
    }
}

struct TVMetalSurface: UIViewRepresentable {
    let runtime: PlayerRuntime
    func makeUIView(context: Context) -> MetalView { MetalView(runtime: runtime) }
    func updateUIView(_ view: MetalView, context: Context) {}
}

/// The tvOS presentation surface.
///
/// Besides owning the `CAMetalLayer`, this view drives display-synced present pacing the same way
/// the macOS shell's `DisplayLinkPacer` does: one `presentTick()` per panel vsync, with pacing
/// switched on only after the link has actually delivered a tick. Without this the engine runs
/// free and presents every decoded frame as it arrives. On a 60 Hz panel fed a 120 fps stream
/// that queues presents behind `CAMetalLayer`'s three-drawable pool, adding scanout latency and
/// judder on top of the jitter buffer. Pacing keeps the worker latest-wins at the panel rate.
final class MetalView: UIView {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    private let runtime: PlayerRuntime
    private var attachedSize: CGSize = .zero
    private var displayLink: CADisplayLink?
    /// Set only after the display link delivers its first real tick, mirroring the macOS shell:
    /// arming a link is not proof it is firing, and enabling pacing earlier would strand decoded
    /// frames behind a clock that never advances.
    private var pacingActive = false
    init(runtime: PlayerRuntime) {
        self.runtime = runtime
        super.init(frame: .zero)
        let metal = layer as! CAMetalLayer
        metal.device = MTLCreateSystemDefaultDevice()
        metal.pixelFormat = .bgra8Unorm
        metal.framebufferOnly = true
        backgroundColor = .black
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit { stopPacing() }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if let window { startPacing(on: window.screen) } else { stopPacing() }
    }

    private func startPacing(on screen: UIScreen) {
        guard displayLink == nil else { return }
        if ProcessInfo.processInfo.environment["QUASAR_PRESENT_PACING"] == "off" {
            NSLog("photon-tvos: present pacing disabled (QUASAR_PRESENT_PACING=off); free-running")
            return
        }
        // The panel rate, not the stream rate: an Apple TV scans out at 60 at most, so a 120 fps
        // stream is deliberately presented latest-wins at 60 rather than queued two-deep.
        let fps = Float(max(screen.maximumFramesPerSecond, 1))
        let link = CADisplayLink(target: self, selector: #selector(presentTick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: fps, maximum: fps, preferred: fps)
        link.add(to: .main, forMode: .common)
        displayLink = link
        NSLog("photon-tvos: display-synced present pacing armed at \(fps) fps")
    }

    private func stopPacing() {
        displayLink?.invalidate()
        displayLink = nil
        if pacingActive {
            try? runtime.player.setPresentPacing(enabled: false)
            pacingActive = false
        }
    }

    /// Lock-free into the engine, same discipline as the macOS shell's tick: `presentTick` and
    /// `setPresentPacing` share the engine handle but not the policy lock, so a tick never waits
    /// on an in-flight dispatch.
    @objc private func presentTick(_ link: CADisplayLink) {
        if !pacingActive {
            try? runtime.player.setPresentPacing(enabled: true)
            pacingActive = true
            NSLog("photon-tvos: display-synced present pacing active")
        }
        try? runtime.player.presentTick()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let metal = layer as! CAMetalLayer
        let scale = window?.screen.scale ?? 1
        metal.contentsScale = scale
        let size = CGSize(width: bounds.width * scale, height: bounds.height * scale)
        guard size.width > 0, size.height > 0, size != attachedSize else { return }
        attachedSize = size
        metal.drawableSize = size
        // Through the retaining overload: a refused launch dismisses this view while the attach is
        // still queued behind it, and the policy must never be left holding a freed layer.
        runtime.attachMetalLayer(metal, widthPx: UInt32(size.width), heightPx: UInt32(size.height))
    }
}
