import Combine
import Foundation
import os
import QuasarCore

/// Why the library failed to load (NCR-10, issue #62 story 12: "distinguish unreachable vs
/// unauthorized"), keyed on the policy's `FfiProblemKind` rather than message text so a
/// server-locale change can never silently break the distinction.
public enum LibraryFailureReason: Equatable {
    /// `FfiProblemKind.authentication` — the token is invalid/expired; the fix is signing in
    /// again, not retrying the same request.
    case unauthorized(String)
    /// Every other kind (`.control`, transport errors, `.compatibility`, etc.) — the server could
    /// not be reached or errored; the fix is retrying.
    case unreachable(String)

    public var message: String {
        switch self {
        case let .unauthorized(message), let .unreachable(message): return message
        }
    }

    public var isRetryable: Bool {
        if case .unreachable = self { return true }
        return false
    }
}

/// What `AppState` needs from a shell's settings object: the device key the capability report
/// carries (ACC-127). Both shells' settings types conform; `PlayerRuntime` re-asks
/// `deviceKeyResolver` right before sign-in while the key is still unknown.
public protocol DeviceKeySource: AnyObject {
    var deviceKey: String? { get }
    var deviceKeyResolver: @Sendable () -> String? { get }
}

/// The adapter between the shared policy (`FfiPlayer`) and SwiftUI (SH-03/SH-12), shared by the
/// macOS and iOS shells (ACC-71).
///
/// It does three things and nothing else: it constructs one player per selected server, it turns
/// user intent into `FfiPlayerAction`s, and it publishes the `FfiPlayerState` snapshots that come
/// back. Session lifecycle, admission classification, reattach and retry, takeover, capability
/// posting and health reporting are all decided in Rust — the shell no longer orders protocol
/// steps, and there is no HTTP here beyond `PlayerTransport`.
///
/// What legitimately stays on this side is platform: the Keychain (tokens and per-server security
/// policy), the server list, the local "continue playing"/last-profile memories, and the clocks the
/// heartbeat reads.
///
/// What stays in each shell is window, lifecycle and input code, plus the device-native pieces
/// `Platform` carries in (the capability probe, and the few places the shells still behave
/// differently on purpose).
@MainActor
public final class AppState: ObservableObject {
    /// Where the UI currently is. Derived from the policy's snapshot rather than assigned by each
    /// flow, so the screen can never disagree with the state that produced it.
    public enum Route: Equatable {
        /// No server configured yet. Only shells whose `Platform.routesToOnboarding` is set route
        /// here; the macOS login screen carries its own add-server form instead.
        case onboarding
        case login
        case library
        case play
    }

    /// The device-native pieces a shell hands in, and the few behaviours that still differ
    /// between shells on purpose. Each flag names the shell that set it and why, so collapsing one
    /// later is a decision rather than an accident.
    public struct Platform: Sendable {
        /// Measure this device for the capability report (RTT, display, controllers). The probe
        /// is platform code (AppKit/UIKit display geometry, GameController); the report shape and
        /// the request are the core's.
        public var measureCapabilities: @Sendable (_ baseURL: String) async -> FfiDeviceProbe
        /// iOS: with no server configured, route to `.onboarding`. macOS routes to `.login`, whose
        /// screen carries the add-server form.
        public var routesToOnboarding: Bool
        /// iOS: load stream profiles alongside the library, because the "Eligible" chip is on the
        /// library and must not need the player to open an app first. macOS loads them from the
        /// detail sheet only.
        public var loadsProfilesWithLibrary: Bool
        /// macOS: a chosen profile launches through `LaunchManual`, which the core checks against
        /// the decoder limits `reportCapabilities` confirmed. iOS has no media engine yet, so no
        /// confirmed decoder support, and launches through `Launch(profileId:)` instead.
        public var launchesManualProfiles: Bool

        public init(
            measureCapabilities: @escaping @Sendable (_ baseURL: String) async -> FfiDeviceProbe,
            routesToOnboarding: Bool,
            loadsProfilesWithLibrary: Bool,
            launchesManualProfiles: Bool
        ) {
            self.measureCapabilities = measureCapabilities
            self.routesToOnboarding = routesToOnboarding
            self.loadsProfilesWithLibrary = loadsProfilesWithLibrary
            self.launchesManualProfiles = launchesManualProfiles
        }
    }

    /// The whole of what the UI renders. One published value: SwiftUI diffs it, and there is no
    /// second copy of the session to drift.
    @Published public private(set) var state: FfiPlayerState {
        didSet {
            scheduleDisplayedAppsUpdate(debounced: false)
            AccessibilityAnnouncer.announce(from: oldValue, to: state)
            // UI-parity item 4 hook: `FfiActiveSession.appId` does not move to the swap's target
            // until the core confirms continuity (`SwapContinuous`/`SwapCompleted` -- see
            // `core/src/player.rs`'s `swap_app`/`CandidateEvent::SwapContinuous`), so a bar-level
            // "Switching to <name>…" state has no other source for the target's name while
            // `.swapping` is in progress. `swapTargetAppId` is cleared the moment the phase is no
            // longer `.swapping`, for any reason (success, failure, or the session ending
            // mid-swap) so it can never outlive the swap it named.
            if swapTargetAppId != nil, state.session?.phase != .swapping {
                swapTargetAppId = nil
            }
            // ACC-129: the server ended the session (the game quit, or access was revoked).
            // Back to the library rather than a "Session ended" card: silently for a game that
            // exited, with the core's notice in the library banner for a revoked entitlement.
            if SessionEndPresentation.returnsToLibrary(from: oldValue, to: state) {
                // ACC-138: say so, or it reads as a crash. The decision (including the
                // `sessionDismissed` check, which must be read before the line below sets it) is
                // `SessionEndedNotice.text(from:to:...)`, covered by its self-test.
                showSessionEndedNotice(SessionEndedNotice.text(
                    from: oldValue, to: state, userLeftSession: sessionDismissed,
                    appName: { id in apps.first(where: { $0.id == id })?.name }
                ))
                sessionDismissed = true
            }
        }
    }
    /// UI-parity item 4: the app `swapApp(appId:)` most recently asked to switch to, for as long
    /// as the session's phase stays `.swapping`. `SessionShelf` reads this to render "Switching to
    /// <name>…" in the rest pill itself (not just the Games tab pane) while a swap is in flight.
    @Published public private(set) var swapTargetAppId: String?
    @Published public var showSettings = false
    @Published public var searchText: String = "" {
        didSet { scheduleDisplayedAppsUpdate(debounced: true) }
    }
    /// v3 filter chips (installed / recently played / eligible at the recommended profile — spec
    /// NCR-10 story 2). Toggled from `LibraryView`'s chip row.
    @Published public var activeFilterChips: Set<LibraryFilterChip> = [] {
        didSet { scheduleDisplayedAppsUpdate(debounced: false) }
    }
    /// The library after search text and filter chips are applied — what `LibraryView` actually
    /// renders. Recomputed off the main actor (`LibrarySearch.filter`) so a large library (the
    /// self-test covers 2,000 items) never blocks a keystroke; text changes are debounced, chip
    /// toggles and library reloads apply immediately.
    @Published public private(set) var displayedApps: [LibraryApp] = []
    @Published public var isBusy = false
    /// ⌘K quick launcher overlay visibility, toggled by the app-wide menu command and by
    /// `LibraryView`'s Esc handling.
    @Published public var showQuickLauncher = false
    /// About panel visibility, toggled by the standard app-menu "About Photon" command (NCR-09
    /// item 2 — Settings → About is a separate, always-embedded presentation of the same content).
    @Published public var showAbout = false
    /// Forces the in-session HUD shelf (`SessionShelf`) open, toggled by the standard app-menu
    /// command and its keyboard shortcut (NCR-11 HUD consolidation) -- the one way in that never
    /// depends on `PlayView` already having pointer/gamepad focus, so a keyboard-only or
    /// VoiceOver player is never locked out of it by auto-hide.
    @Published public var sessionShelfExpanded = false
    /// Set when a Keychain write for the current sign-in (token or saved password) did not land
    /// (issue #33). The session itself is never rolled back for this — the player stays signed in
    /// for the process lifetime — but they would otherwise have no way to know it will not survive
    /// a restart. `LibraryView` renders it as a dismissible advisory, not a blocking alert.
    @Published public var credentialPersistenceWarning: String?
    /// ACC-138: the library's "<Game> -- session ended" notice after the host ended the session.
    /// Set by the `state` observer, cleared by `dismissSessionEndedNotice()`, its own timer, and
    /// the next launch/attach/server change. See `SessionEndedNotice` for when it appears.
    @Published public private(set) var sessionEndedNotice: String?
    private var sessionEndedNoticeTask: Task<Void, Never>?
    /// The audio output devices the engine reports. Empty on iOS today, and the settings screen
    /// says why rather than showing an empty picker.
    @Published public private(set) var audioOutputs: [FfiAudioDevice] = []
    /// The audio **input** devices the engine reports, for the microphone picker. Same contract
    /// and same empty-on-iOS reality as `audioOutputs`.
    @Published public private(set) var audioInputs: [FfiAudioDevice] = []
    /// The microphone device the player last chose, or `nil` for the system default.
    ///
    /// Held here rather than read back from the session, because the policy does not echo the
    /// input device in `FfiActiveSession` the way it echoes `audioOutput`. So this is the shell's
    /// own last choice, not engine truth — which is exactly why the output picker reads the
    /// session and this one does not.
    @Published public private(set) var selectedMicrophoneUid: String?
    /// The last sign-in attempt's typed outcome, or `nil` when the last attempt succeeded or none
    /// has been made. Drives the login screen's specific treatments (certificate review, the
    /// LAN-HTTP acknowledgement, the version-floor card).
    @Published public var signInOutcome: SignInOutcome?
    /// Set while the device is locked and the Keychain is unreadable, so the UI can say so
    /// instead of presenting a sign-in screen that cannot possibly restore anything.
    @Published public private(set) var protectedDataUnavailable = false

