import Foundation
import QuasarCore
import UIKit

/// Builds the native capability report (`native-client.md` / SPT-07) at login — the iOS half of
/// the split the macOS shell already documents: the **core** owns the report shape, the
/// "unmeasured → don't synthesize" guard, and the request; this side owns the platform
/// measurement and hands raw values down.
///
/// **Downlink is intentionally left unmeasured (`nil`)**, for the same reason as on macOS: the
/// control plane exposes no sized asset to time a throughput estimate against, and timing a tiny
/// body reads garbage. RTT alone still drives the server's RTT-class playout bump; an absent
/// downlink means "no safe_ceiling clamp", which is honest rather than fabricated.
enum CapabilityProbe {
    static func measure(baseURL: String) async -> FfiDeviceProbe {
        let rtt = await probeWarmRttMs(baseURL: baseURL)
        let display = await mainDisplayInfo()
        let device = await UIDevice.current.systemVersion
        return FfiDeviceProbe(
            clientName: "quasar-native-ios",
            osName: "iOS",
            osVersion: device,
            osArch: machineArch(),
            rttMs: rtt,
            downlinkKbps: nil,
            display: display,
            // No controller probe yet: gamepad mapping is a macOS-only target today
            // (`QuasarGamepadMapping`), and touch input is deferred by the spec.
            controllers: []
        )
    }

    /// Warm min-of-3 RTT (ms) to `<baseURL>/health`: one untimed warmup to establish the
    /// keep-alive connection, then three timed HEADs; report the minimum. Returns `nil` on
    /// failure — an unmeasured value must be `nil`, never a fabricated number. The warmup is not
    /// optional: a cold fetch measures TCP/TLS setup, not network RTT.
    private static func probeWarmRttMs(baseURL: String) async -> Int64? {
        let trimmed = baseURL.hasSuffix("/") ? String(baseURL.dropLast()) : baseURL
        guard let url = URL(string: trimmed + "/health") else { return nil }
        let session = URLSession(configuration: .ephemeral)
        var request = URLRequest(url: url)
        request.httpMethod = "HEAD"
        request.cachePolicy = .reloadIgnoringLocalCacheData

        _ = try? await session.data(for: request)

        var best = Double.infinity
        for _ in 0..<3 {
            let start = Date()
            guard let (_, response) = try? await session.data(for: request) else {
                return best.isFinite ? Int64(best.rounded()) : nil
            }
            // A 5xx means the endpoint is unhealthy; treat the probe as unmeasured.
            if let http = response as? HTTPURLResponse, http.statusCode >= 500 { return nil }
            best = min(best, Date().timeIntervalSince(start) * 1000.0)
        }
        guard best.isFinite else { return nil }
        return max(1, Int64(best.rounded()))
    }

    /// The active window scene's screen, in physical pixels.
    ///
    /// Read from `connectedScenes` rather than `UIScreen.main`: on iPadOS the app can be on an
    /// external display or in a resized Split View window, and `UIScreen.main` reports neither.
    /// `nil` (rather than a guess) when no scene is attached yet — the core treats an absent
    /// display as unmeasured.
    @MainActor
    private static func mainDisplayInfo() -> FfiDisplayInfo? {
        let scene = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .first { $0.activationState == .foregroundActive }
            ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        guard let screen = scene?.screen else { return nil }

        let scale = screen.scale
        let bounds = screen.bounds
        let refresh = screen.maximumFramesPerSecond > 0
            ? Double(screen.maximumFramesPerSecond)
            : nil
        return FfiDisplayInfo(
            width: UInt32(max(0, (bounds.width * scale).rounded())),
            height: UInt32(max(0, (bounds.height * scale).rounded())),
            devicePixelRatio: Double(scale),
            refreshHz: refresh,
            hdr: nil,
            vrr: nil
        )
    }

    /// CPU architecture string (e.g. `"arm64"`), via `uname`.
    private static func machineArch() -> String {
        var info = utsname()
        uname(&info)
        let machine = withUnsafeBytes(of: &info.machine) { raw -> String in
            guard let base = raw.baseAddress else { return "" }
            return String(cString: base.assumingMemoryBound(to: CChar.self))
        }
        return machine.isEmpty ? "arm64" : machine
    }
}
