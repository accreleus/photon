import AppKit
import Foundation
import QuasarCore
import QuasarPlayerKit

/// The mock library + session `SessionShelf` renders in `HudPreview`. No network, no rig: every
/// value here is a literal FFI struct built by hand, the same shapes `PlayerRuntime` would hand
/// `AppState` after a real launch — see `AppState.overrideStateForPreview(_:)` (gated `#if DEBUG
/// || PHOTON_DEV_TOOLS`, added for this target) for where it lands.
enum HudPreviewMockData {
    /// The 8 titles the coordinator's reference mock shows in the Games tab tile rail. "Steam" is
    /// also the running app (`FfiActiveSession.appId`), matching a player who launched into their
    /// library through Steam itself rather than straight into a game. Every `coverUrl` is `nil` —
    /// this process has no network, so `AppCoverArt`'s existing lettered-gradient fallback is
    /// exactly what should render, on purpose (no fake URL to fail against).
    static let libraryAppNames = [
        "Steam",
        "Diablo IV",
        "No Man's Sky",
        "Hades",
        "Hades II",
        "Diablo II: Resurrected",
        "Warhammer 40,000: Space Marine",
        "Redout: Enhanced Edition",
    ]

    static func libraryApps() -> [LibraryApp] {
        libraryAppNames.enumerated().map { index, name in
            FfiLibraryItem(
                id: libraryAppId(for: name),
                name: name,
                description: "",
                coverUrl: nil,
                heroUrl: nil,
                advertisedStream: nil,
                favourite: false,
                kind: index == 0 ? .launcher : .game
            )
        }
    }

    static func libraryAppId(for name: String) -> String {
        name.lowercased()
            .replacingOccurrences(of: "'", with: "")
            .replacingOccurrences(of: ",", with: "")
            .replacingOccurrences(of: ":", with: "")
            .split(separator: " ")
            .joined(separator: "-")
    }

    // MARK: - `--scene library` (LibraryView, not the HUD)

    /// The `--scene library` catalogue: every title `--scene hud` shows (still `.launcher`/`.game`
    /// as before) plus one explicit `.desktop`-kind entry, so `LibraryGrouping.classify` (reads
    /// `FfiLibraryItem.kind` directly per app — `LibrarySectioning.swift`) has all three
    /// `FfiAppKind` cases represented and the coordinator can verify sectioning (Games / Apps /
    /// Desktops) as well as the detail band, not just the tile rail the HUD scene's mock library
    /// exists for.
    static let librarySceneAppKinds: [(name: String, kind: FfiAppKind)] = [
        ("Steam", .launcher),
        ("Diablo IV", .game),
        ("No Man's Sky", .game),
        ("Hades", .game),
        ("Hades II", .game),
        ("Diablo II: Resurrected", .game),
        ("Warhammer 40,000: Space Marine", .game),
        ("Redout: Enhanced Edition", .game),
        ("Ubuntu Desktop", .desktop),
    ]

    static func librarySceneApps() -> [LibraryApp] {
        // A real cover is ~2:3 portrait and a real hero is a wide banner. Using one shape for
        // both misrepresents the tiles, which size themselves from the cover.
        let cover = generatedArtworkURL(name: "hud-preview-cover.png", size: NSSize(width: 600, height: 900))
        let hero = generatedArtworkURL(name: "hud-preview-hero.png", size: NSSize(width: 1600, height: 620))
        return librarySceneAppKinds.map { name, kind in
            FfiLibraryItem(
                id: libraryAppId(for: name),
                name: name,
                description: "Preview metadata fixture: the native game page displays the description supplied by the library API. This text exists only in the offline preview harness.",
                coverUrl: cover,
                heroUrl: hero,
                advertisedStream: nil,
                favourite: false,
                kind: kind
            )
        }
    }

    /// A real, loadable artwork URL for the preview — a wide image written to a temp file and
    /// referenced as `file://`. This matters more than it looks: with `coverUrl`/`heroUrl` nil the
    /// detail band never builds its hero-art layer at all, so a layout bug that only appears once
    /// real art loads (the band sized itself to the image and pushed its own content off-screen)
    /// was invisible in the preview while being obvious in the shipped app. A preview whose data
    /// is emptier than production hides exactly the bugs production has.
    ///
    /// Nil if the write fails; the fallback treatment then renders, which is the pre-existing
    /// behaviour rather than a crash.
    private static func generatedArtworkURL(name: String, size: NSSize) -> String? {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let image = NSImage(size: size)
        image.lockFocus()
        NSGradient(
            starting: NSColor(calibratedRed: 0.42, green: 0.29, blue: 0.20, alpha: 1),
            ending: NSColor(calibratedRed: 0.13, green: 0.10, blue: 0.18, alpha: 1)
        )?.draw(in: NSRect(origin: .zero, size: size), angle: 20)
        image.unlockFocus()
        guard let tiff = image.tiffRepresentation,
              let rep = NSBitmapImageRep(data: tiff),
              let png = rep.representation(using: .png, properties: [:]),
              (try? png.write(to: url)) != nil
        else { return nil }
        return url.absoluteString
    }