    private let settings: any DeviceKeySource
    public let servers: ServerStore
    /// The device-native pieces and per-shell behaviours this instance was built with.
    public let platform: Platform
    /// The policy object for the active server, and the only thing that talks to it. Internal on
    /// purpose (PR #304 review): every action goes through `send`, whose generation check drops a
    /// snapshot from a runtime that has since been replaced. Shells get the narrow accessors below
    /// (`lastTransportFailure`, `buildDiagnostics()`, `mediaRuntime`) instead.
    private(set) var runtime: PlayerRuntime
    /// The in-flight (possibly debounced) filter recompute; cancelled and replaced on every
    /// scheduling call so only the latest search text/chip selection ever lands.
    private var filterTask: Task<Void, Never>?

    /// Set when the player ends a session or dismisses a finished session's card, so the terminal
    /// snapshot stops routing to the play screen. Cleared by the next launch or reattach.
    /// Published because `route` reads it: without that, setting it redrew nothing and the screen
    /// only changed when some later state update happened to arrive ("Return to library" did not
    /// work).
    @Published private var sessionDismissed = false
    /// The last launch, so a retryable rejection can relaunch the same app and profile.
    private var lastLaunch: (app: LibraryApp, profileId: String?, codec: FfiCodec?)?
    /// Whether the attempt on screen is a fresh launch or an attach to an existing session
    /// (`SessionAttemptKind`). Read by `cancelLaunch()` and the HUD power button. Defaults to
    /// `.reattach`, the kind that never deletes a session, for anything this shell did not start.
    @Published public private(set) var attemptKind: SessionAttemptKind = .reattach
    /// The running heartbeat, cancelled when the player is replaced.
    private var heartbeat: Task<Void, Never>?
    /// Generation counter: a snapshot from a player that has since been replaced (server switch)
    /// must not be published over the new one's.
    private var generation = 0
    /// Whether the app is in the foreground. The heartbeat only runs when it is — see
    /// `suspendHeartbeat()` — and this is checked by `startHeartbeat` itself so that a server
    /// switch while backgrounded cannot quietly restart it. Always `true` on macOS, which never
    /// suspends it.
    private var isForeground = true

    /// `startsHeartbeat` exists only for `HudPreview` (see "dev-only rig login" section below and
    /// `HudPreview`'s `main.swift`): the harness injects a mock `FfiPlayerState` directly and
    /// never wants the 500ms `.synchronize` poll dispatching real network calls at whatever
    /// `servers.active` happens to resolve to (typically none, in a preview process). Every
    /// existing call site omits it and keeps the heartbeat it always had.
    public init(
        settings: any DeviceKeySource,
        servers: ServerStore,
        platform: Platform,
        restoreSavedSession: Bool = true,
        startsHeartbeat: Bool = true
    ) {
        self.settings = settings
        self.servers = servers
        self.platform = platform
        self.runtime = AppState.makeRuntime(settings: settings, servers: servers)
        self.state = runtime.snapshot()
        if restoreSavedSession, servers.active != nil {
            Task { await self.restoreStoredSignIn() }
        }
        if startsHeartbeat {
            startHeartbeat()
        }
        // `state`'s didSet does not fire for this initial assignment above (Swift property
        // observers are skipped while a stored property is still being given its first value
        // inside `init`), so `displayedApps` needs one explicit primer — harmless no-op work when
        // the library is still empty at construction.
        scheduleDisplayedAppsUpdate(debounced: false)
    }

    deinit {
        heartbeat?.cancel()
        filterTask?.cancel()
    }

    /// Sign-in logging. The username is account data, so it is logged `.private` (redacted unless
    /// a debugger or a configured profile asks for it), not through `NSLog`.
    private static let log = Logger(subsystem: "com.quasar.photon", category: "player")

    private static func makeRuntime(settings: any DeviceKeySource, servers: ServerStore) -> PlayerRuntime {
        PlayerRuntime(
            baseURL: servers.active?.url ?? "",
            deviceKey: settings.deviceKey,
            deviceKeyResolver: settings.deviceKeyResolver,
            securityPolicy: servers.activeSecurityPolicy
        )
    }

    // --- runtime accessors ----------------------------------------------------------------

    /// The transport failure behind the last failed request, for the login screen's typed
    /// `SignInOutcome` (a certificate the player can review, LAN HTTP awaiting acknowledgement).
    public var lastTransportFailure: ControlTransport.Failure? { runtime.lastTransportFailure }

    /// Build the diagnostics bundle for the Diagnostics screen.
    public func buildDiagnostics() async -> FfiDiagnosticBundle {
        await runtime.buildDiagnostics()
    }

