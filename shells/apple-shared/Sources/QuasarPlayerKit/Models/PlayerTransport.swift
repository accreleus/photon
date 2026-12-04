import Foundation
import QuasarCore

/// The whole of the shell's HTTP: one `URLSession`, one request, one response (SH-03/SH-04).
///
/// The core builds every path, header, and body and reads every status itself, so there is nothing
/// left here but transport — which is exactly the split the architecture reset asks for: URL
/// resolution and TLS are platform facilities, and everything else was a second control-plane
/// client. `ControlClient.swift` and its hand-rolled wire models are gone with it.
///
/// **Threading.** `FfiHttpTransport.execute` is synchronous by contract — Rust calls it from
/// inside `FfiPlayer.dispatch` and blocks on the answer — so this blocks the calling thread. Every
/// dispatch therefore runs off the main actor (`PlayerRuntime`); the semaphore below would
/// otherwise park the UI for a network round trip.
public final class PlayerTransport: FfiHttpTransport, @unchecked Sendable {
    /// Thread-safe holder for the per-server security policy. Read from the URLSession delegate
    /// queue and from whichever thread is running a request; written when the player changes a
    /// server's acknowledgement or pin.
    private final class PolicyBox: @unchecked Sendable {
        private let lock = NSLock()
        private var allowsInsecureHTTP: Bool
        private var pinnedCertificate: PinnedCertificate?

        init(allowsInsecureHTTP: Bool, pinnedCertificate: PinnedCertificate?) {
            self.allowsInsecureHTTP = allowsInsecureHTTP
            self.pinnedCertificate = pinnedCertificate
        }

        var insecureAllowed: Bool {
            lock.lock()
            defer { lock.unlock() }
            return allowsInsecureHTTP
        }

        var pin: PinnedCertificate? {
            lock.lock()
            defer { lock.unlock() }
            return pinnedCertificate
        }

        func update(allowsInsecureHTTP: Bool, pinnedCertificate: PinnedCertificate?) {
            lock.lock()
            defer { lock.unlock() }
            self.allowsInsecureHTTP = allowsInsecureHTTP
            self.pinnedCertificate = pinnedCertificate
        }
    }

    /// Thread-safe holder for the last transport failure.
    private final class FailureBox: @unchecked Sendable {
        private let lock = NSLock()
        private var failure: ControlTransport.Failure?
        var value: ControlTransport.Failure? {
            lock.lock()
            defer { lock.unlock() }
            return failure
        }
        func record(_ failure: ControlTransport.Failure?) {
            lock.lock()
            defer { lock.unlock() }
            self.failure = failure
        }
    }

    /// Keeps redirects on-origin and evaluates each task's server-trust challenge through
    /// `ServerTrustEvaluator` (SH-06). `URLSession` accepts one delegate, so both live here; the
    /// trust decision itself stays in `ServerTrustEvaluator`, unchanged and independently tested.
    private final class SessionDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        private let trustEvaluator: ServerTrustEvaluator

        init(policy: PolicyBox) {
            // Eager, not lazy: challenges for concurrent tasks arrive on the delegate queue, and
            // `lazy` performs no synchronization on first access (PR #84 review).
            self.trustEvaluator = ServerTrustEvaluator(pinForHost: { _ in policy.pin })
        }

        func urlSession(
            _ session: URLSession,
            task: URLSessionTask,
            willPerformHTTPRedirection response: HTTPURLResponse,
            newRequest request: URLRequest,
            completionHandler: @escaping (URLRequest?) -> Void
        ) {
            let allowed = TransportSecurity.isAllowedRedirect(from: response.url, to: request.url)
            completionHandler(allowed ? request : nil)
        }

