import Foundation
import Network
import QuasarCore
import Security

/// What the certificate trust sheet shows (SH-06, ACC-131): the chain the server presented on a
/// TLS handshake, plus the verdict on its leaf from the control plane's own certificate offer.
///
/// The leaf's fingerprint is the core's `FfiCertificateOffer.sha256Display`: upper-case,
/// colon-separated hex, exactly the form the control plane logs at startup, so the person can
/// compare the two character for character before pinning. Nothing here pins anything.
public struct CertificateReview: Equatable {
    /// Whether the leaf can be offered for pinning, and the fingerprint to compare if so.
    public enum Leaf: Equatable {
        /// The server's offer, fetched over a throwaway connection, is byte-identical to the leaf
        /// that connection presented and to the leaf in `chain`.
        case offered(sha256Display: String)
        /// No offer that could be trusted. The sheet shows `reason` and no trust button at all.
        case unavailable(reason: String)
    }

    /// Why the sheet is open, which decides what may be pinned from it.
    public enum PinContext: Equatable {
        /// Reviewing the address the server entry already has (an untrusted-certificate failure
        /// in add-server or sign-in).
        case currentAddress
        /// Reviewing a new HTTPS address the player typed on the login screen. Trusting also moves
        /// the server entry there, so only the exact certificate the player compared may be
        /// pinned.
        case switchToHTTPS
    }

    /// The presented chain, leaf first (`ServerCertificateFetcher.fetchChain`).
    public let chain: [PresentedCertificate]
    public let leaf: Leaf

    public init(chain: [PresentedCertificate], leaf: Leaf) {
        self.chain = chain
        self.leaf = leaf
    }

    /// Whether the sheet may offer to pin a certificate as `kind` in `context` (PR #305 review).
    ///
    /// Nothing is pinnable unless the leaf offer matched: the server logs only its leaf's
    /// fingerprint, so a verified leaf is the one thing that ties this chain to the machine the
    /// player is looking at. A CA has no fingerprint the player can compare, so it is offered only
    /// alongside a matched leaf and never from the HTTPS switch, which pins the compared leaf or
    /// nothing.
    ///
    /// Requiring the matched leaf offer even for a CA pin is intended, not a side effect: Photon 0.6
    /// targets servers that serve the offer (`GET /v1/tls/certificate.pem`, amendment 50), so a
    /// server without it gets no pin from this sheet at all.
    public func allowsPin(_ kind: PinnedCertificate.Kind, in context: PinContext) -> Bool {
        guard case .offered = leaf else { return false }
        switch kind {
        case .leaf: return true
        case .ca: return context == .currentAddress
        }
    }

    /// Shown under the leaf's fingerprint. The comparison is the whole security of the step: the
    /// offer arrived over a connection that verified nothing (`control-api.md`, "The honest
    /// caveat").
    public static let comparisonInstruction =
        "Compare this with the fingerprint the server printed in its log when it started. " +
        "Trust it only if every character matches."

    /// Shown in place of an authority's trust button when `allowsPin(.ca, in:)` is false.
    public static func authorityPinUnavailableExplanation(in context: PinContext) -> String {
        switch context {
        case .switchToHTTPS:
            return "To switch to HTTPS, trust the server's own certificate above. An authority " +
                "cannot be compared with the server's log."
        case .currentAddress:
            return "An authority can be trusted only after the server's own certificate above " +
                "has been offered and matched."
        }
    }

    /// The leaf verdict from what was fetched. Pure, so the self-test can drive every branch.
    ///
    /// - Parameters:
    ///   - offerDER / offerSHA256Display: the core's offer.
    ///   - handshakeLeafDER: the leaf the throwaway connection that carried the offer presented.
    ///   - chainLeafDER: the leaf of the chain the sheet lists, from its own handshake.
    public static func leafVerdict(
        offerDER: Data,
        offerSHA256Display: String,
        handshakeLeafDER: Data?,
        chainLeafDER: Data?
    ) -> Leaf {
        // The core computed the display form from the DER it parsed; recompute it here so the
        // string on screen is provably the digest of the bytes that will be pinned.
        guard offerSHA256Display == ServerTrustEvaluator.sha256Display(offerDER) else {
            return .unavailable(reason: mismatchReason)
        }
        // A pin matches by byte identity against what TLS presents, so the offer must be the
        // certificate the server actually terminates TLS with, on both connections.
        guard let handshakeLeafDER, handshakeLeafDER == offerDER else {
            return .unavailable(reason: mismatchReason)
        }
        if let chainLeafDER, chainLeafDER != offerDER {
            return .unavailable(reason: mismatchReason)
        }
        return .offered(sha256Display: offerSHA256Display)
    }