    /// The live runtime, for the media session only: the surface hand-off
    /// (`attachMetalLayer`) and the input path, which go straight to the engine by design.
    /// Player actions must go through `AppState` so the generation check applies; do not dispatch
    /// through this. Re-read it on every bind: a server switch replaces it.
    public var mediaRuntime: PlayerRuntime { runtime }

    // --- rendered state -------------------------------------------------------------------

    public var route: Route {
        if platform.routesToOnboarding, servers.active == nil { return .onboarding }
        guard case .signedIn = state.authentication else { return .login }
        if state.session != nil, !sessionDismissed { return .play }
        return .library
    }

    public var user: FfiAccount? {
        if case let .signedIn(account, _) = state.authentication { return account }
        return nil
    }

    /// How close the bearer token is to expiring. There is no refresh endpoint, so a warning is
    /// the only thing standing between the player and a session that dies mid-stream.
    public var tokenExpiry: FfiTokenExpiry? {
        if case let .signedIn(_, expiry) = state.authentication { return expiry }
        return nil
    }

    public var apps: [LibraryApp] {
        if case let .ready(items, _) = state.library { return items }
        return []
    }

    public var isLibraryLoading: Bool {
        if case .loading = state.library { return true }
        return false
    }

    public var isLibraryFailed: Bool {
        if case .failed = state.library { return true }
        return false
    }

    /// When the library last finished loading, from the policy's own clock
    /// (`LibraryState::Ready { loaded_at_unix_ms }`) — not the shell's, so a "last refreshed Nm
    /// ago" badge agrees with the moment the data was actually fetched, not when the snapshot
    /// happened to be observed.
    public var libraryLoadedAt: Date? {
        guard case let .ready(_, loadedAtUnixMs) = state.library else { return nil }
        return Date(timeIntervalSince1970: Double(loadedAtUnixMs) / 1000)
    }

    /// How stale the library is against `now`. `nil` until the library has ever loaded.
    public func libraryAge(now: Date = Date()) -> TimeInterval? {
        guard let libraryLoadedAt else { return nil }
        return max(0, now.timeIntervalSince(libraryLoadedAt))
    }

    /// Why the library failed to load, distinguishing an authentication problem from a reachable-
    /// but-erroring or an unreachable server (spec: "distinguish unreachable vs unauthorized via
    /// the policy problem kind"). `nil` when the library did not fail, or failed without a problem
    /// the policy could classify (defensive — the policy always sets one alongside `.failed`).
    public var libraryFailureReason: LibraryFailureReason? {
        guard isLibraryFailed, let problem = state.problem else { return nil }
        switch problem.kind {
        case .authentication: return .unauthorized(problem.message)
        default: return .unreachable(problem.message)
        }
    }

    /// Stream-profile eligibility for the detail sheet, as the policy last loaded it.
    public var profiles: [FfiProfileOption] {
        if case let .ready(profiles) = state.profiles { return profiles }
        return []
    }

    /// The sticky problem the policy is reporting, if any. It survives the heartbeat, so the
    /// player actually sees it; `dismissProblem()` is the only thing that clears it.
    public var problem: FfiPlayerProblem? { state.problem }

    /// The problem as a plain message for the inline banners that predate the problem card.
    public var errorMessage: String? { state.problem?.message }

    /// An upgrade advisory from the login handshake, when the server named a newer build.
    public var compatibilityWarning: String? { state.compatibilityWarning }

    /// Sessions this account already has running, offered as "continue playing". The policy
    /// fetches and filters them (`DiscoverSessions`); the shell only renders the result.
    public var activeSessions: [ResumableSession] { state.resumableSessions }

    /// The library filtered by the search box (case-insensitive name/description match).
    public var filteredApps: [LibraryApp] {
        guard !searchText.isEmpty else { return apps }
        let query = searchText.lowercased()
        return apps.filter {
            $0.name.lowercased().contains(query) || $0.description.lowercased().contains(query)
        }
    }

