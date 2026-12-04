import Foundation
import UIKit
import QuasarCore
import QuasarPlayerKit

/// Uses the server's public web assets without sending account credentials.
private final class TVProbeDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    let origin: URL
    let trust: ServerTrustEvaluator
    private let lock = NSLock()
    private var metrics: [URL: URLSessionTaskMetrics] = [:]
    init(origin: URL, policy: Keychain.SecurityPolicy) {
        self.origin = origin
        trust = ServerTrustEvaluator { host in host == origin.host ? policy.pinnedCertificate : nil }
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        trust.urlSession(session, task: task, didReceive: challenge, completionHandler: completionHandler)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(request.url.map { TVProbePolicy.sameOrigin(origin, $0) } == true ? request : nil)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didFinishCollecting value: URLSessionTaskMetrics) {
        guard let url = task.originalRequest?.url else { return }
        lock.lock(); metrics[url] = value; lock.unlock()
    }
    func bandwidth(for url: URL) -> Int64? {
        lock.lock(); let value = metrics[url]; lock.unlock()
        guard let transaction = value?.transactionMetrics.last,
              let start = transaction.responseStartDate, let end = transaction.responseEndDate else { return nil }
        return TVProbePolicy.bandwidthKbps(bytes: transaction.countOfResponseBodyBytesReceived,
            seconds: end.timeIntervalSince(start), network: transaction.resourceFetchType == .networkLoad)
    }
}

enum TVCapabilityProbe {
    @MainActor static func display() -> FfiDisplayInfo? {
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .first(where: { $0.activationState == .foregroundActive })
        guard let screen = scene?.screen, let mode = screen.currentMode else { return nil }
        // currentMode describes the actual HDMI output, not the 1080-point tvOS canvas.
        let size = mode.size
        return FfiDisplayInfo(width: UInt32(size.width), height: UInt32(size.height),
            devicePixelRatio: Double(screen.scale), refreshHz: screen.maximumFramesPerSecond > 0 ? Double(screen.maximumFramesPerSecond) : nil,
            hdr: screen.potentialEDRHeadroom > 1, vrr: nil)
    }
    static func measure(baseURL: String, policy: Keychain.SecurityPolicy,
                        display: FfiDisplayInfo?, controllers: [FfiControllerInfo]) async -> FfiDeviceProbe {
        var rtt: Int64?
        var bandwidth: Int64?
        if let origin = URL(string: baseURL), origin.scheme == "https" {
            let delegate = TVProbeDelegate(origin: origin, policy: policy)
            let config = URLSessionConfiguration.ephemeral
            config.timeoutIntervalForRequest = 5
            config.timeoutIntervalForResource = 10
            config.urlCache = nil
            let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
            defer { session.invalidateAndCancel() }
            var request = URLRequest(url: origin.appendingPathComponent("health"))
            request.httpMethod = "HEAD"
            request.cachePolicy = .reloadIgnoringLocalCacheData
            do {
                _ = try await session.data(for: request)
                var best = Double.infinity
                for _ in 0..<3 {
                    let start = ProcessInfo.processInfo.systemUptime
                    let (_, response) = try await session.data(for: request)
                    guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) || http.statusCode == 404 else { throw URLError(.badServerResponse) }
                    best = min(best, (ProcessInfo.processInfo.systemUptime - start) * 1000)
                }
                if best.isFinite { rtt = max(1, Int64(best.rounded())) }
            } catch { rtt = nil }
            do {
                let (html, response) = try await session.data(from: origin)
                guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
                      let page = String(data: html, encoding: .utf8), var asset = TVProbePolicy.asset(in: page, origin: origin),
                      var parts = URLComponents(url: asset, resolvingAgainstBaseURL: false) else { throw URLError(.badServerResponse) }
                parts.queryItems = (parts.queryItems ?? []) + [URLQueryItem(name: "probe", value: UUID().uuidString)]
                asset = parts.url ?? asset
                var download = URLRequest(url: asset)
                download.cachePolicy = .reloadIgnoringLocalCacheData
                let (body, assetResponse) = try await session.data(for: download)
                if let http = assetResponse as? HTTPURLResponse, (200..<300).contains(http.statusCode), body.count >= 50_000 {
                    bandwidth = delegate.bandwidth(for: asset)
                }
            } catch { bandwidth = nil }
        }
        let version = await UIDevice.current.systemVersion
        return FfiDeviceProbe(clientName: "photon-tvos", osName: "tvOS", osVersion: version, osArch: "arm64",
            rttMs: rtt, downlinkKbps: bandwidth, display: display, controllers: controllers)
    }
}

/// Read display-link cadence rather than advertising the maximum as the current output rate.
@MainActor
final class TVDisplayCadence: NSObject {
    private var link: CADisplayLink?
    private var continuation: CheckedContinuation<Double?, Never>?
    private var samples: [Double] = []
    static func measure() async -> Double? {
        let probe = TVDisplayCadence()
        return await withCheckedContinuation { continuation in
            probe.continuation = continuation
            let link = CADisplayLink(target: probe, selector: #selector(tick(_:)))
            probe.link = link
            link.add(to: .main, forMode: .common)
            Task { @MainActor [weak probe] in
                try? await Task.sleep(for: .seconds(1))
                probe?.finish()
            }
        }
    }
    @objc private func tick(_ link: CADisplayLink) {
        if link.duration > 0 { samples.append(1 / link.duration) }
        if samples.count >= 5 { finish() }
    }
    private func finish() {
        link?.invalidate(); link = nil
        let sorted = samples.sorted()
        let result = sorted.isEmpty ? nil : sorted[sorted.count / 2]
        continuation?.resume(returning: result.map { ($0 * 100).rounded() / 100 })
        continuation = nil
    }
}
