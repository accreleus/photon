import QuasarCore

/// Pure decision for what closing the main window (the red close button / ⌘W — not Quit) should
/// do (#194): closing on top of a live session must stop it, matching the web client's tab-close
/// behavior — checked the web client for a `beforeunload`/confirmation on session teardown and
/// found neither, so this stays silent too: no "End session?" prompt, and no cancelling the close
/// the user actually asked for either (review: cancelling it and jumping to the library was
/// surprising -- the user clicked close, so the window should close). The app stays running
/// windowless afterwards, like any other Mac app whose last window closes; reopening it (Dock /
/// ⌘N) shows the library, since the session is stopped by the time anyone sees it again.
///
/// No view code and no closures live here — `PhotonMainWindowDelegate` reads the case and does
/// the one thing each implies, same "typed state in, distinct outcome out" discipline
/// `SessionRungPresentation` (NCR-11) and `SignInOutcome` (NCR-09) already established.
enum WindowCloseDecision: Equatable {
    /// Let AppKit close the window with nothing else to do: there is no session to stop.
    case allowClose
    /// Dispatch Stop for the live session, then let AppKit close the window exactly as it asked.
    case stopSessionThenClose

    /// - Parameter phase: `session.phase`, or `nil` when there is no session at all
    ///   (`AppState.state.session == nil`) — the same "nothing to stop" case as a terminal phase.
    static func decide(phase: FfiPlaybackPhase?) -> WindowCloseDecision {
        guard let phase else { return .allowClose }
        switch phase {
        case .stopped, .failed, .rejected, .takenOver:
            // Mirrors `FfiPlaybackPhase.isTerminal`
            // (shells/apple-shared/Sources/QuasarPlayerKit/Models/PlayerRuntime.swift): a session
            // already in one of these phases holds no server-side reservation left to release.
            return .allowClose
        default:
            // Deliberately not an exhaustive phase-by-phase switch like `SessionRungPresentation`:
            // the safe default for a phase this doesn't recognize (e.g. one added later) is to
            // treat it as still live and stop it, not to silently close the window on top of
            // whatever the server still thinks is running.
            return .stopSessionThenClose
        }
    }
}
