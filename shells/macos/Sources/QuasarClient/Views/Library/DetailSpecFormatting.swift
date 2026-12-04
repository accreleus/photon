import Foundation

/// Pure formatting for the detail band's spec strip and recommendation line (web-parity gap #3:
/// `.d-specs`, `.d-rec`). Kept dependency-free from SwiftUI *and* from `QuasarCore` (no
/// `FfiCodec`/`FfiProfileOption` types at this layer — callers pass already-unwrapped primitives)
/// so this can be `swiftc`-compiled standalone, the same `scripts/check/swift-tests.sh` +
/// `precondition` pattern `TierListLayout.swift`/`TierListLayoutTests.swift` already use, without
/// needing to link the `QuasarCoreFFI` xcframework just to run a formatting test. Per
/// `AGENT-BRIEF.md`'s UI-parity-program note ("compensate with pure-Swift layout/formatting
/// helpers that are unit-tested") — this repo's CI/dev environment has no WindowServer, so
/// `AppDetailView` itself can never be rendered and asserted on directly.
enum DetailSpecFormatting {
    /// "1920×1080", or "—" when the server didn't advertise a usable resolution.
    static func resolutionText(width: UInt32, height: UInt32) -> String {
        guard width > 0, height > 0 else { return "—" }
        return "\(width)×\(height)"
    }

    /// "60 fps", or "—" when unknown.
    static func fpsText(fps: UInt32) -> String {
        guard fps > 0 else { return "—" }
        return "\(fps) fps"
    }

    /// "12 Mbps" (whole number at ≥10 Mbps, one decimal below it), or "—" when unknown.
    static func bitrateText(bitrateKbps: UInt32) -> String {
        guard bitrateKbps > 0 else { return "—" }
        let mbps = Double(bitrateKbps) / 1000
        return mbps >= 10 ? String(format: "%.0f Mbps", mbps) : String(format: "%.1f Mbps", mbps)
    }

    /// "H.264"/"H.265"/"AV1", or "—" when the server didn't advertise a codec. Takes the codec's
    /// already-unwrapped case name (`"h264"`/`"h265"`/`"av1"`, i.e. `FfiCodec`'s Swift case
    /// spelled as a string) rather than `FfiCodec` itself -- see the type doc comment on why this
    /// file has no `QuasarCore` dependency.
    static func codecText(codecCase: String?) -> String {
        switch codecCase {
        case "h264": return "H.264"
        case "h265": return "H.265"
        case "av1": return "AV1"
        default: return "—"
        }
    }

    /// Web's ok/risky/off tone system for `.d-rec`, minus the "Adjust" launch-options overlay
    /// (gap #4 scope) and the failed-probe "Retry" state (surfaced separately via
    /// `AppState.errorMessage`, which the band already renders below the tier list).
    enum Tone: Equatable { case ok, risky, off }

    /// Eligibility summary for the currently selected tier. `nil` `tier` covers both
    /// "server default" (no specific tier picked) and "this id has no matching profile" (should
    /// not happen in practice, but degrades to the same neutral message rather than crashing).
    static func recommendation(
        isLoading: Bool,
        hasProfiles: Bool,
        isServerDefault: Bool,
        tierEligible: Bool?,
        tierRecommended: Bool,
        ineligibleReason: String?
    ) -> (Tone, String) {
        if isLoading {
            return (.off, "Checking eligibility for your connection…")
        }
        guard hasProfiles else {
            return (.off, "Eligibility unavailable — showing standard tiers.")
        }
        if isServerDefault {
            return (.off, "Uses the server's recommended profile.")
        }
        guard let tierEligible else {
            return (.off, "")
        }
        if !tierEligible {
            return (.risky, ineligibleReason ?? "Not eligible for your current connection.")
        }
        if tierRecommended {
            return (.ok, "Recommended for your connection.")
        }
        return (.off, "Eligible for your connection.")
    }
}
