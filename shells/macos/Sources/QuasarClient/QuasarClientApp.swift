import AppKit
import Darwin
import QuasarCore
import SwiftUI
import QuasarPlayerKit

private func photonShellLog(_ message: String) {
    FileHandle.standardError.write(Data("photon-shell: \(message)\n".utf8))
}

@MainActor
private final class PhotonDependencies {
    static let shared = PhotonDependencies()

    let settings: Settings
    let servers: ServerStore
    let appState: AppState

    private init() {
        let settings = Settings()
        let servers = ServerStore()
        self.settings = settings
        self.servers = servers
        appState = AppState(settings: settings, servers: servers)
    }
}

/// Intercepts the main window's close button / ⌘W (#194) — not `NSApplication.
/// willTerminateNotification`, which is Quit and stays on `stopLiveSessionForTermination`'s
/// bounded synchronous path. `WindowCloseDecision.decide` is the pure policy; this is just the
/// AppKit plumbing that calls it and acts on the result.
@MainActor
private final class PhotonMainWindowDelegate: NSObject, NSWindowDelegate {
    let appState: AppState

    init(appState: AppState) {
        self.appState = appState
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        switch WindowCloseDecision.decide(phase: appState.state.session?.phase) {
        case .allowClose:
            return true
        case .stopSessionThenClose:
            // The window closes either way -- cancelling a close the user explicitly clicked and
            // jumping to the library instead was surprising (review). Dispatch Stop through the
            // ordinary async queue and let the close proceed immediately; the app goes windowless
            // like any other Mac app, and reopening it (Dock / ⌘N) shows the library once the
            // dispatch lands, which does not need this call to wait for it.
            appState.stopLiveSessionForWindowClose()
            return true
        }
    }
}

@MainActor
private final class PhotonWindowCoordinator {
    static let shared = PhotonWindowCoordinator()

    /// Retry interval between checks while waiting for SwiftUI's `WindowGroup` window to appear
    /// (`MainWindowPolicy.maxWait` is the total budget across these retries).
    private static let recheckInterval: TimeInterval = 0.25

    private var fallbackWindow: NSWindow?
    /// `NSWindow.willCloseNotification` token for `fallbackWindow`, torn down alongside it in
    /// `clearFallbackWindow()`. See that method's doc comment for why this exists.
    private var fallbackWindowCloseObserver: NSObjectProtocol?
    private lazy var mainWindowDelegate = PhotonMainWindowDelegate(appState: PhotonDependencies.shared.appState)

