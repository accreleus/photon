import SwiftUI

/// Motion tokens ported from `console-v3.css`'s cross-cutting interaction rules: "transitions
/// `.12–.24s ease`; buttons lift `translateY(-.5px)` on hover, `+.5px` on active" and
/// `prefers-reduced-motion` gates all looping/pulsing animation (live dots, accretion loop,
/// scanline).
public enum QuasarMotion {
    /// Fast micro-interactions: hover/press lift, focus ring fade-in.
    public static let fast: Double = 0.12
    /// Standard transitions: card/panel state changes, tab switches.
    public static let standard: Double = 0.18
    /// Slowest cross-cutting transition: phase-word crossfade, drawer/shelf morph.
    public static let slow: Double = 0.24

    public static func ease(_ duration: Double = standard) -> Animation { .easeInOut(duration: duration) }

    /// The `-0.5px`/`+0.5px` hover/press lift used on `.btn`-family controls.
    public static let hoverLift: CGFloat = -0.5
    public static let pressLift: CGFloat = 0.5
}

extension View {
    /// Wraps `animation(_:value:)` so every call site threads `accessibilityReduceMotion`
    /// through the same choke point — pass `nil` for the animation when motion should be
    /// suppressed rather than hand-rolling the condition at each use.
    public func quasarAnimation<V: Equatable>(_ animation: Animation?, reduceMotion: Bool, value: V) -> some View {
        self.animation(reduceMotion ? nil : animation, value: value)
    }
}
