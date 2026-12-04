import SwiftUI
import AppKit
import QuasarCore
import QuasarPlayerKit

/// The play screen: the Metal surface the policy renders into, the phase-driven overlays, and the
/// input capture bar.
///
/// It orders nothing. The policy launched the session, owns signaling, decode, present and
/// recovery, and reports the phase; this view renders that phase and forwards the surface and the
/// OS event streams (SH-03).
struct PlayView: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var settings: Settings
    @StateObject private var media = MediaSessionController()
    @State private var isFullScreen = false

    // First-frame handoff: the launch scene collapses to a point of light and blooms into the
    // video instead of hard-cutting, unless Reduce Motion is on (see `SessionLoaderView`'s header
    // comment for why this shell's reduced-motion behavior deliberately diverges from the mock's
    // own CSS here).
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var showAperture = false
    /// The HUD's persisted dock (`SessionShelf` owns the write): the loader reads the same key so
    /// its Cancel button is laid out clear of the bar on whichever edge it sits (ACC-137).
    @AppStorage("photon.hud.dock") private var hudDockRaw = HudDock.bottom.rawValue
    @State private var loaderScene: LoaderScene = .idle
    @State private var fullScreenEnterToken: NSObjectProtocol?
    @State private var fullScreenExitToken: NSObjectProtocol?
    /// UI-parity item 8: the codec-unsupported sticky banner's own dismissal, separate from the
    /// health state that triggers it -- `AdvisoryBanner`'s "Dismiss" clears this, but a *fresh*
    /// unsupported episode (health leaves `.clientUnsupported` and comes back) re-arms it, same
    /// convention as `SessionShelf`'s `didFireUnstableToastForCurrentEpisode`.
    @State private var dismissedCodecBanner = false
    /// The mock's own literal offset (`body[data-pos="top"].banner-on .hud{top:74px}`) for how far
    /// a top-docked HUD moves down while this banner shows -- not a measured height (the banner's
    /// exact rendered height varies with dynamic type), but the same fixed inset the reference
    /// uses rather than plumbing a `GeometryReader` through for a codec failure this rare.
    private static let codecBannerTopInset: CGFloat = 74

    private var session: FfiActiveSession? { app.state.session }
    /// Whether `SessionShelf` is mounted: only while the session is live or starting. The loader
    /// reserves room for the HUD bar under exactly this condition (ACC-137).
    private var isShelfMounted: Bool { session.map { !$0.phase.isTerminal } ?? false }
    private var phase: FfiPlaybackPhase { session?.phase ?? .stopped }
    private var appName: String {
        guard let session else { return "Session" }
        return app.apps.first { $0.id == session.appId }?.name ?? "Session"
    }

    var body: some View {
        ZStack {
            // Deepest ink (dark-locked, matching the handoff's dark-locked loaders/stream).
            QuasarTheme.Ink.ink0.ignoresSafeArea()

            // The policy-rendered Metal present surface.
            MetalLayerView(
                onLayerReady: { layer in media.attach(layer: layer) },
                onSurfaceChanged: { layer in media.reconfigureSurface(layer: layer) },
                onViewReady: { view in media.bindSurface(view) },
                inputCapture: media.inputCapture,
                streamSize: NSSize(width: Int(session?.stream?.width ?? 0),
                                   height: Int(session?.stream?.height ?? 0))
            )
            .ignoresSafeArea()
            // #214 (P06-040): clicking the video while input is NOT captured recaptures it, like
            // the web client's pointer-lock-on-click. This replaces the v3 mock's click-to-summon
            // (UI-parity item 5); the pill stays the pointer route into the shelf. Never while
            // captured: those clicks belong to the game, and `InputCapture`'s own low-level
            // monitor already forwards them there. The click itself is not forwarded: its
            // mouse-down and mouse-up both passed the monitor while capture was still released.
            // While the shelf is open, the click only dismisses it: a player clicking away from
            // the shelf has not asked to hand the mouse to the game yet.
            .onTapGesture {
                guard !media.captured else { return }
                if media.isShelfExpanded {
                    media.requestShelfDismiss()
                } else {
                    media.inputCapture.enterCapture()
                }
            }

            stateOverlay

            // The consolidated session HUD (NCR-11 HUD consolidation): one dockable pill/shelf
            // replaces what used to be three separate fixed overlays here (a controls capsule, a
            // LatencyHUD panel, and a capture-hint capsule) -- see SessionShelf.swift.
            // Only while the session is live or starting: once it has ended or failed, the shelf's
            // stats are stale and an open shelf would sit over the status card's buttons.
            if isShelfMounted {
                SessionShelf(
                    media: media, isFullScreen: isFullScreen, onToggleFullScreen: toggleFullScreen,
                    topBannerInset: isCodecUnsupportedBannerVisible ? Self.codecBannerTopInset : 0,
                    powerAction: HudPowerAction.resolve(rung: currentRung, attempt: app.attemptKind)
                )
            }

            // UI-parity item 8: a sticky, non-auto-dismissing banner for the engine's
            // `clientUnsupported` health -- distinct from the transient/blocking launch-time
            // decode-failure card (`SessionRungPresentation`'s `.launchFailure(.decode, ...)`,
            // still handled by `stateOverlay` above): this is a MID-SESSION signal that can arrive
            // after the stream was already playing fine, so it needs its own always-visible
            // affordance rather than replacing the frame the player was just watching.
            if isCodecUnsupportedBannerVisible {
                VStack {
                    AdvisoryBanner(
                        systemImage: "exclamationmark.triangle.fill",
                        message: "This stream isn't supported on your device. The client received "
                            + "video data but couldn't decode it — the negotiated codec or profile "
                            + "isn't supported on this Mac. Stop and try a different stream quality.",
                        tone: .danger,
                        onDismiss: { dismissedCodecBanner = true },
                        actionTitle: "Stop",
                        onAction: { app.endSession() }
                    )
                    Spacer()
                }
                .ignoresSafeArea(edges: .top)
            }
        }
        .navigationTitle(appName)
        .onAppear {
            media.inputCapture.inputTraceEnabled = settings.inputTraceEnabled
            media.expectedStreamFps = session?.stream.map { Int($0.fps) }
            media.bind(to: app.mediaRuntime)
            observeFullScreenTransitions()
            isFullScreen = NSApp.keyWindow?.styleMask.contains(.fullScreen) ?? false
        }
        .onChange(of: settings.inputTraceEnabled) { newValue in
            // Live-toggle: a flip mid-session is honored for subsequent `mm` events.
            media.inputCapture.inputTraceEnabled = newValue
        }
        .onChange(of: phase) { newPhase in
            if newPhase == .playing {
                if !media.captured { media.inputCapture.enterCapture() }
                triggerHandoff()
            }
            // Every non-playing phase means the player is no longer authoritative over the host's
            // input state. The core has already closed its capture gate once the stream stopped
            // and sends no second release outside playback (so a takeover is not double-released,
            // NCR-12 item 5); reporting it here frees the cursor.
            if newPhase != .playing, media.captured {
                media.inputCapture.suspend()
            }
        }
        .onChange(of: session?.streamHealth.health) { newHealth in
            // Re-arm the dismissal on a fresh episode -- see `dismissedCodecBanner`'s doc comment.
            if newHealth != .clientUnsupported {
                dismissedCodecBanner = false
            }
        }
        .onDisappear {
            removeFullScreenObservers()
            media.release()
        }
    }

    /// UI-parity item 8.
    private var isCodecUnsupportedBannerVisible: Bool {
        session?.streamHealth.health == .clientUnsupported && !dismissedCodecBanner
    }

    private func toggleFullScreen() {
        NSApp.keyWindow?.toggleFullScreen(nil)
    }

    /// `MetalNSView.layout()`/`viewDidChangeBackingProperties()` already catch most fullscreen and
    /// display-change resizes as AppKit lays the view out, but the fullscreen transition itself
    /// animates the window frame over several ticks and macOS does not guarantee a `layout()` call
    /// lands with the *final* post-transition bounds (NCR-13). These notifications fire once,
    /// after the transition completes, so this is a deliberate belt-and-suspenders reconfigure —
    /// `reconfigureCurrentSurface()` is cheap and idempotent (it just recomputes from the layer's
    /// current bounds), so a redundant call here costs nothing.
    /// `object: nil` (every window), not `NSApp.keyWindow` at registration time (review #117
    /// item 5): `onAppear` can run before the window has become key -- e.g. right after the
    /// `WindowGroup` first opens -- and a `guard let window = NSApp.keyWindow else { return }`
    /// there would silently register nothing for the rest of the session. Photon has exactly one
    /// window, and `reconfigureCurrentSurface()` is cheap and idempotent (it recomputes from
    /// whichever layer is currently attached and no-ops with none), so there is nothing to gain
    /// from filtering by identity even once a window reference is available.
    private func observeFullScreenTransitions() {
        fullScreenEnterToken = NotificationCenter.default.addObserver(
            forName: NSWindow.didEnterFullScreenNotification, object: nil, queue: .main
        ) { [media, self] _ in
            Task { @MainActor in
                media.reconfigureCurrentSurface()
                isFullScreen = true
            }
        }
        fullScreenExitToken = NotificationCenter.default.addObserver(
            forName: NSWindow.didExitFullScreenNotification, object: nil, queue: .main
        ) { [media, self] _ in
            Task { @MainActor in
                media.reconfigureCurrentSurface()
                isFullScreen = false
            }
        }
    }

    private func removeFullScreenObservers() {
        if let token = fullScreenEnterToken { NotificationCenter.default.removeObserver(token) }
        if let token = fullScreenExitToken { NotificationCenter.default.removeObserver(token) }
        fullScreenEnterToken = nil
        fullScreenExitToken = nil
    }

    /// The session loader's stream handoff (web parity: `SessionLoader.tsx`'s `idle -> locking ->
    /// streaming` scene machine): on the first playing frame, collapse the launch scene to a point
    /// of light and bloom it out over the now-live video instead of an instant cut. Unconditional
    /// re-trigger on every transition into `.playing` (not a one-shot latch the way web's
    /// `handoffReady` is) -- matches this function's prior behavior across a reconnect that
    /// returns to `.playing` more than once in one session.
    /// Reduced Motion: a plain cross-fade instead of collapse+bloom -- see `SessionLoaderView`'s
    /// header comment for why this diverges from the mock's own (ungated) CSS here.
    private func triggerHandoff() {
        showAperture = true
        if reduceMotion {
            withAnimation(.easeInOut(duration: LoaderTiming.reducedMotionCrossFadeSeconds)) {
                loaderScene = .streaming
            }
            DispatchQueue.main.asyncAfter(
                deadline: .now() + LoaderTiming.reducedMotionCrossFadeSeconds
            ) { showAperture = false }
            return
        }
        loaderScene = .locking
        DispatchQueue.main.asyncAfter(deadline: .now() + LoaderTiming.lockToStreamSeconds) {
            withAnimation(.easeInOut(duration: LoaderTiming.rootFadeSeconds)) {
                loaderScene = .streaming
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + LoaderTiming.rootFadeSeconds) {
                showAperture = false
                loaderScene = .idle
            }
        }
    }

    /// Map the policy's playback phase (+ problem) to its overlay via `SessionRungPresentation`
    /// (NCR-11 criterion 2) -- pure data in, view wiring out. Rung kinds, by intent:
    /// - **Signature loader** (`SessionLoaderView`, full-bleed, dark-locked): the happy-path
    ///   pre-frame ladder, staged by the real transitions and handed off to the video via
    ///   `triggerHandoff`. The HUD's power button is the way out (`HudPowerAction`): it reaches the policy's
    ///   cancellation token directly (`cancelLaunch`) so it works even while the ladder is blocked
    ///   on a real control-plane call.
    /// - **Non-blocking banner** (`TransientBanner`, top): the mid-session recovery phases, where
    ///   the last decoded frame stays visible behind a slim banner -- a frozen frame reads far
    ///   better than a blank screen during a blip.
    /// - **Blocking card** (`StatusOverlay`, centered): terminal, admission, and typed
    ///   launch-failure phases, where there is no useful frame behind it.
    /// The one mapping both the overlay and the HUD's power button (`HudPowerAction`) read.
    private var currentRung: SessionRungPresentation {
        SessionRungPresentation.from(
            phase: phase, problem: app.problem, apertureVisible: showAperture,
            reconnectAttempt: session?.reconnectAttempt ?? 0,
            nextAttemptAtMs: session?.nextAttemptAtMs,
            nowMonotonicMs: UInt64(DispatchTime.now().uptimeNanoseconds / 1_000_000)
        )
    }

    @ViewBuilder
    private var stateOverlay: some View {
        switch currentRung {
        case let .loader(stage, _, retryAfterSecs):
            SessionLoaderView(
                stage: stage, scene: .idle, isPlaying: false, isCaptured: false, reduceMotion: reduceMotion,
                hudInsets: LoaderHudInset.insets(dockRaw: hudDockRaw, shelfShown: isShelfMounted)
            ) {
                // No Cancel here (ACC-143): the HUD's power button cancels the launch while the
                // loader shows, so there is one control to leave during launch.
                if let retryAfterSecs {
                    RetryCountdownText(initialSeconds: retryAfterSecs)
                }
            }
        case .aperture:
            SessionLoaderView(
                stage: nil, scene: loaderScene, isPlaying: true, isCaptured: media.captured,
                reduceMotion: reduceMotion
            )
        case .hidden:
            EmptyView()
        case let .transient(systemImage, title, detail, attempt, retryAfterSecs):
            TransientBanner(
                systemImage: systemImage, title: title, detail: detail,
                attempt: attempt, retryAfterSecs: retryAfterSecs
            )
        case let .blocking(systemImage, title, detail, showSpinner, showReturn, attempt, retryAfterSecs):
            StatusOverlay(
                systemImage: systemImage, title: title, detail: detail,
                showSpinner: showSpinner,
                showReturn: showReturn, onReturn: showReturn ? { app.returnToLibrary() } : nil,
                retryAfterSecs: retryAfterSecs,
                attempt: attempt
            )
        case let .admission(failure):
            StatusOverlay.admission(
                failure,
                onReturn: { app.returnToLibrary() },
                onRetry: { app.retryLaunch() }
            )
        case let .launchFailure(stage, detail, action):
            launchFailureCard(stage: stage, detail: detail, action: action)
        case let .sessionInUse(sessionId):
            StatusOverlay(
                systemImage: "person.crop.circle.badge.exclamationmark",
                title: "Your session is running elsewhere",
                detail: "Another client already has this home's session. Take over to reconnect here, or cancel to go back.",
                showReturn: true,
                returnTitle: "Cancel",
                onReturn: { app.returnToLibrary() },
                retryTitle: sessionId != nil ? "Take over" : nil,
                onRetry: sessionId.map { id in { app.reattach(sessionId: id) } }
            )
        }
    }

    /// A `LaunchFailure`'s stage-appropriate action (NCR-11 criterion 2: "retry / choose another
    /// profile / report"), reusing `StatusOverlay`'s existing retry slot rather than a new view --
    /// each stage gets exactly one of the three, never more than one at a time.
    private func launchFailureCard(
        stage: FfiLaunchStage, detail: String, action: SessionRungPresentation.LaunchFailureAction
    ) -> some View {
        StatusOverlay(
            systemImage: stage.launchFailureSystemImage,
            title: stage.launchFailureTitle,
            detail: detail,
            showReturn: true,
            onReturn: { app.returnToLibrary() },
            retryTitle: action.title,
            onRetry: {
                switch action {
                case .retry: app.retryLaunch()
                case .chooseAnotherProfile: app.returnToLibrary()
                case .report: copyLaunchFailureDetail(stage: stage, detail: detail)
                }
            }
        )
    }

    /// "Report" (Engine failures -- nothing local to retry): put the failure on the clipboard so
    /// the player can paste it into a support channel. No error-reporting service exists in this
    /// app to send it to instead.
    private func copyLaunchFailureDetail(stage: FfiLaunchStage, detail: String) {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString("Photon launch failure (\(stage.launchFailureTitle)): \(detail)", forType: .string)
    }
}

extension FfiLaunchStage {
    fileprivate var launchFailureTitle: String {
        switch self {
        case .admission: return "Could not start the session"
        case .signaling: return "Could not connect the stream"
        case .decode: return "This profile could not be decoded"
        case .presentation: return "Could not present the stream"
        case .engine: return "No media engine available"
        }
    }

    fileprivate var launchFailureSystemImage: String {
        switch self {
        case .admission: return "xmark.octagon"
        case .signaling: return "network.slash"
        case .decode: return "film.stack"
        case .presentation: return "rectangle.slash"
        case .engine: return "questionmark.circle"
        }
    }
}

extension SessionRungPresentation.LaunchFailureAction {
    fileprivate var title: String {
        switch self {
        case .retry: return "Try again"
        case .chooseAnotherProfile: return "Choose another profile"
        case .report: return "Copy details for support"
        }
    }
}

// `StatusOverlay` and `TransientBanner` live in SessionOverlays.swift, shared with the
// launch-time admission presentation (spec §3 reconciliation).
