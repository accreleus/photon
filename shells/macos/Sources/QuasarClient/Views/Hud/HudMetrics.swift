import Foundation

/// Pure derivations for the HUD's telemetry readouts (rest-pill fps chip, Performance tab's
/// Simple sparkline cards). Kept dependency-free (no `QuasarCore`) so it is unit-testable with a
/// bare `swiftc` compile, same convention as `SignalQuality.swift`/`GamepadShelfChord.swift` — see
/// `scripts/check/swift-tests.sh macos-hud-metrics`.
enum HudMetrics {
    /// Derives a live "frames per second" reading from `FfiStreamHealth.present_interval_ms.p50`.
    ///
    /// **This is a documented approximation, not web's estimator.** Web's `fps`/`presentCadence`
    /// comes from a dedicated cadence tracker (`TelemetrySnapshot.fps`); Photon's core has no
    /// equivalent field yet (gap report NEEDS CORE: "Live receive fps ... `1000/p50` derives an
    /// approximate fps but is not the same estimator web uses"). `1000 / p50Ms` is the cheap,
    /// shell-side derivation the gap report calls out as acceptable pending a dedicated
    /// `present_fps`/`present_fps_median` core field.
    ///
    /// Returns `nil` when `p50Ms` is `nil` or non-positive (a `0`/negative interval is nonsense to
    /// invert into a rate) — the HUD renders that as "-", never as `Infinity` or a bogus number.
    static func derivedFps(presentIntervalP50Ms p50Ms: Double?) -> Double? {
        guard let p50Ms, p50Ms > 0 else { return nil }
        return 1000.0 / p50Ms
    }

    /// A fixed-capacity FIFO ring buffer of `Double?` samples for a sparkline. `nil` samples are
    /// kept in place (not skipped) so a card's line can show its own real "nothing measured yet"
    /// gaps rather than silently compacting them into a shorter, denser sample run.
    struct RingBuffer {
        let capacity: Int
        private(set) var samples: [Double?] = []

        init(capacity: Int) {
            precondition(capacity > 0, "a zero/negative-capacity sparkline buffer cannot hold anything")
            self.capacity = capacity
        }

        mutating func append(_ value: Double?) {
            samples.append(value)
            if samples.count > capacity {
                samples.removeFirst(samples.count - capacity)
            }
        }

        /// Non-`nil` samples only, for min/max scaling and path-building — a sparkline draws
        /// through its gaps, it does not draw a `0` for them.
        var presentValues: [Double] { samples.compactMap { $0 } }
    }

    /// Format a value with a fixed decimal count, or the "not measured" dash when absent — the
    /// same "-", never a fabricated zero, convention `LatencyHUD.swift` already uses.
    static func formatted(_ value: Double?, decimals: Int) -> String {
        guard let value else { return "—" }
        return String(format: "%.\(decimals)f", value)
    }

    /// A short human-readable label from `FfiControllerInfo.kind`'s snake_case product-category
    /// string (`GamepadCapture.controllerTypeString`, e.g. `"xbox_one"`, `"dualsense"`,
    /// `"extended_gamepad"`), for the Controller & input tab's connected-controller rows.
    ///
    /// **Not the same field web reads.** Web's `shortGamepadLabel` cleans up the raw
    /// `Gamepad.id` product string the browser reports (gap report item 18); Photon's core-facing
    /// `FfiControllerInfo` carries only a coarse category string (`kind`), not a raw device id —
    /// widening that would mean touching `GamepadCapture.swift` (Media/, not owned by this lane)
    /// or `FfiControllerInfo` itself (core, not owned by this lane). This formatter only makes the
    /// category string Photon already has read better; it does not add web's raw-id parity.
    static func prettifiedControllerKind(_ kind: String) -> String {
        // A short list of vendor/console names whose casing a naive title-case pass would get
        // wrong (`"dualsense"` -> "Dualsense" instead of "DualSense").
        let knownCasings: [String: String] = [
            "dualsense": "DualSense",
            "dualshock4": "DualShock 4",
            "xbox_one": "Xbox One",
            "xbox_series_x": "Xbox Series X",
            "extended_gamepad": "Extended Gamepad",
        ]
        if let known = knownCasings[kind] { return known }
        return kind
            .split(separator: "_")
            .map { $0.prefix(1).uppercased() + $0.dropFirst() }
            .joined(separator: " ")
    }
}
