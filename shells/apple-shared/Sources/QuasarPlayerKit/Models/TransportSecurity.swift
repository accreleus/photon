import Foundation

/// Structural transport validation shared by server setup, the HTTP client, and signaling setup.
/// Quasar is self-hosted, so HTTP/WS and HTTPS/WSS are both supported. TLS is preferred when the
/// operator has a trusted certificate, but a self-signed certificate is not treated as automatic
/// security improvement.
///
/// **HTTP policy (SH-01):** App Transport Security stays enabled — `Info.plist` carries no
/// `NSAllowsArbitraryLoads`. Plain HTTP is only ever attempted for a server that has an
/// explicit, persisted, per-server acknowledgement (`Keychain.SecurityPolicy.allowsInsecureHTTP` +
/// `insecureHTTPAcknowledgedAt`, set by a native alert in the add/edit-server flow) — see
/// `assertConnectionAllowed` below. There is no global bypass at any layer.
public enum TransportSecurity {
    public enum ValidationError: Error, LocalizedError, Equatable {
        case invalidServerURL
        case invalidSignalingURL
        case signalingURLContainsToken
        /// A plain-HTTP connection was attempted for a server that has not persisted the LAN
        /// HTTP acknowledgement (SH-01). This is an app-level policy gate, independent of
        /// whatever ATS itself would allow the OS to attempt — see `Keychain.SecurityPolicy.allowsInsecureHTTP`.
        case httpRequiresAcknowledgement

        public var errorDescription: String? {
            switch self {
            case .invalidServerURL:
                return "Enter a complete HTTP or HTTPS server address, including its host."
            case .invalidSignalingURL:
                return "The server returned an invalid signaling address."
            case .signalingURLContainsToken:
                return "The server returned signaling credentials inside a URL."
            case .httpRequiresAcknowledgement:
                return "This server uses an unencrypted connection (HTTP or WS). Acknowledge the LAN-only warning for this server before connecting."
            }
        }
    }

    public static func serverURL(_ rawValue: String) throws -> URL {
        let trimmed = rawValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var components = URLComponents(string: trimmed),
              let scheme = components.scheme?.lowercased(),
              components.host?.isEmpty == false,
              components.user == nil,
              components.password == nil,
              components.query == nil,
              components.fragment == nil,
              components.path.isEmpty || components.path == "/"
        else { throw ValidationError.invalidServerURL }

        guard scheme == "http" || scheme == "https" else {
            throw ValidationError.invalidServerURL
        }

        components.scheme = scheme
        components.path = ""
        guard let url = components.url else { throw ValidationError.invalidServerURL }
        return url
    }

    public static func signalingURL(_ rawValue: String) throws -> URL {
        guard let components = URLComponents(string: rawValue),
              let scheme = components.scheme?.lowercased(),
              components.host?.isEmpty == false,
              components.user == nil,
              components.password == nil,
              components.fragment == nil
        else { throw ValidationError.invalidSignalingURL }

        if components.queryItems?.contains(where: { $0.name.lowercased() == "token" }) == true {
            throw ValidationError.signalingURLContainsToken
        }

        guard scheme == "ws" || scheme == "wss" else {
            throw ValidationError.invalidSignalingURL
        }

        guard let url = components.url else { throw ValidationError.invalidSignalingURL }
        return url
    }

    /// Unencrypted schemes this gate covers: plain HTTP for the control plane, plain WS for
    /// signaling. Both are "this server sends my session in the clear" from the player's point
    /// of view, so one acknowledgement (`allowsInsecureHTTP`) covers both — the LAN warning is
    /// about the server's transport, not about which endpoint happens to be unencrypted.
    private static let insecureSchemes: Set<String> = ["http", "ws"]