    /// - Parameter elapsed: seconds since this `ensureMainWindow` call sequence started (0 on the
    ///   first check from `applicationDidFinishLaunching` / `applicationShouldHandleReopen` / the
    ///   `init()` fallback timer). Bumped internally as `waitAndRecheck` reschedules itself.
    func ensureMainWindow(elapsed: TimeInterval = 0) {
        let windows = NSApp.windows
        let snapshots = windows.map { window in
            MainWindowSnapshot(
                isTitled: window.styleMask.contains(.titled),
                isPanel: window is NSPanel,
                canBecomeMain: window.canBecomeMain,
                title: window.title
            )
        }
        let snapshotDescriptions = snapshots.map { snapshot -> String in
            "(titled=\(snapshot.isTitled) panel=\(snapshot.isPanel) "
                + "canBecomeMain=\(snapshot.canBecomeMain) title=\(snapshot.title))"
        }
        photonShellLog(
            "ensuring main window; elapsed=\(elapsed) existing=\(windows.count) "
                + "snapshots=\(snapshotDescriptions)"
        )
        NSApp.activate(ignoringOtherApps: true)

        switch MainWindowPolicy.decide(windows: snapshots, elapsed: elapsed) {
        case let .useExisting(index):
            useExisting(windows[index])
        case .waitAndRecheck:
            // `applicationDidFinishLaunching` and the `init()` timer both start a sequence at
            // elapsed=0; only one recheck chain may be in flight, or two chains could each reach
            // `createFallback` and build two windows -- the exact duplicate this fix removes.
            guard !recheckScheduled else {
                photonShellLog("no titled window yet at elapsed=\(elapsed); a recheck is already scheduled")
                return
            }
            recheckScheduled = true
            photonShellLog("no titled window yet at elapsed=\(elapsed); rechecking in \(Self.recheckInterval)s")
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.recheckInterval) { [weak self] in
                self?.recheckScheduled = false
                self?.ensureMainWindow(elapsed: elapsed + Self.recheckInterval)
            }
        case .createFallback:
            guard fallbackWindow == nil else {
                photonShellLog("fallback window already exists; not creating another")
                return
            }
            createFallback()
        }
    }

    /// True while a `waitAndRecheck` timer is pending; collapses concurrent callers into one chain.
    private var recheckScheduled = false

    private func useExisting(_ existing: NSWindow) {
        photonShellLog(
            "using existing title=\(existing.title) visible=\(existing.isVisible) "
                + "miniaturized=\(existing.isMiniaturized) frame=\(NSStringFromRect(existing.frame))"
        )
        // #194: assigned here too, not just on the fallback-created window below -- the
        // common case is SwiftUI's own `WindowGroup` window, which this coordinator never
        // constructs itself, so this is the only place that ever sees it. Assigning again on
        // every call is harmless (same delegate instance).
        existing.delegate = mainWindowDelegate
        existing.deminiaturize(nil)
        existing.setIsVisible(true)
        existing.orderFrontRegardless()
        existing.makeKey()
        photonShellLog(
            "ordered existing visible=\(existing.isVisible) key=\(existing.isKeyWindow) "
                + "main=\(existing.isMainWindow) number=\(existing.windowNumber)"
        )

        // A fallback was created earlier (the retry budget had elapsed with no titled window
        // yet) and SwiftUI's own WindowGroup window has now shown up anyway -- close the
        // fallback so at most one RootView is ever alive (the duplicate-window bug this
        // coordinator exists to prevent).
        //
        // Guarded on `NSApp.windows.contains(fallbackWindow)`: a crash (EXC_BAD_ACCESS, same PID
        // as the duplicate-window log) showed `objc_release` over-releasing inside this method
        // after the user closed the fallback window and then triggered a reopen -- AppKit had
        // already deallocated it (see `isReleasedWhenClosed` below), so `self.fallbackWindow` was
        // a stale reference by the time this ran. `clearFallbackWindow()` normally clears the
        // reference the moment the window closes, but checking liveness here too means this path
        // can never act on a window AppKit no longer considers open, regardless of ordering.
        if let fallbackWindow, fallbackWindow !== existing, NSApp.windows.contains(fallbackWindow) {
            photonShellLog("closing stale fallback window now that a SwiftUI window exists")
            fallbackWindow.close()
            clearFallbackWindow()
        }
    }

    /// Clears `fallbackWindow` and tears down its close observer. Called both when this
    /// coordinator closes the fallback itself (`useExisting`) and when `NSWindow.willCloseNotification`
    /// reports the user closed it directly -- either way, the coordinator must never go on holding
    /// a reference to a window AppKit has closed (see `createFallback`'s `isReleasedWhenClosed`
    /// comment for the crash this prevents).
    private func clearFallbackWindow() {
        if let fallbackWindowCloseObserver {
            NotificationCenter.default.removeObserver(fallbackWindowCloseObserver)
        }
        fallbackWindowCloseObserver = nil
        fallbackWindow?.delegate = nil
        fallbackWindow = nil
    }

    private func createFallback() {
        let dependencies = PhotonDependencies.shared
        let content = RootView()
            .environmentObject(dependencies.appState)
            .environmentObject(dependencies.settings)
            .environmentObject(dependencies.servers)
            .frame(minWidth: 720, minHeight: 480)
            .preferredColorScheme(.dark)
            .tint(QuasarTheme.accent)
        let controller = NSHostingController(rootView: content)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 800),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "Photon"
        window.minSize = NSSize(width: 720, height: 480)
        window.contentViewController = controller
        window.delegate = mainWindowDelegate
        // A programmatically created NSWindow defaults `isReleasedWhenClosed` to true, which means
        // AppKit deallocates it the moment it closes. This coordinator also holds `fallbackWindow`
        // as a strong Swift reference, so a user closing this window followed by a reopen (Dock /
        // ⌘N) walked that now-dangling reference in `useExisting` and over-released a freed
        // object -- EXC_BAD_ACCESS in `objc_release`, crashing on the main thread inside
        // `ensureMainWindow` via `applicationShouldHandleReopen`. Disabling
        // `isReleasedWhenClosed` keeps the window alive (owned solely by this Swift reference)
        // across a close, so `clearFallbackWindow()` -- not AppKit -- decides when it goes away.
        window.isReleasedWhenClosed = false
        window.center()
        window.makeKeyAndOrderFront(nil)
        fallbackWindow = window
        fallbackWindowCloseObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification,
            object: window,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.clearFallbackWindow()
            }
        }
        photonShellLog("restored missing main window through AppKit host")
    }
}

