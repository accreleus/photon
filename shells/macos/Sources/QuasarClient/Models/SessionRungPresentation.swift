import QuasarCore

/// Pure mapping from the policy's playback phase (+ problem) to what `PlayView` should show over
/// the stream (NCR-11 criterion 2). No view code and no closures live here — `PlayView` reads the
/// case and wires whatever action each one implies, so this stays a plain, self-testable function
/// of state, the same "typed state in, distinct outcome out" discipline `SignInOutcome` (NCR-09)
/// already established for sign-in.
enum SessionRungPresentation: Equatable {
    /// A pre-frame launch-ladder rung, rendered as the signature orb loader. `showCancel` (ACC-143: the loader no longer draws a
    /// Cancel button; the field now tells `HudPowerAction` that the HUD power button cancels the launch) is true
    /// for every rung except the terminal ones (`FfiPlaybackPhase` has no terminal case that maps
    /// here — terminal phases produce `.blocking`/`.admission`/`.launchFailure` instead — so this
    /// is unconditionally `true` today, but stays a field rather than a constant `true` in the
    /// view so the mapping documents *why* each rung gets Cancel, not just that it does).
    /// `retryAfterSecs`: the server's `Retry-After`, when the Queued rung is waiting on one (PR
    /// #124 review: "the Queued rung shows the hint when present") -- `nil` on every other rung
    /// today; nothing else in the ladder has anywhere to source one from.
    case loader(stage: LaunchLadderStage, showCancel: Bool, retryAfterSecs: UInt64? = nil)
    /// The aperture-to-stream handoff frame: `.playing`, first frame not yet faded in.
    case aperture
    /// Nothing to show over the video: `.playing`, aperture already dismissed.
    case hidden
    /// A non-blocking banner over the last decoded frame (mid-session recovery: reconnecting,
    /// reattaching, failover, swapping). Unchanged from before NCR-11 — kept as its own case so
    /// the mapping is still total over `FfiPlaybackPhase`.
    /// `attempt`/`retryAfterSecs`: the reattach-backoff progress (NCR-12 item 3), read from
    /// `ActiveSession::reconnect_attempt`/`next_attempt_at_ms` -- `nil`/`0` outside recovery
    /// (swapping has no backoff schedule, so it never carries either).
    case transient(systemImage: String, title: String, detail: String, attempt: UInt8 = 0, retryAfterSecs: UInt64? = nil)
    /// A blocking card with no useful frame behind it (host lost, taken over, stopping, stopped,
    /// or an untyped failure with no `launchFailure`/admission classification).
    /// `attempt`/`retryAfterSecs`: same reattach-backoff progress as `.transient`, for the
    /// blocking phases (host lost) that still have a live recovery schedule behind them.
    case blocking(
        systemImage: String, title: String, detail: String, showSpinner: Bool, showReturn: Bool,
        attempt: UInt8 = 0, retryAfterSecs: UInt64? = nil
    )
    /// The server's admission rejection (no host / quota), via the existing `AdmissionFailure`
    /// classification -- unchanged, just folded into this one mapping.
    case admission(AdmissionFailure)
    /// A typed launch failure attributed to a specific rung (NCR-11 criterion 2's actual ask):
    /// `stage` names *what* stalled instead of a generic timeout, and `action` is the one
    /// stage-appropriate thing to do about it.
    case launchFailure(stage: FfiLaunchStage, detail: String, action: LaunchFailureAction)
    /// A launch was refused because another client already holds this home's session (409
    /// `home_in_use`, NCR-12 item 2): blocking, with Take over (`reattachTo(sessionId)`) or
    /// Cancel -- distinct from `.takenOver` above, which is *this* client losing a session it
    /// held, not being refused a new one.
    case sessionInUse(sessionId: String?)

    enum LaunchFailureAction: Equatable {
        /// Admission/Signaling/Presentation: the same launch is worth trying again as-is.
        case retry
        /// Decode: this profile's codec/resolution didn't come up: change what was asked for
        /// rather than repeat it.
        case chooseAnotherProfile
        /// Engine: no usable media engine on this build/device -- nothing to retry locally.
        case report
    }

