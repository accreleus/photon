import AppKit
import CoreGraphics
import Foundation
import QuasarCore
import QuasarPlayerKit
import SwiftUI

@testable import Photon

// HudPreview: mounts the REAL `SessionShelf` (not a copy) over a fake dark stage, with mock
// library/session data injected through preview-only hooks added to `AppState`,
// `MediaSessionController`, and `SessionShelf` (each `#if DEBUG || PHOTON_DEV_TOOLS`-gated — see
// those files). No server, no session, no rig: the coordinator can screenshot this window and
// actually see whether a HUD change looks right, which nothing else in this pipeline can offer
// (see this target's header note in `../../Package.swift`).
//
// `AppState` is the shared QuasarPlayerKit type the app itself runs (ACC-71), so the fixture goes
// in through the same `overrideStateForPreview(_:)` seam whichever shell's screens are mounted.
//
// `@testable import Photon` is why this file exists as its own target rather than a SwiftUI
// preview macro: `SessionShelf`, `Settings`, and `MediaSessionController` are all `internal`, and
// none of them should become `public` just so a dev-only harness can see them.
// `@testable` only works when `Photon` itself is built with `-enable-testing`
// (`hudPreviewSwiftSettings` in `Package.swift`), which only `scripts/dev/hud-preview.sh` requests.

/// Which real view this harness mounts. `--scene hud` (default) is the original `SessionShelf`
/// mock; `--scene library` mounts the REAL `LibraryView` instead, for verifying the recently
/// merged sectioning/detail-band work (`LibrarySectioning.swift`, `LibraryView.swift`) the same
/// way the HUD scene lets the coordinator verify HUD changes.
enum PreviewScene: String {
    case hud
    case library
    case home
    /// The pre-frame launch loader with the session HUD bar composed over it, as `PlayView` does
    /// (ACC-137/143: the loader has no Cancel; the HUD power button cancels). `--loader-inset off` reproduces the old layout.
    case loader
    /// ACC-131 / PR #305 scenes, all fed constructed state (no server contact, no Keychain).
    case loginHttp = "login-http"
    case trustValid = "trust-valid"
    case trustValidCurrent = "trust-valid-current"
    case trustFailed = "trust-failed"
    case serverSettings = "server-settings"
}

struct PreviewArguments {
    var scene: PreviewScene = .hud
    var expanded = false
    var detailedPerformance = false
    var tab: SessionShelf.Tab = .performance
    var dock = "bottom"
    var width: CGFloat = 1600
    var height: CGFloat = 900
    var captured = false
    /// `--scene loader` only: whether the loader reserves the HUD's edge (the fix) or not (the bug).
    var loaderInset = true
    /// `--scene library` only: preselects a tile by name so its detail band renders in the
    /// snapshot with nobody able to click it open — see `LibraryView`'s
    /// `previewInitialSelectedAppId` init hook.
    var openAppName: String?
    /// Drives `SessionShelf`'s own `isFullScreen` flag AND (see `HudPreviewAppDelegate`) puts the
    /// preview window itself into real macOS fullscreen — this is the repro rig for the reported
    /// black triangular wedge that only shows up in fullscreen.
    var fullScreen = false
    /// When set, render the composed view to a PNG at this path and exit instead of staying up.
    /// This is what makes the harness usable with no WindowServer access at all: `cacheDisplay`
    /// draws the view hierarchy into a bitmap in-process, so it needs neither an unlocked screen
    /// nor a Screen Recording grant, both of which block the ordinary screenshot route.
    var snapshotPath: String?
    /// `--scene library` only: replays "the host ended the session" through the real `state`
    /// observer (ACC-138), so the library renders its `sessionEndedNotice` banner.
    var sessionEnded = false
}