@MainActor
final class PhotonAppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        PhotonWindowCoordinator.shared.ensureMainWindow()
    }

    func applicationShouldHandleReopen(
        _ sender: NSApplication,
        hasVisibleWindows flag: Bool
    ) -> Bool {
        PhotonWindowCoordinator.shared.ensureMainWindow()
        return true
    }

    #if DEBUG || PHOTON_DEV_TOOLS
    // Dev-only rig token-login cleanup (AGENTS.md "Live test rigs") — see QuasarClientApp.init()
    // for where the login itself is triggered and why NOT from here. This delegate callback is
    // kept as a secondary path; the primary one is the NSApplication.willTerminateNotification
    // observer registered directly in init(), for the same "the delegate-adaptor callbacks are
    // not consistently delivered by this hand-assembled SwiftPM app" reason documented on
    // PhotonWindowCoordinator's fallback timer below. DevTokenLogin.removeInjectedServerOnTerminate
    // is idempotent (no-op after the first successful cleanup), so both paths firing is harmless.
    func applicationWillTerminate(_ notification: Notification) {
        DevTokenLogin.removeInjectedServerOnTerminate(servers: PhotonDependencies.shared.servers)
    }
    #endif
}

/// The Quasar macOS SwiftUI shell entry point (P9-06).
///
/// Thin by design: all platform-independent logic (session FSM, input encoding, the media
/// pipeline) lives in the Rust `core` (via UniFFI / `import QuasarCore`); this shell owns the
/// control-plane HTTP, the Keychain, and the SwiftUI view tree.
// `public` (widened from the default `internal`), and no longer `@main`: `Photon` changed from an
// `.executableTarget` to a `.target` (library) so `HudPreview` (see Package.swift's `HudPreview`
// target comment) can depend on it through ordinary cross-target linking -- SwiftPM's "executable
// target as a dependency" support only wires up object-file reuse for `.testTarget`s, not for
// another regular target (confirmed empirically: the app typechecks fine against an
// `.executableTarget` dependency but fails to LINK, because none of that target's compiled objects
// are added to the dependent's link file list). The real `Photon.app` is now the separate,
// near-empty `PhotonApp` executable target (`Sources/PhotonApp/main.swift`), whose one line is
// `QuasarClientApp.main()` -- the `Package.swift` `products:` entry renames its product back to
// `Photon` so every existing script/build invocation (`--product Photon`) is unaffected.
// `@main` moved out of this type on purpose (not just left off): a type carrying `@main` bakes a
// real, linkable top-level `main` symbol into whichever object *that type's own compilation*
// produces, regardless of whether that compilation ends up being the final linked executable --
// with `@main` still here, `PhotonApp`'s own `main.swift` link failed with `duplicate symbol
// '_main'` (confirmed empirically). `App.main()`, the method `PhotonApp/main.swift` actually
// calls, is not something `@main` synthesizes; it is a default implementation `SwiftUI.App`
// already provides for every conforming type, callable from any module that can see the type --
// which is exactly why `public` here (on the type and `init()`/`body`, the two members `App`
// requires) is the only visibility this needed.
public struct QuasarClientApp: App {
    @NSApplicationDelegateAdaptor(PhotonAppDelegate.self) private var appDelegate
    @StateObject private var settings = Settings()
    @StateObject private var servers: ServerStore
    @StateObject private var appState: AppState

