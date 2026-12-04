/// Pure keyframe math for the loader's accretion visual (web parity: `SessionLoader.css`'s
/// `sl-jet-pulse`/`sl-breathe`/`sl-disc-spin`/`sl-core-pulse`/`sl-scan`, each a 4.8s CSS
/// `@keyframes` loop). Kept dependency-free (no SwiftUI, no Foundation) so `AccretionVisual` can
/// drive it from a `TimelineView`'s wall clock and `LoaderPhaseTests.swift` can pin the same math
/// against the mock's own keyframe percentages without a live animation running -- the same
/// "pure math `swiftc` can test standalone" pattern `TierListLayout.swift` already uses.
///
/// Every function takes `t` in `0...1` (the loop's own phase, wrapped by `phase(elapsedSeconds:)`)
/// and returns the CSS property's value at that instant, linearly interpolated between the mock's
/// keyframe stops -- SwiftUI has no CSS-`@keyframes` primitive, so this reproduces the same
/// piecewise-linear timing by hand. Each function keeps only the properties that read as motion at
/// this size (opacity, scale, width) -- the mock's few-degree rotation wobbles on the disc/orbits
/// are a fixed base tilt here instead, a deliberate, documented simplification (PR body: "what's
/// descoped"), not an oversight.
enum AccretionKeyframes {
    static let loopSeconds: Double = 4.8

    /// Wrap an elapsed-seconds value into this loop's `0..<1` phase, applying an optional phase
    /// delay/direction the way `orbit-b` uses `animation: sl-breathe 4.8s 0.18s ... reverse` on
    /// the same keyframes `orbit-a` uses undelayed and forward.
    static func phase(elapsedSeconds: Double, delaySeconds: Double = 0, reversed: Bool = false) -> Double {
        let raw = ((elapsedSeconds - delaySeconds) / loopSeconds).truncatingRemainder(dividingBy: 1)
        let wrapped = raw < 0 ? raw + 1 : raw
        return reversed ? 1 - wrapped : wrapped
    }

    /// Linear interpolation between the mock's own keyframe stops. `stops` must be sorted by
    /// percent (ascending) and include both `0` and `1` -- every table below supplies both, so
    /// there is no "CSS keyframes with no 100% stop hold their last value" case to special-case.
    static func interpolate(_ stops: [(percent: Double, value: Double)], at t: Double) -> Double {
        guard let first = stops.first, let last = stops.last else { return 0 }
        if t <= first.percent { return first.value }
        if t >= last.percent { return last.value }
        for index in 1..<stops.count {
            let upper = stops[index]
            if t <= upper.percent {
                let lower = stops[index - 1]
                let span = upper.percent - lower.percent
                let fraction = span == 0 ? 0 : (t - lower.percent) / span
                return lower.value + (upper.value - lower.value) * fraction
            }
        }
        return last.value
    }

    /// `sl-core-pulse`: 0%/100% .78, 28% 1.15, 55% .93, 73% 1.3.
    static func corePulseScale(at t: Double) -> Double {
        interpolate([(0, 0.78), (0.28, 1.15), (0.55, 0.93), (0.73, 1.3), (1, 0.78)], at: t)
    }

    /// `sl-disc-spin` opacity: 0% .2, 24% 1, 68% .9, 88% .18, 100% .2.
    static func discOpacity(at t: Double) -> Double {
        interpolate([(0, 0.2), (0.24, 1), (0.68, 0.9), (0.88, 0.18), (1, 0.2)], at: t)
    }

    /// `sl-disc-spin` scale: 0% .55, 24% 1, 68% 1.04, 88% .58, 100% .55.
    static func discScale(at t: Double) -> Double {
        interpolate([(0, 0.55), (0.24, 1), (0.68, 1.04), (0.88, 0.58), (1, 0.55)], at: t)
    }

    /// `sl-jet-pulse` width, as a fraction of the jet's own max width.
    static func jetWidthFraction(at t: Double) -> Double {
        interpolate(
            [(0, 0.01), (0.14, 0.01), (0.32, 0.52), (0.58, 0.70), (0.76, 0.82), (0.88, 0.94), (1, 0.01)],
            at: t
        )
    }

    /// `sl-jet-pulse` opacity.
    static func jetOpacity(at t: Double) -> Double {
        interpolate([(0, 0), (0.14, 0), (0.32, 0.75), (0.58, 0.4), (0.76, 1), (0.88, 0), (1, 0)], at: t)
    }

    /// `sl-breathe` opacity (orbits). `orbit-b` reuses this with a phase delay + reverse applied
    /// by the caller via `phase(delaySeconds:reversed:)`.
    static func breatheOpacity(at t: Double) -> Double {
        interpolate([(0, 0), (0.3, 1), (0.7, 1), (0.88, 0.1), (1, 0)], at: t)
    }

    /// `sl-breathe` scale.
    static func breatheScale(at t: Double) -> Double {
        interpolate([(0, 0.55), (0.3, 1), (0.7, 1), (0.88, 1.25), (1, 0.55)], at: t)
    }

    /// `sl-scan` opacity.
    static func scanOpacity(at t: Double) -> Double {
        interpolate([(0, 0), (0.5, 0), (0.65, 0.15), (0.75, 1), (0.82, 0), (1, 0)], at: t)
    }

    /// `sl-scan` horizontal scale.
    static func scanScaleX(at t: Double) -> Double {
        interpolate([(0, 0.2), (0.5, 0.2), (0.75, 1.2), (0.82, 1.5), (1, 0.2)], at: t)
    }

    /// Reduced-motion representative frame (the mock's own `@media (prefers-reduced-motion:
    /// reduce)` block: jets at 60%/·45, disc fully opaque, link-scan off -- the loader stays
    /// legible as "something is happening" without anything moving).
    enum ReducedMotionFrame {
        static let jetWidthFraction: Double = 0.60
        static let jetOpacity: Double = 0.45
        static let discOpacity: Double = 1
        static let discScale: Double = 1
        static let breatheOpacity: Double = 1
        static let breatheScale: Double = 1
        static let corePulseScale: Double = 1
        static let scanOpacity: Double = 0
    }
}
