#if canImport(QuasarPlayerKit)
import QuasarPlayerKit
#endif

/// ACC-143: what the session HUD's power button does right now.
///
/// The pre-frame launch loader used to carry its own Cancel next to the HUD's power button: two
/// controls for one intent. The owner's decision is one control to leave during launch, so the
/// loader's Cancel is gone and the power button takes over its job while the loader is showing.
///
/// A launch can be blocked inside a control-plane call, holding the dispatch queue. A queued
/// `.stop` (what `endSession()` performs) would wait behind that call, so during the loader the
/// button takes `AppState.cancelLaunch()` instead, which reaches the policy's cancel token
/// directly and then queues the stop that tears the session down once the launch call returns.
///
/// Keyed on `SessionRungPresentation` rather than a second ad-hoc phase check, so the button and
/// the loader can never disagree about whether a launch is still being waited on. Dependency-free
/// of SwiftUI so it compiles in a bare `swiftc` self-test
/// (`scripts/check/swift-tests.sh macos-hud-power-action`).
enum HudPowerAction: Equatable {
    /// The loader is showing for a fresh launch: abandon it and release the server session.
    case cancelLaunch
    /// The loader is showing for a reattach/takeover: leave without ending the session, which keeps
    /// running on the host and stays resumable (`AppState.cancelLaunch` queues no stop for it).
    case leaveResuming
    /// Any other rung: end the session through the ordinary queued stop, as before.
    case endSession

    static func resolve(rung: SessionRungPresentation, attempt: SessionAttemptKind) -> HudPowerAction {
        switch rung {
        case .loader(_, let cancellable, _):
            guard cancellable else { return .endSession }
            return attempt == .freshLaunch ? .cancelLaunch : .leaveResuming
        case .aperture, .hidden, .transient, .blocking, .admission, .launchFailure, .sessionInUse:
            return .endSession
        }
    }

    /// Tooltip and VoiceOver label.
    var label: String {
        switch self {
        case .cancelLaunch: return "Cancel launch"
        case .leaveResuming: return "Stop resuming"
        case .endSession: return "End session"
        }
    }

    var hint: String {
        switch self {
        case .cancelLaunch:
            return "Stops waiting for this session to start. Press Command Period, or click here."
        case .leaveResuming:
            return "Returns to the library. The session keeps running and can be resumed. Press Command Period, or click here."
        case .endSession:
            return "Ends the running session. Press Command Period, or click here."
        }
    }
}