func parseArguments(_ raw: [String]) -> PreviewArguments {
    var args = PreviewArguments()
    var iterator = raw.makeIterator()
    // Skip argv[0].
    _ = iterator.next()
    while let flag = iterator.next() {
        func value() -> String? { iterator.next() }
        switch flag {
        case "--detailed":
            args.detailedPerformance = true
        case "--state":
            args.expanded = (value() == "open")
        case "--tab":
            switch value() {
            case "games": args.tab = .games
            case "input": args.tab = .controller
            case "performance", .none: args.tab = .performance
            case let .some(other):
                FileHandle.standardError.write(Data("hud-preview: unknown --tab '\(other)', using performance\n".utf8))
            }
        case "--dock":
            if let dock = value(), SessionShelf.Dock(rawValue: dock) != nil {
                args.dock = dock
            } else {
                FileHandle.standardError.write(Data("hud-preview: unknown --dock, using bottom\n".utf8))
            }
        case "--size":
            if let raw = value() {
                let parts = raw.lowercased().split(separator: "x")
                if parts.count == 2, let w = Double(parts[0]), let h = Double(parts[1]) {
                    args.width = CGFloat(w)
                    args.height = CGFloat(h)
                } else {
                    FileHandle.standardError.write(Data("hud-preview: bad --size '\(raw)', using 1600x900\n".utf8))
                }
            }
        case "--capture":
            args.captured = (value() == "on")
        case "--scene":
            if let raw = value(), let scene = PreviewScene(rawValue: raw) {
                args.scene = scene
            } else {
                FileHandle.standardError.write(Data("hud-preview: unknown --scene, using hud\n".utf8))
            }
        case "--loader-inset":
            args.loaderInset = (value() != "off")
        case "--open-app":
            args.openAppName = value()
        case "--fullscreen":
            args.fullScreen = (value() == "on")
        case "--snapshot":
            args.snapshotPath = value()
        case "--session-ended":
            args.sessionEnded = (value() == "on")
        default:
            FileHandle.standardError.write(Data("hud-preview: ignoring unknown argument '\(flag)'\n".utf8))
        }
    }
    return args
}

/// Prints one line per on-screen window this process owns, sourced from the WindowServer (not
/// from `NSWindow` itself) — the launch proof item 5 of the harness's brief asks for: this is the
/// substitute for a screenshot in a session with no WindowServer of its own to look through.
/// `print` is fully (block-)buffered, not line-buffered, once stdout is a redirected file rather
/// than a terminal -- confirmed empirically as this line never reaching a log file until the
/// process exited, well after `scripts/dev/hud-preview.sh`'s launch-proof step had already given up
/// waiting for it. `FileHandle.write` has no such buffering, so this uses it for the one line the
/// launch proof actually greps for, matching every other log line in this file.
func logLine(_ message: String) {
    FileHandle.standardOutput.write(Data((message + "\n").utf8))
}

func logOwnOnScreenWindows() {
    let pid = ProcessInfo.processInfo.processIdentifier
    guard
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID)
            as? [[String: AnyObject]]
    else {
        FileHandle.standardError.write(Data("hud-preview: CGWindowListCopyWindowInfo unavailable\n".utf8))
        return
    }
    let mine = list.filter { entry in
        (entry[kCGWindowOwnerPID as String] as? Int32) == pid
    }
    if mine.isEmpty {
        logLine("HUD_PREVIEW_WINDOW_COUNT=0 pid=\(pid)")
        return
    }
    for entry in mine {
        let bounds = entry[kCGWindowBounds as String] as? [String: CGFloat] ?? [:]
        let name = entry[kCGWindowName as String] as? String ?? ""
        logLine(
            "HUD_PREVIEW_WINDOW pid=\(pid) name=\"\(name)\" "
                + "x=\(bounds["X"] ?? -1) y=\(bounds["Y"] ?? -1) "
                + "w=\(bounds["Width"] ?? -1) h=\(bounds["Height"] ?? -1)"
        )
    }
}

@MainActor
final class HudPreviewAppDelegate: NSObject, NSApplicationDelegate {
    private let args: PreviewArguments
    private var window: NSWindow?
    private var signalSource: DispatchSourceSignal?