    static let mismatchReason =
        "The certificate this server offered is not the one it presented on the connection. " +
        "Do not trust it; check the server and try again."
}

/// A review on screen, with what trusting from it will do. One value, so the address an HTTPS
/// switch moves to always belongs to the review whose fingerprint the player is reading (PR #305
/// review: two separately-set states could pair review A with target B).
public struct CertificateReviewPresentation: Identifiable {
    public let id = UUID()
    public let review: CertificateReview
    /// The normalized `https://` address trusting will move the server to, or `nil` when the
    /// review is of the server's current address.
    public let httpsSwitchTarget: String?
    /// The server entry the review was fetched for (`nil` in add-server, where none exists yet)
    /// and its address at that moment. A trust is dropped once either no longer matches.
    public let serverID: UUID?
    public let reviewedAddress: String

    public init(
        review: CertificateReview,
        httpsSwitchTarget: String? = nil,
        serverID: UUID?,
        reviewedAddress: String
    ) {
        self.review = review
        self.httpsSwitchTarget = httpsSwitchTarget
        self.serverID = serverID
        self.reviewedAddress = reviewedAddress
    }

    /// Whether this review still describes the server on screen: same entry, same address
    /// (PR #305 review). A switch or an address edit while the sheet was open makes it stale.
    public func isCurrent(serverID: UUID?, address: String?) -> Bool {
        serverID == self.serverID && address == reviewedAddress
    }

    public var context: CertificateReview.PinContext {
        httpsSwitchTarget == nil ? .currentAddress : .switchToHTTPS
    }
}

/// A one-request `FfiHttpTransport` for `fetchCertificateOffer` (ACC-131): the throwaway the core
/// requires, and nothing else.
///
/// Built on Network.framework rather than `URLSession` (PR #305 review): it accepts whatever
/// certificate the server presents, so its TLS session must never become something a later
/// `PlayerTransport` connection could resume and so skip `ServerTrustEvaluator`. `URLSession`
/// offers no public switch for TLS resumption; `NWProtocolTLS.Options` does, and this connection
/// turns off both session resumption and session tickets
/// (`sec_protocol_options_set_tls_resumption_enabled`, `sec_protocol_options_set_tls_tickets_enabled`
/// in `Security/SecProtocolOptions.h`). It also shares no cookie, credential, cache or connection
/// pool with any `URLSession`, by construction.
///
/// - Never consults a pin or the system trust store. It records the presented leaf so the offer
///   can be checked against it, and stores nothing.
/// - `GET` on `https://` only, one request per connection (`Connection: close`). A redirect status
///   is handed to the core like any other status, and the core refuses anything but `200`; there
///   is no code here that follows one. `Authorization` and `Cookie` headers are never sent.
public final class CertificateOfferTransport: FfiHttpTransport, @unchecked Sendable {
    private let baseURL: String
    private let lock = NSLock()
    private var leaf: Data?

    /// Requests and responses beyond this are refused: a certificate PEM is a few kilobytes.
    static let maxResponseBytes = 64 * 1024
    static let timeout: TimeInterval = 10

    /// - Parameter httpsBaseURL: the server's `https://` base address. Anything else makes the
    ///   core refuse the offer before calling `execute`, and `execute` refuses it again.
    public init(httpsBaseURL: URL) {
        baseURL = httpsBaseURL.absoluteString
    }

    /// The leaf certificate the server presented on this transport's connection, if one was made.
    public var presentedLeafDER: Data? {
        lock.lock(); defer { lock.unlock() }
        return leaf
    }

    public func baseUrl() -> String {
        baseURL
    }

    public func execute(request: FfiHttpRequest) throws -> FfiHttpResponse {
        assert(!Thread.isMainThread, "CertificateOfferTransport blocks its caller")
        let url = try Self.validatedURL(baseURL: baseURL, request: request)
        guard let host = url.host, !host.isEmpty else {
            throw FfiTransportError.Transport(message: "The server address has no host.")
        }
        let port = url.port ?? 443
        guard let nwPort = NWEndpoint.Port(rawValue: UInt16(clamping: port)) else {
            throw FfiTransportError.Transport(message: "The server address has an invalid port.")
        }
        let requestBytes = try Self.requestBytes(
            target: Self.requestTarget(url),
            hostHeader: Self.hostHeader(host: host, port: url.port),
            headers: request.headers.map { (name: $0.name, value: $0.value) }
        )
        let raw = try exchange(host: host, port: nwPort, request: requestBytes)
        let parsed: CertificateOfferHTTP.Response
        do {
            parsed = try CertificateOfferHTTP.parse(raw)
        } catch {
            throw FfiTransportError.Transport(message: "The server sent an unreadable HTTP response.")
        }
        return FfiHttpResponse(
            status: parsed.status,
            headers: parsed.headers.map { FfiHeader(name: $0.name, value: $0.value) },
            body: parsed.body
        )
    }