    /// App-level HTTP/WS policy gate (SH-01, and its signaling follow-up from the PR #84 review):
    /// plain HTTP or plain WS to a server is refused unless that specific server has a persisted,
    /// player-acknowledged "LAN only, no encryption" warning. This is enforced by the app
    /// regardless of what App Transport Security itself would allow the OS to attempt — there is
    /// no server-agnostic bypass. Call before issuing any control-plane request or opening any
    /// signaling connection whose resolved scheme is unencrypted.
    ///
    /// Note: the core owns the signaling WebSocket/TLS connection, not this shell; this gate
    /// covers the Swift control-plane transport. The core applies the same per-server trust to
    /// signaling itself: `PlayerRuntime` hands it the pin and the LAN acknowledgement through
    /// `FfiTrustPolicy` (#102), it refuses `ws://` without that acknowledgement, and a `wss://`
    /// connection is verified against the pinned certificate by `crate::tls_pin::client_config`
    /// (`core/src/tls_pin.rs`). WSS pinning is in place, not a follow-up.
    public static func assertConnectionAllowed(url: URL, allowsInsecureHTTP: Bool) throws {
        guard let scheme = url.scheme?.lowercased(), insecureSchemes.contains(scheme) else { return }
        guard allowsInsecureHTTP else { throw ValidationError.httpRequiresAcknowledgement }
    }

    // --- plain HTTP -> HTTPS (ACC-131) --------------------------------------------------------

    /// The HTTPS address to suggest for a plain-HTTP server address, or `nil` when `rawValue` is
    /// not a valid `http://` base address.
    ///
    /// A suggestion the person edits, never an address Photon connects to on its own. The host is
    /// kept. A Quasar control plane serves HTTPS on its own port, conventionally the HTTP port
    /// with `080` swapped for `443` (`8080` -> `8443`, `18080` -> `18443`), so a port ending in
    /// `080` gets that swap; any other port is kept as typed and no port stays no port.
    public static func suggestedHTTPSAddress(for rawValue: String) -> String? {
        guard let url = try? serverURL(rawValue),
              url.scheme == "http",
              var components = URLComponents(url: url, resolvingAgainstBaseURL: false)
        else { return nil }
        components.scheme = "https"
        if let port = components.port {
            let digits = String(port)
            if digits.hasSuffix("080"), let swapped = Int(digits.dropLast(3) + "443") {
                components.port = swapped
            }
        }
        return components.url?.absoluteString
    }

    /// Body of the LAN-only acknowledgement alert (SH-01, ADR 0003), shared so the macOS and iOS
    /// alerts cannot drift. Says what the acknowledgement actually exposes since ACC-128: the
    /// session token, not the password.
    public static let lanAcknowledgementMessage = """
    This server address uses plain HTTP, so nothing sent to or from it is encrypted. Your \
    session token, which keeps you signed in, is visible to anyone else on that network, and \
    they could use it to act as you on this server until you sign out. Photon never sends your \
    password over HTTP; signing in needs the server's HTTPS address.

    Only continue if this server is on a network you trust, such as your own home network. \
    This choice is remembered for this server only.
    """

    /// Shown on the login screen of a server whose address is plain HTTP (ACC-131).
    public static let httpsRequiredForSignInMessage =
        "This server's address uses plain HTTP. Photon sends your password only over HTTPS. " +
        "Switch to the server's HTTPS address, then check its certificate fingerprint before " +
        "trusting it."

    /// Whether the control-plane transport may follow a redirect from `originalURL` to
    /// `destinationURL`.
    ///
    /// The same rule as the core's `server_url::is_allowed_redirect` (ACC-131): same origin and
    /// `https` only. Both URLs must be `https://`, with the same host (case-insensitive) and the
    /// same effective port (443 when none is written). A downgrade, another host or port, and any
    /// redirect off a plain-HTTP original are refused. A `307`/`308` replays the request body, so
    /// following one elsewhere could resend what the core approved for the original address only.
    public static func isAllowedRedirect(
        from originalURL: URL?,
        to destinationURL: URL?
    ) -> Bool {
        guard let originalURL, let destinationURL,
              let original = URLComponents(url: originalURL, resolvingAgainstBaseURL: false),
              let destination = URLComponents(url: destinationURL, resolvingAgainstBaseURL: false),
              original.scheme?.lowercased() == "https",
              destination.scheme?.lowercased() == "https",
              let originalHost = original.host?.lowercased(), !originalHost.isEmpty,
              originalHost == destination.host?.lowercased()
        else { return false }
        return (original.port ?? 443) == (destination.port ?? 443)
    }
}