    init(args: PreviewArguments) {
        self.args = args
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(args.snapshotPath == nil ? .regular : .prohibited)
        NSApp.appearance = NSAppearance(named: .darkAqua)

        let settings = Settings()
        let servers = ServerStore()
        let appState = AppState(
            settings: settings, servers: servers, restoreSavedSession: false, startsHeartbeat: false
        )

        let content: AnyView
        switch args.scene {
        case .hud:
            appState.overrideStateForPreview(HudPreviewMockData.playerState())

            let media = MediaSessionController()
            if args.captured {
                media.setCapturedForPreview(true)
            }

            // `SessionShelf`'s dock is `@AppStorage("photon.hud.dock")`, not an init parameter --
            // this process has its own bundle id (`com.quasar.photon.hud-preview`), so this only
            // ever touches HudPreview's own UserDefaults domain, never the real Photon app's.
            UserDefaults.standard.set(args.dock, forKey: "photon.hud.dock")

            content = AnyView(
                ZStack {
                    PreviewStage()
                    SessionShelf(
                        media: media,
                        isFullScreen: args.fullScreen,
                        onToggleFullScreen: {},
                        previewInitialExpanded: args.expanded,
                        previewInitialTab: args.tab,
                        previewDetailedPerformance: args.detailedPerformance
                    )
                    .environmentObject(appState)
                    .environmentObject(settings)
                }
            )
        case .loader:
            appState.overrideStateForPreview(HudPreviewMockData.playerState())
            UserDefaults.standard.set(args.dock, forKey: "photon.hud.dock")
            let media = MediaSessionController()
            let insets = args.loaderInset ? LoaderHudInset.insets(dockRaw: args.dock) : .zero
            content = AnyView(
                ZStack {
                    SessionLoaderView(
                        stage: .queued, scene: .idle, isPlaying: false, isCaptured: false,
                        reduceMotion: true, hudInsets: insets
                    ) {
                        // The only content left under the glyph rail (a queued launch that is
                        // waiting on a Retry-After); there is deliberately no Cancel button.
                        RetryCountdownText(initialSeconds: 45)
                    }
                    SessionShelf(
                        media: media, isFullScreen: false, onToggleFullScreen: {},
                        powerAction: .cancelLaunch,
                        previewInitialExpanded: args.expanded, previewInitialTab: args.tab,
                        previewDetailedPerformance: false
                    )
                    .environmentObject(appState)
                    .environmentObject(settings)
                }
            )
        case .home:
            // Isolated preview domain: no real accounts, sessions, or server requests.
            let server = ServerEntry(id: UUID(uuidString: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb")!,
                                     name: "Preview Server", url: "https://preview.invalid")
            if !servers.servers.contains(where: { $0.id == server.id }) { servers.add(server) }
            servers.setActive(server.id)
            appState.overrideStateForPreview(HudPreviewMockData.libraryState())
            content = AnyView(HomeView().environmentObject(appState).environmentObject(settings).environmentObject(servers))
        case .loginHttp, .trustValid, .trustValidCurrent, .trustFailed, .serverSettings:
            content = CertificateScenes.content(args.scene, appState: appState, settings: settings)
        case .library:
            if args.sessionEnded {
                // Live session on Redout, then the snapshot where the core reports the game
                // exited: the same edge `AppState.state`'s observer reacts to in the app.
                var live = HudPreviewMockData.libraryState()
                live.session = HudPreviewMockData.playerState().session
                live.session?.appId = HudPreviewMockData.libraryAppId(for: "Redout: Enhanced Edition")
                appState.overrideStateForPreview(live)
                var ended = HudPreviewMockData.libraryState()
                ended.sessionEndReason = .gameExited
                appState.overrideStateForPreview(ended)
            } else {
                appState.overrideStateForPreview(HudPreviewMockData.libraryState())
            }

            // `LibraryView` needs a `GamepadUINavigator` the same way `HomeView` provides one
            // (NCR-13 story 50) -- this harness never calls `.attach()` on it, so it never starts
            // its polling timer or touches `GameController`; it exists only so `LibraryView`'s
            // `@ObservedObject` has something to observe.
            let gamepadNav = GamepadUINavigator()
            let openAppId = args.openAppName.map { HudPreviewMockData.libraryAppId(for: $0) }

            content = AnyView(
                LibraryView(
                    gamepadNav: gamepadNav,
                    isGamepadRegionActive: true,
                    gamepadReclaimToken: 0,
                    onSettingsGamepadRelinquish: {},
                    onShowServers: {},
                    previewInitialSelectedAppId: openAppId
                )
                .environmentObject(appState)
                .environmentObject(settings)
                .environmentObject(servers)
            )
        }

        let sizedContent = content
            .frame(width: args.width, height: args.height)
            .preferredColorScheme(.dark)

        let hostingView = NSHostingView(rootView: sizedContent)
        hostingView.frame = NSRect(x: 0, y: 0, width: args.width, height: args.height)

        let window = NSWindow(
            contentRect: hostingView.frame,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "HUD Preview"
        window.appearance = NSAppearance(named: .darkAqua)
        window.contentView = hostingView
        window.isReleasedWhenClosed = false
        window.center()
        self.window = window

        // A snapshot run draws into an in-process bitmap, so it never needs to appear on screen
        // or take focus (the owner may be using the Mac); only an interactive run shows a window.
        if args.snapshotPath == nil {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
        }

        installSignalHandling()

        // `--fullscreen on`: the repro rig for the reported black triangular wedge that only
        // shows up in fullscreen. `toggleFullScreen(_:)` transitions asynchronously (an actual
        // WindowServer animation) rather than synchronously flipping a style-mask bit -- the
        // extra delay on the snapshot below gives it room to finish. This session has no
        // WindowServer of its own to watch that animation on, but the call is harmless to make
        // regardless: it either completes (a real screen attached) or is a no-op the snapshot
        // path below tolerates either way, since `cacheDisplay` reads `hostingView`'s own bounds,
        // not the window's on-screen frame.
        if args.fullScreen {
            window.toggleFullScreen(nil)
        }

        // Give the WindowServer a beat to actually register the window as on-screen before
        // querying it back (`CGWindowListCopyWindowInfo` reflects the compositor's state, not
        // this process's own belief that it called `makeKeyAndOrderFront`).
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            logOwnOnScreenWindows()
        }

        // A snapshot run is a one-shot: give SwiftUI a beat to finish its first layout and any
        // entrance animation, write the PNG, and exit. The delay is longer than the window-log
        // one above because an unsettled layout is exactly the thing a snapshot must not capture.
        // Fullscreen gets extra room on top of that for `toggleFullScreen`'s own animation, so the
        // snapshot captures the settled fullscreen frame rather than mid-transition geometry --
        // still bounded, so this fires and exits either way rather than waiting indefinitely on a
        // `didEnterFullScreen` notification that a screenless session may never deliver.
        if let path = args.snapshotPath {
            let delay = args.fullScreen ? 2.2 : 1.2
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                self.writeSnapshot(of: hostingView, to: path)
                exit(0)
            }
        }
    }

