import Foundation

/// The transport-level policy the shell still owns after the control plane moved into Rust
/// (SH-03/SH-04): resolving a core-built path against the server's base URL, and refusing to send
/// it in the clear unless this specific server carries the player's LAN acknowledgement (SH-01).
///
/// Deliberately Foundation-only and free of `QuasarCore`: the decisions here are the security gate,
/// and the gate is worth testing without a Rust link (see `Tests/TransportSecurityTests.swift`).
/// `PlayerTransport` is the thin `FfiHttpTransport` conformance built on top of it.
public enum ControlTransport {
    public enum Failure: Error, LocalizedError, Equatable {
        /// The server's base URL is unusable, or the core handed over a path that does not resolve
        /// against it.
        case invalidURL(String)
        /// Plain HTTP/WS to a server with no persisted acknowledgement (SH-01).
        case insecureNotAcknowledged
        /// The request never produced an HTTP response — DNS, connect, or timeout.
        case unreachable(String)
        /// The server's certificate could not be verified. Kept distinct from `unreachable`
        /// because it is the one transport failure with an answer: the add-server flow offers to
        /// review and pin the presented chain (SH-06).
        case certificate

        public var errorDescription: String? {
            switch self {
            case let .invalidURL(message): return message
            case .insecureNotAcknowledged:
                return TransportSecurity.ValidationError.httpRequiresAcknowledgement
                    .localizedDescription
            case let .unreachable(message): return message
            case .certificate:
                return "The server certificate could not be verified. Check the server and certificate settings."
            }
        }
    }

    /// Resolve one core-built path (`/v1/…`) against `baseURL` and apply the HTTP acknowledgement
    /// gate. Throws rather than returning an optional so a refusal carries the reason the player
    /// needs to see.
    ///
    /// The gate runs on **every** request, not only at add-server time: a server whose URL is
    /// edited to `http://` later must be refused just as firmly as one added that way.
    public static func resolve(baseURL: String, path: String, allowsInsecureHTTP: Bool) throws -> URL {
        let base: URL
        do {
            base = try TransportSecurity.serverURL(baseURL)
        } catch let error as TransportSecurity.ValidationError {
            throw Failure.invalidURL(error.localizedDescription)
        }
        guard path.hasPrefix("/"), let url = URL(string: path, relativeTo: base)?.absoluteURL else {
            throw Failure.invalidURL("The client built an unusable request path.")
        }
        // A relative path can only ever resolve on-origin, but resolving is not the same as
        // checking: assert the host survived rather than assuming it did.
        guard url.host == base.host, url.port == base.port, url.scheme == base.scheme else {
            throw Failure.invalidURL("The client built a request for a different server.")
        }
        do {
            try TransportSecurity.assertConnectionAllowed(
                url: url,
                allowsInsecureHTTP: allowsInsecureHTTP
            )
        } catch {
            throw Failure.insecureNotAcknowledged
        }
        return url
    }

    /// Build the `URLRequest` for one core-built request. Every header, the method, and the body
    /// come from the core verbatim — the shell adds transport settings and nothing else, because a
    /// shell that adds headers of its own is a second control-plane client.
    public static func request(
        url: URL,
        method: String,
        headers: [(name: String, value: String)],
        bodyJSON: String?
    ) -> URLRequest {
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = requestTimeout
        for header in headers {
            request.setValue(header.value, forHTTPHeaderField: header.name)
        }
        if let bodyJSON {
            request.httpBody = Data(bodyJSON.utf8)
            if request.value(forHTTPHeaderField: "Content-Type") == nil {
                request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
        }
        return request
    }

    /// A transport failure the player renders. Deliberately code-only: the URL and any body are
    /// left out so a credential in a query or payload cannot reach a log through this path.
    public static func describe(_ error: Error) -> Failure {
        guard let urlError = error as? URLError else {
            return .unreachable("The network request failed.")
        }
        switch urlError.code {
        case .timedOut:
            return .unreachable("The server took too long to respond.")
        case .serverCertificateHasBadDate,
             .serverCertificateUntrusted,
             .serverCertificateHasUnknownRoot,
             .serverCertificateNotYetValid,
             .clientCertificateRejected,
             .clientCertificateRequired,
             .secureConnectionFailed:
            return .certificate
        default:
            return .unreachable(
                "Could not reach the server (network error \(urlError.errorCode))."
            )
        }
    }

    public static let requestTimeout: TimeInterval = 15
    public static let resourceTimeout: TimeInterval = 60
}
