import QuasarCore

/// Pure decision for whether starting a fresh launch/reattach should drop the record of the
/// session that just ended, before dispatching (relaunch-after-stop, macOS: "launch, end the
/// session, launch again does nothing").
///
/// `AppState.state.session` is the policy's last-published record; nothing clears it back to
/// `nil` on its own once a session goes terminal (`sessionDismissed` only hides it, `dismissProblem`
/// only clears `state.problem`). That is normally harmless — the shell is home on `.library`, not
/// looking at it. But `AppState.route` reads `state.session != nil` (among other things) to decide
/// `.play` vs `.library`, and `AppState.launch()`/`reattach` flip `sessionDismissed` back to `false`
/// *before* the fresh dispatch resolves. In the gap between that flip and the policy publishing the
/// new session, `route` sees the *old* terminal record paired with the *new* `sessionDismissed`, and
/// routes to `.play` a render pass early -- remounting `PlayView`/`MetalLayerView` for a session that
/// does not exist yet. That remount consumes the one-shot `attach_metal_layer` signal the shell only
/// ever sends once per surface (`viewDidMoveToWindow` fires once), which the *real* fresh launch
/// then waits on forever (`awaiting_shell_surface`, #201) since no second surface hand-off is coming
/// -- explaining both symptoms verbatim: the second launch produces no policy-side progress at all,
/// and only quitting (which tears down and rebuilds the AppKit view from scratch) recovers.
///
/// No view code and no closures live here -- `AppState` reads the case and does the one thing it
/// implies, same "typed state in, distinct outcome out" discipline `WindowCloseDecision` (#194) and
/// `SessionRungPresentation` (NCR-11) already established.
public enum StaleSessionCleanup: Equatable {
    /// Nothing to drop: no session, or one still live enough that a fresh launch has no business
    /// discarding it out from under whatever is still rendering it.
    case keep
    /// The session is done; drop it from the published state before dispatching the fresh action.
    case clear

    /// - Parameter phase: `state.session?.phase`, or `nil` when there is no session at all.
    public static func decide(phase: FfiPlaybackPhase?) -> StaleSessionCleanup {
        guard let phase else { return .keep }
        switch phase {
        case .stopped, .failed, .rejected, .takenOver:
            // Mirrors `FfiPlaybackPhase.isTerminal`
            // (shells/apple-shared/Sources/QuasarPlayerKit/Models/PlayerRuntime.swift).
            return .clear
        default:
            // Deliberately not exhaustive: an unrecognized future phase is treated as still live,
            // the safe default (same reasoning `WindowCloseDecision.decide` uses) -- discarding a
            // session's record that might still be doing something is worse than leaving a stale
            // terminal one in place for one more render pass.
            return .keep
        }
    }
}
