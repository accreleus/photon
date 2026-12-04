import Foundation
import QuasarCore

/// Manual dimensions come from server rungs. Advisory automatic eligibility remains a warning;
/// measured decoder support is required and server authorization is enforced at launch.
///
/// The rules live in the shared Rust core (`core/src/launch_options.rs`, exported through
/// QuasarCore) so every shell gives the same answers; this enum keeps the tvOS call sites' names.
enum TVLaunchPolicy {
    /// One limit per codec that is both supported and has a confirmed maximum height.
    static func limits(supported: [FfiCodec], heights: [FfiCodec: UInt32]) -> [FfiDecoderLimit] {
        supported.compactMap { codec in heights[codec].map { FfiDecoderLimit(codec: codec, maxHeight: $0) } }
    }
    static func rung(_ profile: FfiProfileOption, codec: FfiCodec?) -> FfiProfileRung? {
        launchRung(profile: profile, codec: codec)
    }
    static func eligible(_ profile: FfiProfileOption, codec: FfiCodec?, supported: [FfiCodec], heights: [FfiCodec: UInt32]) -> Bool {
        launchSelectable(profile: profile, codec: codec, limits: Self.limits(supported: supported, heights: heights))
    }
    static func match(_ profiles: [FfiProfileOption], codec: FfiCodec?, fps: UInt32?, height: UInt32?, supported: [FfiCodec], heights: [FfiCodec: UInt32]) -> FfiProfileOption? {
        launchMatch(profiles: profiles, codec: codec, fps: fps, height: height, limits: Self.limits(supported: supported, heights: heights))
    }
    static func warning(_ profile: FfiProfileOption, codec: FfiCodec?) -> String? {
        launchWarning(profile: profile, codec: codec)
    }
    static func codecName(_ codec: FfiCodec?) -> String {
        launchCodecDisplayName(codec: codec)
    }
    static func codec(_ value: String?) -> FfiCodec? {
        launchCodecFromStorage(value: value)
    }
    static func codecValue(_ codec: FfiCodec?) -> String? {
        codec.map { launchCodecStorageValue(codec: $0) }
    }
    static func summary(profileId: String?, codec: FfiCodec?, profiles: [FfiProfileOption]) -> String {
        launchChoiceSummary(profileId: profileId, codec: codec, profiles: profiles)
    }
}
