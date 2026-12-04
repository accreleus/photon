import Foundation
import QuasarCore
import QuasarPlayerKit

// The macOS half of `AppState` (ACC-71). The state type itself — `FfiPlayer` ownership, state
// observation, action dispatch, the phase-to-route mapping and the preview harness's fixture
// injection — lives in QuasarPlayerKit (`Models/AppState.swift`) and is shared with the iOS shell.
// What stays here is what only this shell has: its settings type, its capability probe, its
// admission-failure card model, and the window-close hook.

extension Settings: DeviceKeySource {}

extension AppState.Platform {
    /// The macOS shell: the login screen carries the add-server form (no onboarding route),
    /// profiles load from the detail sheet, and a chosen profile launches through `LaunchManual`
    /// against the decoder limits the media engine confirmed.
    static let macOS = AppState.Platform(
        measureCapabilities: { baseURL in await CapabilityProbe.measure(baseURL: baseURL) },
        routesToOnboarding: false,
        loadsProfilesWithLibrary: false,
        launchesManualProfiles: true
    )
}

extension AppState {
    /// `startsHeartbeat` exists only for `HudPreview` (see the shared type's designated init and
    /// `HudPreview`'s `main.swift`). Every other call site omits it.
    convenience init(
        settings: Settings,
        servers: ServerStore,
        restoreSavedSession: Bool = true,
        startsHeartbeat: Bool = true
    ) {
        self.init(
            settings: settings,
            servers: servers,
            platform: .macOS,
            restoreSavedSession: restoreSavedSession,
            startsHeartbeat: startsHeartbeat
        )
    }

    /// A launch-time admission rejection, keyed on the state rather than on where it came from
    /// (spec §3): the same card renders whether it arrived at launch or mid-session.
    var launchRejection: AdmissionFailure? {
        state.problem.flatMap { AdmissionFailure(problem: $0) }
    }

    /// Closing the main window while a session is live (#194) — the red close button / ⌘W, not
    /// Quit. The window closes either way (review: cancelling the close the user actually clicked
    /// and jumping to the library was surprising); this only has to get Stop dispatched. Unlike
    /// `stopLiveSessionForTermination`, the process keeps running afterwards — the app goes
    /// windowless, same as any other Mac app whose last window closes — so there is no exit racing
    /// a suspended `Task` the way quit has: this dispatches `.stop` through the ordinary async
    /// queue (`endSession()`, the same one every other in-app Stop uses) rather than
    /// `PlayerRuntime`'s bounded synchronous path, and does not wait on it. `endSession()` sets
    /// `sessionDismissed`, so reopening the window (Dock / ⌘N) shows the library rather than the
    /// ended session, which the policy keeps in `state.session`.
    func stopLiveSessionForWindowClose() {
        endSession()
    }
}
