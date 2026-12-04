import QuasarCore

/// Offline UI fixture only; preview mode never starts the runtime or sends a launch/probe.
enum TVLaunchPreview {
    static var profiles: [FfiProfileOption] {
        [(UInt32(2160), UInt32(60)), (1440, 60), (1080, 60), (1080, 120), (720, 60)].map { height, fps in
            FfiProfileOption(id: "\(height)p\(fps)", name: "\(height)p\(fps)", eligible: fps <= 60,
                reasons: fps > 60 ? ["Measured display refresh is below the profile frame rate."] : [], recommended: height == 1080 && fps == 60,
                rungs: [FfiProfileRung(position: 1, codec: .h265, width: height * 16 / 9, height: height,
                    fps: fps, bitrateKbps: 8000, eligible: fps <= 60, risky: fps > 60, reasons: []),
                    FfiProfileRung(position: 2, codec: .h264, width: height * 16 / 9, height: height,
                    fps: fps, bitrateKbps: 10000, eligible: fps <= 60, risky: fps > 60, reasons: [])])
        }
    }
}
