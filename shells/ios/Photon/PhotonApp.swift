import QuasarPlayerKit
import SwiftUI
import UIKit

/// Photon for iPhone and iPad.
///
/// SwiftUI owns navigation; UIKit owns lifecycle and (later) input — the split the architecture
/// reset asks for on Apple platforms. The lifecycle half is real work even in this scaffold: on
/// iOS the system suspends the process behind the player's back, and a streaming session that is
/// not told about that keeps a server-side session alive for a phone that is in someone's pocket.
/// `AppDelegate` is where those notifications land.
@main
struct PhotonApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var settings = AppSettings()
    @StateObject private var servers = ServerStore()
    @StateObject private var app: AppState
    /// The lifecycle notifications `AppDelegate` republishes, routed into `app`. Lives as long as
    /// the app does.
    private let lifecycle: AppLifecycleObserver

    init() {
        let settings = AppSettings()
        let servers = ServerStore()
        let app = AppState(settings: settings, servers: servers)
        _settings = StateObject(wrappedValue: settings)
        _servers = StateObject(wrappedValue: servers)
        _app = StateObject(wrappedValue: app)
        lifecycle = AppLifecycleObserver(app: app)
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(app)
                .environmentObject(servers)
                .environmentObject(settings)
                // Every player-facing surface in Quasar is dark-locked (see QuasarTheme's
                // "Dark-first" note), so the shell does not follow the system appearance.
                .preferredColorScheme(.dark)
                .tint(QuasarTheme.Accent.base)
        }
    }
}

/// The UIKit half: process lifecycle.
///
/// It deliberately holds no state of its own. iOS delivers these as app-wide events and SwiftUI's
/// `scenePhase` is per-scene, so they are republished here and `AppState` decides what each one
/// means — the shell reports, the policy decides.
///
/// The three are genuinely different moments, which is why all three are forwarded rather than
/// collapsed into "the app went away":
///
///   * **resign active** — Control Center, the app switcher, an incoming call. The app is still
///     foreground and still streaming, but it no longer receives input. Losing this one is how a
///     key stays held on the remote desktop while the user swipes down for the flashlight.
///   * **enter background** — the process is about to be suspended. Timers stop firing whether or
///     not anyone cancels them, so a half-second heartbeat is pure battery until it does.
///   * **enter foreground** — the moment work may resume. It arrives before `didBecomeActive`,
///     so the session state is refreshed while the app animates back in rather than after.
///
/// It also forwards the two protected-data notifications, which have no macOS equivalent at all.
/// Every Keychain item Photon writes is `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, so while
/// the device is locked a token read returns nothing — and "nothing" is indistinguishable from
/// "this user has never signed in". Without these, a locked phone looks like a signed-out one.
final class AppDelegate: NSObject, UIApplicationDelegate {
    /// The app lost input focus but is still foreground (Control Center, app switcher, a call).
    static let willResignActive = Notification.Name("com.quasar.photon.ios.willResignActive")
    /// The app left the foreground and is about to be suspended.
    static let didEnterBackground = Notification.Name("com.quasar.photon.ios.didEnterBackground")
    /// The app is returning to the foreground.
    static let willEnterForeground = Notification.Name("com.quasar.photon.ios.willEnterForeground")
    /// The device is locking: Keychain items become unreadable until it is unlocked.
    static let protectedDataWillBecomeUnavailable =
        Notification.Name("com.quasar.photon.ios.protectedDataWillBecomeUnavailable")
    /// The device was unlocked and the Keychain can be read again.
    static let protectedDataDidBecomeAvailable =
        Notification.Name("com.quasar.photon.ios.protectedDataDidBecomeAvailable")
    /// The process is about to exit. iOS delivers this far less reliably than macOS does — a
    /// background-suspended app is usually just killed, with no callback at all — but on the
    /// paths where it does fire (an explicit quit from the app switcher on older iOS, a
    /// foreground force-quit), a live session must still be released rather than left for the
    /// server's own reaper (CONNECT-SPEC step 11).
    static let willTerminate = Notification.Name("com.quasar.photon.ios.willTerminate")

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        let forwards: [(Notification.Name, Notification.Name)] = [
            (UIApplication.willResignActiveNotification, AppDelegate.willResignActive),
            (UIApplication.didEnterBackgroundNotification, AppDelegate.didEnterBackground),
            (UIApplication.willEnterForegroundNotification, AppDelegate.willEnterForeground),
            (
                UIApplication.protectedDataWillBecomeUnavailableNotification,
                AppDelegate.protectedDataWillBecomeUnavailable
            ),
            (
                UIApplication.protectedDataDidBecomeAvailableNotification,
                AppDelegate.protectedDataDidBecomeAvailable
            ),
        ]
        for (system, republished) in forwards {
            NotificationCenter.default.addObserver(
                forName: system,
                object: nil,
                queue: .main
            ) { _ in
                NotificationCenter.default.post(name: republished, object: nil)
            }
        }
        return true
    }

    /// Posted synchronously, not through the `forwards` table above: those relay through
    /// `AppLifecycleObserver.observe`, which hands the handler to `Task { @MainActor in }` and returns
    /// immediately — fine for a lifecycle change the app is still around to react to, fatal here,
    /// since the process can exit before that task ever gets a turn. `AppLifecycleObserver`
    /// observes `willTerminate` directly instead, the same way the macOS shell's quit hook does.
    func applicationWillTerminate(_ application: UIApplication) {
        NotificationCenter.default.post(name: AppDelegate.willTerminate, object: nil)
    }
}