    /// The request URL, or a refusal before any connection: `GET` only, no body, `https` only.
    static func validatedURL(baseURL: String, request: FfiHttpRequest) throws -> URL {
        guard request.method == "GET", request.bodyJson == nil else {
            throw FfiTransportError.Transport(message: "The certificate offer is a plain GET.")
        }
        let url: URL
        do {
            // `allowsInsecureHTTP: false`: an http base is refused here as well as in the core.
            url = try ControlTransport.resolve(baseURL: baseURL, path: request.path, allowsInsecureHTTP: false)
        } catch {
            throw FfiTransportError.Transport(message: error.localizedDescription)
        }
        guard url.scheme == "https" else {
            throw FfiTransportError.Transport(message: "The certificate offer is fetched only over HTTPS.")
        }
        return url
    }

    /// The request target: the URL's percent-encoded path, plus its query when it has one.
    static func requestTarget(_ url: URL) -> String {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return "/" }
        let path = components.percentEncodedPath.isEmpty ? "/" : components.percentEncodedPath
        guard let query = components.percentEncodedQuery else { return path }
        return path + "?" + query
    }

    /// The `Host` header value. An IPv6 literal (`URL.host` gives it without brackets) is
    /// bracketed, as RFC 9110 requires; a port is added only when the address names one.
    static func hostHeader(host: String, port: Int?) -> String {
        let bracketed = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
        return port.map { "\(bracketed):\($0)" } ?? bracketed
    }

    /// Whether `text` holds a scalar that could split an HTTP line: CR, LF, or any other control
    /// character. Scalars, not Characters: Swift folds "\r\n" into one Character equal to neither.
    static func hasLineBreakingScalar(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0 == "\r" || $0 == "\n" || $0.properties.generalCategory == .control }
    }

    /// The HTTP/1.1 request, with the core's headers minus anything credential-shaped or unsafe.
    /// Throws when the request line or `Host` itself would be unsafe.
    static func requestBytes(
        target: String,
        hostHeader: String,
        headers: [(name: String, value: String)]
    ) throws -> Data {
        guard target.hasPrefix("/"), !target.contains(" "),
              !hasLineBreakingScalar(target), !hasLineBreakingScalar(hostHeader), !hostHeader.contains(" ")
        else {
            throw FfiTransportError.Transport(message: "The certificate offer request would not be well-formed.")
        }
        let reserved: Set<String> = ["host", "connection", "authorization", "cookie", "content-length", "transfer-encoding"]
        var lines = ["GET \(target) HTTP/1.1", "Host: \(hostHeader)"]
        for header in headers {
            let name = header.name.trimmingCharacters(in: .whitespaces)
            let unsafe = name.isEmpty
                || hasLineBreakingScalar(name + header.value)
                || reserved.contains(name.lowercased())
            if !unsafe { lines.append("\(name): \(header.value)") }
        }
        lines.append("Accept-Encoding: identity")
        lines.append("Connection: close")
        return Data((lines.joined(separator: "\r\n") + "\r\n\r\n").utf8)
    }

    /// The TLS settings for the throwaway connection: no resumption, no tickets, HTTP/1.1, and a
    /// verify block that records the leaf and accepts it for this one connection.
    func tlsOptions(queue: DispatchQueue) -> NWProtocolTLS.Options {
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        sec_protocol_options_set_tls_resumption_enabled(options, false)
        sec_protocol_options_set_tls_tickets_enabled(options, false)
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv12)
        sec_protocol_options_add_tls_application_protocol(options, "http/1.1")
        sec_protocol_options_set_verify_block(options, { [weak self] _, trust, complete in
            let secTrust = sec_trust_copy_ref(trust).takeRetainedValue()
            if let chain = SecTrustCopyCertificateChain(secTrust) as? [SecCertificate], let first = chain.first {
                self?.lock.lock()
                self?.leaf = SecCertificateCopyData(first) as Data
                self?.lock.unlock()
                // Accepted for this connection only; nothing is pinned, cached or resumable.
                complete(true)
            } else {
                complete(false)
            }
        }, queue)
        return tls
    }

    /// One connection: connect, send, read until the server closes, cancel.
    private func exchange(host: String, port: NWEndpoint.Port, request: Data) throws -> Data {
        final class Box: @unchecked Sendable {
            var data = Data()
            var failure: String?
            var finished = false
        }
        let queue = DispatchQueue(label: "com.quasar.photon.certificate-offer")
        let parameters = NWParameters(tls: tlsOptions(queue: queue), tcp: NWProtocolTCP.Options())
        let connection = NWConnection(host: NWEndpoint.Host(host), port: port, using: parameters)
        let box = Box()
        let done = DispatchSemaphore(value: 0)

        func finish(_ failure: String?) {
            guard !box.finished else { return }
            box.finished = true
            box.failure = failure
            connection.cancel()
            done.signal()
        }
        func receive() {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 16 * 1024) { content, _, isComplete, error in
                if let content { box.data.append(content) }
                if box.data.count > Self.maxResponseBytes {
                    finish("The server's response was too large.")
                } else if CertificateOfferHTTP.isComplete(box.data) {
                    // Headers plus a Content-Length body or the terminal chunk are in: done,
                    // without waiting for the server to close.
                    finish(nil)
                } else if isComplete {
                    finish(nil)
                } else if let error {
                    finish("The connection failed: \(error.localizedDescription)")
                } else {
                    receive()
                }
            }
        }
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready:
                connection.send(content: request, completion: .contentProcessed { error in
                    if let error { finish("The request could not be sent: \(error.localizedDescription)") }
                })
                receive()
            case let .waiting(error), let .failed(error):
                finish("Could not connect: \(error.localizedDescription)")
            case .cancelled:
                finish("The connection was cancelled.")
            default:
                break
            }
        }
        connection.start(queue: queue)
        if done.wait(timeout: .now() + Self.timeout) == .timedOut {
            queue.sync { finish("The server took too long to respond.") }
        }
        let (data, failure) = queue.sync { (box.data, box.failure) }
        if let failure { throw FfiTransportError.Transport(message: failure) }
        return data
    }
}

