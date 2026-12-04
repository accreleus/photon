import Foundation
import QuasarCore

@main struct TVLaunchPolicyTests {
    static func main() {
        let fullHeights: [FfiCodec: UInt32] = [.h264: 2160, .h265: 2160]
        if ProcessInfo.processInfo.environment["PHOTON_MANUAL_ADVISORY_REPRO"] == "1" {
            // Replays the observed parent/history rejection with an eligible HEVC rung.
            let rung = FfiProfileRung(position: 1, codec: .h265, width: 1920, height: 1080, fps: 60, bitrateKbps: 8000, eligible: true, risky: false, reasons: [])
            let profile = FfiProfileOption(id: "1080p60", name: "1080p60", eligible: false, reasons: ["historical_client_performance_failed"], recommended: false, rungs: [rung])
            let selectable = TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h264, .h265], heights: fullHeights)
            print("Manual HEVC 1080p60 selectable: \(selectable); desired: true")
            exit(selectable ? 0 : 1)
        }
        let hevc = FfiProfileRung(position: 1, codec: .h265, width: 1920, height: 1080, fps: 60, bitrateKbps: 8000, eligible: true, risky: false, reasons: [])
        var profile = FfiProfileOption(id: "1080p60", name: "1080p60", eligible: true, reasons: [], recommended: true, rungs: [hevc])
        assert(TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h264, .h265], heights: fullHeights))
        assert(!TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h264], heights: fullHeights))
        profile.eligible = false
        assert(TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h265], heights: fullHeights))
        profile.eligible = true; profile.rungs[0].risky = true
        assert(TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h265], heights: fullHeights))
        assert(TVLaunchPolicy.warning(profile, codec: .h265) != nil)
        assert(!TVLaunchPolicy.eligible(profile, codec: .h265, supported: [.h265], heights: [.h265: 720]))
        profile.rungs[0].risky = false
        assert(TVLaunchPolicy.match([profile], codec: nil, fps: 120, height: 1080, supported: [.h265], heights: fullHeights) == nil)
        assert(TVLaunchPolicy.match([profile], codec: .h264, fps: 60, height: 1080, supported: [.h264], heights: fullHeights) == nil)
        assert(TVLaunchPolicy.match([profile], codec: .h265, fps: 60, height: 1080, supported: [.h265], heights: fullHeights)?.id == profile.id)
        assert(TVLaunchPolicy.summary(profileId: nil, codec: nil, profiles: [profile]) == "Auto · Server default · recommended 1920×1080 · 60 fps")
        // Quasar's 1080p60 chain (AV1 > HEVC > H.264) on a device without AV1/HEVC: the chain is
        // risky because of its top rung, and that reason must not follow an explicit H.264 choice.
        let refused = "client does not accept this rung's codec"
        let chain = FfiProfileOption(id: "1080p60", name: "1080p60", eligible: false, reasons: [refused], recommended: false, rungs: [
            FfiProfileRung(position: 1, codec: .av1, width: 1920, height: 1080, fps: 60, bitrateKbps: 4500, eligible: false, risky: false, reasons: [refused]),
            FfiProfileRung(position: 2, codec: .h265, width: 1920, height: 1080, fps: 60, bitrateKbps: 5000, eligible: false, risky: false, reasons: [refused]),
            FfiProfileRung(position: 3, codec: .h264, width: 1920, height: 1080, fps: 60, bitrateKbps: 8000, eligible: true, risky: false, reasons: []),
        ])
        assert(TVLaunchPolicy.warning(chain, codec: .h264) == nil)
        assert(TVLaunchPolicy.warning(chain, codec: nil) == refused)
        assert(TVLaunchPolicy.eligible(chain, codec: .h264, supported: [.h264], heights: [.h264: 1080]))
        assert(TVLaunchPolicy.codecValue(TVLaunchPolicy.codec("h265")) == "h265")
        assert(TVLaunchPolicy.codec("future") == nil)
        let suite = "photon.launch-tests.\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let server = UUID()
        TVLastProfileStore.record(appId: "game", profileId: "1080p60", server: server, account: "alice", codec: "h265", defaults: defaults)
        assert(TVLastProfileStore.entry(forApp: "game", server: server, account: "alice", defaults: defaults)?.codec == "h265")
        assert(TVLastProfileStore.entry(forApp: "game", server: server, account: "bob", defaults: defaults) == nil)
        assert(TVLastProfileStore.entry(forApp: "other", server: server, account: "alice", defaults: defaults) == nil)
        assert(TVLastProfileStore.entry(forApp: "game", server: UUID(), account: "alice", defaults: defaults) == nil)
        TVLastProfileStore.record(appId: "game", profileId: nil, server: server, account: "alice", defaults: defaults)
        let auto = TVLastProfileStore.entry(forApp: "game", server: server, account: "alice", defaults: defaults)
        assert(auto != nil && auto?.profileId == nil && auto?.codec == nil)
        TVDefaultProfileStore.record(profileId: "1080p60", server: server, account: "alice", codec: "h265", defaults: defaults)
        assert(TVDefaultProfileStore.entry(server: server, account: "alice", defaults: defaults)?.profileId == "1080p60")
        assert(TVDefaultProfileStore.entry(server: server, account: "bob", defaults: defaults) == nil)
        print("TVLaunchPolicyTests passed")
    }
}