    /// Render `view` into a PNG at `path`.
    ///
    /// `cacheDisplay(in:to:)` redraws the hierarchy into a bitmap this process owns, rather than
    /// asking the WindowServer for the composited window, so it works while the screen is locked
    /// and without a Screen Recording grant. Caveat worth stating plainly: `NSVisualEffectView`
    /// blur (SwiftUI's `.ultraThinMaterial`, which the HUD's glass uses) samples what is *behind*
    /// the window, and there is nothing behind an offscreen bitmap -- so glass reads flatter here
    /// than on screen. Layout, sizing, ordering, colour and text are all faithful; judge blur
    /// depth on a real screenshot, not on this.
    private func writeSnapshot(of view: NSView, to path: String) {
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
            FileHandle.standardError.write(Data("hud-preview: could not allocate a bitmap\n".utf8))
            return
        }
        view.cacheDisplay(in: view.bounds, to: rep)
        guard let data = rep.representation(using: .png, properties: [:]) else {
            FileHandle.standardError.write(Data("hud-preview: could not encode PNG\n".utf8))
            return
        }
        do {
            try data.write(to: URL(fileURLWithPath: path))
            FileHandle.standardError.write(
                Data("HUD_PREVIEW_SNAPSHOT path=\(path) w=\(rep.pixelsWide) h=\(rep.pixelsHigh)\n".utf8)
            )
        } catch {
            FileHandle.standardError.write(Data("hud-preview: could not write \(path): \(error)\n".utf8))
        }
    }

    private func installSignalHandling() {
        signal(SIGTERM, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        source.setEventHandler {
            FileHandle.standardError.write(Data("hud-preview: SIGTERM received, exiting\n".utf8))
            exit(0)
        }
        source.resume()
        signalSource = source
    }
}

// `main.swift`'s top-level statements run on the main thread but in a `nonisolated` context, so
// constructing the `@MainActor`-isolated delegate directly here does not typecheck.
// `MainActor.assumeIsolated` is the documented escape hatch for exactly this: a synchronous
// context the caller knows is already the main thread (true here — `main.swift` is the process's
// entry point, never re-dispatched).
@MainActor
func launchHudPreview() {
    let parsedArgs = parseArguments(CommandLine.arguments)
    let delegate = HudPreviewAppDelegate(args: parsedArgs)
    let application = NSApplication.shared
    application.delegate = delegate
    application.run()
}

MainActor.assumeIsolated {
    launchHudPreview()
}