/// The minimal HTTP/1.1 response reader the throwaway transport needs: a status line, headers, and
/// a body framed by `Content-Length`, by `chunked`, or by the connection closing. Pure, so it is
/// tested without a network.
enum CertificateOfferHTTP {
    struct Response: Equatable {
        let status: UInt16
        let headers: [Header]
        let body: Data
        var framing: Framing? = nil
    }

    enum Framing: Equatable {
        case contentLength
        case chunked
        case closeDelimited
    }

    struct Header: Equatable {
        let name: String
        let value: String
    }

    enum ParseError: Error, Equatable {
        case malformed
        case truncated
    }

    /// Whether `data` already holds a whole response whose body is framed by `Content-Length` or
    /// `chunked`. A close-delimited body is complete only when the connection closes, so `false`.
    static func isComplete(_ data: Data) -> Bool {
        guard let response = try? parse(data), let framing = response.framing else { return false }
        return framing != .closeDelimited
    }

    static func parse(_ data: Data) throws -> Response {
        let separator = Data("\r\n\r\n".utf8)
        guard let end = data.range(of: separator),
              let head = String(data: data[data.startIndex..<end.lowerBound], encoding: .utf8)
        else { throw ParseError.truncated }
        var lines = head.components(separatedBy: "\r\n")
        let statusLine = lines.removeFirst().split(separator: " ", maxSplits: 2)
        guard statusLine.count >= 2, statusLine[0].hasPrefix("HTTP/1."),
              let code = UInt16(statusLine[1]), (100...599).contains(code)
        else { throw ParseError.malformed }

        var headers: [Header] = []
        for line in lines {
            guard let colon = line.firstIndex(of: ":") else { throw ParseError.malformed }
            headers.append(Header(
                name: String(line[..<colon]).trimmingCharacters(in: .whitespaces),
                value: String(line[line.index(after: colon)...]).trimmingCharacters(in: .whitespaces)
            ))
        }
        func header(_ name: String) -> String? {
            headers.first { $0.name.caseInsensitiveCompare(name) == .orderedSame }?.value
        }

        let rest = Data(data[end.upperBound...])
        let body: Data
        let framing: Framing
        if let encoding = header("Transfer-Encoding")?.lowercased(), encoding != "identity" {
            guard encoding == "chunked" else { throw ParseError.malformed }
            body = try dechunk(rest)
            framing = .chunked
        } else if let lengthText = header("Content-Length") {
            guard let length = Int(lengthText), length >= 0,
                  length <= CertificateOfferTransport.maxResponseBytes
            else { throw ParseError.malformed }
            guard rest.count >= length else { throw ParseError.truncated }
            body = rest.prefix(length)
            framing = .contentLength
        } else {
            body = rest
            framing = .closeDelimited
        }
        return Response(status: code, headers: headers, body: body, framing: framing)
    }

