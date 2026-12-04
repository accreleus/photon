import Foundation
import QuasarCore
#if canImport(AppKit)
import AppKit
#endif

/// Builds the native capability report (`native-client.md` / SPT-07) at login.
///
/// Split of responsibility (mirrors the rest of the client): the **core** owns the report
/// *shape*, the "unmeasured → don't synthesize" guard, and the request itself
/// (`FfiPlayer.reportCapabilities`); this Swift side owns the **platform measurement** — the warm min-of-3 RTT probe and OS /
/// display introspection — and hands the raw values down. The control plane turns the result
/// (downlink + RTT-class) into the SPT-07 launch envelope (safe_ceiling + playout0 bump) and
/// reads the flat `codecs` map as the profile-eligibility surface.
///
/// **Downlink is intentionally left unmeasured (`nil`).** The control plane exposes no sized
/// asset endpoint to time a throughput estimate against (only `GET /health` + the API), and a
/// tiny-body timing reads garbage (the #146 lesson). RTT alone still drives the server's
/// RTT-class playout0 bump; an absent downlink means "no safe_ceiling clamp", which is the
/// correct, honest behavior — never a synthesized number.
enum CapabilityProbe {
    /// Measure this device and hand the probe to the policy, which assembles and posts the
    /// report. The shell no longer builds the body: the report *shape* was always the core's, and
    /// after SH-03 so is the request.
    static func measure(baseURL: String) async -> FfiDeviceProbe {
        let rtt = await probeWarmRttMs(baseURL: baseURL)
        let display = mainDisplayInfo()
        let v = ProcessInfo.processInfo.operatingSystemVersion
        return FfiDeviceProbe(
            clientName: "quasar-native-macos",
            osName: "macOS",
            osVersion: "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)",
            osArch: machineArch(),
            rttMs: rtt,
            downlinkKbps: nil,
            display: display,
            // Point-in-time controller probe (Track D step 3) — the login report reflects
            // whatever is connected right now; hot-plug afterward is not re-reported here.
            controllers: GamepadCapture.probeControllers()
        )
    }

    /// Warm min-of-3 RTT (ms) to `<baseURL>/health`: one untimed warmup to establish the
    /// keep-alive connection, then three timed HEADs; report the minimum. Returns `nil` on
    /// failure — an unmeasured value must be `nil`, never a fabricated number (#146/#147). The
    /// warmup is the #146 fix: a cold fetch measures TCP/TLS setup (107 ms on a 5 ms LAN), not
    /// network RTT.
    private static func probeWarmRttMs(baseURL: String) async -> Int64? {
        let trimmed = baseURL.hasSuffix("/") ? String(baseURL.dropLast()) : baseURL
        guard let url = URL(string: trimmed + "/health") else { return nil }
        let session = URLSession(configuration: .ephemeral)
        var req = URLRequest(url: url)
        req.httpMethod = "HEAD"
        req.cachePolicy = .reloadIgnoringLocalCacheData

        // Warmup (untimed): open the connection so the timed runs measure RTT, not setup.
        _ = try? await session.data(for: req)

        var best = Double.infinity
        for _ in 0..<3 {
            let t0 = Date()
            guard let (_, resp) = try? await session.data(for: req) else {
                return best.isFinite ? Int64(best.rounded()) : nil
            }
            // A 5xx means the endpoint is unhealthy; treat the probe as unmeasured.
            if let http = resp as? HTTPURLResponse, http.statusCode >= 500 { return nil }
            best = min(best, Date().timeIntervalSince(t0) * 1000.0)
        }
        guard best.isFinite else { return nil }
        return max(1, Int64(best.rounded()))
    }

    /// The main display's physical-pixel geometry, scale, and (best-effort) refresh rate.
    private static func mainDisplayInfo() -> FfiDisplayInfo? {
        #if canImport(AppKit)
        guard let screen = NSScreen.main else { return nil }
        let scale = screen.backingScaleFactor
        let pxW = UInt32(max(0, (screen.frame.width * scale).rounded()))
        let pxH = UInt32(max(0, (screen.frame.height * scale).rounded()))
        var refresh: Double?
        let hz = screen.maximumFramesPerSecond
        if hz > 0 { refresh = Double(hz) }
        return FfiDisplayInfo(
            width: pxW,
            height: pxH,
            devicePixelRatio: Double(scale),
            refreshHz: refresh,
            hdr: nil,
            vrr: nil
        )
        #else
        return nil
        #endif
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
