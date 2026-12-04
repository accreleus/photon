/// How the session now on screen came to exist. Decides what cancelling the pre-frame loader may
/// do (ACC-143 review).
public enum SessionAttemptKind: Equatable {
    /// This client created the session (`launch`, `retryLaunch`): abandoning it must release the
    /// server-side reservation, so cancel also queues a `.stop`.
    case freshLaunch
    /// This client is attaching to a session that already exists (`reattach`, the takeover card):
    /// it may be a game the user asked to resume, or another client's. Cancel only leaves; the
    /// session keeps running and stays resumable. Also the conservative default for any attempt
    /// the shell did not start itself.
    case reattach
}

/// What `AppState.cancelLaunch()` dispatches for an attempt of a given kind. Pure so the decision
/// is pinned by a self-test (`scripts/check/swift-tests.sh apple-shared-launch-cancel-plan`).
public struct LaunchCancelPlan: Equatable {
    /// Trip the policy's cancel token (works while the launch call is blocked).
    public let cancelToken: Bool
    /// Queue a `.stop` behind it, tearing the session down server-side.
    public let queueStop: Bool

    public static func plan(for kind: SessionAttemptKind) -> LaunchCancelPlan {
        switch kind {
        case .freshLaunch: return LaunchCancelPlan(cancelToken: true, queueStop: true)
        case .reattach: return LaunchCancelPlan(cancelToken: true, queueStop: false)
        }
    }
}