    /// - Parameters:
    ///   - phase: `session.phase`, or `.stopped` when there is no session (`PlayView`'s own
    ///     fallback for a nil `session`).
    ///   - problem: the current `FfiPlayerProblem?`, read for `launchFailure`/admission
    ///     classification only on the phases where the policy actually attaches one
    ///     (`.rejected`/`.failed`) -- reading it elsewhere would risk rendering a *stale* problem
    ///     left over from an earlier phase transition against the current one.
    ///   - apertureVisible: `PlayView`'s own aperture-dismiss timer state for `.playing`.
    static func from(
        phase: FfiPlaybackPhase, problem: FfiPlayerProblem?, apertureVisible: Bool,
        reconnectAttempt: UInt8 = 0, nextAttemptAtMs: UInt64? = nil, nowMonotonicMs: UInt64 = 0
    ) -> SessionRungPresentation {
        // Seconds until the scheduled reattach, when the policy has published a deadline in the
        // future -- `nil` once it has passed (the attempt is imminent/in flight) or when there is
        // no schedule at all, so the transient/blocking cases below only show a countdown while
        // one is actually meaningful.
        let retryAfterSecs: UInt64? = nextAttemptAtMs.flatMap { deadline in
            deadline > nowMonotonicMs ? (deadline - nowMonotonicMs) / 1000 : nil
        }
        switch phase {
        case .launching, .queued:
            return .loader(stage: .queued, showCancel: true, retryAfterSecs: problem?.retryAfterSecs)
        case .assigned:
            return .loader(stage: .assigned, showCancel: true)
        case .starting, .connecting:
            return .loader(stage: .starting, showCancel: true)
        case .signaling:
            return .loader(stage: .signaling, showCancel: true)
        case .waitingForFirstFrame:
            return .loader(stage: .waitingForFirstFrame, showCancel: true)
        case .playing:
            return apertureVisible ? .aperture : .hidden
        case .reconnecting:
            return .transient(
                systemImage: "wifi.exclamationmark", title: "Reconnecting…",
                detail: "Recovering the connection.",
                attempt: reconnectAttempt, retryAfterSecs: retryAfterSecs
            )
        case .reattaching:
            return .transient(
                systemImage: "arrow.clockwise", title: "Reconnecting…",
                detail: "Re-establishing the stream for this session.",
                attempt: reconnectAttempt, retryAfterSecs: retryAfterSecs
            )
        case .failover:
            return .transient(
                systemImage: "arrow.triangle.2.circlepath", title: "Moving to a new host…",
                detail: "Failover in progress.",
                attempt: reconnectAttempt, retryAfterSecs: retryAfterSecs
            )
        case .swapping:
            // NCR-12 item 4: swap is shown inline in the SessionShelf's Games tab, not as an
            // overlay over the stream -- the old stream keeps rendering, so nothing here should
            // obscure it.
            return .hidden
        case .hostLost:
            return .blocking(
                systemImage: "bolt.horizontal.circle", title: "Host lost",
                detail: "The host went away. Recovery is in progress; relaunch if it does not return.",
                showSpinner: true, showReturn: true,
                attempt: reconnectAttempt, retryAfterSecs: retryAfterSecs
            )
        case .takenOver:
            return .blocking(
                systemImage: "rectangle.on.rectangle.slash", title: "Session opened elsewhere",
                detail: "Another Photon client took over this session.",
                showSpinner: false, showReturn: true
            )
        case .stopping:
            return .blocking(
                systemImage: "stop.circle", title: "Ending session…", detail: "Releasing the host.",
                showSpinner: true, showReturn: false
            )
        case .stopped:
            return .blocking(
                systemImage: "checkmark.circle", title: "Session ended",
                detail: "The session has stopped.", showSpinner: false, showReturn: true
            )
        case .rejected, .failed:
            if let problem, problem.kind == .sessionInUse {
                return .sessionInUse(sessionId: problem.sessionId)
            }
            if let launchFailure = problem?.launchFailure {
                return .launchFailure(
                    stage: launchFailure.stage,
                    detail: launchFailure.detail,
                    action: Self.action(for: launchFailure.stage)
                )
            }
            if let problem, let admission = AdmissionFailure(problem: problem) {
                return .admission(admission)
            }
            let fallbackTitle = phase == .rejected ? "Session refused" : "Session failed"
            let fallbackImage = phase == .rejected ? "nosign" : "xmark.octagon"
            let fallbackDetail = problem?.message
                ?? (phase == .rejected
                    ? "The server declined this session." : "Something went wrong with this session.")
            return .blocking(
                systemImage: fallbackImage, title: fallbackTitle, detail: fallbackDetail,
                showSpinner: false, showReturn: true
            )
        }
    }

    /// Which one action a typed launch failure at `stage` gets (NCR-11: "retry / choose another
    /// profile / report").
    private static func action(for stage: FfiLaunchStage) -> LaunchFailureAction {
        switch stage {
        case .admission, .signaling, .presentation:
            return .retry
        case .decode:
            return .chooseAnotherProfile
        case .engine:
            return .report
        }
    }
}