    /// The "Continue playing" rail: local last-played history scoped to the active server,
    /// resolved against the current library. Apps no longer in the library are silently dropped.
    public var continuePlaying: [LibraryApp] {
        guard let serverId = servers.activeServerId else { return [] }
        // Duplicate-tolerant: a server bug repeating an app id must not crash the client.
        let byId = Dictionary(apps.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return ContinuePlayingStore.load(server: serverId).compactMap { byId[$0.appId] }
    }

    // --- search / filter chips (NCR-10 story 2) --------------------------------------------

    /// App ids eligible for the "Eligible" chip: the device has at least one eligible,
    /// recommended stream profile (`AppState.profiles` — an account/device-wide capability
    /// verdict, not a per-app one; the control-plane contract has no per-app eligibility list
    /// today) **and** the app actually advertises a stream to launch. This is the closest honest
    /// reading of "eligible at recommended profile" the current data model supports; revisit once
    /// per-app eligibility exists.
    private var eligibleAtRecommendedAppIds: Set<String> {
        guard profiles.contains(where: { $0.eligible && $0.recommended }) else { return [] }
        return Set(apps.filter { $0.advertisedStream != nil }.map(\.id))
    }

    /// Debounce/recompute `displayedApps` off the main actor. Text edits debounce (so fast typing
    /// does not spawn a filter pass per keystroke); chip toggles and library reloads apply on the
    /// next run loop turn instead, since those are discrete, infrequent events a user expects to
    /// see reflected immediately.
    private func scheduleDisplayedAppsUpdate(debounced: Bool) {
        filterTask?.cancel()
        let snapshot = apps
        let query = searchText
        let chips = activeFilterChips
        let serverId = servers.activeServerId
        let recentlyPlayed = serverId.map { ContinuePlayingStore.recentlyPlayedAppIds(server: $0) } ?? []
        let installed = serverId.map { ContinuePlayingStore.installedAppIds(server: $0) } ?? []
        let eligible = eligibleAtRecommendedAppIds
        filterTask = Task { [weak self] in
            if debounced {
                try? await Task.sleep(nanoseconds: 150_000_000) // 150ms
                if Task.isCancelled { return }
            }
            let filtered = await Task.detached(priority: .userInitiated) {
                LibrarySearch.filter(
                    apps: snapshot, query: query, chips: chips,
                    recentlyPlayedIds: recentlyPlayed, installedIds: installed, eligibleIds: eligible
                )
            }.value
            guard !Task.isCancelled else { return }
            await MainActor.run { self?.displayedApps = filtered }
        }
    }

    public func toggleFilterChip(_ chip: LibraryFilterChip) {
        if activeFilterChips.contains(chip) {
            activeFilterChips.remove(chip)
        } else {
            activeFilterChips.insert(chip)
        }
    }

    // --- dispatch -------------------------------------------------------------------------

    /// Apply one action and publish the snapshot it produced.
    @discardableResult
    private func send(_ action: FfiPlayerAction) async -> FfiPlayerState {
        #if DEBUG || PHOTON_DEV_TOOLS
        // A preview process has no runtime worth dispatching into: every action resolves against a
        // signed-out player and the resulting snapshot replaces the injected one. The detail band
        // is the case that exposed this -- it calls `loadProfiles()`, which reaches `send` without
        // going through `perform`, so the library emptied itself and raised "sign in before
        // loading profiles" over a perfectly good mock catalogue. Guarding here rather than in
        // `perform` covers every dispatch path, because this is the one they all funnel through.
        if isPreviewFrozen { return state }
        #endif
        let generation = self.generation
        let runtime = self.runtime
        let next = await runtime.dispatch(action)
        guard generation == self.generation else { return next }
        state = next
        return next
    }

    /// Run one user-initiated action with the busy indicator around it.
    private func perform(_ action: FfiPlayerAction) {
        isBusy = true
        Task {
            await send(action)
            isBusy = false
        }
    }

    /// The runtime heartbeat: "make progress". The policy decides what that means — polling the
    /// session, draining engine events, minting a replacement token, flushing telemetry, tearing
    /// down. Both clocks are carried because policy needs both: monotonic for backoff, wall for
    /// the token's expiry.
    ///
    /// A `Task` loop rather than a run-loop timer: this must keep ticking in a headless run (a
    /// verification harness with no WindowServer has no main-queue timer service).
    private func startHeartbeat() {
        heartbeat?.cancel()
        heartbeat = nil
        // Checked here rather than at each call site so that every path which restarts the
        // heartbeat — including `adopt` on a server switch — obeys it.
        guard isForeground else { return }
        heartbeat = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                let interval = await self.heartbeatInterval()
                try? await Task.sleep(nanoseconds: interval)
                guard !Task.isCancelled else { return }
                await self.tick()
            }
        }
    }

    /// Stop the heartbeat while the app is suspended (iOS `didEnterBackground`). A half-second
    /// poll of a server nobody is watching is battery the phone will not get back, and the timer
    /// would not fire reliably anyway.
    public func suspendHeartbeat() {
        isForeground = false
        heartbeat?.cancel()
        heartbeat = nil
    }

    /// Restart it on the way back in, and tick once immediately rather than waiting out a full
    /// interval — the session may have changed underneath a suspension of any length, and the
    /// player should not be looking at a stale snapshot while the app animates back.
    public func resumeHeartbeat() {
        isForeground = true
        startHeartbeat()
        Task { await tick() }
    }

    private func heartbeatInterval() async -> UInt64 {
        // A live stream needs prompt lifecycle transitions; an idle library does not, and a
        // one-second poll of a server nobody is watching is just load.
        state.session == nil ? 2_000_000_000 : 500_000_000
    }

    private func tick() async {
        guard case .signedIn = state.authentication else { return }
        await send(
            .synchronize(
                nowMonotonicMs: UInt64(DispatchTime.now().uptimeNanoseconds / 1_000_000),
                nowUnixMs: Int64(Date().timeIntervalSince1970 * 1000)
            )
        )
    }

    // --- protected data (iOS) ----------------------------------------------------------------

    /// The device is locking. Every Keychain item this app stores is
    /// `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, so from here until unlock a read returns
    /// nothing — and a read that returns nothing is indistinguishable from "you are not signed
    /// in". Recording the reason means the UI can say "locked" instead of silently offering a
    /// login screen for an account the user has not lost.
    public func protectedDataWillBecomeUnavailable() {
        protectedDataUnavailable = true
    }

    /// The device was unlocked and the Keychain can be read again.
    public func protectedDataDidBecomeAvailable() {
        protectedDataUnavailable = false
        // A sign-in that could not be restored while locked is retried now, rather than leaving
        // the player looking at a login screen until they relaunch.
        if case .signedOut = state.authentication {
            Task { await restoreStoredSignIn() }
        }
    }

    // --- servers --------------------------------------------------------------------------

    /// Add a control plane: sign in through a player built for it, persist the entry and its
    /// credential, and make it the active server. Throws so the add-server sheet can render the
    /// failure inline without committing a broken entry.
    ///
    /// - Parameters:
    ///   - allowsInsecureHTTP: the player's already-confirmed LAN-only HTTP acknowledgement
    ///     (SH-01) for this server, obtained by the caller *before* calling this. Ignored for
    ///     an `https` URL.
    ///   - pinnedCertificate: a certificate the player already chose to trust (SH-06).
    public func addServer(
        name: String,
        url: String,
        email: String,
        password: String,
        rememberPassword: Bool,
        allowsInsecureHTTP: Bool = false,
        pinnedCertificate: PinnedCertificate? = nil
    ) async throws {
        resetCredentialPersistenceWarning()
        let validatedURL: URL
        do {
            validatedURL = try TransportSecurity.serverURL(url)
        } catch let error as TransportSecurity.ValidationError {
            throw ControlTransport.Failure.invalidURL(error.localizedDescription)
        }
        let entry = ServerEntry(name: name, url: validatedURL.absoluteString)
        let candidate = PlayerRuntime(
            baseURL: entry.url,
            deviceKey: settings.deviceKey,
            deviceKeyResolver: settings.deviceKeyResolver,
            securityPolicy: Keychain.SecurityPolicy(
                allowsInsecureHTTP: allowsInsecureHTTP,
                insecureHTTPAcknowledgedAt: allowsInsecureHTTP ? Date() : nil,
                pinnedCertificate: pinnedCertificate
            )
        )
        let signedIn = await candidate.dispatch(.signIn(email: email, password: password))
        guard case .signedIn = signedIn.authentication else {
            // A certificate failure keeps its own identity so the sheet can offer to review and
            // pin the chain the server actually presented, rather than dead-ending on "could not
            // connect" (SH-06).
            if let failure = candidate.lastTransportFailure { throw failure }
            throw ControlTransport.Failure.unreachable(
                signedIn.problem?.message ?? "Could not sign in to that server."
            )
        }

        servers.add(entry)
        // The security policy is Keychain-backed, not part of `ServerEntry` (SH-01/SH-06): a
        // Keychain write can fail, and silently continuing would leave the sheet dismissing as if
        // "Connect Anyway"/"Trust this certificate" had taken effect. Roll the entry back instead
        // of leaving a half-configured server behind.
        if allowsInsecureHTTP, !(await servers.acknowledgeInsecureHTTPAsync(id: entry.id)) {
            await servers.removeAsync(id: entry.id)
            throw ControlTransport.Failure.invalidURL(
                "Could not save the HTTP security setting for this server. Try again."
            )
        }
        if let pinnedCertificate, !(await servers.setPinnedCertificateAsync(pinnedCertificate, id: entry.id)) {
            await servers.removeAsync(id: entry.id)
            throw ControlTransport.Failure.invalidURL(
                "Could not save the trusted certificate for this server. Try again."
            )
        }
        if rememberPassword {
            let failure = await Keychain.saveCredentialsAsync(
                .init(email: email, password: password), server: entry.id
            )
            recordPersistenceOutcome(failure, subject: "your password")
        }
        servers.setActive(entry.id)
        adopt(runtime: candidate, state: signedIn)
        await persistSessionToken(server: entry.id)
        loadLibrary()
        reportCapabilities()
    }

    /// Switch the active control plane (spec §3.2). The live session is stopped through the
    /// outgoing player first — the policy owns teardown, including the server-side DELETE — and
    /// only then is the new server's player built.
    public func switchServer(to id: UUID) {
        guard id != servers.activeServerId else { return }
        let outgoing = runtime
        let hadSession = state.session != nil
        servers.setActive(id)
        Task {
            if hadSession {
                _ = await outgoing.dispatch(.stop)
            }
            await connectToActiveServer()
        }
    }

    /// Forget a server's sign-in (token + credentials) without removing the server. For the active
    /// server this is a full logout; for others it just clears the stored secrets.
    public func signOut(server id: UUID) {
        if id == servers.activeServerId {
            logout()
        } else {
            Task {
                await Keychain.deleteAsync(server: id)
                await Keychain.deleteCredentialsAsync(server: id)
            }
        }
    }

    /// Remove only the stored password; the current bearer token remains valid until sign-out or
    /// expiry.
    public func forgetSavedPassword(server id: UUID) {
        Task { await Keychain.deleteCredentialsAsync(server: id) }
    }

    /// Apply edits to a server entry (rename / URL change). A URL change on the active server
    /// reconnects to it; a policy change is pushed into the live transport.
    ///
    /// A rename, or the same origin spelled differently, applies at once. An origin change
    /// (scheme, host or port) goes through `changeServer` / `ServerAddressChange` first: the old
    /// origin's token, password, pin and LAN acknowledgement are removed before the address moves
    /// (ACC-131, PR #305 review).
    public func updateServer(_ entry: ServerEntry) {
        guard let old = servers.servers.first(where: { $0.id == entry.id }) else { return }
        guard ServerAddressChange.changesOrigin(from: old.url, to: entry.url) else {
            applyServerEdit(entry, urlChanged: old.url != entry.url)
            return
        }
        Task { await changeServer(entry) }
    }

    /// `updateServer` for an origin change, awaitable, with the security policy the new origin
    /// starts with (`.none` unless the login screen's HTTPS switch pins the leaf it compared).
    /// Returns why the address was not changed, if it was not; nothing moves on a failure.
    @discardableResult
    public func changeServer(
        _ entry: ServerEntry,
        policyForNewOrigin: Keychain.SecurityPolicy = .none
    ) async -> ServerAddressChange.Failure? {
        guard let old = servers.servers.first(where: { $0.id == entry.id }) else { return nil }
        let failure = await ServerAddressChange.perform(
            from: old.url,
            to: entry.url,
            newPolicy: policyForNewOrigin,
            isBusy: isBusy,
            steps: .keychain(server: entry.id) { [weak self] _ in
                self?.applyServerEdit(entry, urlChanged: old.url != entry.url)
            }
        )
        if let failure { NSLog("updateServer: address not changed: \(failure)") }
        return failure
    }

    private func applyServerEdit(_ entry: ServerEntry, urlChanged: Bool) {
        servers.update(entry)
        guard entry.id == servers.activeServerId else { return }
        if urlChanged {
            Task { await connectToActiveServer() }
        } else {
            runtime.updateSecurityPolicy(servers.securityPolicy(for: entry.id))
        }
    }

    /// Persist the player's LAN-only HTTP acknowledgement for a server (SH-01) and push it into
    /// the live transport when it is the active one.
    ///
    /// Async (PR #107 review): these two used to call `ServerStore`'s synchronous, Keychain-backed
    /// path, but both are reached from `@MainActor` button actions in `LoginView` — a stall in
    /// `SecItemCopyMatching` there would freeze the UI the same way item 3's `HomeView` fix was
    /// written to prevent. Route through the same off-main-actor facade.
    @discardableResult
    public func acknowledgeInsecureHTTP(server id: UUID) async -> Bool {
        guard await servers.acknowledgeInsecureHTTPAsync(id: id) else { return false }
        if id == servers.activeServerId {
            runtime.updateSecurityPolicy(await servers.securityPolicyAsync(for: id))
        }
        return true
    }

    /// Persist (or clear) the certificate the player trusted for a server (SH-06) and push it into
    /// the live transport when it is the active one. Async for the same reason as
    /// `acknowledgeInsecureHTTP` above.
    ///
    /// Also the iOS server-settings "Stop trusting" action (PR #158 review), passing `nil`.
    @discardableResult
    public func setPinnedCertificate(_ pin: PinnedCertificate?, server id: UUID) async -> Bool {
        guard await servers.setPinnedCertificateAsync(pin, id: id) else { return false }
        if id == servers.activeServerId {
            runtime.updateSecurityPolicy(await servers.securityPolicyAsync(for: id))
        }
        return true
    }

    /// Remove a server (and its Keychain items, handled by the store). If it was the active one,
    /// reconnect to whichever server the store promoted — or land on onboarding.
    public func removeServer(id: UUID) {
        let wasActive = servers.activeServerId == id
        let outgoing = runtime
        let hadSession = state.session != nil
        Task {
            await servers.removeAsync(id: id)
            guard wasActive else { return }
            if hadSession {
                _ = await outgoing.dispatch(.stop)
            }
            await connectToActiveServer()
        }
    }

    /// Build a player for the active server and restore its stored sign-in.
    private func connectToActiveServer() async {
        adopt(runtime: AppState.makeRuntime(settings: settings, servers: servers))
        await restoreStoredSignIn()
    }

    /// Replace the live player. Bumping the generation drops any snapshot still in flight from the
    /// old one, so a slow response cannot repaint the new server's screen with the old server's
    /// library.
    private func adopt(runtime: PlayerRuntime, state: FfiPlayerState? = nil) {
        generation += 1
        supportedLaunchCodecs = []
        supportedLaunchHeights = [:]
        launchCapabilitiesReady = false
        self.runtime = runtime
        self.state = state ?? runtime.snapshot()
        sessionDismissed = false
        dismissSessionEndedNotice()
        lastLaunch = nil
        signInOutcome = nil
        startHeartbeat()
    }

    // --- authentication -------------------------------------------------------------------

    /// Sign in with the stored token, falling back to stored credentials for a silent re-login.
    /// Only when both fail does the login screen appear.
    private func restoreStoredSignIn() async {
        guard let entry = servers.active else { return }
        isBusy = true
        resetCredentialPersistenceWarning()
        defer { isBusy = false }

        if let stored = await Keychain.loadTokenAsync(server: entry.id) {
            // The expiry rides along: without it the policy would treat a token minted days ago as
            // fresh, and the expiry warning would never fire again after a restart.
            let restored = await send(
                .restoreSession(
                    accessToken: stored.accessToken,
                    expiresAtUnixMs: stored.expiresAtUnixMs
                )
            )
            if case .signedIn = restored.authentication {
                await afterSignIn(server: entry.id)
                return
            }
            // The token is dead. Drop it before trying the credentials so a revoked secret is not
            // retried on the next launch.
            await Keychain.deleteAsync(server: entry.id)
        }

        guard let credentials = await Keychain.loadCredentialsAsync(server: entry.id) else { return }
        let signedIn = await send(
            .signIn(email: credentials.email, password: credentials.password)
        )
        if case .signedIn = signedIn.authentication {
            await afterSignIn(server: entry.id)
        } else if signedIn.problem?.kind == .authentication {
            // The password no longer works (changed server-side) — stop retrying a dead secret.
            await Keychain.deleteCredentialsAsync(server: entry.id)
        }
    }

    public func login(email: String, password: String, rememberPassword: Bool) {
        guard let entry = servers.active else { return }
        isBusy = true
        signInOutcome = nil
        resetCredentialPersistenceWarning()
        Task {
            let signedIn = await send(.signIn(email: email, password: password))
            isBusy = false
            guard case .signedIn = signedIn.authentication else {
                // Classify from typed state — the transport failure the policy never got far
                // enough to see, plus the policy's own classification — never by matching
                // substrings out of a message. See `SignInOutcome`.
                signInOutcome = SignInOutcome.from(
                    transportFailure: runtime.lastTransportFailure,
                    problem: signedIn.problem
                )
                return
            }
            signInOutcome = nil
            if rememberPassword {
                let failure = await Keychain.saveCredentialsAsync(
                    .init(email: email, password: password), server: entry.id
                )
                recordPersistenceOutcome(failure, subject: "your password")
            } else {
                await Keychain.deleteCredentialsAsync(server: entry.id)
            }
            await afterSignIn(server: entry.id)
        }
    }

    /// Persist a certificate the player reviewed and chose to trust (SH-06), then retry.
    public func trustCertificateAndRetry(
        _ pin: PinnedCertificate,
        email: String,
        password: String,
        rememberPassword: Bool
    ) {
        guard let id = servers.activeServerId else { return }
        Task {
            guard await servers.setPinnedCertificateAsync(pin, id: id) else {
                signInOutcome = .other(
                    message: "Could not save the trusted certificate for this server. Try again.",
                    retryable: true
                )
                return
            }
            runtime.updateSecurityPolicy(await servers.securityPolicyAsync(for: id))
            login(email: email, password: password, rememberPassword: rememberPassword)
        }
    }

    /// Everything that follows a successful sign-in, whichever way it arrived: persist the token
    /// the policy minted, load the library and any resumable sessions, and post the capability
    /// probe.
    private func afterSignIn(server id: UUID) async {
        Self.log.info("player: signed in as \(self.user?.username ?? "unknown", privacy: .private)")
        await persistSessionToken(server: id)
        loadLibrary()
        reportCapabilities()
    }

    /// Write the policy's current token to the Keychain, or clear it when there is none. The token
    /// never comes from a Swift HTTP call — it is whatever the policy is actually using.
    private func persistSessionToken(server id: UUID) async {
        guard let token = runtime.sessionToken() else {
            await Keychain.deleteAsync(server: id)
            return
        }
        let failure = await Keychain.saveTokenAsync(
            .init(accessToken: token.accessToken, expiresAtUnixMs: token.expiresAtUnixMs),
            server: id
        )
        recordPersistenceOutcome(failure, subject: "your sign-in")
    }

    /// Log out of the **active server only** — its token *and* saved credentials are removed;
    /// other servers keep theirs.
    public func logout() {
        let id = servers.activeServerId
        isBusy = true
        resetCredentialPersistenceWarning()
        dismissSessionEndedNotice()
        Task {
            // The policy revokes the token; the local secrets go either way, because "log out"
            // means "forget the sign-in on this machine" even if the revoke could not be delivered.
            await send(.signOut)
            if let id {
                await Keychain.deleteAsync(server: id)
                await Keychain.deleteCredentialsAsync(server: id)
            }
            signInOutcome = nil
            isBusy = false
        }
    }

    // --- library --------------------------------------------------------------------------

    /// UNIX ms "now" for the `LoadLibrary` action's `now_unix_ms` payload — the policy stamps
    /// `LibraryState::Ready.loaded_at_unix_ms` with exactly this value, which is what
    /// `libraryLoadedAt`/`libraryAge(now:)` read back for the staleness badge.
    private func nowUnixMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

    public func loadLibrary() {
        Task {
            let loaded = await send(.loadLibrary(nowUnixMs: nowUnixMs()))
            if case let .ready(items, _) = loaded.library {
                NSLog("player: library loaded (\(items.count) apps)")
            } else {
                NSLog("player: library load failed: \(loaded.problem?.message ?? "unknown")")
            }
            // Resumable sessions are policy's to find; the shell only asks.
            let discovered = await send(.discoverSessions)
            NSLog("player: \(discovered.resumableSessions.count) resumable session(s)")
            // Profiles feed the "Eligible" chip, so where the chip is on the library they are
            // loaded here rather than only from the app-detail screen — it must not need the
            // player to have opened an app first to become meaningful. See `Platform`.
            if platform.loadsProfilesWithLibrary {
                await send(.loadProfiles)
            }
        }
    }

    public func refreshLibrary() {
        isBusy = true
        Task {
            await send(.loadLibrary(nowUnixMs: nowUnixMs()))
            await send(.discoverSessions)
            isBusy = false
        }
    }

    /// The awaitable refresh behind iOS pull-to-refresh (`.refreshable`), which keeps its spinner
    /// up until this returns. Also reloads profiles, because the "Eligible" chip reads them.
    public func refreshLibraryAwaitingProfiles() async {
        await send(.loadLibrary(nowUnixMs: nowUnixMs()))
        await send(.discoverSessions)
        await send(.loadProfiles)
        scheduleDisplayedAppsUpdate(debounced: false)
    }

    /// Load per-tier eligibility for the detail sheet. Best effort: a failure leaves the sheet's
    /// plain profile picker in place.
    public func loadProfiles() {
        Task { await send(.loadProfiles) }
    }

    // --- launch ---------------------------------------------------------------------------

    /// The remembered profile choice for `app` on the active server, or `nil` when this app has
    /// never been launched from here — the caller routes that case through the detail sheet.
    public func storedProfile(for app: LibraryApp) -> LastProfileEntry? {
        guard let serverId = servers.activeServerId, let account = user?.id else { return nil }
        return LastProfileStore.entry(forApp: app.id, server: serverId, account: account)
    }

    public func rememberedProfile(for app: LibraryApp) -> LastProfileEntry? {
        guard let saved = storedProfile(for: app) else { return nil }
        var loaded: [FfiProfileOption]? = nil
        if case .ready = state.profiles { loaded = profiles }
        guard launchSavedChoiceUsable(profileId: saved.profileId, codec: saved.codec, profiles: loaded,
                  limits: ManualLaunchPolicy.limits(supported: supportedLaunchCodecs, heights: supportedLaunchHeights))
        else { return nil }
        return saved
    }

    public func rememberProfile(for app: LibraryApp, profileId: String?, codec: FfiCodec? = nil) {
        guard let serverId = servers.activeServerId, let account = user?.id else { return }
        LastProfileStore.record(appId: app.id, profileId: profileId, server: serverId, account: account, codec: codec.map(Self.codecName))
    }

    public static func codecName(_ codec: FfiCodec) -> String {
        launchCodecStorageValue(codec: codec)
    }
    public static func codec(_ name: String?) -> FfiCodec? {
        launchCodecFromStorage(value: name)
    }

    @Published public private(set) var supportedLaunchHeights: [FfiCodec: UInt32] = [:]
    @Published public private(set) var requestedStreamSummary: String?
    @Published public private(set) var supportedLaunchCodecs: [FfiCodec] = []
    @Published public private(set) var launchCapabilitiesReady = false

    public func launch(app: LibraryApp, profileId: String?, microphone: Bool = false, codec: FfiCodec? = nil) {
        requestedStreamSummary = launchChoiceSummary(profileId: profileId, codec: codec, profiles: profiles)
        lastLaunch = (app, profileId, codec)
        attemptKind = .freshLaunch
        sessionDismissed = false
        dismissSessionEndedNotice()
        clearStaleTerminalSession()
        if let serverId = servers.activeServerId {
            ContinuePlayingStore.recordLaunch(appId: app.id, server: serverId)
            // Remember the profile so the next Return/double-click/gamepad-A on this tile can
            // launch immediately without the detail sheet.
            rememberProfile(for: app, profileId: profileId, codec: codec)
        }
        if let profileId, platform.launchesManualProfiles {
            perform(.launchManual(appId: app.id, profileId: profileId, microphone: microphone, codec: codec))
        } else {
            perform(.launch(appId: app.id, profileId: profileId, microphone: microphone))
        }
    }

    /// Resume a server-side session the policy discovered. This never creates a second session:
    /// the policy mints a replacement signaling token for the existing one.
    public func reattach(session: ResumableSession) {
        attemptKind = .reattach
        requestedStreamSummary = nil
        sessionDismissed = false
        dismissSessionEndedNotice()
        clearStaleTerminalSession()
        perform(.reattachTo(sessionId: session.id))
    }

    /// Take over a session named only by id (NCR-12 item 2): the `SessionInUse` problem carries a
    /// raw session id, not a full `ResumableSession` record, so this is the entry point the
    /// takeover card's "Take over" button actually has data for.
    public func reattach(sessionId: String) {
        attemptKind = .reattach
        requestedStreamSummary = nil
        sessionDismissed = false
        dismissSessionEndedNotice()
        clearStaleTerminalSession()
        perform(.reattachTo(sessionId: sessionId))
    }

    /// Drop a finished session's record from the published state before a fresh launch/reattach
    /// dispatch, when `StaleSessionCleanup` says it is safe to (see that type's doc comment for the
    /// bug this closes). A purely local, synchronous edit to the shell's own published copy --
    /// the policy is never told about it, and its own next reply overwrites this regardless.
    private func clearStaleTerminalSession() {
        guard StaleSessionCleanup.decide(phase: state.session?.phase) == .clear else { return }
        var next = state
        next.session = nil
        state = next
    }

    /// End a resumable session the player is *not* currently attached to (NCR-12 item 1's "End").
    ///
    /// The policy only exposes `Stop` for the session it already holds (`Player::stop` reads
    /// `self.state.session`) -- there is no "end session N without attaching to it" action. This
    /// composes the two primitives the policy does expose: reattach, then stop, so ending a
    /// "Continue playing" card's session doesn't require the player to first resume it and then
    /// hunt for an End button inside the stream itself.
    public func endResumableSession(_ session: ResumableSession) {
        attemptKind = .reattach
        isBusy = true
        Task {
            let attached = await send(.reattachTo(sessionId: session.id))
            // Only stop if the reattach actually landed on the intended session -- a failed
            // reattach (already gone, a control-plane error) must not send Stop against whatever
            // (if anything) happens to be attached instead.
            if attached.session?.id == session.id {
                await send(.stop)
            }
            isBusy = false
        }
    }

    /// Retry the last launch after a retryable rejection. The rejected session is stopped first —
    /// for quota, the old one must end before a new launch can be admitted.
    public func retryLaunch() {
        guard let last = lastLaunch else { return }
        attemptKind = .freshLaunch
        isBusy = true
        Task {
            if state.session != nil {
                await send(.stop)
            }
            await send(.dismissProblem)
            if let profileId = last.profileId, platform.launchesManualProfiles {
                await send(.launchManual(appId: last.app.id, profileId: profileId, microphone: false, codec: last.codec))
            } else {
                await send(.launch(appId: last.app.id, profileId: last.profileId, microphone: false))
            }
            isBusy = false
        }
    }

    /// Whether there is a live, non-terminal session for "End Session" to act on — the enablement
    /// condition for the app-menu command of that name. Same test `stopLiveSessionForTermination`
    /// uses to decide whether quitting has a reservation to release.
    public var hasEndableSession: Bool {
        guard let session = state.session else { return false }
        return !session.phase.isTerminal
    }

    /// End the active session and go straight back to the library. Teardown — including the
    /// server-side delete — is the policy's and carries on after the play screen is gone; a
    /// teardown problem still surfaces in the library's warning banner. The policy keeps the ended
    /// session in its state (only sign-out clears it), so without `sessionDismissed` the app would
    /// sit on a "Session ended" card instead.
    public func endSession() {
        sessionDismissed = true
        perform(.stop)
    }

    /// Release a live session's server-side reservation when the app is quitting
    /// (CONNECT-SPEC step 11: "a launch the user abandons must still be deleted"). Called from
    /// `NSApplication.willTerminateNotification` (macOS) or `applicationWillTerminate` (iOS),
    /// neither of which has a way to defer the process exiting, so this runs synchronously on the
    /// caller's thread and gives the release a bounded window rather than the queued, unbounded
    /// path every other action takes.
    public func stopLiveSessionForTermination() {
        guard let session = state.session, !session.phase.isTerminal else { return }
        runtime.stopForTermination(timeout: 2.0)
    }

    /// Swap the running session to a different library app without tearing down the stream
    /// (NCR-11 HUD consolidation's Games tab).
    public func swapApp(appId: String) {
        swapTargetAppId = appId
        perform(.swapApp(appId: appId))
    }

    /// Cancel a launch that is still in flight.
    ///
    /// It deliberately bypasses the dispatch queue: the launch is holding it, blocked inside a
    /// control-plane call, and a queued `Cancel` could not reach it until the very thing it is
    /// cancelling had finished. The policy checks the token when the call returns and abandons the
    /// result — tearing down a session the server did create rather than leaking it.
    ///
    /// The token only covers a launch *call* still in flight (or a queued retry waiting on the
    /// tick). Once that call has returned — the session exists and the ladder is in signaling or
    /// waiting for the first frame — nothing is checking the token, so the token alone would leave
    /// the server-side session (and its encode reservation) running. The queued `.stop` that
    /// follows covers that case: it waits behind a blocked launch, then runs the ordinary
    /// teardown, which is idempotent when the abandon path already finished the job.
    ///
    /// **Only for a fresh launch** (`attemptKind`). A reattach or takeover attaches to a session
    /// that already existed — a game the user asked to resume, possibly another client's — so
    /// cancelling it only leaves (token + dismiss) and the session stays resumable.
    public func cancelLaunch() {
        let plan = LaunchCancelPlan.plan(for: attemptKind)
        if plan.cancelToken { runtime.cancelInFlightLaunch() }
        sessionDismissed = true
        if plan.queueStop { perform(.stop) }
    }

    /// Leave a finished session's card and go back to the library.
    public func returnToLibrary() {
        sessionDismissed = true
        Task { await send(.dismissProblem) }
    }

    public func dismissProblem() {
        Task { await send(.dismissProblem) }
    }

    private func showSessionEndedNotice(_ text: String?) {
        guard let text else { return }
        sessionEndedNotice = text
        sessionEndedNoticeTask?.cancel()
        sessionEndedNoticeTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(SessionEndedNotice.autoDismissSeconds * 1_000_000_000))
            guard !Task.isCancelled else { return }
            self?.sessionEndedNotice = nil
        }
    }

    public func dismissSessionEndedNotice() {
        sessionEndedNoticeTask?.cancel()
        sessionEndedNotice = nil
    }

    public func dismissCredentialPersistenceWarning() {
        credentialPersistenceWarning = nil
    }

    /// Clear any warning left over from a previous sign-in before a fresh attempt starts, so a
    /// stale "won't be remembered" notice never survives past the flow that produced it.
    private func resetCredentialPersistenceWarning() {
        credentialPersistenceWarning = nil
    }

    /// Turn a Keychain save failure into the advisory `LibraryView` shows. A success (`nil`)
    /// leaves any existing warning alone — a sign-in flow can make more than one Keychain write
    /// (token, then credentials), and a later success must not silently erase an earlier failure's
    /// warning. Call `dismissCredentialPersistenceWarning()` (on player dismiss) or
    /// `resetCredentialPersistenceWarning()` (at the start of a fresh sign-in attempt) to clear it
    /// explicitly. Never throws and never touches the session — a failed write here means "won't
    /// be remembered", not "not signed in" (issue #33).
    private func recordPersistenceOutcome(_ failure: PersistenceFailure?, subject: String) {
        guard let failure else { return }
        switch failure {
        case .transient:
            credentialPersistenceWarning =
                "You're signed in for this session, but \(subject) could not be saved to the Keychain right now. " +
                "You may need to sign in again after restarting Photon."
        case .terminal, .encodingFailed:
            credentialPersistenceWarning =
                "You're signed in for this session, but \(subject) could not be saved on this device. " +
                "You'll need to sign in again after restarting Photon."
        }
    }

    /// Release everything the host still believes is held down. Policy owns the release burst —
    /// keys, mouse buttons and pads — because only it knows what actually went out.
    public func focusLost() {
        Task { await send(.focusLost) }
    }

    // --- audio / microphone (NCR-14) -------------------------------------------------------

    /// The live session's state, when there is one — for Settings -> Audio to show the engine-
    /// reported applied output device and current microphone state without duplicating either.
    public var activeSession: FfiActiveSession? { state.session }

    /// Route the host's audio to `deviceUid` (from `listAudioOutputDevices()`), or to the system
    /// default when `nil` (story 30). A no-op-with-a-problem-card when there is no active
    /// session — `Player::set_audio_output` reports "candidate is not attached" through the
    /// normal problem path rather than this method special-casing it, so Settings' picker stays
    /// usable (and honest about failing) whether or not a stream is running.
    public func setAudioOutput(deviceUid: String?) {
        Task { await send(.setAudioOutput(deviceUid: deviceUid)) }
    }

    /// Enable/disable and/or switch the input device for the microphone on the current session.
    /// Only meaningful while playing a session that was launched with a microphone
    /// (`Player::set_microphone`'s own gate) — Settings surfaces that as a problem-card message
    /// rather than trying to predict it client-side, since only the policy knows `launch_microphone`.
    public func setMicrophone(enabled: Bool, deviceId: String?) {
        Task { await send(.setMicrophone(enabled: enabled, deviceId: deviceId)) }
    }

    /// Re-read the engine's audio devices, both directions, into `audioOutputs`/`audioInputs`.
    ///
    /// On iOS both are always empty today: there is no media engine, so there is no device
    /// provider, and both functions answer an empty list by contract rather than failing. The
    /// settings screen renders that as a stated limitation, not as a broken picker.
    public func loadAudioDevices() {
        audioOutputs = listAudioOutputDevices()
        audioInputs = listAudioInputDevices()
        // A device that has gone away must not stay selected: the next `SetMicrophone` would name
        // a UID the engine no longer knows, and the policy would have to refuse it. Falling back
        // to the system default is the behaviour the player would expect anyway.
        if let uid = selectedMicrophoneUid, !audioInputs.contains(where: { $0.uid == uid }) {
            selectedMicrophoneUid = nil
        }
    }

    /// Route the session's audio to a device, or back to the system default with `nil`, with the
    /// busy indicator around it (the iOS settings picker).
    public func selectAudioOutput(uid: String?) {
        perform(.setAudioOutput(deviceUid: uid))
    }

    /// Turn the microphone on or off mid-session, on the currently selected input device. Only
    /// meaningful when the session negotiated a microphone m-line at launch — the policy refuses
    /// it otherwise, and says so.
    public func setMicrophone(enabled: Bool) {
        perform(.setMicrophone(enabled: enabled, deviceId: selectedMicrophoneUid))
    }

    /// Choose which microphone the session captures from, or `nil` for the system default.
    ///
    /// Applied immediately when the microphone is already live, so the change is audible now
    /// rather than at the next launch. When it is muted, the choice is recorded and rides the
    /// next `setMicrophone(enabled: true)` — sending it now would be asking the policy to
    /// reconfigure a device nothing is capturing from.
    public func selectMicrophone(uid: String?) {
        selectedMicrophoneUid = uid
        guard state.session?.microphone == true else { return }
        perform(.setMicrophone(enabled: true, deviceId: uid))
    }

    // --- capabilities ---------------------------------------------------------------------

    /// Measure and post this device's capability report off the sign-in critical path. Native
    /// profile lift needs `client_type: "native"` **and** a stored probe, so a client that never
    /// posts one is silently floored to constrained baseline.
    private func reportCapabilities() {
        guard let baseURL = servers.active?.url else { return }
        let runtime = self.runtime
        let generation = self.generation
        let measure = platform.measureCapabilities
        Task {
            let probe = await measure(baseURL)
            let next = await runtime.reportCapabilities(probe)
            let codecs = await runtime.supportedLaunchCodecs()
            let heights = await withTaskGroup(of: (FfiCodec, UInt32).self) { group in
                for codec in [FfiCodec.h264, .h265, .av1] {
                    group.addTask { (codec, await runtime.supportedLaunchHeight(codec: codec)) }
                }
                var result: [FfiCodec: UInt32] = [:]
                for await (codec, height) in group { result[codec] = height }
                return result
            }
            guard generation == self.generation else { return }
            state = next
            supportedLaunchCodecs = codecs
            supportedLaunchHeights = heights
            launchCapabilitiesReady = true
        }
    }

    // --- dev-only rig login -----------------------------------------------------------------

    #if DEBUG || PHOTON_DEV_TOOLS
    /// Sign in to `entry` with its already-stored Keychain token, awaiting completion directly.
    /// Used only by the DEBUG/PHOTON_DEV_TOOLS-gated dev token-login flow (see the macOS shell's
    /// `Models/DevTokenLogin.swift`); `entry` must already be in `servers`, with its security
    /// policy and Keychain token saved, before calling this.
    public func signInWithStoredToken(server entry: ServerEntry) async {
        servers.setActive(entry.id)
        adopt(runtime: AppState.makeRuntime(settings: settings, servers: servers))
        await restoreStoredSignIn()
    }

    /// The fixture-injection seam for preview harnesses (`HudPreview`): replaces the published
    /// snapshot outright with a caller-built mock, bypassing `PlayerRuntime`/`FfiPlayer` entirely.
    /// `state` is `private(set)` (every ordinary mutation goes through `runtime`/`dispatch` so the
    /// UI can never disagree with the policy that produced it) — this is the one, explicitly gated
    /// exception, for a process that has no server, no session, and no rig to produce a real
    /// snapshot from. Goes through the same `didSet` as any other assignment (accessibility
    /// announcements, `swapTargetAppId` upkeep), so nothing downstream needs to know the snapshot
    /// did not come from the runtime — and because this is the same `AppState` the app runs, the
    /// screens a harness mounts read exactly the properties they read in the app.
    public func overrideStateForPreview(_ newState: FfiPlayerState) {
        isPreviewFrozen = true
        supportedLaunchCodecs = [.h264, .h265]
        supportedLaunchHeights = [.h264: 2160, .h265: 2160]
        launchCapabilitiesReady = true
        state = newState
        // `displayedApps` is a debounced, published cache, not a computed read of `apps` -- so a
        // snapshot injected straight into `state` left it empty and the library rendered
        // "No apps available" over a perfectly good mock catalogue. Prime it synchronously.
        scheduleDisplayedAppsUpdate(debounced: false)
    }

    /// Set by `overrideStateForPreview`: this `AppState` is showing an injected snapshot, so no
    /// action may reach the runtime and clobber it.
    private var isPreviewFrozen = false
    #endif
}
