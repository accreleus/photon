import QuasarCore

/// Manual launch choices may carry automatic recommendation warnings. Real decode bounds remain mandatory.
///
/// The rules live in the shared Rust core (`core/src/launch_options.rs`, exported through
/// QuasarCore) so every shell gives the same answers; this enum keeps the macOS call sites' names.
public enum ManualLaunchPolicy {
    /// One limit per codec that is both supported and has a confirmed maximum height.
    public static func limits(supported: [FfiCodec], heights: [FfiCodec: UInt32]) -> [FfiDecoderLimit] {
        supported.compactMap { codec in heights[codec].map { FfiDecoderLimit(codec: codec, maxHeight: $0) } }
    }
    public static func maxHeight(codec: FfiCodec?, heights: [FfiCodec: UInt32]) -> UInt32 {
        heights[codec ?? .h264] ?? 0
    }
    public static func rung(_ profile: FfiProfileOption, codec: FfiCodec?) -> FfiProfileRung? {
        launchRung(profile: profile, codec: codec)
    }
    public static func selectable(_ profile: FfiProfileOption, codec: FfiCodec?, supported: [FfiCodec], heights: [FfiCodec: UInt32]) -> Bool {
        launchSelectable(profile: profile, codec: codec, limits: Self.limits(supported: supported, heights: heights))
    }
    public static func warning(_ profile: FfiProfileOption, codec: FfiCodec?) -> String? {
        launchWarning(profile: profile, codec: codec)
    }
}
