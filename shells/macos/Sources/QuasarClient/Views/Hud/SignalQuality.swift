/// A 0-4 ordinal "how good does this connection look right now" reading for the HUD rest pill's
/// 4-bar signal glyph (UI-parity gap report §1.1: web's `signalQuality()`).
///
/// **This is a documented approximation, not a port.** Web's `signalQuality()` folds
/// `presentSdMs`, `fps`, `packetsLost`, `freezeCount`, media-path-up, and app-presented state into
/// one ordinal computed from a `TelemetrySnapshot` shape Photon's core does not have (see the gap
/// report's NEEDS CORE section: "4-bar connection-quality classification matching web's
/// signalQuality()"). Native has a *different* taxonomy already published by the policy
/// (`FfiClientHealth`: smooth/decodeDegrading/presentationDegrading/backgroundedOrHidden/
/// clientUnsupported) plus raw `packetsLost`/`freezeCount` counters, and this type derives a
/// same-shaped 0-4 bar count from those instead of trying to reproduce web's exact estimator.
/// Flag to design if pixel/semantic parity with web's bar thresholds specifically is required —
/// see gap report item under NEEDS CORE.
///
/// Deliberately dependency-free (no `QuasarCore`/`FfiClientHealth` import): `HealthClass` mirrors
/// the FFI enum's cases so this file, like `GamepadShelfChord.swift`, is unit-testable with a bare
/// `swiftc` compile and no xcframework link (see `scripts/check/swift-tests.sh macos-signal-quality`). The
/// call site (`SessionShelf.swift`) maps the real `FfiClientHealth` into this enum.
enum SignalQualityHealthClass: Equatable {
    case smooth
    case decodeDegrading
    case presentationDegrading
    case backgroundedOrHidden
    case clientUnsupported
}

enum SignalQuality {
    /// `0` (worst) ... `4` (best), matching the 4-bar glyph's fill count.
    ///
    /// - `health == nil` (nothing measured yet) reads as the best case (`4`) rather than the
    ///   worst -- an unmeasured connection is not known-bad, and rendering it as a dead signal for
    ///   the first measurement window would read as a false alarm every single session start.
    /// - `clientUnsupported`/`backgroundedOrHidden` are not "degraded", they are "not really
    ///   telling you about the network" -- the glyph reads them as a full, calm 4 bars rather than
    ///   as damage, since neither one means packets are being lost.
    /// - `decodeDegrading`/`presentationDegrading` each cost one bar on their own, and further
    ///   bars are lost to packet loss and freezes, floored at `0`.
    static func bars(
        health: SignalQualityHealthClass?,
        packetsLost: Int64?,
        freezeCount: UInt32?
    ) -> Int {
        var score = 4

        switch health {
        case .decodeDegrading, .presentationDegrading:
            score -= 1
        case .smooth, .backgroundedOrHidden, .clientUnsupported, .none:
            break
        }

        if let packetsLost, packetsLost > 0 {
            // Any loss at all costs a bar; heavier loss costs a second.
            score -= packetsLost >= 20 ? 2 : 1
        }

        if let freezeCount, freezeCount > 0 {
            score -= freezeCount >= 3 ? 2 : 1
        }

        return max(0, min(4, score))
    }
}
