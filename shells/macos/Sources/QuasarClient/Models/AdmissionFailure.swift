import QuasarCore
#if canImport(QuasarPlayerKit)
import QuasarPlayerKit
#endif

/// The one state-keyed presentation for admission failures (spec §3). Both triggers — a rejected
/// launch and a mid-session admission failure — arrive as the same `FfiPlayerProblem` from the
/// policy now, so there is one classification and one card instead of two divergent paths.
///
/// Pure and QuasarCore-only on purpose (no SwiftUI/Theme import): `SessionOverlays.swift`'s
/// `StatusOverlay.admission(_:)` is the only thing that turns this into pixels, and keeping this
/// type free of that dependency is what lets `SessionRungPresentation`'s self-test compile it
/// directly instead of pulling in the whole Theme layer.
enum AdmissionFailure: Equatable {
    /// `retryAfterSecs`: the server's own `Retry-After`, carried through so the card/rung can
    /// show a real "try again in Ns" hint instead of the player having to guess (PR #124 review).
    /// `refusal`: which `no_host_available`/`capacity_exhausted`/`host_not_ready` refusal it was,
    /// so the card can say "Steam is restarting" (ACC-129). `nil` from a core that did not say.
    case noHost(retryAfterSecs: UInt64?, refusal: FfiLaunchRefusalKind? = nil)
    /// `reason`: the policy's own message for this quota rejection (e.g. naming the limit), used
    /// verbatim when present instead of a generic sentence -- same "show the server's own reason"
    /// discipline `LaunchFailure` cards already use.
    case quotaExceeded(retryAfterSecs: UInt64?, reason: String)

    /// The policy's own classification. Anything else is not an admission failure and belongs in
    /// the problem banner instead.
    init?(problem: FfiPlayerProblem) {
        switch problem.kind {
        case .noHost:
            self = .noHost(retryAfterSecs: problem.retryAfterSecs, refusal: problem.launchRefusal)
        case .quotaExceeded:
            self = .quotaExceeded(retryAfterSecs: problem.retryAfterSecs, reason: problem.message)
        default:
            return nil
        }
    }

    var retryAfterSecs: UInt64? {
        switch self {
        case let .noHost(secs, _): return secs
        case let .quotaExceeded(secs, _): return secs
        }
    }

    var systemImage: String {
        switch self {
        case .noHost: return "server.rack"
        case .quotaExceeded: return "person.crop.circle.badge.exclamationmark"
        }
    }

    var title: String {
        switch self {
        case let .noHost(_, refusal): return refusal?.title ?? "No host available"
        case .quotaExceeded: return "Session limit reached"
        }
    }

    var detail: String {
        switch self {
        case let .noHost(_, refusal):
            return refusal?.detail
                ?? "No online host can serve this session right now. This is usually temporary."
        case let .quotaExceeded(_, reason):
            return reason.isEmpty
                ? "You are at your concurrent-session limit. End another session, then try again."
                : reason
        }
    }

    /// The static "try again in Ns" hint text for the *initial* value the problem carried --
    /// `nil` when the server sent no `Retry-After`. A live countdown from this value is a view
    /// concern (`RetryCountdownText` in SessionOverlays.swift); this type has no notion of
    /// elapsed time, only of what the server most recently said.
    var retryHint: String? {
        retryAfterSecs.map { "Try again in \($0)s" }
    }

    /// `no_host_available` is a retryable admission code (control-api.md), so it gets a Retry
    /// button. Quota is retryable only once one of the caller's own sessions ends; the proper
    /// "stop an existing session" link needs a core `GET /v1/sessions` method that does not exist
    /// yet (spec §2.1), so quota stays copy-only for now.
    var isRetryable: Bool {
        switch self {
        // `home_host_unavailable` takes an administrator, so a Retry button would be a lie
        // (ACC-129). Every other refusal, and an untyped one, may land differently next time.
        case let .noHost(_, refusal): return refusal != .homeHostUnavailable
        case .quotaExceeded: return false
        }
    }
}
