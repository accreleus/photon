import QuasarCore

/// How a shell shows the policy's sticky problem: as an informational notice or as an error card
/// (ACC-129).
///
/// Keyed on `FfiProblemKind`, never on message text. Only `sessionEnded` is a notice today: the
/// server ended the session for a reason the user must be told (a revoked entitlement), and
/// nothing failed.
///
/// Pure and QuasarCore-only, so the self-test and each shell's own self-tests can compile it
/// directly.
public enum ProblemTone: Equatable {
    case notice
    case error

    public init(problem: FfiPlayerProblem) {
        switch problem.kind {
        case .sessionEnded: self = .notice
        default: self = .error
        }
    }
}

/// What a shell does when the server ends the session it is showing (ACC-129).
public enum SessionEndPresentation {
    /// Whether this snapshot is the one where the server's end reason first appears, which is
    /// when the shell leaves the play screen for the library. Both reasons do: `gameExited`
    /// silently (the core raises no problem for it), `entitlementRevoked` with the core's
    /// `sessionEnded` notice in the library's banner.
    ///
    /// Edge-triggered rather than "the reason is set": the core keeps the reason until the next
    /// launch clears it, and a level check would send a later launch back to the library.
    public static func returnsToLibrary(from old: FfiPlayerState, to new: FfiPlayerState) -> Bool {
        old.sessionEndReason == nil && new.sessionEndReason != nil
    }
}

/// The typed words for a refused launch (ACC-129), so a card says "Steam is restarting" instead
/// of a generic "No host available".
public extension FfiLaunchRefusalKind {
    var title: String {
        switch self {
        case .sessionQuotaExceeded: return "Session limit reached"
        case .noHostAvailable: return "No host available"
        case .capacityExhausted: return "All hosts are busy"
        case .steamRestarting: return "Steam is restarting"
        case .hostNotReady: return "Host is not ready"
        case .compatToolMissing: return "Compatibility tool missing"
        case .homeHostUnavailable: return "Your home host is offline"
        case .homeInUse: return "Your home is in use"
        case .previousSessionClosing: return "Previous session is closing"
        }
    }

    var detail: String {
        switch self {
        case .sessionQuotaExceeded:
            return "You are at your concurrent-session limit. End another session, then try again."
        case .noHostAvailable:
            return "No online host can serve this session right now. This is usually temporary."
        case .capacityExhausted:
            return "A matching host is online but full right now. Try again shortly."
        case .steamRestarting:
            return "Your previous session is still releasing Steam. Try again in a moment."
        case .hostNotReady:
            return "The host is online but not ready to stream yet. Try again shortly."
        case .compatToolMissing:
            return "No online host has the compatibility tool this game needs yet."
        case .homeHostUnavailable:
            return "The host that holds your home is offline. An administrator has to bring it back."
        case .homeInUse:
            return "Another session is using your home. End it, then try again."
        case .previousSessionClosing:
            return "Your previous session is still closing. Try again in a moment."
        }
    }
}
