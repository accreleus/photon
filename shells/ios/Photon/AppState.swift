import Foundation
import QuasarCore
import QuasarPlayerKit

// The iOS half of `AppState` (ACC-71). The state type itself — `FfiPlayer` ownership, state
// observation, action dispatch, the phase-to-route mapping and fixture injection — lives in
// QuasarPlayerKit (`Models/AppState.swift`) and is shared with the macOS shell. What stays here is
// genuinely device-native: the capability probe (UIKit display geometry), the admission-failure
// card model, and the lifecycle rules in `AppLifecycleObserver` below.

extension AppSettings: DeviceKeySource {}

extension AppState.Platform {
    /// The iOS shell: no server yet routes to onboarding; profiles load with the library because
    /// the "Eligible" chip is on the library; and a chosen profile launches through
    /// `Launch(profileId:)`, since there is no media engine to confirm decoder limits for
    /// `LaunchManual` yet.
    static let iOS = AppState.Platform(
        measureCapabilities: { baseURL in await CapabilityProbe.measure(baseURL: baseURL) },
        routesToOnboarding: true,
        loadsProfilesWithLibrary: true,
        launchesManualProfiles: false
    )
}

extension AppState {
    convenience init(settings: AppSettings, servers: ServerStore, restoreSavedSession: Bool = true) {
        self.init(
            settings: settings,
            servers: servers,
            platform: .iOS,
            restoreSavedSession: restoreSavedSession
        )
        loadAudioDevices()
    }

    /// A launch-time admission rejection, keyed on the state rather than on where it arrived from.
    var launchRejection: AdmissionFailure? {
        state.problem.flatMap { AdmissionFailure(problem: $0) }
    }
}

/// React to the lifecycle moments `AppDelegate` forwards. Each wants something different, and the
/// differences are the reason this is not one handler. The shell reports; `AppState` decides.
@MainActor
final class AppLifecycleObserver {
    private weak var app: AppState?
    private var observers: [NSObjectProtocol] = []

    init(app: AppState) {
        self.app = app
        observe(AppDelegate.willResignActive) { state in
            // Control Center, the app switcher, an incoming call: still foreground, still
            // streaming, but no longer receiving input. Release whatever the host believes is
            // held down — this, not backgrounding, is the common way a key gets stuck on the
            // remote desktop, because the app never goes to the background at all.
            state.focusLost()
        }
        observe(AppDelegate.didEnterBackground) { state in
            // The process is about to be suspended. A half-second poll of a server nobody is
            // watching is battery the phone will not get back, and the timer would not fire
            // reliably anyway.
            state.suspendHeartbeat()
        }
        observe(AppDelegate.willEnterForeground) { state in
            state.resumeHeartbeat()
        }
        observe(AppDelegate.protectedDataWillBecomeUnavailable) { state in
            // The device is locking; until unlock a Keychain read returns nothing, which would
            // otherwise look exactly like "not signed in". See the shared method.
            state.protectedDataWillBecomeUnavailable()
        }
        observe(AppDelegate.protectedDataDidBecomeAvailable) { state in
            state.protectedDataDidBecomeAvailable()
        }
        // Not routed through `observe`: that hands off to `Task { @MainActor in }`, which the
        // process can exit before ever getting a turn. This must run inline, synchronously,
        // within the notification callback (`MainActor.assumeIsolated` is sound here because
        // `queue: .main` guarantees the closure already runs on the main thread/actor even
        // though the compiler cannot see that for a block-based observer) — same pattern as the
        // macOS shell's quit hook.
        let terminationObserver = NotificationCenter.default.addObserver(
            forName: AppDelegate.willTerminate,
            object: nil,
            queue: .main
        ) { [weak app] _ in
            MainActor.assumeIsolated {
                app?.stopLiveSessionForTermination()
            }
        }
        observers.append(terminationObserver)
    }

    deinit {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    private func observe(_ name: Notification.Name, _ handler: @escaping (AppState) -> Void) {
        let observer = NotificationCenter.default.addObserver(
            forName: name,
            object: nil,
            queue: .main
        ) { [weak app] _ in
            Task { @MainActor in
                guard let app else { return }
                handler(app)
            }
        }
        observers.append(observer)
    }
}
