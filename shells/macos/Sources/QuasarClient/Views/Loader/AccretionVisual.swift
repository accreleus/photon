import SwiftUI
import QuasarPlayerKit

/// The launch loader's accretion visual (web parity: `AccretionVisual.tsx` + `SessionLoader.css`,
/// handoff-v3 §D) -- two jets, two orbits, the accretion disc, the core and a scanline, back to
/// front, all on one 4.8s loop, single accent hue. Purely decorative
/// (`.accessibilityHidden(true)`); `SessionLoaderView`'s status block is what an AT user is told.
///
/// `AccretionKeyframes` is the loop's own math, unit-tested independently in
/// `LoaderPhaseTests.swift`; this view is just a `TimelineView` reading the wall clock and
/// painting whatever that math says for the current instant, so nothing here needs its own
/// looping `Animation` curve (SwiftUI's repeating animations do not resync cleanly across
/// re-renders the way a `TimelineView` sampled from a shared clock does).
struct AccretionVisual: View {
    let reduceMotion: Bool

    var body: some View {
        Group {
            if reduceMotion {
                // The mock's own `@media (prefers-reduced-motion: reduce)` block: a static
                // representative frame, not nothing -- the loader should still read as "something
                // is happening" without anything moving.
                layers(
                    jetWidth: AccretionKeyframes.ReducedMotionFrame.jetWidthFraction,
                    jetOpacity: AccretionKeyframes.ReducedMotionFrame.jetOpacity,
                    orbitAOpacity: AccretionKeyframes.ReducedMotionFrame.breatheOpacity,
                    orbitAScale: AccretionKeyframes.ReducedMotionFrame.breatheScale,
                    orbitBOpacity: AccretionKeyframes.ReducedMotionFrame.breatheOpacity,
                    orbitBScale: AccretionKeyframes.ReducedMotionFrame.breatheScale,
                    discOpacity: AccretionKeyframes.ReducedMotionFrame.discOpacity,
                    discScale: AccretionKeyframes.ReducedMotionFrame.discScale,
                    coreScale: AccretionKeyframes.ReducedMotionFrame.corePulseScale,
                    scanOpacity: AccretionKeyframes.ReducedMotionFrame.scanOpacity,
                    scanScaleX: 1
                )
            } else {
                TimelineView(.animation) { context in
                    let now = context.date.timeIntervalSinceReferenceDate
                    let t = AccretionKeyframes.phase(elapsedSeconds: now)
                    let orbitBPhase = AccretionKeyframes.phase(
                        elapsedSeconds: now, delaySeconds: 0.18, reversed: true
                    )
                    layers(
                        jetWidth: AccretionKeyframes.jetWidthFraction(at: t),
                        jetOpacity: AccretionKeyframes.jetOpacity(at: t),
                        orbitAOpacity: AccretionKeyframes.breatheOpacity(at: t),
                        orbitAScale: AccretionKeyframes.breatheScale(at: t),
                        orbitBOpacity: AccretionKeyframes.breatheOpacity(at: orbitBPhase),
                        orbitBScale: AccretionKeyframes.breatheScale(at: orbitBPhase),
                        discOpacity: AccretionKeyframes.discOpacity(at: t),
                        discScale: AccretionKeyframes.discScale(at: t),
                        coreScale: AccretionKeyframes.corePulseScale(at: t),
                        scanOpacity: AccretionKeyframes.scanOpacity(at: t),
                        scanScaleX: AccretionKeyframes.scanScaleX(at: t)
                    )
                }
            }
        }
        .accessibilityHidden(true)
    }

    /// One paint of every layer at the given instant's keyframe values -- mirrors the CSS's own
    /// "every layer repaints every frame from its own keyframe" model rather than SwiftUI's
    /// usual from/to `Animation`.
    private func layers(
        jetWidth: Double, jetOpacity: Double,
        orbitAOpacity: Double, orbitAScale: Double,
        orbitBOpacity: Double, orbitBScale: Double,
        discOpacity: Double, discScale: Double,
        coreScale: Double,
        scanOpacity: Double, scanScaleX: Double
    ) -> some View {
        GeometryReader { geo in
            let w = geo.size.width
            let h = geo.size.height
            ZStack {
                jet(maxWidth: w * 0.7, widthFraction: jetWidth, opacity: jetOpacity)
                    .rotationEffect(.degrees(172))
                jet(maxWidth: w * 0.7, widthFraction: jetWidth, opacity: jetOpacity)
                    .rotationEffect(.degrees(-8))

                orbit(width: w * 0.67, height: h * 0.38, borderOpacity: 0.16)
                    .opacity(orbitBOpacity)
                    .scaleEffect(orbitBScale)
                orbit(width: w * 0.49, height: h * 0.29, borderOpacity: 0.34)
                    .opacity(orbitAOpacity)
                    .scaleEffect(orbitAScale)

                disc(width: w * 0.45, height: h * 0.19)
                    .opacity(discOpacity)
                    .scaleEffect(discScale)
                    .rotationEffect(.degrees(-8))

                core(diameter: w * 0.085, scale: coreScale)

                scanline(width: w * 0.68)
                    .opacity(scanOpacity)
                    .scaleEffect(x: scanScaleX, y: 1)
                    .rotationEffect(.degrees(-8))
            }
            .position(x: w / 2, y: h / 2)
        }
        .frame(maxWidth: 620)
        .aspectRatio(1.9, contentMode: .fit)
        .offset(y: -6) // `.sl-quasar { transform: translateY(-6%) }`, approximated in points.
    }

    private func jet(maxWidth: CGFloat, widthFraction: Double, opacity: Double) -> some View {
        Capsule()
            .fill(
                LinearGradient(
                    colors: [.white, QuasarTheme.Accent.text, QuasarTheme.Accent.base.opacity(0.6), .clear],
                    startPoint: .leading, endPoint: .trailing
                )
            )
            .frame(width: maxWidth * max(widthFraction, 0.01), height: 6)
            .opacity(opacity)
            .blur(radius: 1)
    }

    private func orbit(width: CGFloat, height: CGFloat, borderOpacity: Double) -> some View {
        Ellipse()
            .stroke(QuasarTheme.Accent.base.opacity(borderOpacity), lineWidth: 1)
            .frame(width: width, height: height)
            .rotationEffect(.degrees(-9))
    }

    private func disc(width: CGFloat, height: CGFloat) -> some View {
        Ellipse()
            .fill(
                RadialGradient(
                    colors: [
                        .white, QuasarTheme.Accent.text, QuasarTheme.Accent.base,
                        QuasarTheme.Accent.press, .clear,
                    ],
                    center: .center, startRadius: 0, endRadius: width / 2
                )
            )
            .frame(width: width, height: height)
            .blur(radius: 1.5)
    }

    private func core(diameter: CGFloat, scale: Double) -> some View {
        Circle()
            .fill(Color.white)
            .frame(width: diameter, height: diameter)
            .scaleEffect(scale)
            .shadow(color: .white, radius: 7)
            .shadow(color: QuasarTheme.Accent.text, radius: 20)
            .shadow(color: QuasarTheme.Accent.base, radius: 52)
            .shadow(color: QuasarTheme.Accent.base.opacity(0.3), radius: 100)
    }

    private func scanline(width: CGFloat) -> some View {
        LinearGradient(
            colors: [.clear, QuasarTheme.Accent.base, .white, QuasarTheme.Accent.base, .clear],
            startPoint: .leading, endPoint: .trailing
        )
        .frame(width: width, height: 1)
    }
}
