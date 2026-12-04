import QuasarCore

/// The distinct native treatments a sign-in attempt can end in (NCR-09 acceptance criterion 5).
///
/// Mapped from **typed** state — `ControlTransport.Failure?` (a pre-response transport failure
/// the policy never got far enough to classify: no TCP/TLS handshake, an untrusted certificate, a
/// LAN-HTTP connection the player has not yet acknowledged) and `FfiPlayerProblem?` (the policy's
/// own post-response classification, including `Compatibility` with the server's advisory
/// versions) — never by matching substrings out of an error message. A shell that strings-matched
/// "certificate" out of a message would silently stop working the day that message's wording
/// changed; this cannot, because it never looks at the wording at all.
public enum SignInOutcome: Equatable {
    /// The server's TLS certificate is not trusted by the system and the player has not pinned
    /// one for this server (SH-06). Offer the same certificate-review sheet `AddServerView` uses.
    case certificateUntrusted
    /// The URL is plain HTTP and the player has not acknowledged the LAN-only warning for it yet
    /// (SH-01). Acknowledging would not help a sign-in: credentials go only over HTTPS (ACC-128),
    /// so the login screen treats this like `httpsRequired` and points at the HTTPS address and
    /// the certificate pin (ACC-131).
    case insecureHTTPNotAcknowledged
    /// No TCP/TLS connection could be made at all (host down, wrong port, no route).
    case unreachable(message: String)
    /// The URL itself does not parse as a server address.
    case invalidURL(message: String)
    /// The server answered but rejected the credentials.
    case authenticationFailed(message: String)
    /// The server's 426 (or an equivalent minimum-version check on a successful login) named a
    /// client floor this build is under — story 8. Both versions ride as their own fields so the
    /// blocking card can show them without re-parsing `message`.
    case incompatibleVersion(minClientVersion: String?, latestClientVersion: String?, message: String)
    /// The core refused to send the credentials because the server address is not `https://`
    /// (`FfiProblemKind.httpsRequired`, amendment 50 / ACC-128): nothing left the device. The
    /// answer is the server's HTTPS address plus its pinned certificate, not a retry (ACC-131).
    case httpsRequired(message: String)
    /// Any other policy-classified problem (no host, quota, session-in-use, generic control
    /// failure) reached during a sign-in attempt. Rendered as a plain message; these already have
    /// their own dedicated cards elsewhere in the app (`AdmissionFailure`) when they arise outside
    /// sign-in, so sign-in only needs the fallback text.
    case other(message: String, retryable: Bool)

    /// - Parameters:
    ///   - transportFailure: `PlayerRuntime.lastTransportFailure` right after a failed `signIn`
    ///     dispatch — set only when the attempt never reached a classifiable HTTP response.
    ///   - problem: the resulting snapshot's `problem`, when the attempt did reach the policy.
    /// - Returns: `nil` when there is nothing to report (no failure happened).
    public static func from(transportFailure: ControlTransport.Failure?, problem: FfiPlayerProblem?) -> SignInOutcome? {
        // A `Compatibility` problem is authoritative regardless of whether a transport failure is
        // also set — the policy only produces this once a response was actually classified.
        if let problem, problem.kind == .compatibility {
            return .incompatibleVersion(
                minClientVersion: problem.minClientVersion,
                latestClientVersion: problem.latestClientVersion,
                message: problem.message
            )
        }
        if let transportFailure {
            switch transportFailure {
            case .certificate:
                return .certificateUntrusted
            case .insecureNotAcknowledged:
                return .insecureHTTPNotAcknowledged
            case let .unreachable(message):
                return .unreachable(message: message)
            case let .invalidURL(message):
                return .invalidURL(message: message)
            }
        }
        guard let problem else { return nil }
        if problem.kind == .authentication {
            return .authenticationFailed(message: problem.message)
        }
        if problem.kind == .httpsRequired {
            return .httpsRequired(message: problem.message)
        }
        return .other(message: problem.message, retryable: problem.retryable)
    }
}