    /// `--scene library`'s player state: signed in, library ready, no active/resumable session —
    /// `LibraryView` renders straight off `AppState.displayedApps`/`apps`, neither of which reads
    /// `session`, and an active session would only add a "Continue Playing" rail the coordinator
    /// did not ask this scene to verify.
    static func launchProfiles() -> [FfiProfileOption] {
        [UInt32(720), 1080, 1440, 2160].flatMap { height in
            [UInt32(60), 90, 120].map { fps in
                let width = height * 16 / 9
                return FfiProfileOption(id: "preview-\(height)-\(fps)", name: "\(height)p\(fps)",
                    eligible: height < 2160, reasons: height == 2160 ? ["Preview unavailable profile"] : [],
                    recommended: height == 1080 && fps == 60,
                    rungs: [FfiProfileRung(position: 1, codec: .h265, width: width, height: height,
                                          fps: fps, bitrateKbps: 18000, eligible: height < 2160,
                                          risky: false, reasons: []),
                            FfiProfileRung(position: 2, codec: .h264, width: width, height: height,
                                          fps: fps, bitrateKbps: 22000, eligible: height < 2160,
                                          risky: false, reasons: [])])
            }
        }
    }

    static func libraryState() -> FfiPlayerState {
        let account = FfiAccount(id: "preview-user", email: "preview@example.com", username: "previewer")
        return FfiPlayerState(
            revision: 1,
            authentication: .signedIn(account: account, expiry: .fresh),
            library: .ready(items: librarySceneApps(), loadedAtUnixMs: Int64(Date().timeIntervalSince1970 * 1000)),
            profiles: .ready(profiles: launchProfiles()),
            highlights: .unloaded,
            resumableSessions: [],
            session: nil,
            problem: nil,
            compatibilityWarning: nil,
            roundTripMs: nil
        )
    }

    /// 120 fps / 3 ms / 10.0 Mb/s / AV1, signal quality excellent — the brief's exact telemetry
    /// spread, worked backwards through the same formulas `SessionShelf` reads them with:
    /// `HudMetrics.derivedFps` is `1000 / presentIntervalMs.p50`, so `p50` is `1000 / 120`;
    /// `SignalQuality.bars` reads 4 (max/"excellent") for `health == .smooth` with no packet loss
    /// or freezes.
    static func playerState() -> FfiPlayerState {
        let apps = libraryApps()
        let runningAppId = libraryAppId(for: "Steam")

        let stream = FfiStreamDescription(
            width: 1920,
            height: 1080,
            fps: 120,
            bitrateKbps: 10000,
            codec: .av1,
            microphoneGranted: true,
            rungs: [],
            externalResizeSupported: nil,
            externalWidth: nil,
            externalHeight: nil,
            externalOwner: nil
        )

        let health = FfiStreamHealth(
            glassToGlassMs: nil,
            jitterTargetMs: nil,
            jitterHeldMs: nil,
            packetsLost: 0,
            nackCount: 0,
            decodeMs: nil,
            firstFrameMs: nil,
            firstFrameSource: nil,
            presentIntervalMs: FfiPercentiles(p50: 1000.0 / 120.0, p95: 1000.0 / 115.0, samples: 120),
            presentSigmaMs: nil,
            presentSource: nil,
            frameAgeP95Ms: nil,
            presentFps: 120,
            bitrateKbps: FfiPercentiles(p50: 10000, p95: 10200, samples: 120),
            staleDrops: 0,
            freezeCount: 0,
            cpuCopiesPerFrame: 0,
            audioQueueDepthP50Ms: nil,
            audioUnderruns: 0,
            audioStalledMs: nil,
            inputRttP50Ms: 3.0,
            inputRttSource: nil,
            health: .smooth,
            healthReason: nil,
            measured: true
        )

        let session = FfiActiveSession(
            id: "preview-session",
            appId: runningAppId,
            phase: .playing,
            serverState: nil,
            stateDetail: nil,
            stream: stream,
            reconnectAttempt: 0,
            nextAttemptAtMs: nil,
            microphone: false,
            streamHealth: health,
            backgroundMediaActive: false,
            audioOutput: nil,
            microphoneAvailable: true
        )

        let account = FfiAccount(id: "preview-user", email: "preview@example.com", username: "previewer")

        return FfiPlayerState(
            revision: 1,
            authentication: .signedIn(account: account, expiry: .fresh),
            library: .ready(items: apps, loadedAtUnixMs: Int64(Date().timeIntervalSince1970 * 1000)),
            profiles: .unloaded,
            highlights: .unloaded,
            resumableSessions: [],
            session: session,
            problem: nil,
            compatibilityWarning: nil,
            roundTripMs: nil
        )
    }
}