    public init() {
        // MED-13: publish the bundled GStreamer plugin path before AppKit is started and before
        // any Photon thread exists. This calls setenv, which races a concurrent getenv, so it
        // must be the first statement of startup. It cannot precede the threads dyld and the
        // Objective-C runtime have already brought up by the time this runs.
        prepareMediaRuntime()
        photonShellLog("application initializer entered")
        if CommandLine.arguments.contains("--probe-media-runtime") {
            let result = mediaRuntimeProbe()
            print("\(result.ok ? "ok" : "error"): \(result.detail)")
            Darwin.exit(result.ok ? EXIT_SUCCESS : EXIT_FAILURE)
        }
        #if DEBUG
        LibraryDebugChecks.runOnce()
        AccessibilityAnnouncerDebugChecks.runOnce()
        ContrastDebugChecks.runOnce()
        #endif
        let dependencies = PhotonDependencies.shared
        _settings = StateObject(wrappedValue: dependencies.settings)
        _servers = StateObject(wrappedValue: dependencies.servers)
        _appState = StateObject(wrappedValue: dependencies.appState)
        // Release the server-side reservation of a live session on quit (CONNECT-SPEC step 11:
        // "a launch the user abandons must still be deleted"), in every build configuration, not
        // just DEBUG/PHOTON_DEV_TOOLS. Registered directly here rather than relying solely on
        // PhotonAppDelegate.applicationWillTerminate, for the same delegate-callback-reliability
        // reason as the dev-only observer below — NotificationCenter delivery does not depend on
        // NSApplicationDelegate dispatch.
        NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: .main
        ) { _ in
            // Must run SYNCHRONOUSLY within this callback, not deferred via `Task {}` — the
            // process can exit before a scheduled Task ever gets a turn, which would silently
            // skip the release entirely. `queue: .main` guarantees this closure already runs on
            // the main thread/actor even though the compiler can't statically see that for a
            // block-based NotificationCenter observer; `MainActor.assumeIsolated` asserts exactly
            // that and calls through synchronously, in place. `stopLiveSessionForTermination`
            // itself is bounded, so this cannot hang app quit indefinitely.
            MainActor.assumeIsolated {
                dependencies.appState.stopLiveSessionForTermination()
            }
        }
        #if DEBUG || PHOTON_DEV_TOOLS
        // Dev-only rig token-login (AGENTS.md "Live test rigs") — no-op unless PHOTON_DEV_API/
        // PHOTON_DEV_TOKEN/PHOTON_DEV_TLS_SHA256 are all set; see DevTokenLogin.swift. Triggered
        // directly from init() — same reason as the DispatchQueue fallback below:
        // PhotonAppDelegate's applicationDidFinishLaunching is NOT reliably delivered by this
        // hand-assembled SwiftPM app, but this initializer is guaranteed to run. Fired as a
        // background Task since it needs an async certificate fetch; the app shows its normal
        // launch UI in the meantime, same as any other launch.
        Task {
            await DevTokenLogin.attemptIfConfigured(appState: dependencies.appState, servers: dependencies.servers)
        }
        // Cleanup on quit is likewise registered directly here rather than relying solely on
        // PhotonAppDelegate.applicationWillTerminate, for the same delegate-callback-reliability
        // reason — NotificationCenter delivery does not depend on NSApplicationDelegate dispatch.
        NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: .main
        ) { _ in
            // Must run SYNCHRONOUSLY within this callback, not deferred via `Task {}` — the
            // process can exit before a scheduled Task ever gets a turn, which would silently
            // skip the cleanup entirely. `queue: .main` guarantees this closure already runs on
            // the main thread/actor even though the compiler can't statically see that for a
            // block-based NotificationCenter observer; `MainActor.assumeIsolated` asserts exactly
            // that and calls through synchronously, in place.
            MainActor.assumeIsolated {
                DevTokenLogin.removeInjectedServerOnTerminate(servers: dependencies.servers)
            }
        }
        #endif
        // The hand-assembled SwiftPM app does not consistently deliver the delegate-adaptor
        // launch callback on every macOS revision. This initializer is guaranteed to run; defer
        // until NSApplication exists, then let `ensureMainWindow` decide -- it no longer treats a
        // single 0.25s guess as proof SwiftUI's `WindowGroup` window is never coming (that guess
        // used to race window construction and build a duplicate; see `MainWindowPolicy`'s doc
        // comment). It rechecks itself every 0.25s up to `MainWindowPolicy.maxWait` before
        // building the AppKit fallback.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
            photonShellLog("initializer fallback fired")
            PhotonWindowCoordinator.shared.ensureMainWindow()
        }
    }

    public var body: some Scene {
        WindowGroup("Photon", id: "main") {
            RootView()
                .environmentObject(appState)
                .environmentObject(settings)
                .environmentObject(servers)
                .frame(minWidth: 720, minHeight: 480)
                // Dark-first (design handoff: dark is the primary theme; loaders/stream are
                // dark-locked). Light theme is deferred per plan Track C0 — see QuasarTheme.swift.
                .preferredColorScheme(.dark)
                .tint(QuasarTheme.accent)
                // NCR-09 item 2: the standard app-menu "About Photon" command, replaced below,
                // needs somewhere to present its sheet — this is that window's one root view.
                .sheet(isPresented: $appState.showAbout) {
                    AboutSheet()
                        .environmentObject(appState)
                        .environmentObject(servers)
                }
        }
        .defaultSize(width: 1280, height: 800)
        .windowStyle(.titleBar)
        .commands {
            // Photon owns one active player flow per process. WindowGroup guarantees macOS
            // recreates a visible window after a development rebuild; suppress the user-facing
            // command that would otherwise create parallel player windows.
            CommandGroup(replacing: .newItem) {}
            CommandGroup(replacing: .appSettings) {
                Button("Settings…") { appState.showSettings = true }
                    .keyboardShortcut(",", modifiers: .command)
                    .disabled(appState.route == .play)
            }
            // App-wide ⌘K quick launcher (plan Track C1). Lives in the menu-command layer rather
            // than a view modifier so the shortcut fires regardless of which view has focus.
            CommandGroup(after: .textEditing) {
                Button("Quick Launch…") { appState.showQuickLauncher = true }
                    .keyboardShortcut("k", modifiers: .command)
            }
            // NCR-11 HUD consolidation: the session shelf auto-hides on idle, so a keyboard-only
            // or VoiceOver player who is not moving a mouse or a stick needs a way in that does
            // not depend on the shelf already being visible to click.
            CommandGroup(after: .toolbar) {
                Button("Toggle Session HUD") { appState.sessionShelfExpanded = true }
                    .keyboardShortcut("h", modifiers: [.command, .shift])
                // Ending a session must not depend on the HUD drawing a button. A layout
                // regression shipped a HUD whose exit control never rendered at all, and because
                // the ⌘. shortcut was attached to that button it disappeared with it -- leaving
                // quitting the whole app as the only way out of a session. A menu command cannot
                // be lost to a layout bug, and it carries the shortcut independently.
                Button("End Session") { appState.endSession() }
                    .keyboardShortcut(".", modifiers: .command)
                    .disabled(!appState.hasEndableSession)
            }
            // Replaces the default "About Photon" (which would otherwise show AppKit's generic
            // panel with no protocol/media-engine/compat info) with the real build info (NCR-09
            // item 2).
            CommandGroup(replacing: .appInfo) {
                Button("About Photon") { appState.showAbout = true }
            }
        }
    }
}

/// Routes between onboarding / login / library / play. With no servers configured (fresh
/// install), the add-server onboarding takes over regardless of `route` (spec §3.2).
struct RootView: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var settings: Settings
    @EnvironmentObject var servers: ServerStore

    var body: some View {
        if servers.servers.isEmpty {
            AddServerView(isOnboarding: true)
        } else if app.route == .play {
            PlayView()
                .environmentObject(app)
        } else {
            // Login + library share the server-rail layout; the detail pane picks per route.
            HomeView()
        }
    }
}