    private static func dechunk(_ data: Data) throws -> Data {
        let crlf = Data("\r\n".utf8)
        var body = Data()
        var cursor = data.startIndex
        while true {
            guard let lineEnd = data.range(of: crlf, in: cursor..<data.endIndex),
                  let sizeLine = String(data: data[cursor..<lineEnd.lowerBound], encoding: .ascii),
                  let size = Int(sizeLine.split(separator: ";").first.map(String.init)?
                      .trimmingCharacters(in: .whitespaces) ?? "", radix: 16),
                  size >= 0,
                  // Bounded before any arithmetic: a chunk size like 7FFFFFFFFFFFFFFF must not
                  // overflow `size + 2` (PR #305 review). Nothing legitimate here is that big.
                  size <= CertificateOfferTransport.maxResponseBytes,
                  body.count + size <= CertificateOfferTransport.maxResponseBytes
            else { throw ParseError.malformed }
            cursor = lineEnd.upperBound
            if size == 0 { return body }
            let (needed, overflow) = size.addingReportingOverflow(2)
            guard !overflow, data.distance(from: cursor, to: data.endIndex) >= needed else { throw ParseError.truncated }
            let chunkEnd = data.index(cursor, offsetBy: size)
            body.append(data[cursor..<chunkEnd])
            guard data[chunkEnd..<data.index(chunkEnd, offsetBy: 2)] == crlf else { throw ParseError.malformed }
            cursor = data.index(chunkEnd, offsetBy: 2)
        }
    }
}

extension ServerCertificateFetcher {
    /// Everything the trust sheet needs for `rawServerURL` (ACC-131): the chain its `https://`
    /// address presents, and the verdict on the control plane's certificate offer for the leaf.
    ///
    /// An `http://` address is reviewed at the same host and port over `https://`, as
    /// `fetchChain` always has. Throws only when no chain could be fetched at all; a failed or
    /// mismatched offer becomes `CertificateReview.Leaf.unavailable`. Never trusts or pins.
    public static func review(serverURL rawServerURL: String) async throws -> CertificateReview {
        let validated = try TransportSecurity.serverURL(rawServerURL)
        guard var components = URLComponents(url: validated, resolvingAgainstBaseURL: false) else {
            throw CertificateFetchError.unreachable
        }
        components.scheme = "https"
        guard let httpsURL = components.url else { throw CertificateFetchError.unreachable }

        async let offered = fetchOffer(httpsURL: httpsURL)
        let chain = try await fetchChain(host: httpsURL)
        let (offer, handshakeLeaf) = await offered

        let leaf: CertificateReview.Leaf
        switch offer {
        case let .success(offer):
            leaf = CertificateReview.leafVerdict(
                offerDER: offer.der,
                offerSHA256Display: offer.sha256Display,
                handshakeLeafDER: handshakeLeaf,
                chainLeafDER: chain.first?.derData
            )
        case let .failure(error):
            leaf = .unavailable(reason: offerFailureReason(error))
        }
        return CertificateReview(chain: chain, leaf: leaf)
    }

    /// One `fetchCertificateOffer` over a fresh `CertificateOfferTransport`, off the caller's
    /// thread (the transport blocks).
    private static func fetchOffer(httpsURL: URL) async -> (Result<FfiCertificateOffer, Error>, Data?) {
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let transport = CertificateOfferTransport(httpsBaseURL: httpsURL)
                let result = Result { try fetchCertificateOffer(transport: transport) }
                continuation.resume(returning: (result, transport.presentedLeafDER))
            }
        }
    }

    private static func offerFailureReason(_ error: Error) -> String {
        switch error as? FfiCertificateError {
        case let .Unreachable(message):
            return "Could not fetch this server's certificate offer: \(message)"
        case let .Rejected(message):
            return "This server's certificate offer was refused: \(message)"
        case nil:
            return "Could not fetch this server's certificate offer."
        }
    }
}
