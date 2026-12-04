import QuasarCore

@main struct ManualLaunchPolicyTests {
    static func main() {
        let rung = FfiProfileRung(position: 1, codec: .h265, width: 1920, height: 1080,
            fps: 120, bitrateKbps: 8000, eligible: false, risky: true,
            reasons: ["Display refresh is below the requested frame rate."])
        let profile = FfiProfileOption(id: "1080p120", name: "1080p120", eligible: false,
            reasons: ["Previous performance failure"], recommended: false, rungs: [rung])
        let h264Limited: [FfiCodec: UInt32] = [.h264: 1080, .h265: 2160]
        let hevcLimited: [FfiCodec: UInt32] = [.h264: 2160, .h265: 720]
        assert(ManualLaunchPolicy.selectable(profile, codec: .h265, supported: [.h264, .h265], heights: h264Limited))
        assert(ManualLaunchPolicy.warning(profile, codec: .h265) == rung.reasons.first)
        assert(!ManualLaunchPolicy.selectable(profile, codec: .h265, supported: [.h264], heights: h264Limited))
        assert(!ManualLaunchPolicy.selectable(profile, codec: .h265, supported: [.h265], heights: hevcLimited))
        assert(!ManualLaunchPolicy.selectable(profile, codec: .av1, supported: [.h265], heights: h264Limited))
        let autoRung = FfiProfileRung(position: 0, codec: .h264, width: 1920, height: 1080,
            fps: 60, bitrateKbps: 5000, eligible: true, risky: false, reasons: [])
        let autoProfile = FfiProfileOption(id: "auto-test", name: "Auto", eligible: true,
            reasons: [], recommended: true, rungs: [autoRung])
        assert(ManualLaunchPolicy.selectable(autoProfile, codec: nil, supported: [.h264, .h265], heights: h264Limited))
        assert(!ManualLaunchPolicy.selectable(autoProfile, codec: nil, supported: [.h264, .h265], heights: [.h264: 720, .h265: 2160]))
        let h264HighRung = FfiProfileRung(position: 0, codec: .h264, width: 2560, height: 1440,
            fps: 60, bitrateKbps: 8000, eligible: true, risky: false, reasons: [])
        let h264HighProfile = FfiProfileOption(id: "1440p60", name: "1440p60", eligible: true,
            reasons: [], recommended: true, rungs: [h264HighRung])
        assert(ManualLaunchPolicy.selectable(h264HighProfile, codec: .h264,
            supported: [.h264, .h265], heights: hevcLimited))
        let av1Rung = FfiProfileRung(position: 0, codec: .av1, width: 3840, height: 2160,
            fps: 60, bitrateKbps: 22000, eligible: true, risky: false, reasons: [])
        let av1Profile = FfiProfileOption(id: "4k60-av1", name: "4K60 AV1", eligible: true,
            reasons: [], recommended: true, rungs: [av1Rung])
        assert(ManualLaunchPolicy.selectable(av1Profile, codec: .av1,
            supported: [.h264, .h265, .av1], heights: [.h264: 2160, .h265: 2160, .av1: 2160]))
        assert(!ManualLaunchPolicy.selectable(av1Profile, codec: .av1,
            supported: [.h264, .h265, .av1], heights: [.h264: 2160, .h265: 2160, .av1: 1080]))
        print("ManualLaunchPolicyTests passed")
    }
}