        func urlSession(
            _ session: URLSession,
            task: URLSessionTask,
            didReceive challenge: URLAuthenticationChallenge,
            completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
        ) {
            trustEvaluator.urlSession(
                session,
                task: task,
                didReceive: challenge,
                completionHandler: completionHandler
            )
        }
    }

    /// The server this transport talks to. One transport per server entry; switching servers builds
    /// a new player over a new transport rather than re-pointing a live one.
    private let baseURL: String
    private let policy: PolicyBox
    private let session: URLSession
    /// The most recent transport-level failure, kept so a caller can tell an untrusted certificate
    /// from any other unreachable server. The core sees only `ApiError::Transport(message)`, and
    /// the add-server flow needs the distinction to offer the pin-review sheet (SH-06).
    private let lastFailure = FailureBox()

    public init(
        baseURL: String,
        allowsInsecureHTTP: Bool,
        pinnedCertificate: PinnedCertificate?
    ) {
        self.baseURL = baseURL
        let policy = PolicyBox(
            allowsInsecureHTTP: allowsInsecureHTTP,
            pinnedCertificate: pinnedCertificate
        )
        self.policy = policy
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = ControlTransport.requestTimeout
        configuration.timeoutIntervalForResource = ControlTransport.resourceTimeout
        configuration.waitsForConnectivity = false
        self.session = URLSession(
            configuration: configuration,
            delegate: SessionDelegate(policy: policy),
            delegateQueue: nil
        )
    }

    deinit {
        session.invalidateAndCancel()
    }

    /// The last transport failure this transport produced, or `nil` if the last request reached
    /// the server. Cleared by every successful response.
    public var lastTransportFailure: ControlTransport.Failure? { lastFailure.value }

    /// Push a changed acknowledgement or pin into a live transport (SH-01/SH-06), so a policy edit
    /// takes effect on the next request without tearing down the player.
    public func updateSecurityPolicy(allowsInsecureHTTP: Bool, pinnedCertificate: PinnedCertificate?) {
        policy.update(allowsInsecureHTTP: allowsInsecureHTTP, pinnedCertificate: pinnedCertificate)
    }

    // --- FfiHttpTransport ------------------------------------------------------------------

    /// The base URL every request resolves against (ACC-131). The core binds the trust policy's
    /// declared `serverUrl` to this: credentials go out only when both name the same `https://`
    /// origin. `PlayerRuntime` builds that declaration from this same value, so the two cannot
    /// disagree by construction.
    public func baseUrl() -> String {
        baseURL
    }

    public func execute(request: FfiHttpRequest) throws -> FfiHttpResponse {
        assert(
            !Thread.isMainThread,
            "PlayerTransport blocks its caller; dispatch the player off the main actor"
        )
        let url = try mapGateFailure {
            try ControlTransport.resolve(
                baseURL: baseURL,
                path: request.path,
                allowsInsecureHTTP: policy.insecureAllowed
            )
        }
        let urlRequest = ControlTransport.request(
            url: url,
            method: request.method,
            headers: request.headers.map { (name: $0.name, value: $0.value) },
            bodyJSON: request.bodyJson
        )

        // `URLSession`'s async API is unusable here: the core's seam is synchronous, and hopping
        // into a Swift concurrency task from a Rust-owned thread only to wait for it again buys
        // nothing. The completion handler runs on the session's own queue, never on this thread,
        // so the semaphore cannot self-deadlock.
        let semaphore = DispatchSemaphore(value: 0)
        var result: Result<FfiHttpResponse, Error>?
        let task = session.dataTask(with: urlRequest) { data, response, error in
            defer { semaphore.signal() }
            if let error {
                result = .failure(ControlTransport.describe(error))
                return
            }
            guard let http = response as? HTTPURLResponse else {
                result = .failure(ControlTransport.Failure.unreachable("The server did not answer with HTTP."))
                return
            }
            // Every status is a normal response: the core classifies them. Only a failure to get
            // a response at all is a transport error.
            result = .success(
                FfiHttpResponse(
                    status: UInt16(clamping: http.statusCode),
                    headers: http.allHeaderFields.compactMap { name, value in
                        guard let name = name as? String else { return nil }
                        return FfiHeader(name: name, value: String(describing: value))
                    },
                    body: data ?? Data()
                )
            )
        }
        task.resume()
        semaphore.wait()

        switch result {
        case let .success(response):
            lastFailure.record(nil)
            return response
        case let .failure(error):
            lastFailure.record(error as? ControlTransport.Failure)
            throw FfiTransportError.Transport(message: error.localizedDescription)
        case nil:
            throw FfiTransportError.Transport(message: "The network request failed.")
        }
    }

    /// Present a local gate refusal as the FFI's transport error, so the core records it as the
    /// same kind of failure a connect refusal would be.
    private func mapGateFailure<T>(_ work: () throws -> T) throws -> T {
        do {
            return try work()
        } catch {
            lastFailure.record(error as? ControlTransport.Failure)
            throw FfiTransportError.Transport(message: error.localizedDescription)
        }
    }
}
